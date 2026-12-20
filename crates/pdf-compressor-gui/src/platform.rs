//! Desktop integration primitives shared by the GPUI entrypoint.

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

pub const VERSION_TEXT: &str = concat!("pdf-compressor ", env!("CARGO_PKG_VERSION"), " GPUI\n");
pub const HELP_TEXT: &str = concat!(
    "PDF Compressor ",
    env!("CARGO_PKG_VERSION"),
    " (GPUI)\n\n",
    "Usage: pdf-compressor [OPTIONS] [--] [PDF ...]\n\n",
    "  -h, --help       Show this help without starting the desktop application\n",
    "  -V, --version    Show the version without starting the desktop application\n\n",
    "PDF paths are opened in the existing window, or in a new desktop window.\n",
    "Relative paths are resolved from the invoking process's working directory.\n",
    "For headless compression, use pdf-compressor-cli.\n",
);

#[derive(Debug, PartialEq, Eq)]
pub enum StartupAction {
    Help,
    Version,
    Open(Vec<PathBuf>),
}

/// Parse before probing a display, invoking fontconfig, opening configuration,
/// acquiring an IPC endpoint, or constructing the GPUI platform.
pub fn startup_action<I, S>(args: I) -> Result<StartupAction, String>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut paths = Vec::new();
    let mut positional_only = false;
    for arg in args.into_iter().skip(1).map(Into::into) {
        if !positional_only {
            match arg.to_str() {
                Some("--help" | "-h") => return Ok(StartupAction::Help),
                Some("--version" | "-V") => return Ok(StartupAction::Version),
                Some("--") => {
                    positional_only = true;
                    continue;
                }
                Some(value) if value.starts_with('-') => {
                    return Err(format!("Unknown option: {value}\nUse --help for usage."));
                }
                _ => {}
            }
        }
        let path = PathBuf::from(arg);
        if super::app::format::is_pdf(&path) {
            paths.push(path);
        }
    }
    Ok(StartupAction::Open(paths))
}

/// The cwd belongs to the sender, not to the already-running process. Do not
/// canonicalize here: associations may refer to a not-yet-mounted source.
pub fn absolute_pdf_paths(paths: impl IntoIterator<Item = PathBuf>, cwd: &Path) -> Vec<PathBuf> {
    paths
        .into_iter()
        .filter(|path| super::app::format::is_pdf(path))
        .map(|path| {
            if path.is_absolute() {
                return path;
            }
            let absolute = cwd.join(&path);
            #[cfg(windows)]
            if !absolute.is_absolute() {
                // A drive-relative prefix (C:foo.pdf) replaces join's base.
                // Resolve it on the sender using Windows' per-drive cwd, not
                // on the receiver, and without checking file existence.
                return std::path::absolute(&path).unwrap_or(absolute);
            }
            absolute
        })
        .collect()
}

/// Compatibility filter for the association contract: skip argv[0], preserve
/// order and accept case-insensitive `.pdf` paths, including non-Unicode argv.
#[cfg(test)]
pub fn argv_pdf_paths<I, S>(args: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    args.into_iter()
        .skip(1)
        .map(Into::into)
        .map(PathBuf::from)
        .filter(|path| super::app::format::is_pdf(path))
        .collect()
}

/// Only genuine file URLs are accepted. URL decoding must happen before PDF
/// filtering, so escaped spaces/non-ASCII names are handed to the normal intake.
#[cfg(any(target_os = "macos", test))]
pub fn file_url_pdf_path(raw: &str) -> Option<PathBuf> {
    if !valid_percent_escapes(raw) {
        return None;
    }
    let url = url::Url::parse(raw).ok()?;
    if url.scheme() != "file"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return None;
    }
    let path = url.to_file_path().ok()?;
    (path.is_absolute()
        && !path.as_os_str().as_encoded_bytes().contains(&0)
        && super::app::format::is_pdf(&path))
    .then_some(path)
}

#[cfg(any(target_os = "macos", test))]
pub fn file_url_pdf_paths(urls: impl IntoIterator<Item = String>) -> Vec<PathBuf> {
    urls.into_iter()
        .filter_map(|url| file_url_pdf_path(&url))
        .collect()
}

#[cfg(any(target_os = "macos", test))]
fn valid_percent_escapes(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len()
                || !bytes[index + 1].is_ascii_hexdigit()
                || !bytes[index + 2].is_ascii_hexdigit()
            {
                return false;
            }
            index += 3;
        } else {
            index += 1;
        }
    }
    true
}

/// Linux display preflight. Non-Linux platforms delegate to GPUI.
pub fn check_display_server() -> Result<(), String> {
    #[cfg(not(target_os = "linux"))]
    {
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("ZED_HEADLESS").is_some() {
            return Ok(());
        }
        let wayland = std::env::var_os("WAYLAND_DISPLAY").filter(|value| !value.is_empty());
        let x11 = std::env::var_os("DISPLAY").filter(|value| !value.is_empty());
        match (wayland, x11) {
            (Some(display), _) => {
                let display_path = Path::new(&display);
                let socket = if display_path.is_absolute() {
                    display_path.to_path_buf()
                } else {
                    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(|| {
                        "WAYLAND_DISPLAY is relative but XDG_RUNTIME_DIR is not set.".to_owned()
                    })?;
                    PathBuf::from(runtime).join(display_path)
                };
                connect_display(&socket, "Wayland compositor")
            }
            (None, Some(display)) => {
                let display = display.to_string_lossy();
                let Some(number) = display.strip_prefix(':').and_then(|value| value.split('.').next()) else {
                    return Ok(());
                };
                if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Ok(());
                }
                connect_display(&PathBuf::from(format!("/tmp/.X11-unix/X{number}")), "X11 server")
            }
            (None, None) => Err(
                "No display server detected: WAYLAND_DISPLAY and DISPLAY are unset. Start the app inside a desktop session."
                    .to_owned(),
            ),
        }
    }
}

#[cfg(target_os = "linux")]
fn connect_display(socket: &Path, kind: &str) -> Result<(), String> {
    std::os::unix::net::UnixStream::connect(socket)
        .map(|_| ())
        .map_err(|error| format!("{kind} is unreachable at {}: {error}", socket.display()))
}

pub fn cjk_fonts_available() -> bool {
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
    #[cfg(target_os = "linux")]
    {
        match std::process::Command::new("fc-list")
            .args([":lang=zh", "family"])
            .output()
        {
            Ok(output) if output.status.success() => String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|line| !line.trim().is_empty()),
            // Unknown is deliberately treated as available; absent fontconfig
            // should not prevent startup on minimal systems.
            _ => true,
        }
    }
}

/// Activate the actual native window, not merely the application. Windows'
/// official backend restores iconic windows; AppKit needs an explicit
/// deminiaturize before GPUI's makeKeyAndOrderFront. Linux focus remains subject
/// to the compositor's activation policy.
pub fn restore_and_focus(window: &mut gpui::Window, cx: &mut gpui::App) {
    #[cfg(target_os = "macos")]
    restore_macos_window(window);
    cx.activate(true);
    window.activate_window();
}

#[cfg(target_os = "macos")]
fn restore_macos_window(window: &gpui::Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    // AppKit objects and the GPUI native window are only accessed on the UI thread.
    if objc2::MainThreadMarker::new().is_none() {
        return;
    }
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return;
    };
    // SAFETY: the live GPUI AppKit handle points to its NSView, and the borrowed
    // window/raw handle outlives this UI-thread-only access.
    let view = unsafe { &*handle.ns_view.as_ptr().cast::<objc2_app_kit::NSView>() };
    if let Some(native) = view.window()
        && native.isMiniaturized()
    {
        native.deminiaturize(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argv_filter_skips_program_and_accepts_uppercase_pdf() {
        let paths = argv_pdf_paths(["pdf-compressor", "/tmp/a.PDF", "--verbose", "/tmp/b.txt"]);
        assert_eq!(paths, vec![PathBuf::from("/tmp/a.PDF")]);
    }

    #[test]
    fn flags_have_a_headless_action_and_explicit_gpui_version() {
        assert_eq!(
            startup_action(["app", "--version"]),
            Ok(StartupAction::Version)
        );
        assert_eq!(startup_action(["app", "-V"]), Ok(StartupAction::Version));
        assert_eq!(startup_action(["app", "--help"]), Ok(StartupAction::Help));
        assert_eq!(startup_action(["app", "-h"]), Ok(StartupAction::Help));
        assert_eq!(VERSION_TEXT, "pdf-compressor 1.0.0 GPUI\n");
        assert!(HELP_TEXT.contains("GPUI"));
        assert!(startup_action(["app", "--unknown"]).is_err());
        assert_eq!(
            startup_action(["app", "--", "--version.pdf"]),
            Ok(StartupAction::Open(vec![PathBuf::from("--version.pdf")]))
        );
    }

    #[test]
    fn sender_cwd_resolves_relative_paths_without_requiring_existence() {
        let dir = tempfile::tempdir().unwrap();
        let paths = absolute_pdf_paths(
            [
                PathBuf::from("nested/a.PDF"),
                dir.path().join("b.pdf"),
                PathBuf::from("a.txt"),
            ],
            dir.path(),
        );
        assert_eq!(
            paths,
            vec![dir.path().join("nested/a.PDF"), dir.path().join("b.pdf")]
        );
        assert!(paths.iter().all(|path| path.is_absolute()));
    }

    #[cfg(windows)]
    #[test]
    fn windows_drive_relative_prefix_cannot_escape_absolute_handoff_contract() {
        let dir = tempfile::tempdir().unwrap();
        let paths = absolute_pdf_paths([PathBuf::from("C:drive-relative.PDF")], dir.path());
        assert_eq!(paths.len(), 1);
        assert!(paths[0].is_absolute());
        assert_eq!(
            paths[0].file_name(),
            Some(std::ffi::OsStr::new("drive-relative.PDF"))
        );
    }

    #[test]
    fn file_url_helper_decodes_names_and_rejects_other_schemes_and_malformed_urls() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("文档 with space.PDF");
        let url = url::Url::from_file_path(&path).unwrap();
        assert_eq!(file_url_pdf_path(url.as_str()), Some(path));
        for raw in [
            "https://example.com/a.pdf",
            "file:///tmp/a.txt",
            "file:///tmp/%00.pdf",
            "file:///tmp/%GG.pdf",
            "file:///tmp/a.pdf#fragment",
            "file:///tmp/a.pdf?query",
        ] {
            assert!(file_url_pdf_path(raw).is_none(), "accepted {raw}");
        }
        #[cfg(unix)]
        assert!(file_url_pdf_path("file://remote.example/tmp/a.pdf").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn non_unicode_argv_is_not_silently_dropped() {
        use std::os::unix::ffi::OsStringExt;
        let raw = OsString::from_vec(b"/tmp/\xff.pdf".to_vec());
        assert_eq!(
            argv_pdf_paths([OsString::from("app"), raw.clone()]),
            vec![PathBuf::from(raw)]
        );
    }
}
