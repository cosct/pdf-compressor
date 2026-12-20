//! Bounded, acknowledged single-instance handoff. The lease is mandatory: a
//! failed handoff/acquisition never falls back to opening an unlocked window.

use std::{
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use interprocess::{
    ConnectWaitMode,
    local_socket::{ListenerNonblockingMode, ListenerOptions, Name, Stream, prelude::*},
};
use serde::{Deserialize, Serialize};

pub const MAX_PENDING_HANDOFFS: usize = 32;
const PROTOCOL_VERSION: u32 = 1;
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
const MAX_PATHS: usize = 256;
const IO_TIMEOUT: Duration = Duration::from_millis(1_200);
const ACK_TIMEOUT: Duration = Duration::from_millis(300);
const START_TIMEOUT: Duration = Duration::from_secs(4);
const POLL_INTERVAL: Duration = Duration::from_millis(5);

pub(super) fn validate_paths(paths: &[PathBuf]) -> io::Result<()> {
    OpenPdfMessage::new(paths).encode().map(|_| ())
}

#[cfg(unix)]
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UnixHexPath {
    unix_hex: String,
}

#[cfg(windows)]
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WindowsUtf16Path {
    windows_utf16: Vec<u16>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum WirePath {
    Utf8(String),
    #[cfg(unix)]
    UnixHex(UnixHexPath),
    #[cfg(windows)]
    WindowsUtf16(WindowsUtf16Path),
}

impl WirePath {
    fn from_path(path: &Path) -> Self {
        if let Some(text) = path.to_str() {
            return Self::Utf8(text.to_owned());
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Self::UnixHex(UnixHexPath {
                unix_hex: encode_hex(path.as_os_str().as_bytes()),
            })
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            Self::WindowsUtf16(WindowsUtf16Path {
                windows_utf16: path.as_os_str().encode_wide().collect(),
            })
        }
    }

    fn to_path_buf(&self) -> io::Result<PathBuf> {
        match self {
            Self::Utf8(text) => Ok(PathBuf::from(text)),
            #[cfg(unix)]
            Self::UnixHex(raw) => {
                use std::os::unix::ffi::OsStringExt;
                let bytes = decode_hex(&raw.unix_hex)?;
                Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
            }
            #[cfg(windows)]
            Self::WindowsUtf16(raw) => {
                use std::os::windows::ffi::OsStringExt;
                Ok(PathBuf::from(std::ffi::OsString::from_wide(
                    &raw.windows_utf16,
                )))
            }
        }
    }
}

#[cfg(unix)]
fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(unix)]
fn decode_hex(text: &str) -> io::Result<Vec<u8>> {
    let raw = text.as_bytes();
    let (pairs, remainder) = raw.as_chunks::<2>();
    if !remainder.is_empty() {
        return Err(invalid("invalid hex path length"));
    }
    let mut out = Vec::with_capacity(pairs.len());
    for &[high_byte, low_byte] in pairs {
        let high = hex_nibble(high_byte)?;
        let low = hex_nibble(low_byte)?;
        out.push((high << 4) | low);
    }
    Ok(out)
}

#[cfg(unix)]
fn hex_nibble(byte: u8) -> io::Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(invalid("invalid hex digit in handoff path")),
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OpenPdfMessage {
    version: u32,
    request_id: String,
    paths: Vec<WirePath>,
}

impl OpenPdfMessage {
    fn new(paths: &[PathBuf]) -> Self {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self {
            version: PROTOCOL_VERSION,
            request_id: format!(
                "{:x}-{:x}-{:x}",
                std::process::id(),
                time,
                SEQUENCE.fetch_add(1, Ordering::Relaxed)
            ),
            paths: paths.iter().map(|path| WirePath::from_path(path)).collect(),
        }
    }

    fn validate(&self) -> io::Result<Vec<PathBuf>> {
        if self.version != PROTOCOL_VERSION {
            return Err(invalid("unsupported handoff protocol version"));
        }
        if self.request_id.is_empty()
            || self.request_id.len() > 80
            || !self
                .request_id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
        {
            return Err(invalid("invalid handoff request id"));
        }
        if self.paths.len() > MAX_PATHS {
            return Err(invalid("too many PDF paths in one handoff"));
        }
        let mut decoded = Vec::with_capacity(self.paths.len());
        for wire in &self.paths {
            let path = wire.to_path_buf()?;
            if !path.is_absolute()
                || path.as_os_str().as_encoded_bytes().contains(&0)
                || !crate::app::format::is_pdf(&path)
            {
                return Err(invalid("handoff paths must be absolute PDF paths"));
            }
            decoded.push(path);
        }
        Ok(decoded)
    }

    fn encode(&self) -> io::Result<Vec<u8>> {
        self.validate()?;
        let mut bytes = serde_json::to_vec(self).map_err(invalid)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_MESSAGE_BYTES {
            return Err(invalid("handoff message exceeds the size limit"));
        }
        Ok(bytes)
    }

    fn decode(bytes: &[u8]) -> io::Result<(Self, Vec<PathBuf>)> {
        let message: Self = serde_json::from_slice(bytes).map_err(invalid)?;
        let paths = message.validate()?;
        Ok((message, paths))
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum AckStatus {
    Accepted,
    Rejected,
    Failed,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Acknowledgement {
    version: u32,
    request_id: String,
    status: AckStatus,
    reason: Option<String>,
}

#[derive(Debug)]
pub enum AdmissionError {
    Rejected(&'static str),
    Failed(&'static str),
}

pub enum StartOutcome {
    Primary(SingleInstance),
    Forwarded,
}

/// The sole listener thread owns both the socket and the lock. It handles one
/// connection at a time with a deadline, rather than spawning unbounded workers.
pub struct SingleInstance {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl SingleInstance {
    pub fn start(
        paths: &[PathBuf],
        on_paths: impl Fn(Vec<PathBuf>) -> Result<(), AdmissionError> + Send + Sync + 'static,
    ) -> io::Result<StartOutcome> {
        Self::start_at(&Endpoint::for_user()?, paths, on_paths)
    }

    fn start_at(
        endpoint: &Endpoint,
        paths: &[PathBuf],
        on_paths: impl Fn(Vec<PathBuf>) -> Result<(), AdmissionError> + Send + Sync + 'static,
    ) -> io::Result<StartOutcome> {
        Self::start_at_with_timeout(endpoint, paths, on_paths, START_TIMEOUT)
    }

    fn start_at_with_timeout(
        endpoint: &Endpoint,
        paths: &[PathBuf],
        on_paths: impl Fn(Vec<PathBuf>) -> Result<(), AdmissionError> + Send + Sync + 'static,
        start_timeout: Duration,
    ) -> io::Result<StartOutcome> {
        endpoint.validate()?;
        let message = OpenPdfMessage::new(paths);
        message.encode()?;
        let deadline = Instant::now() + start_timeout;
        let callback = Arc::new(on_paths);
        loop {
            // Empty argv is an activation request, not "nothing to forward".
            match forward_message_attempt(
                endpoint,
                &message,
                (Instant::now() + IO_TIMEOUT).min(deadline),
            ) {
                Ok(true) => return Ok(StartOutcome::Forwarded),
                Ok(false) => {}
                Err(ForwardError::RetryableBeforeSend(error)) => {
                    // Retry transient pre-send races (macOS bind->chmod 0600 or
                    // busy connect timeout) until the overall start deadline.
                    // Never fall back to opening a second unlocked window.
                    wait(deadline).map_err(|_| error)?;
                    continue;
                }
                Err(ForwardError::Fatal(error)) => return Err(error),
            }
            match Self::acquire_at(endpoint, Arc::clone(&callback)) {
                Ok(instance) => return Ok(StartOutcome::Primary(instance)),
                Err(error) if acquisition_contended(&error) => {
                    // Another starter can hold the lease before listen() is
                    // ready. Retry the handoff; never create an unlocked window.
                    wait(deadline).map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::TimedOut,
                            format!("existing instance did not become ready: {error}"),
                        )
                    })?;
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn acquire_at(
        endpoint: &Endpoint,
        callback: Arc<impl Fn(Vec<PathBuf>) -> Result<(), AdmissionError> + Send + Sync + 'static>,
    ) -> io::Result<Self> {
        #[cfg(unix)]
        let lease = endpoint.acquire_lease()?;
        #[cfg(unix)]
        endpoint.remove_stale_socket()?;
        // On Windows listener() itself atomically acquires FIRST_PIPE_INSTANCE.
        let listener = endpoint.listener()?;
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let identity = endpoint.identity.clone();
        let worker = thread::Builder::new()
            .name("pdf-compressor-instance".into())
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok(stream) => {
                            let mut connection = Connection(stream);
                            serve_connection(&mut connection, &identity, &*callback);
                        }
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(POLL_INTERVAL)
                        }
                        Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                        Err(error) => {
                            eprintln!("single-instance listener failed: {error}");
                            // Keep ownership until shutdown even if accepts fail.
                            thread::sleep(POLL_INTERVAL);
                        }
                    }
                }
                // Reclaim the endpoint while its lease is still held.
                drop(listener);
                #[cfg(unix)]
                drop(lease);
            })?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Interprocess's Windows pipe drop can otherwise create background flush
/// workers for peers that never read. The explicit ACK/receipt below owns this
/// bounded exchange; after its deadline, discard unread bytes instead of limbo.
struct Connection(Stream);
impl Drop for Connection {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            let Stream::NamedPipe(stream) = &self.0;
            stream.inner().assume_flushed();
        }
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        {
            // interprocess 2.4.10 downgrades Win32 ERROR_NO_DATA (232) on
            // PIPE_NOWAIT pipes into Ok(0) via ErrorKind::BrokenPipe. Peek first
            // so "no bytes yet" yields WouldBlock while an actual disconnect
            // yields Ok(0).
            let available = match windows_identity::peek_pipe(&self.0) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WouldBlock)),
                Ok(available) => available,
                Err(_) => return Ok(0),
            };
            let to_read = buf.len().min(available);
            if to_read == 0 {
                return Ok(0);
            }
            self.0.read(&mut buf[..to_read])
        }
        #[cfg(not(windows))]
        {
            self.0.read(buf)
        }
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        #[cfg(windows)]
        {
            // interprocess defaults named-pipe buffers to 512 bytes; on a
            // PIPE_NOWAIT pipe, a single WriteFile larger than the pipe buffer
            // returns 0 bytes written forever instead of performing a partial
            // write. Chunk writes to <= 512 bytes so bounded handoffs make
            // steady progress up to MAX_MESSAGE_BYTES.
            let chunk = &buf[..buf.len().min(512)];
            match self.0.write(chunk) {
                Ok(0) if !chunk.is_empty() && windows_identity::peek_pipe(&self.0).is_ok() => {
                    Err(io::Error::from(io::ErrorKind::WouldBlock))
                }
                other => other,
            }
        }
        #[cfg(not(windows))]
        {
            self.0.write(buf)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

enum ForwardError {
    RetryableBeforeSend(io::Error),
    Fatal(io::Error),
}

#[cfg(any(unix, test))]
impl ForwardError {
    fn into_io(self) -> io::Error {
        match self {
            Self::RetryableBeforeSend(error) | Self::Fatal(error) => error,
        }
    }
}

#[cfg(test)]
fn forward_message(
    endpoint: &Endpoint,
    message: &OpenPdfMessage,
    deadline: Instant,
) -> io::Result<bool> {
    forward_message_attempt(endpoint, message, deadline).map_err(ForwardError::into_io)
}

fn forward_message_attempt(
    endpoint: &Endpoint,
    message: &OpenPdfMessage,
    deadline: Instant,
) -> Result<bool, ForwardError> {
    if !endpoint.probe_socket()? {
        return Ok(false);
    }
    let stream = match endpoint.connect(deadline) {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound
                    | io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::WouldBlock
            ) =>
        {
            return Ok(false);
        }
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            return Err(ForwardError::RetryableBeforeSend(error));
        }
        Err(error) => return Err(ForwardError::Fatal(error)),
    };
    let mut connection = Connection(stream);
    verify_peer(&connection.0, &endpoint.identity).map_err(ForwardError::Fatal)?;
    let encoded = message.encode().map_err(ForwardError::Fatal)?;
    write_bounded(&mut connection, &encoded, deadline).map_err(ForwardError::Fatal)?;
    // A successful write is NOT a handoff. Missing, malformed or mismatched
    // ACKs fail explicitly, and are not retried into a second window.
    let bytes = read_frame(&mut connection, 1_024, deadline).map_err(ForwardError::Fatal)?;
    let ack: Acknowledgement = serde_json::from_slice(&bytes)
        .map_err(invalid)
        .map_err(ForwardError::Fatal)?;
    if ack.version != PROTOCOL_VERSION || ack.request_id != message.request_id {
        return Err(ForwardError::Fatal(invalid(
            "invalid acknowledgement from existing instance",
        )));
    }
    let _ = write_bounded(&mut connection, b"received\n", deadline);
    match ack.status {
        AckStatus::Accepted => Ok(true),
        AckStatus::Rejected => Err(ForwardError::Fatal(io::Error::other(format!(
            "existing instance rejected handoff: {}",
            ack.reason.as_deref().unwrap_or("request rejected")
        )))),
        AckStatus::Failed => Err(ForwardError::Fatal(io::Error::other(format!(
            "existing instance could not accept handoff: {}",
            ack.reason.as_deref().unwrap_or("intake unavailable")
        )))),
    }
}

fn serve_connection(
    connection: &mut Connection,
    identity: &Identity,
    callback: &impl Fn(Vec<PathBuf>) -> Result<(), AdmissionError>,
) {
    let deadline = Instant::now() + IO_TIMEOUT;
    if verify_peer(&connection.0, identity).is_err() {
        return;
    }
    let decoded = read_frame(connection, MAX_MESSAGE_BYTES, deadline)
        .and_then(|bytes| OpenPdfMessage::decode(&bytes));
    let ack = match decoded {
        Ok((message, paths)) => {
            let (status, reason) = match callback(paths) {
                Ok(()) => (AckStatus::Accepted, None),
                Err(AdmissionError::Rejected(reason)) => {
                    (AckStatus::Rejected, Some(reason.to_owned()))
                }
                Err(AdmissionError::Failed(reason)) => (AckStatus::Failed, Some(reason.to_owned())),
            };
            Acknowledgement {
                version: PROTOCOL_VERSION,
                request_id: message.request_id,
                status,
                reason,
            }
        }
        Err(error) => Acknowledgement {
            version: PROTOCOL_VERSION,
            request_id: String::new(),
            status: AckStatus::Rejected,
            reason: Some(error.to_string().chars().take(256).collect()),
        },
    };
    let Ok(mut bytes) = serde_json::to_vec(&ack) else {
        return;
    };
    bytes.push(b'\n');
    let ack_deadline = Instant::now() + ACK_TIMEOUT;
    if write_bounded(connection, &bytes, ack_deadline).is_ok() {
        let _ = read_frame(connection, 16, ack_deadline);
    }
}

fn read_frame(reader: &mut impl Read, limit: usize, deadline: Instant) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4_096];
    loop {
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        match reader.read(&mut buffer) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "handoff closed without a complete message",
                ));
            }
            Ok(count) => {
                if bytes.len() + count > limit {
                    return Err(invalid("handoff message exceeds the size limit"));
                }
                bytes.extend_from_slice(&buffer[..count]);
                if let Some(end) = bytes.iter().position(|byte| *byte == b'\n') {
                    if end + 1 != bytes.len() {
                        return Err(invalid("multiple frames in one handoff"));
                    }
                    return Ok(bytes);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => wait(deadline)?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn write_bounded(writer: &mut impl Write, mut bytes: &[u8], deadline: Instant) -> io::Result<()> {
    while !bytes.is_empty() {
        if Instant::now() >= deadline {
            return Err(timeout());
        }
        match writer.write(bytes) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "handoff write made no progress",
                ));
            }
            Ok(count) => bytes = &bytes[count..],
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => wait(deadline)?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn wait(deadline: Instant) -> io::Result<()> {
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(timeout)?;
    thread::sleep(POLL_INTERVAL.min(remaining));
    Ok(())
}
fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "single-instance handoff timed out")
}
fn invalid(error: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}
fn acquisition_contended(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::AddrInUse | io::ErrorKind::AlreadyExists
    ) || cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied
}

#[cfg(unix)]
#[derive(Clone)]
struct Identity(libc::uid_t);
#[cfg(windows)]
#[derive(Clone)]
struct Identity(String);

#[derive(Clone)]
struct Endpoint {
    #[cfg(unix)]
    directory: PathBuf,
    #[cfg(windows)]
    pipe_id: String,
    identity: Identity,
}

#[cfg(unix)]
impl Endpoint {
    fn for_user() -> io::Result<Self> {
        // SAFETY: geteuid has no arguments or preconditions.
        let identity = Identity(unsafe { libc::geteuid() });
        let xdg_runtime_dir = std::env::var_os("XDG_RUNTIME_DIR");
        let directory = resolve_unix_directory(xdg_runtime_dir.as_deref(), identity.0)?;
        use std::os::unix::fs::DirBuilderExt;
        match std::fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let endpoint = Self {
            directory,
            identity,
        };
        endpoint.validate()?;
        Ok(endpoint)
    }
    fn validate(&self) -> io::Result<()> {
        validate_private_directory(&self.directory, self.identity.0)
    }
    fn socket_path(&self) -> PathBuf {
        self.directory.join("instance.sock")
    }
    fn name(&self) -> io::Result<Name<'static>> {
        self.socket_path()
            .to_fs_name::<interprocess::local_socket::GenericFilePath>()
            .map(Name::into_owned)
    }
    fn probe_socket(&self) -> Result<bool, ForwardError> {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        match std::fs::symlink_metadata(self.socket_path()) {
            Ok(meta)
                if meta.file_type().is_socket()
                    && meta.uid() == self.identity.0
                    && meta.mode() & 0o077 == 0 =>
            {
                Ok(true)
            }
            Ok(meta) if meta.file_type().is_socket() && meta.uid() == self.identity.0 => {
                // macOS cannot fchmod before bind(), leaving a brief window
                // before set_permissions(0o600) completes inside the validated
                // 0700 directory. Retry until the start deadline, then fail
                // with PermissionDenied if the socket remains unsafe.
                Err(ForwardError::RetryableBeforeSend(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "unsafe single-instance socket",
                )))
            }
            Ok(_) => Err(ForwardError::Fatal(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unsafe single-instance socket",
            ))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(ForwardError::Fatal(error)),
        }
    }
    fn socket_present(&self) -> io::Result<bool> {
        self.probe_socket().map_err(ForwardError::into_io)
    }
    fn connect(&self, deadline: Instant) -> io::Result<Stream> {
        interprocess::local_socket::ConnectOptions::new()
            .name(self.name()?)
            .wait_mode(ConnectWaitMode::Timeout(
                deadline.saturating_duration_since(Instant::now()),
            ))
            .nonblocking_stream(true)
            .connect_sync()
    }
    fn acquire_lease(&self) -> io::Result<std::fs::File> {
        use std::os::unix::{
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawFd,
        };
        let lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(self.directory.join("instance.lock"))?;
        let meta = lock.metadata()?;
        if !meta.is_file()
            || meta.uid() != self.identity.0
            || meta.mode() & 0o077 != 0
            || meta.nlink() != 1
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unsafe single-instance lock file",
            ));
        }
        // SAFETY: the fd is owned and remains open for the lifetime of the lease.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(lock)
    }
    fn remove_stale_socket(&self) -> io::Result<()> {
        if self.socket_present()? {
            std::fs::remove_file(self.socket_path())?;
        }
        Ok(())
    }
    fn listener(&self) -> io::Result<LocalSocketListener> {
        let options = ListenerOptions::new()
            .name(self.name()?)
            .nonblocking(ListenerNonblockingMode::Both);
        #[cfg(target_os = "linux")]
        let options = {
            use interprocess::os::unix::local_socket::ListenerOptionsExt;
            options.mode(0o600)
        };
        let listener = options.create_sync()?;
        // macOS does not support interprocess's pre-bind fchmod; its private
        // parent already denies other users access during this chmod.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(self.socket_path(), std::fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    }
    #[cfg(test)]
    fn isolated(directory: &Path) -> Self {
        // SAFETY: geteuid has no arguments or preconditions.
        Self {
            directory: directory.to_owned(),
            identity: Identity(unsafe { libc::geteuid() }),
        }
    }
}

#[cfg(unix)]
fn resolve_unix_directory(
    xdg_runtime_dir: Option<&std::ffi::OsStr>,
    uid: libc::uid_t,
) -> io::Result<PathBuf> {
    if let Some(runtime) = xdg_runtime_dir.filter(|value| !value.is_empty()) {
        let runtime = PathBuf::from(runtime);
        validate_private_directory(&runtime, uid)?;
        Ok(runtime.join("pdf-compressor-gpui-v1"))
    } else {
        // The public parent is safe because the leaf is created atomically
        // with 0700 and every existing leaf is checked before use.
        Ok(PathBuf::from("/tmp").join(format!("pdf-compressor-gpui-v1-{uid}")))
    }
}

#[cfg(unix)]
fn validate_private_directory(path: &Path, uid: libc::uid_t) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    if !path.is_absolute() || !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "single-instance directory must be owned by this user with mode 0700",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn verify_peer(stream: &Stream, identity: &Identity) -> io::Result<()> {
    if stream.peer_creds()?.euid() != Some(identity.0) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "single-instance peer belongs to another user",
        ));
    }
    Ok(())
}

#[cfg(windows)]
impl Endpoint {
    fn for_user() -> io::Result<Self> {
        let identity = Identity(windows_identity::current_sid()?);
        Ok(Self {
            pipe_id: format!("pdf-compressor-gpui-v1-{}", identity.0),
            identity,
        })
    }
    fn validate(&self) -> io::Result<()> {
        Ok(())
    }
    fn name(&self) -> io::Result<Name<'static>> {
        self.pipe_id
            .as_str()
            .to_ns_name::<interprocess::local_socket::GenericNamespaced>()
            .map(Name::into_owned)
    }
    fn probe_socket(&self) -> Result<bool, ForwardError> {
        Ok(true)
    }
    fn listener(&self) -> io::Result<LocalSocketListener> {
        use interprocess::os::windows::local_socket::ListenerOptionsExt;
        // interprocess creates the first listener with FIRST_PIPE_INSTANCE,
        // denies remote clients, and creates subsequent instances under it.
        ListenerOptions::new()
            .name(self.name()?)
            .nonblocking(ListenerNonblockingMode::Both)
            .security_descriptor(windows_identity::descriptor(&self.identity.0)?)
            .create_sync()
    }
    fn connect(&self, deadline: Instant) -> io::Result<Stream> {
        use interprocess::os::windows::named_pipe::{DuplexPipeStream, pipe_mode::Bytes};
        // local_socket::ConnectOptions currently ignores its wait mode on
        // Windows, so use the named-pipe primitive's bounded constructor.
        let pipe = DuplexPipeStream::<Bytes>::connect_by_path_with_wait_mode(
            format!(r"\\.\pipe\{}", self.pipe_id),
            ConnectWaitMode::Timeout(deadline.saturating_duration_since(Instant::now())),
        )?;
        pipe.set_nonblocking(true)?;
        let local = interprocess::os::windows::named_pipe::local_socket::Stream::from(pipe);
        Ok(Stream::from(local))
    }
    #[cfg(test)]
    fn isolated(directory: &Path) -> Self {
        use std::hash::{Hash, Hasher};
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        directory.hash(&mut hash);
        let identity = Identity(windows_identity::current_sid().unwrap());
        Self {
            pipe_id: format!("pdf-compressor-test-{}-{:x}", identity.0, hash.finish()),
            identity,
        }
    }
}

#[cfg(windows)]
fn verify_peer(stream: &Stream, identity: &Identity) -> io::Result<()> {
    let pid = stream
        .peer_creds()?
        .pid()
        .ok_or_else(|| invalid("missing pipe peer identity"))?;
    if windows_identity::process_sid(pid)? != identity.0 || stream.peer_creds()?.pid() != Some(pid)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "single-instance peer belongs to another user",
        ));
    }
    Ok(())
}

#[cfg(windows)]
mod windows_identity {
    use super::*;
    use std::{
        os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{HANDLE, LocalFree},
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            },
            GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        System::{
            Pipes::PeekNamedPipe,
            Threading::{
                GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        },
    };

    pub fn peek_pipe(stream: &Stream) -> io::Result<usize> {
        let Stream::NamedPipe(pipe) = stream;
        let mut available: u32 = 0;
        // SAFETY: querying available bytes only; no read buffer is supplied.
        if unsafe {
            PeekNamedPipe(
                pipe.as_handle().as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut available,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(available as usize)
    }

    pub fn current_sid() -> io::Result<String> {
        // SAFETY: GetCurrentProcess returns a pseudo-handle that must not be closed.
        token_sid(unsafe { GetCurrentProcess() })
    }
    pub fn process_sid(pid: u32) -> io::Result<String> {
        // SAFETY: query-only, non-inheritable handle for the OS-reported pipe PID.
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: OpenProcess transferred ownership of this valid handle.
        let process = unsafe { OwnedHandle::from_raw_handle(raw) };
        token_sid(process.as_raw_handle())
    }
    fn token_sid(process: HANDLE) -> io::Result<String> {
        let mut raw = ptr::null_mut();
        // SAFETY: process is valid and raw is writable storage for a token handle.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: OpenProcessToken transferred ownership of this handle.
        let token = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut length = 0;
        // SAFETY: the first call only queries the necessary buffer size.
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                ptr::null_mut(),
                0,
                &mut length,
            );
        }
        if length < std::mem::size_of::<TOKEN_USER>() as u32 || length > 64 * 1024 {
            return Err(invalid("invalid TokenUser size"));
        }
        // usize storage keeps TOKEN_USER pointer fields aligned.
        let mut storage = vec![0usize; (length as usize).div_ceil(std::mem::size_of::<usize>())];
        // SAFETY: aligned storage has at least length bytes and remains live.
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                storage.as_mut_ptr().cast(),
                length,
                &mut length,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: successful TokenUser query initialized TOKEN_USER at the start.
        let user = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
        let mut text = ptr::null_mut();
        // SAFETY: the SID points into live token-query storage; text receives LocalAlloc memory.
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut count = 0;
        // SAFETY: the API returns a NUL-terminated SID string.
        unsafe {
            while *text.add(count) != 0 {
                count += 1;
            }
        }
        // SAFETY: the queried string is live for count UTF-16 code units.
        let sid = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(text, count)) };
        // SAFETY: this allocation belongs to ConvertSidToStringSidW's caller.
        unsafe {
            LocalFree(text.cast());
        }
        Ok(sid)
    }
    pub fn descriptor(
        sid: &str,
    ) -> io::Result<interprocess::os::windows::security_descriptor::SecurityDescriptor> {
        use interprocess::os::windows::security_descriptor::{
            AsSecurityDescriptorExt, BorrowedSecurityDescriptor,
        };
        let sddl = format!("D:P(A;;GA;;;{sid})")
            .encode_utf16()
            .chain(Some(0))
            .collect::<Vec<_>>();
        let mut raw = ptr::null_mut();
        // SAFETY: sddl is NUL-terminated; raw receives a valid self-relative descriptor.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut raw,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: raw remains live while it is copied to an owned absolute descriptor.
        let result = unsafe { BorrowedSecurityDescriptor::from_ptr(raw) }.to_owned_sd();
        // SAFETY: descriptor allocation is owned by this caller, copy completed.
        unsafe {
            LocalFree(raw);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Barrier, mpsc};

    fn private_directory() -> tempfile::TempDir {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            tempfile::Builder::new()
                .permissions(std::fs::Permissions::from_mode(0o700))
                .tempdir()
                .unwrap()
        }
        #[cfg(not(unix))]
        {
            tempfile::tempdir().unwrap()
        }
    }

    fn primary(
        endpoint: &Endpoint,
        callback: impl Fn(Vec<PathBuf>) -> Result<(), AdmissionError> + Send + Sync + 'static,
    ) -> SingleInstance {
        match SingleInstance::start_at(endpoint, &[], callback).unwrap() {
            StartOutcome::Primary(instance) => instance,
            StartOutcome::Forwarded => panic!("isolated endpoint already occupied"),
        }
    }
    fn forward(endpoint: &Endpoint, paths: &[PathBuf]) -> io::Result<bool> {
        forward_message(
            endpoint,
            &OpenPdfMessage::new(paths),
            Instant::now() + IO_TIMEOUT,
        )
    }

    #[test]
    fn real_protocol_acknowledges_empty_activation_and_sender_cwd_paths() {
        let dir = private_directory();
        let endpoint = Endpoint::isolated(dir.path());
        let (tx, rx) = mpsc::channel();
        let _instance = primary(&endpoint, move |paths| {
            tx.send(paths).unwrap();
            Ok(())
        });
        assert!(forward(&endpoint, &[]).unwrap());
        assert!(rx.recv_timeout(IO_TIMEOUT).unwrap().is_empty());
        let paths = crate::platform::absolute_pdf_paths(
            [PathBuf::from("nested/a.PDF"), PathBuf::from("b.pdf")],
            dir.path(),
        );
        assert!(forward(&endpoint, &paths).unwrap());
        assert_eq!(rx.recv_timeout(IO_TIMEOUT).unwrap(), paths);
    }

    #[test]
    fn concurrent_starters_keep_exactly_one_lease_and_forward_losers() {
        let dir = private_directory();
        let endpoint = Endpoint::isolated(dir.path());
        let barrier = Arc::new(Barrier::new(8));
        let release = Arc::new(AtomicBool::new(false));
        let received = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();
        let workers = (0..8)
            .map(|_| {
                let (endpoint, barrier, release, received, tx) = (
                    endpoint.clone(),
                    barrier.clone(),
                    release.clone(),
                    received.clone(),
                    tx.clone(),
                );
                thread::spawn(move || {
                    barrier.wait();
                    let result = SingleInstance::start_at(&endpoint, &[], move |_| {
                        received.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    })
                    .unwrap();
                    match result {
                        StartOutcome::Primary(instance) => {
                            tx.send(true).unwrap();
                            while !release.load(Ordering::Acquire) {
                                thread::sleep(POLL_INTERVAL);
                            }
                            drop(instance);
                        }
                        StartOutcome::Forwarded => tx.send(false).unwrap(),
                    }
                })
            })
            .collect::<Vec<_>>();
        let outcomes = (0..8)
            .map(|_| rx.recv_timeout(START_TIMEOUT).unwrap())
            .collect::<Vec<_>>();
        release.store(true, Ordering::Release);
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(outcomes.iter().filter(|primary| **primary).count(), 1);
        assert_eq!(received.load(Ordering::Relaxed), 7);
    }

    #[test]
    fn rejected_or_failed_ack_is_not_a_successful_handoff() {
        for rejected in [true, false] {
            let dir = private_directory();
            let endpoint = Endpoint::isolated(dir.path());
            let _instance = primary(&endpoint, move |_| {
                Err(if rejected {
                    AdmissionError::Rejected("queue full")
                } else {
                    AdmissionError::Failed("shutting down")
                })
            });
            let error = forward(&endpoint, &[]).unwrap_err();
            assert!(error.to_string().contains(if rejected {
                "rejected"
            } else {
                "could not accept"
            }));
        }
    }

    #[test]
    fn missing_ack_fails_instead_of_starting_an_unlocked_instance() {
        let dir = private_directory();
        let endpoint = Endpoint::isolated(dir.path());
        #[cfg(unix)]
        let _lease = endpoint.acquire_lease().unwrap();
        let listener = endpoint.listener().unwrap();
        let worker = thread::spawn(move || {
            let mut connection = loop {
                match listener.accept() {
                    Ok(stream) => break Connection(stream),
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(POLL_INTERVAL)
                    }
                    Err(error) => panic!("accept failed: {error}"),
                }
            };
            read_frame(
                &mut connection,
                MAX_MESSAGE_BYTES,
                Instant::now() + IO_TIMEOUT,
            )
            .unwrap();
            // EOF without ACK is deliberately different from admission.
        });
        assert!(forward(&endpoint, &[]).is_err());
        worker.join().unwrap();
    }

    #[test]
    fn malformed_and_oversized_real_frames_are_rejected_without_delivery() {
        let dir = private_directory();
        let endpoint = Endpoint::isolated(dir.path());
        let count = Arc::new(AtomicU64::new(0));
        let delivered = count.clone();
        let _instance = primary(&endpoint, move |_| {
            delivered.fetch_add(1, Ordering::Relaxed);
            Ok(())
        });
        for bytes in [b"not json\n".to_vec(), vec![b'x'; MAX_MESSAGE_BYTES + 1]] {
            let deadline = Instant::now() + IO_TIMEOUT;
            let mut connection = Connection(endpoint.connect(deadline).unwrap());
            write_bounded(&mut connection, &bytes, deadline).unwrap();
            let raw = read_frame(&mut connection, 1_024, Instant::now() + IO_TIMEOUT).unwrap();
            let ack: Acknowledgement = serde_json::from_slice(&raw).unwrap();
            assert_eq!(ack.status, AckStatus::Rejected);
            write_bounded(&mut connection, b"received\n", Instant::now() + IO_TIMEOUT).unwrap();
        }
        assert_eq!(count.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn messages_are_bounded_versioned_and_require_absolute_pdf_paths() {
        assert!(
            OpenPdfMessage::new(&[PathBuf::from("relative.pdf")])
                .encode()
                .is_err()
        );
        let dir = private_directory();
        assert!(
            OpenPdfMessage::new(&[dir.path().join("note.txt")])
                .encode()
                .is_err()
        );
        assert!(
            OpenPdfMessage::new(&vec![dir.path().join("a.pdf"); MAX_PATHS + 1])
                .encode()
                .is_err()
        );
        let mut message = OpenPdfMessage::new(&[]);
        message.version += 1;
        assert!(message.encode().is_err());
        let mut input = std::io::Cursor::new(b"one\ntwo\n");
        assert!(read_frame(&mut input, 100, Instant::now() + IO_TIMEOUT).is_err());
    }

    #[test]
    fn silent_peer_is_bounded_by_the_io_deadline() {
        struct Silent;
        impl Read for Silent {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::ErrorKind::WouldBlock.into())
            }
        }
        let start = Instant::now();
        assert_eq!(
            read_frame(&mut Silent, 100, start + Duration::from_millis(30))
                .unwrap_err()
                .kind(),
            io::ErrorKind::TimedOut
        );
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[cfg(unix)]
    #[test]
    fn endpoint_refuses_public_or_symlink_directories_and_socket_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = private_directory();
        let public = dir.path().join("public");
        std::fs::create_dir(&public).unwrap();
        std::fs::set_permissions(&public, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            Endpoint::isolated(&public).validate().unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        let link = dir.path().join("link");
        symlink(dir.path(), &link).unwrap();
        assert_eq!(
            Endpoint::isolated(&link).validate().unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        symlink(dir.path().join("victim"), dir.path().join("instance.sock")).unwrap();
        assert_eq!(
            Endpoint::isolated(dir.path())
                .socket_present()
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[cfg(unix)]
    #[test]
    fn stale_socket_is_reclaimed_only_after_obtaining_the_lease() {
        use std::os::unix::{fs::PermissionsExt, net::UnixListener};
        let dir = private_directory();
        let endpoint = Endpoint::isolated(dir.path());
        drop(UnixListener::bind(endpoint.socket_path()).unwrap());
        std::fs::set_permissions(
            endpoint.socket_path(),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let _instance = primary(&endpoint, |_| Ok(()));
        assert!(forward(&endpoint, &[]).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn empty_xdg_runtime_dir_falls_back_to_private_tmp_directory() {
        // SAFETY: geteuid has no arguments or preconditions.
        let uid = unsafe { libc::geteuid() };
        let expected_tmp = PathBuf::from("/tmp").join(format!("pdf-compressor-gpui-v1-{uid}"));
        assert_eq!(resolve_unix_directory(None, uid).unwrap(), expected_tmp);
        assert_eq!(
            resolve_unix_directory(Some(std::ffi::OsStr::new("")), uid).unwrap(),
            expected_tmp
        );
        let dir = private_directory();
        assert_eq!(
            resolve_unix_directory(Some(dir.path().as_os_str()), uid).unwrap(),
            dir.path().join("pdf-compressor-gpui-v1")
        );
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_paths_start_primary_and_forward_losslessly() {
        use std::os::unix::ffi::OsStringExt;
        let dir = private_directory();
        let endpoint = Endpoint::isolated(dir.path());
        let initial = dir
            .path()
            .join(std::ffi::OsString::from_vec(b"initial-\xff.pdf".to_vec()));
        let forwarded = dir
            .path()
            .join(std::ffi::OsString::from_vec(b"forwarded-\xfe.PDF".to_vec()));
        let (tx, rx) = mpsc::channel();
        let _instance = match SingleInstance::start_at(
            &endpoint,
            std::slice::from_ref(&initial),
            move |paths| {
                tx.send(paths).unwrap();
                Ok(())
            },
        )
        .unwrap()
        {
            StartOutcome::Primary(instance) => instance,
            StartOutcome::Forwarded => panic!("expected primary acquisition"),
        };
        assert!(matches!(
            SingleInstance::start_at(&endpoint, std::slice::from_ref(&forwarded), |_| Ok(()))
                .unwrap(),
            StartOutcome::Forwarded
        ));
        assert_eq!(rx.recv_timeout(IO_TIMEOUT).unwrap(), vec![forwarded]);
        // Malformed hex wire payloads are still rejected.
        let bad_hex = br#"{"version":1,"requestId":"1-2-3","paths":[{"unixHex":"zz"}]}"#;
        assert!(OpenPdfMessage::decode(bad_hex).is_err());
        let odd_hex = br#"{"version":1,"requestId":"1-2-3","paths":[{"unixHex":"2f2"}]}"#;
        assert!(OpenPdfMessage::decode(odd_hex).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn transient_wide_socket_mode_recovers_while_persistent_unsafe_socket_fails() {
        use std::os::unix::{
            fs::{PermissionsExt, symlink},
            net::UnixListener,
        };

        // 1. Transient wide-mode socket (simulating macOS bind() before chmod 0600)
        // recovers once the primary finishes chmod 0600 before the deadline.
        let dir = private_directory();
        let endpoint = Endpoint::isolated(dir.path());
        let _lease = endpoint.acquire_lease().unwrap();
        let raw_listener = UnixListener::bind(endpoint.socket_path()).unwrap();
        std::fs::set_permissions(
            endpoint.socket_path(),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let socket_path = endpoint.socket_path();
        let identity = endpoint.identity.clone();
        let (tx, rx) = mpsc::channel();
        let server = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600)).unwrap();
            let (stream, _) = raw_listener.accept().unwrap();
            stream.set_nonblocking(true).unwrap();
            let mut connection = Connection(Stream::from(
                interprocess::os::unix::uds_local_socket::Stream::from(stream),
            ));
            serve_connection(&mut connection, &identity, &|paths| {
                tx.send(paths).unwrap();
                Ok(())
            });
        });
        let outcome = SingleInstance::start_at_with_timeout(
            &endpoint,
            &[],
            |_| Ok(()),
            Duration::from_secs(1),
        )
        .unwrap();
        assert!(matches!(outcome, StartOutcome::Forwarded));
        assert!(rx.recv_timeout(IO_TIMEOUT).unwrap().is_empty());
        server.join().unwrap();

        // 2. Persistently unsafe mode 0644 socket still fails with PermissionDenied
        // and never degrades into opening an unlocked second primary instance.
        let unsafe_dir = private_directory();
        let unsafe_endpoint = Endpoint::isolated(unsafe_dir.path());
        let _unsafe_listener = UnixListener::bind(unsafe_endpoint.socket_path()).unwrap();
        std::fs::set_permissions(
            unsafe_endpoint.socket_path(),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let error = match SingleInstance::start_at_with_timeout(
            &unsafe_endpoint,
            &[],
            |_| Ok(()),
            Duration::from_millis(60),
        ) {
            Ok(_) => panic!("persistently unsafe socket must fail"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);

        // 3. Symlink socket fails immediately without waiting for timeout.
        let link_dir = private_directory();
        let link_endpoint = Endpoint::isolated(link_dir.path());
        symlink(link_dir.path().join("victim"), link_endpoint.socket_path()).unwrap();
        let start = Instant::now();
        let error = match SingleInstance::start_at_with_timeout(
            &link_endpoint,
            &[],
            |_| Ok(()),
            START_TIMEOUT,
        ) {
            Ok(_) => panic!("symlink socket must fail"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(start.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn missing_client_receipt_is_bounded_by_ack_timeout() {
        let dir = private_directory();
        let endpoint = Endpoint::isolated(dir.path());
        let count = Arc::new(AtomicU64::new(0));
        let delivered = Arc::clone(&count);
        let _instance = primary(&endpoint, move |_| {
            delivered.fetch_add(1, Ordering::Relaxed);
            Ok(())
        });
        let deadline = Instant::now() + IO_TIMEOUT;
        let message = OpenPdfMessage::new(&[]);
        let mut silent_receipt = Connection(endpoint.connect(deadline).unwrap());
        write_bounded(&mut silent_receipt, &message.encode().unwrap(), deadline).unwrap();
        let raw = read_frame(&mut silent_receipt, 1_024, deadline).unwrap();
        let ack: Acknowledgement = serde_json::from_slice(&raw).unwrap();
        assert_eq!(ack.status, AckStatus::Accepted);
        // Deliberately omit the "received\n" frame while keeping the socket open.
        let start = Instant::now();
        assert!(forward(&endpoint, &[]).unwrap());
        assert!(start.elapsed() < IO_TIMEOUT);
        assert_eq!(count.load(Ordering::Relaxed), 2);
        drop(silent_receipt);
    }
}
