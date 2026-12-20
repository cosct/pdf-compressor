//! Bounded, HTTPS-only fetching of release metadata, not update artifacts.
//!
//! Call `MetadataFetcher::fetch` on GPUI's background executor. The production
//! implementation creates its blocking client on that thread for each check;
//! the application does not need a Tokio runtime. Tests use pure helpers and
//! in-memory readers and never create a client or open a network connection.

use std::error::Error;
use std::fmt;
use std::io::{self, Read};
use std::sync::Arc;
use std::time::Duration;

use reqwest::blocking::Client;
use reqwest::{StatusCode, Url, redirect};
use rustls_platform_verifier::BuilderVerifierExt;

use super::updater::{
    DEFAULT_ENDPOINT, UpdateManifest, parse_manifest, parse_metadata_url, safe_metadata_url,
};

pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
pub const MAX_REDIRECTS: usize = 5;

const USER_AGENT: &str = concat!("pdf-compressor/", env!("CARGO_PKG_VERSION"), " GPUI");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    Network(String),
    Timeout,
    HttpStatus(u16),
    TooLarge,
    InvalidManifest(String),
    UnsafeUrl,
    RedirectLimit,
}

// Diagnostic messages only; the GPUI shell translates error variants itself.
impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Network(detail) => write!(f, "metadata network error: {detail}"),
            Self::Timeout => f.write_str("metadata request timed out"),
            Self::HttpStatus(status) => write!(f, "unexpected metadata HTTP status: {status}"),
            Self::TooLarge => f.write_str("metadata exceeds the size limit"),
            Self::InvalidManifest(detail) => write!(f, "invalid update manifest: {detail}"),
            Self::UnsafeUrl => f.write_str("unsafe metadata URL"),
            Self::RedirectLimit => f.write_str("metadata redirect limit exceeded"),
        }
    }
}

impl Error for CheckError {}

pub trait MetadataFetcher: Send + Sync {
    fn fetch(&self) -> Result<UpdateManifest, CheckError>;
}

/// Fetches only `DEFAULT_ENDPOINT`. There is deliberately no configurable URL
/// or method to download the artifacts listed in the manifest.
#[derive(Debug, Clone, Copy, Default)]
pub struct HttpMetadataFetcher;

impl MetadataFetcher for HttpMetadataFetcher {
    fn fetch(&self) -> Result<UpdateManifest, CheckError> {
        let endpoint = parse_metadata_url(DEFAULT_ENDPOINT).map_err(|_| CheckError::UnsafeUrl)?;
        let policy = redirect::Policy::custom(|attempt| {
            match validate_redirect(attempt.url(), attempt.previous().len()) {
                Ok(()) => attempt.follow(),
                // `error`, not `stop`: a rejected redirect must never look like
                // a successful check. The typed cause survives reqwest's chain.
                Err(error) => attempt.error(error),
            }
        });
        let client = Client::builder()
            .tls_backend_preconfigured(metadata_tls_config()?)
            .https_only(true)
            .redirect(policy)
            .referer(false)
            .user_agent(USER_AGENT)
            .build()
            .map_err(map_request_error)?;
        let response = client
            .get(endpoint)
            // Request-level timeout covers the entire redirect chain and body.
            .timeout(REQUEST_TIMEOUT)
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .map_err(map_request_error)?;
        parse_response(response.status(), response.content_length(), response)
    }
}

fn metadata_tls_config() -> Result<rustls::ClientConfig, CheckError> {
    // Select ring for this client, without changing a process-wide provider.
    // Keep the same platform certificate verification used by reqwest.
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .and_then(|builder| builder.with_platform_verifier())
        .map(|builder| builder.with_no_client_auth())
        .map_err(|error| CheckError::Network(error.to_string()))
}

fn validate_redirect(url: &Url, previous_count: usize) -> Result<(), CheckError> {
    // `previous` includes the initial URL. The fifth redirect has length five;
    // only the sixth (length six) exceeds the limit.
    if previous_count > MAX_REDIRECTS {
        return Err(CheckError::RedirectLimit);
    }
    if !safe_metadata_url(url) {
        return Err(CheckError::UnsafeUrl);
    }
    Ok(())
}

fn parse_response(
    status: StatusCode,
    content_length: Option<u64>,
    reader: impl Read,
) -> Result<UpdateManifest, CheckError> {
    // 204, unhandled 3xx, 404 and 500 are failures, never "already current".
    if status != StatusCode::OK {
        return Err(CheckError::HttpStatus(status.as_u16()));
    }
    if content_length.is_some_and(|length| length > MAX_MANIFEST_BYTES) {
        return Err(CheckError::TooLarge);
    }

    // Never trust a remote length for allocation. Reading one byte beyond the
    // limit detects oversized bodies, even without or with a false length.
    let mut bytes = Vec::new();
    reader
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(map_read_error)?;
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(CheckError::TooLarge);
    }
    let raw = std::str::from_utf8(&bytes)
        .map_err(|error| CheckError::InvalidManifest(error.to_string()))?;
    parse_manifest(raw).map_err(CheckError::InvalidManifest)
}

/// Recover typed policy errors and timeouts, including the reqwest errors
/// wrapped in `io::Error` by the blocking response reader. Do not classify
/// failures by matching their display strings.
fn typed_failure(error: &(dyn Error + 'static)) -> Option<CheckError> {
    let mut cause = Some(error);
    while let Some(error) = cause {
        if let Some(error) = error.downcast_ref::<CheckError>() {
            return Some(error.clone());
        }
        if let Some(error) = error.downcast_ref::<reqwest::Error>()
            && error.is_timeout()
        {
            return Some(CheckError::Timeout);
        }
        if let Some(error) = error.downcast_ref::<io::Error>() {
            if error.kind() == io::ErrorKind::TimedOut {
                return Some(CheckError::Timeout);
            }
            // `io::Error::source` may skip its boxed error. Inspect that error
            // itself so a wrapped reqwest timeout or policy error stays typed.
            cause = error
                .get_ref()
                .map(|inner| inner as &(dyn Error + 'static))
                .or_else(|| error.source());
        } else {
            cause = error.source();
        }
    }
    None
}

fn map_request_error(error: reqwest::Error) -> CheckError {
    typed_failure(&error).unwrap_or_else(|| CheckError::Network(error.without_url().to_string()))
}

fn map_read_error(error: io::Error) -> CheckError {
    typed_failure(&error).unwrap_or_else(|| CheckError::Network(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &[u8] = br#"{"version":"v2.0.0","notes":"release notes","platforms":{}}"#;

    struct Unreadable;

    impl Read for Unreadable {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("response body must not be read");
        }
    }

    #[derive(Default)]
    struct InfiniteReader {
        bytes_read: u64,
    }

    impl Read for InfiniteReader {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            buffer.fill(b' ');
            self.bytes_read += buffer.len() as u64;
            Ok(buffer.len())
        }
    }

    struct FailingReader(io::ErrorKind);

    impl Read for FailingReader {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(self.0, "reader failure"))
        }
    }

    fn padded_manifest(length: usize) -> Vec<u8> {
        let mut bytes = MANIFEST.to_vec();
        bytes.resize(length, b' ');
        bytes
    }

    #[test]
    fn tls_configuration_uses_ring_and_platform_verification_without_a_global_provider() {
        let config = metadata_tls_config().expect("configure TLS without opening a connection");
        assert_eq!(
            config.crypto_provider().cipher_suites,
            rustls::crypto::ring::default_provider().cipher_suites
        );
    }

    #[test]
    fn production_contract_has_fixed_safe_endpoint_and_limits() {
        fn assert_fetcher<T: MetadataFetcher + Default>() {}
        assert_fetcher::<HttpMetadataFetcher>();
        assert_eq!(MAX_MANIFEST_BYTES, 1024 * 1024);
        assert_eq!(REQUEST_TIMEOUT, Duration::from_secs(20));
        assert_eq!(MAX_REDIRECTS, 5);
        assert_eq!(
            DEFAULT_ENDPOINT,
            "https://github.com/cosct/pdf-compressor/releases/latest/download/latest.json"
        );
        let endpoint = parse_metadata_url(DEFAULT_ENDPOINT).unwrap();
        assert!(safe_metadata_url(&endpoint));
        assert_eq!(endpoint.host_str(), Some("github.com"));
        assert_eq!(
            USER_AGENT,
            format!("pdf-compressor/{} GPUI", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn redirect_zero_through_five_are_allowed_but_six_is_rejected() {
        let url = Url::parse("https://release-assets.githubusercontent.com/latest.json?token=abc")
            .unwrap();
        for previous_count in 0..=MAX_REDIRECTS {
            assert_eq!(validate_redirect(&url, previous_count), Ok(()));
        }
        assert_eq!(validate_redirect(&url, 6), Err(CheckError::RedirectLimit));
        assert_eq!(validate_redirect(&url, 7), Err(CheckError::RedirectLimit));
    }

    #[test]
    fn unsafe_redirects_are_errors_instead_of_successful_stops() {
        for raw in [
            "http://example.test/latest.json",
            "file:///tmp/latest.json",
            "https://user@example.test/latest.json",
            "https://user:password@example.test/latest.json",
            "https://:password@example.test/latest.json",
            "https://example.test/latest.json#release",
            "https://example.test/latest.json#",
        ] {
            let url = Url::parse(raw).unwrap();
            for previous_count in 0..=MAX_REDIRECTS {
                assert_eq!(
                    validate_redirect(&url, previous_count),
                    Err(CheckError::UnsafeUrl),
                    "accepted {raw} after {previous_count} requests"
                );
            }
        }
    }

    #[test]
    fn only_200_is_accepted_before_reading_the_body() {
        for status in [
            StatusCode::CREATED,
            StatusCode::NO_CONTENT,
            StatusCode::MOVED_PERMANENTLY,
            StatusCode::FOUND,
            StatusCode::NOT_MODIFIED,
            StatusCode::NOT_FOUND,
            StatusCode::INTERNAL_SERVER_ERROR,
        ] {
            assert_eq!(
                parse_response(status, None, Unreadable),
                Err(CheckError::HttpStatus(status.as_u16()))
            );
        }
        assert_eq!(
            parse_response(StatusCode::OK, None, MANIFEST)
                .unwrap()
                .version,
            "v2.0.0"
        );
    }

    #[test]
    fn declared_oversize_is_rejected_without_reading_or_allocating_body() {
        for length in [MAX_MANIFEST_BYTES + 1, u64::MAX] {
            assert_eq!(
                parse_response(StatusCode::OK, Some(length), Unreadable),
                Err(CheckError::TooLarge)
            );
        }
    }

    #[test]
    fn zero_bytes_is_invalid_and_exact_byte_limit_is_accepted() {
        for length in [None, Some(0)] {
            assert!(matches!(
                parse_response(StatusCode::OK, length, &[][..]),
                Err(CheckError::InvalidManifest(_))
            ));
        }
        let bytes = padded_manifest(MAX_MANIFEST_BYTES as usize);
        for length in [None, Some(MAX_MANIFEST_BYTES)] {
            assert_eq!(
                parse_response(StatusCode::OK, length, bytes.as_slice())
                    .unwrap()
                    .version,
                "v2.0.0"
            );
        }
    }

    #[test]
    fn actual_size_limit_applies_with_missing_or_falsely_small_length() {
        let bytes = padded_manifest((MAX_MANIFEST_BYTES + 1) as usize);
        for length in [None, Some(0), Some(1), Some(MAX_MANIFEST_BYTES)] {
            assert_eq!(
                parse_response(StatusCode::OK, length, bytes.as_slice()),
                Err(CheckError::TooLarge)
            );
        }
    }

    #[test]
    fn safe_body_is_parsed_even_if_content_length_is_inaccurate() {
        for length in [None, Some(0), Some(1), Some(100), Some(MAX_MANIFEST_BYTES)] {
            let manifest = parse_response(StatusCode::OK, length, MANIFEST).unwrap();
            assert_eq!(manifest.version, "v2.0.0");
            assert_eq!(manifest.notes.as_deref(), Some("release notes"));
        }
    }

    #[test]
    fn infinite_reader_consumes_only_limit_plus_one_bytes() {
        for length in [None, Some(0)] {
            let mut reader = InfiniteReader::default();
            assert_eq!(
                parse_response(StatusCode::OK, length, &mut reader),
                Err(CheckError::TooLarge)
            );
            assert_eq!(reader.bytes_read, MAX_MANIFEST_BYTES + 1);
        }
    }

    #[test]
    fn invalid_utf8_json_and_manifest_shape_remain_typed_failures() {
        for bytes in [
            &[0xff][..],
            b"not JSON",
            b"null",
            b"{}",
            br#"{"version":" "}"#,
            br#"{"version":"2.0.0","platforms":[]}"#,
            br#"{"version":null}"#,
        ] {
            assert!(matches!(
                parse_response(StatusCode::OK, None, bytes),
                Err(CheckError::InvalidManifest(_))
            ));
        }
    }

    #[test]
    fn io_timeouts_and_network_errors_are_distinct() {
        assert_eq!(
            parse_response(StatusCode::OK, None, FailingReader(io::ErrorKind::TimedOut)),
            Err(CheckError::Timeout)
        );
        assert!(matches!(
            parse_response(
                StatusCode::OK,
                None,
                FailingReader(io::ErrorKind::ConnectionReset)
            ),
            Err(CheckError::Network(_))
        ));
        assert_eq!(
            map_read_error(io::Error::other(io::Error::new(
                io::ErrorKind::TimedOut,
                "nested timeout"
            ))),
            CheckError::Timeout
        );
        assert!(matches!(
            map_read_error(io::Error::other("timed out; unsafe URL; redirect limit")),
            CheckError::Network(_)
        ));
    }

    #[test]
    fn typed_policy_errors_survive_boxed_source_chains() {
        #[derive(Debug)]
        struct Wrapped(CheckError);

        impl fmt::Display for Wrapped {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("intentionally uninformative wrapper")
            }
        }

        impl Error for Wrapped {
            fn source(&self) -> Option<&(dyn Error + 'static)> {
                Some(&self.0)
            }
        }

        for error in [
            CheckError::UnsafeUrl,
            CheckError::RedirectLimit,
            CheckError::Timeout,
        ] {
            assert_eq!(typed_failure(&Wrapped(error.clone())), Some(error.clone()));
            assert_eq!(map_read_error(io::Error::other(error.clone())), error);
        }
    }
}
