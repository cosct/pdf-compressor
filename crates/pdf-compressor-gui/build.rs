//! Embed resources only in the native Windows GUI binary; the headless CLI
//! remains a separate console executable.

use std::{env, path::PathBuf};

fn main() {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest directory"));
    let repository = manifest_dir.join("../..");
    let resource = repository.join("packaging/windows/app.rc");
    let icon = repository.join("packaging/icons/icon.ico");
    println!("cargo:rerun-if-changed={}", resource.display());
    println!("cargo:rerun-if-changed={}", icon.display());
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let icon = icon
        .canonicalize()
        .expect("packaging/icons/icon.ico is required for Windows GUI builds");
    let icon = normalize_rc_path(
        icon.to_str()
            .expect("Windows resource icon path must be Unicode"),
    );
    let version = env::var("CARGO_PKG_VERSION").expect("Cargo package version");
    let major = env::var("CARGO_PKG_VERSION_MAJOR").expect("Cargo major version");
    let minor = env::var("CARGO_PKG_VERSION_MINOR").expect("Cargo minor version");
    let patch = env::var("CARGO_PKG_VERSION_PATCH").expect("Cargo patch version");
    let defines = [
        format!("ICON_FILE=\"{}\"", icon.replace('"', "\\\"")),
        format!("VERSION_STRING=\"{version}\""),
        format!("VERSION_COMMA={major},{minor},{patch},0"),
    ];
    // gpui_platform_windows 0.3.0's load_icon uses LoadImageW resource ID 1.
    // app.rc supplies that ID, along with the matching version information.
    embed_resource::compile_for(&resource, ["pdf-compressor"], &defines)
        .manifest_required()
        .expect("compile Windows GUI icon and version resources");
}

/// Convert a canonicalized Windows path into a forward-slash path accepted by
/// `rc.exe` / `embed_resource`, stripping verbatim `\\?\` and `\\?\UNC\`
/// prefixes before replacing backslashes.
fn normalize_rc_path(raw: &str) -> String {
    let stripped = if let Some(unc) = raw
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| raw.strip_prefix(r"\\?\unc\"))
    {
        format!(r"\\{unc}")
    } else if let Some(local) = raw.strip_prefix(r"\\?\") {
        local.to_owned()
    } else {
        raw.to_owned()
    };
    stripped.replace('\\', "/")
}
