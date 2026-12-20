use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use crate::Result;

pub fn command(program: &str, cwd: &Path) -> Command {
    let variable = match program {
        "cargo" => "CARGO",
        "7z" => "SEVEN_ZIP",
        other => match other {
            "dpkg-deb" => "DPKG_DEB",
            "dpkg-shlibdeps" => "DPKG_SHLIBDEPS",
            "linuxdeploy" => "LINUXDEPLOY",
            "appimagetool" => "APPIMAGETOOL",
            "unsquashfs" => "UNSQUASHFS",
            "makensis" => "MAKENSIS",
            "hdiutil" => "HDIUTIL",
            "lipo" => "LIPO",
            "codesign" => "CODESIGN",
            "tar" => "TAR",
            "minisign" => "MINISIGN",
            _ => "",
        },
    };
    let executable = std::env::var_os(variable)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| OsString::from(program));
    let mut command = Command::new(executable);
    command.current_dir(cwd).stdin(Stdio::null());
    // These names are a compatibility interface, not ambient subprocess input.
    // Only signing::Signer explicitly opens a private password pipe.
    command.env_remove("TAURI_SIGNING_PRIVATE_KEY");
    command.env_remove("TAURI_SIGNING_PRIVATE_KEY_PASSWORD");
    command
}

pub fn run(command: &mut Command, description: &str) -> Result<()> {
    eprintln!("{description}");
    let status = command.status().map_err(|error| {
        format!(
            "{description}: {error}; install the native tool or set its documented path variable"
        )
    })?;
    if !status.success() {
        return Err(format!("{description}: command exited with {status}").into());
    }
    Ok(())
}

pub fn capture(command: &mut Command, description: &str) -> Result<Output> {
    let output = command.output().map_err(|error| {
        format!(
            "{description}: {error}; install the native tool or set its documented path variable"
        )
    })?;
    if !output.status.success() {
        return Err(format!(
            "{description}: command exited with {}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(output)
}

pub fn utf8(command: &mut Command, description: &str) -> Result<String> {
    Ok(String::from_utf8(capture(command, description)?.stdout)?)
}
