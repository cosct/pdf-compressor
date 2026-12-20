//! Updater contract independent of any packaging backend.
//!
//! The GPUI shell keeps the release trust key in packaging metadata rather than
//! duplicating it in UI code. This module only validates release metadata shape
//! and chooses a platform target. A nonempty signature is a structural check,
//! NOT signature verification. Artifact URLs are validated but never fetched;
//! download, minisign verification and installation remain packaging concerns.

use std::collections::BTreeMap;

use reqwest::Url;
use semver::Version;
use serde::Deserialize;

pub const DEFAULT_ENDPOINT: &str =
    "https://github.com/cosct/pdf-compressor/releases/latest/download/latest.json";
pub const RELEASES_PAGE: &str = "https://github.com/cosct/pdf-compressor/releases";

pub fn platform_os(os: &str) -> &str {
    match os {
        "macos" => "darwin",
        other => other,
    }
}

pub fn platform_arch(arch: &str) -> &str {
    match arch {
        "x86" => "i686",
        "arm" => "armv7",
        other => other,
    }
}

/// GitHub release metadata may use a single leading `v` in its version.
pub fn release_version(raw: &str) -> Result<Version, String> {
    let raw = raw.trim();
    Version::parse(raw.strip_prefix('v').unwrap_or(raw))
        .map_err(|error| format!("invalid release version: {error}"))
}

/// Validate a parsed metadata or artifact URL without requesting it.
pub fn safe_metadata_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

/// Reject raw whitespace/control characters before the URL parser can normalize
/// them away. Redirect policies receive already-parsed URLs instead.
pub(super) fn parse_metadata_url(raw: &str) -> Result<Url, String> {
    if raw.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err("metadata URL contains whitespace or control characters".into());
    }
    let url = Url::parse(raw).map_err(|error| format!("invalid metadata URL: {error}"))?;
    if !safe_metadata_url(&url) {
        return Err(
            "metadata URL must use HTTPS with a host and no credentials or fragment".into(),
        );
    }
    Ok(url)
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub struct UpdateManifest {
    pub version: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub pub_date: Option<String>,
    #[serde(default)]
    pub platforms: BTreeMap<String, PlatformArtifact>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct PlatformArtifact {
    pub url: String,
    pub signature: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub version: Version,
    pub notes: Option<String>,
    pub artifact: PlatformArtifact,
    pub target_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateDecision {
    Available(UpdateInfo),
    Current,
    InvalidManifest(String),
    UnsupportedPlatform { tried: Vec<String> },
}

pub fn parse_manifest(raw: &str) -> Result<UpdateManifest, String> {
    let manifest: UpdateManifest = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    if manifest.version.trim().is_empty() {
        return Err("update manifest has no version".into());
    }
    Ok(manifest)
}

pub fn select_target(
    manifest: &UpdateManifest,
    current: &Version,
    os: &str,
    arch: &str,
    installer: Option<&str>,
) -> UpdateDecision {
    let remote = match release_version(&manifest.version) {
        Ok(version) => version,
        Err(error) => return UpdateDecision::InvalidManifest(error),
    };
    if remote <= *current {
        return UpdateDecision::Current;
    }
    let os = platform_os(os);
    let arch = platform_arch(arch);
    let mut tried = Vec::new();
    if let Some(installer) = installer {
        tried.push(format!("{os}-{arch}-{installer}"));
    }
    tried.push(format!("{os}-{arch}"));
    for key in &tried {
        if let Some(artifact) = manifest.platforms.get(key) {
            // This only checks metadata shape, not the signature's authenticity.
            if parse_metadata_url(&artifact.url).is_ok() && !artifact.signature.trim().is_empty() {
                return UpdateDecision::Available(UpdateInfo {
                    version: remote,
                    notes: manifest.notes.clone(),
                    artifact: artifact.clone(),
                    target_key: key.clone(),
                });
            }
            return UpdateDecision::InvalidManifest(format!("invalid artifact for {key}"));
        }
    }
    UpdateDecision::UnsupportedPlatform { tried }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> UpdateManifest {
        parse_manifest(
            r#"{"version":"2.0.0","notes":"notes","platforms":{"linux-x86_64-deb":{"url":"https://example.test/app.deb","signature":"sig"},"linux-x86_64":{"url":"https://example.test/app","signature":"sig"}}}"#,
        )
        .unwrap()
    }

    #[test]
    fn target_specific_artifact_wins_over_generic_platform() {
        let decision = select_target(
            &manifest(),
            &Version::parse("1.0.0").unwrap(),
            "linux",
            "x86_64",
            Some("deb"),
        );
        let UpdateDecision::Available(info) = decision else {
            panic!("expected update")
        };
        assert_eq!(info.target_key, "linux-x86_64-deb");
    }

    #[test]
    fn generic_target_is_fallback_and_darwin_missing_is_explicit() {
        let decision = select_target(
            &manifest(),
            &Version::parse("1.0.0").unwrap(),
            "linux",
            "x86_64",
            Some("appimage"),
        );
        let UpdateDecision::Available(info) = decision else {
            panic!("expected generic update")
        };
        assert_eq!(info.target_key, "linux-x86_64");
        assert!(matches!(
            select_target(
                &manifest(),
                &Version::parse("1.0.0").unwrap(),
                "darwin",
                "aarch64",
                Some("app")
            ),
            UpdateDecision::UnsupportedPlatform { .. }
        ));
    }

    #[test]
    fn equal_or_older_version_is_current() {
        assert_eq!(
            select_target(
                &manifest(),
                &Version::parse("2.0.0").unwrap(),
                "linux",
                "x86_64",
                None
            ),
            UpdateDecision::Current
        );
        assert_eq!(
            select_target(
                &manifest(),
                &Version::parse("3.0.0").unwrap(),
                "linux",
                "x86_64",
                None
            ),
            UpdateDecision::Current
        );
    }

    #[test]
    fn malformed_or_non_https_artifacts_fail_closed() {
        assert!(parse_manifest(r#"{"version":"not-semver","platforms":{}}"#).is_ok());
        let mut invalid = manifest();
        invalid.platforms.get_mut("linux-x86_64").unwrap().url = "http://insecure.test/app".into();
        assert!(matches!(
            select_target(
                &invalid,
                &Version::parse("1.0.0").unwrap(),
                "linux",
                "x86_64",
                None
            ),
            UpdateDecision::InvalidManifest(_)
        ));
    }

    #[test]
    fn release_versions_accept_trim_and_one_lowercase_v() {
        for raw in ["1.0.0", "v1.0.0", " \tv1.0.0\r\n"] {
            assert_eq!(release_version(raw).unwrap(), Version::new(1, 0, 0));
        }
        assert_eq!(
            release_version(" v2.0.0-rc.1+build.42 ").unwrap(),
            Version::parse("2.0.0-rc.1+build.42").unwrap()
        );
        for raw in ["", "  ", "v", "vv1.0.0", "V1.0.0", "v 1.0.0", "1.0", "nope"] {
            assert!(release_version(raw).is_err(), "accepted {raw:?}");
        }
    }

    #[test]
    fn prefixed_versions_are_compared_before_target_selection() {
        let mut manifest = manifest();
        manifest.version = " \tv2.0.0\n".into();
        assert!(matches!(
            select_target(&manifest, &Version::new(1, 0, 0), "linux", "x86_64", None),
            UpdateDecision::Available(_)
        ));
        for current in [Version::new(2, 0, 0), Version::new(3, 0, 0)] {
            assert_eq!(
                select_target(&manifest, &current, "linux", "x86_64", None),
                UpdateDecision::Current
            );
        }
        manifest.version = "vv2.0.0".into();
        assert!(matches!(
            select_target(&manifest, &Version::new(1, 0, 0), "linux", "x86_64", None),
            UpdateDecision::InvalidManifest(_)
        ));
    }

    #[test]
    fn platform_names_map_only_known_rust_names() {
        assert_eq!(platform_os("macos"), "darwin");
        for os in ["darwin", "linux", "windows", "freebsd", ""] {
            assert_eq!(platform_os(os), os);
        }
        assert_eq!(platform_arch("x86"), "i686");
        assert_eq!(platform_arch("arm"), "armv7");
        for arch in ["i686", "armv7", "x86_64", "aarch64", "riscv64", ""] {
            assert_eq!(platform_arch(arch), arch);
        }
        for (os, arch, key) in [
            ("macos", "aarch64", "darwin-aarch64"),
            ("windows", "x86", "windows-i686"),
            ("linux", "arm", "linux-armv7"),
        ] {
            let mut manifest = manifest();
            let artifact = manifest.platforms.remove("linux-x86_64").unwrap();
            manifest.platforms.insert(key.into(), artifact);
            let UpdateDecision::Available(info) =
                select_target(&manifest, &Version::new(1, 0, 0), os, arch, None)
            else {
                panic!("expected mapped target {key}");
            };
            assert_eq!(info.target_key, key);
        }
        assert_eq!(
            select_target(
                &manifest(),
                &Version::new(1, 0, 0),
                "macos",
                "x86",
                Some("app")
            ),
            UpdateDecision::UnsupportedPlatform {
                tried: vec!["darwin-i686-app".into(), "darwin-i686".into()]
            }
        );
    }

    #[test]
    fn metadata_urls_use_parsed_https_urls_not_a_string_prefix() {
        for raw in [
            DEFAULT_ENDPOINT,
            RELEASES_PAGE,
            "HTTPS://example.test/app",
            "https://example.test:443/app%20name?token=abc&expires=123",
        ] {
            let url = parse_metadata_url(raw).unwrap();
            assert!(safe_metadata_url(&url), "rejected {raw}");
        }
        for raw in [
            "http://example.test/app",
            "file:///tmp/app",
            "https://user@example.test/app",
            "https://user:password@example.test/app",
            "https://:password@example.test/app",
            "https://example.test/app#fragment",
            "https://example.test/app#",
        ] {
            assert!(
                !safe_metadata_url(&Url::parse(raw).unwrap()),
                "accepted {raw}"
            );
            assert!(parse_metadata_url(raw).is_err(), "accepted {raw}");
        }
        for raw in ["", "not a URL", "https://", "https://#fragment"] {
            assert!(parse_metadata_url(raw).is_err(), "accepted {raw}");
        }
    }

    #[test]
    fn raw_url_whitespace_and_controls_are_not_silently_normalized() {
        for raw in [
            " https://example.test/app",
            "https://example.test/app ",
            "https://exa\tmple.test/app",
            "https://example.test/app\n",
            "https://example.test/ap\rp",
            "https://example.test/app with space",
            "https://example.test/app\0",
            "https://example.test/app\u{7f}",
            "https://example.test/app\u{a0}",
        ] {
            assert!(parse_metadata_url(raw).is_err(), "accepted {raw:?}");
            let mut manifest = manifest();
            manifest.platforms.get_mut("linux-x86_64").unwrap().url = raw.into();
            assert!(matches!(
                select_target(&manifest, &Version::new(1, 0, 0), "linux", "x86_64", None),
                UpdateDecision::InvalidManifest(_)
            ));
        }
    }

    #[test]
    fn artifact_signature_is_only_a_nonempty_structural_check() {
        let mut manifest = manifest();
        let artifact = manifest.platforms.get_mut("linux-x86_64").unwrap();
        artifact.url = "HTTPS://example.test/app".into();
        artifact.signature = "not-a-verified-minisign-signature".into();
        assert!(matches!(
            select_target(&manifest, &Version::new(1, 0, 0), "linux", "x86_64", None),
            UpdateDecision::Available(_)
        ));
        manifest
            .platforms
            .get_mut("linux-x86_64")
            .unwrap()
            .signature = " \t\n".into();
        assert!(matches!(
            select_target(&manifest, &Version::new(1, 0, 0), "linux", "x86_64", None),
            UpdateDecision::InvalidManifest(_)
        ));
    }

    #[test]
    fn credentials_fragments_and_malformed_artifact_urls_fail_closed() {
        for raw in [
            "https://",
            "https://user:secret@example.test/app",
            "https://example.test/app#fragment",
            "file:///tmp/app",
        ] {
            let mut manifest = manifest();
            manifest.platforms.get_mut("linux-x86_64").unwrap().url = raw.into();
            assert!(matches!(
                select_target(&manifest, &Version::new(1, 0, 0), "linux", "x86_64", None),
                UpdateDecision::InvalidManifest(_)
            ));
        }
    }
}
