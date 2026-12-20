use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::build::verify_build;
use crate::config::{Context, ReleaseConfig};
use crate::fsutil::{entries, executable, mode, regular, safe_relative, sha256};
use crate::target::Target;
use crate::{tools, Result};

pub const LEGAL_FILES: &[&str] = &[
    "LICENSE",
    "THIRD-PARTY-NOTICES.md",
    "LICENSE-APACHE.txt",
    "LICENSE-LUCIDE.txt",
];

pub const NAUTILUS_SCRIPTS: &[&str] = &[
    "compress-maximum.sh",
    "compress-scanned-g4.sh",
    "compress-scanned-grayscale.sh",
    "compress-settings.sh",
    "compress-target-5mb.sh",
];

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StageRecord {
    format_version: u32,
    identifier: String,
    version: String,
    target: String,
    release_config_sha256: String,
    files: BTreeMap<String, String>,
}

pub fn stage(context: &Context, target: Target, force: bool) -> Result<()> {
    let destination = context.stage_dir(target);
    context.storage.check(&destination)?;
    if destination.exists() && !force {
        return Err(format!(
            "stage already exists (use --force): {}",
            destination.display()
        )
        .into());
    }
    for slice in target.build_targets() {
        verify_build(context, slice, false)?;
        verify_build(context, slice, true)?;
    }
    let temporary = context.storage.temp("stage-")?;
    let staged = temporary.path().join("stage");
    let payload = staged.join("payload");
    context.storage.ensure_dir(&payload, 0o755)?;
    match target.os() {
        "linux" => stage_linux(context, target, &payload)?,
        "windows" => stage_windows(context, target, &payload)?,
        "macos" => stage_macos(context, target, &payload)?,
        _ => return Err("unsupported stage platform".into()),
    }
    validate_layout(&payload, &context.release, target)?;
    let record = StageRecord {
        format_version: 1,
        identifier: context.release.identifier.clone(),
        version: context.version_text(),
        target: target.triple().into(),
        release_config_sha256: sha256(&context.workspace.join("packaging/release.json"))?,
        files: inventory(&payload)?,
    };
    context.storage.write_new(
        &staged.join("stage.json"),
        &serde_json::to_vec_pretty(&record)?,
        0o644,
    )?;
    if destination.exists() {
        let old: StageRecord = serde_json::from_slice(&fs::read(destination.join("stage.json"))?)?;
        if old.format_version != 1 || old.identifier != context.release.identifier {
            return Err(
                "refusing to replace a directory without this application's xtask stage marker"
                    .into(),
            );
        }
        let previous = temporary.path().join("previous-stage");
        fs::rename(&destination, &previous)?;
        if let Err(error) = fs::rename(&staged, &destination) {
            let _ = fs::rename(&previous, &destination);
            return Err(error.into());
        }
    } else {
        fs::rename(&staged, &destination)?;
    }
    verify_stage(context, target)?;
    eprintln!("Staged {} at {}", target.triple(), destination.display());
    Ok(())
}

pub fn verify_stage(context: &Context, target: Target) -> Result<PathBuf> {
    let staged = context.stage_dir(target);
    context.storage.check(&staged)?;
    let record: StageRecord =
        serde_json::from_slice(&fs::read(staged.join("stage.json")).map_err(|error| {
            format!(
                "missing xtask stage for {}: {error}; run stage first",
                target.triple()
            )
        })?)?;
    if record.format_version != 1
        || record.identifier != context.release.identifier
        || record.version != context.version_text()
        || record.target != target.triple()
        || record.release_config_sha256
            != sha256(&context.workspace.join("packaging/release.json"))?
    {
        return Err(
            "stage version, target, or release configuration is stale; restage with --force".into(),
        );
    }
    let payload = staged.join("payload");
    validate_layout(&payload, &context.release, target)?;
    if inventory(&payload)? != record.files {
        return Err("stage payload changed after validation; refusing to bundle".into());
    }
    if target.os() == "macos" {
        let info = payload
            .join(context.release.app_name())
            .join("Contents/Info.plist");
        if fs::read_to_string(info)? != render_info(&context.release, &context.version)? {
            return Err("macOS Info.plist does not match the release version/configuration".into());
        }
    }
    Ok(payload)
}

fn stage_linux(context: &Context, target: Target, payload: &Path) -> Result<()> {
    context.storage.copy(
        &context.binary(target, false),
        &payload.join("usr/bin").join(&context.release.binary_name),
        0o755,
    )?;
    context.storage.copy(
        &context.binary(target, true),
        &payload
            .join("usr/bin")
            .join(&context.release.cli_binary_name),
        0o755,
    )?;
    for (size, source) in [
        (32, "32x32.png"),
        (128, "128x128.png"),
        (256, "128x128@2x.png"),
    ] {
        context.storage.copy(
            &context.workspace.join("packaging/icons").join(source),
            &payload.join(format!(
                "usr/share/icons/hicolor/{size}x{size}/apps/{}.png",
                context.release.binary_name
            )),
            0o644,
        )?;
    }
    for (source, destination) in [
        (
            "packaging/pdf-compressor.desktop",
            "usr/share/applications/pdf-compressor.desktop",
        ),
        (
            "packaging/servicemenus/pdf-compressor.desktop",
            "usr/share/kio/servicemenus/pdf-compressor.desktop",
        ),
        ("LICENSE", "usr/share/licenses/pdf-compressor/LICENSE"),
        (
            "THIRD-PARTY-NOTICES.md",
            "usr/share/licenses/pdf-compressor/THIRD-PARTY-NOTICES.md",
        ),
        (
            "packaging/licenses/LICENSE-APACHE.txt",
            "usr/share/licenses/pdf-compressor/LICENSE-APACHE.txt",
        ),
        (
            "packaging/licenses/LICENSE-LUCIDE.txt",
            "usr/share/licenses/pdf-compressor/LICENSE-LUCIDE.txt",
        ),
        ("README.md", "usr/share/doc/pdf-compressor/README.md"),
        (
            "README.zh-CN.md",
            "usr/share/doc/pdf-compressor/README.zh-CN.md",
        ),
    ] {
        context.storage.copy(
            &context.workspace.join(source),
            &payload.join(destination),
            0o644,
        )?;
    }
    for source in entries(&context.workspace.join("packaging/nautilus"))? {
        let name = source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("non-UTF-8 Nautilus script name")?;
        if (name.starts_with("compress-") && name.ends_with(".sh")) || name == "install.sh" {
            context.storage.copy(
                &source,
                &payload.join("usr/share/pdf-compressor/nautilus").join(name),
                0o755,
            )?;
        }
    }
    let desktop =
        fs::read_to_string(payload.join("usr/share/applications/pdf-compressor.desktop"))?;
    if !desktop.lines().any(|line| line == "Exec=pdf-compressor %F")
        || !desktop.lines().any(|line| line == "Icon=pdf-compressor")
    {
        return Err("desktop entry does not point at the installed GPUI binary/icon".into());
    }
    Ok(())
}

fn stage_windows(context: &Context, target: Target, payload: &Path) -> Result<()> {
    context.storage.copy(
        &context.binary(target, false),
        &payload.join(&context.release.windows_installed_binary),
        0o755,
    )?;
    context.storage.copy(
        &context.binary(target, true),
        &payload
            .join("binaries")
            .join(format!("{}.exe", context.release.cli_binary_name)),
        0o755,
    )?;
    for name in LEGAL_FILES {
        context
            .storage
            .copy(&legal_source(context, name), &payload.join(name), 0o644)?;
    }
    context.storage.copy(
        &context.workspace.join("packaging/icons/icon.ico"),
        &payload.join("icon.ico"),
        0o644,
    )?;
    Ok(())
}

fn stage_macos(context: &Context, target: Target, payload: &Path) -> Result<()> {
    let app = payload.join(context.release.app_name());
    let gui = app
        .join("Contents/MacOS")
        .join(&context.release.binary_name);
    let cli = app
        .join("Contents/Resources/binaries")
        .join(&context.release.cli_binary_name);
    context
        .storage
        .ensure_dir(gui.parent().ok_or("GUI path has no parent")?, 0o755)?;
    context
        .storage
        .ensure_dir(cli.parent().ok_or("CLI path has no parent")?, 0o755)?;
    for (is_cli, output) in [(false, &gui), (true, &cli)] {
        if target == Target::MacUniversal {
            tools::run(
                tools::command("lipo", &context.workspace)
                    .arg("-create")
                    .arg(context.binary(Target::MacX64, is_cli))
                    .arg(context.binary(Target::MacArm64, is_cli))
                    .arg("-output")
                    .arg(output),
                "Combine both macOS executable slices",
            )?;
            tools::run(
                tools::command("lipo", &context.workspace)
                    .args(["-verify_arch", "x86_64", "arm64"])
                    .arg(output),
                "Verify both universal executable architectures",
            )?;
            mode(output, 0o755)?;
        } else {
            context
                .storage
                .copy(&context.binary(target, is_cli), output, 0o755)?;
        }
    }
    context.storage.write_new(
        &app.join("Contents/Info.plist"),
        render_info(&context.release, &context.version)?.as_bytes(),
        0o644,
    )?;
    context
        .storage
        .write_new(&app.join("Contents/PkgInfo"), b"APPL????", 0o644)?;
    context.storage.copy(
        &context.workspace.join("packaging/icons/icon.icns"),
        &app.join("Contents/Resources/icon.icns"),
        0o644,
    )?;
    for name in LEGAL_FILES {
        context.storage.copy(
            &legal_source(context, name),
            &app.join("Contents/Resources").join(name),
            0o644,
        )?;
    }
    context.storage.copy_tree(
        &context.workspace.join("packaging/macos/quick-action"),
        &app.join("Contents/Resources/quick-action"),
    )?;
    // Ad-hoc signing fixes the post-lipo code directories without accessing an
    // Apple identity/private key. This is explicitly not publisher notarization.
    for binary in [&cli, &gui, &app] {
        tools::run(
            tools::command("codesign", &context.workspace)
                .args(["--force", "--sign", "-"])
                .arg(binary),
            "Ad-hoc sign the final macOS bundle bytes",
        )?;
    }
    tools::run(
        tools::command("codesign", &context.workspace)
            .args(["--verify", "--deep", "--strict"])
            .arg(&app),
        "Verify the ad-hoc macOS bundle signature",
    )?;
    Ok(())
}

fn legal_source(context: &Context, name: &str) -> PathBuf {
    if matches!(name, "LICENSE-APACHE.txt" | "LICENSE-LUCIDE.txt") {
        context.workspace.join("packaging/licenses").join(name)
    } else {
        context.workspace.join(name)
    }
}

pub fn required_paths(release: &ReleaseConfig, target: Target) -> Vec<PathBuf> {
    let paths: Vec<String> = match target.os() {
        "linux" => {
            let mut paths = vec![
                format!("usr/bin/{}", release.binary_name),
                format!("usr/bin/{}", release.cli_binary_name),
                "usr/share/applications/pdf-compressor.desktop".into(),
                "usr/share/kio/servicemenus/pdf-compressor.desktop".into(),
                "usr/share/icons/hicolor/32x32/apps/pdf-compressor.png".into(),
                "usr/share/icons/hicolor/128x128/apps/pdf-compressor.png".into(),
                "usr/share/icons/hicolor/256x256/apps/pdf-compressor.png".into(),
                "usr/share/licenses/pdf-compressor/LICENSE".into(),
                "usr/share/licenses/pdf-compressor/THIRD-PARTY-NOTICES.md".into(),
                "usr/share/licenses/pdf-compressor/LICENSE-APACHE.txt".into(),
                "usr/share/licenses/pdf-compressor/LICENSE-LUCIDE.txt".into(),
            ];
            paths.extend(
                NAUTILUS_SCRIPTS
                    .iter()
                    .map(|name| format!("usr/share/pdf-compressor/nautilus/{name}")),
            );
            paths
        }
        "windows" => vec![
            release.windows_installed_binary.clone(),
            format!("binaries/{}.exe", release.cli_binary_name),
            "LICENSE".into(),
            "THIRD-PARTY-NOTICES.md".into(),
            "LICENSE-APACHE.txt".into(),
            "LICENSE-LUCIDE.txt".into(),
            "icon.ico".into(),
        ],
        "macos" => {
            let app = release.app_name();
            vec![format!("{app}/Contents/MacOS/{}", release.binary_name),
                format!("{app}/Contents/Resources/binaries/{}", release.cli_binary_name),
                format!("{app}/Contents/Info.plist"), format!("{app}/Contents/Resources/icon.icns"),
                format!("{app}/Contents/Resources/LICENSE"), format!("{app}/Contents/Resources/THIRD-PARTY-NOTICES.md"),
                format!("{app}/Contents/Resources/LICENSE-APACHE.txt"), format!("{app}/Contents/Resources/LICENSE-LUCIDE.txt"),
                format!("{app}/Contents/Resources/quick-action/install.sh"),
                format!("{app}/Contents/Resources/quick-action/Compress with PDF Compressor.workflow/Contents/Info.plist"),
                format!("{app}/Contents/Resources/quick-action/Compress with PDF Compressor.workflow/Contents/document.wfdesc")]
        }
        _ => Vec::new(),
    };
    paths.into_iter().map(PathBuf::from).collect()
}

pub fn validate_layout(payload: &Path, release: &ReleaseConfig, target: Target) -> Result<()> {
    for path in required_paths(release, target) {
        regular(&payload.join(path))?;
    }
    let (gui, cli) = executable_paths(payload, release, target);
    validate_binary(&gui, target)?;
    validate_binary(&cli, target)?;
    if target.os() == "windows"
        && payload
            .join(format!("{}.exe", release.binary_name))
            .exists()
    {
        return Err("Windows payload must install the GPUI GUI only as app.exe".into());
    }
    if target.os() == "macos" {
        inventory(&payload.join(release.app_name()))?;
    } else {
        inventory(payload)?;
    }
    Ok(())
}

pub fn executable_paths(
    payload: &Path,
    release: &ReleaseConfig,
    target: Target,
) -> (PathBuf, PathBuf) {
    match target.os() {
        "linux" => (
            payload.join("usr/bin").join(&release.binary_name),
            payload.join("usr/bin").join(&release.cli_binary_name),
        ),
        "windows" => (
            payload.join(&release.windows_installed_binary),
            payload
                .join("binaries")
                .join(format!("{}.exe", release.cli_binary_name)),
        ),
        _ => {
            let app = payload.join(release.app_name());
            (
                app.join("Contents/MacOS").join(&release.binary_name),
                app.join("Contents/Resources/binaries")
                    .join(&release.cli_binary_name),
            )
        }
    }
}

pub fn inventory(root: &Path) -> Result<BTreeMap<String, String>> {
    fn visit(root: &Path, directory: &Path, files: &mut BTreeMap<String, String>) -> Result<()> {
        for path in entries(directory)? {
            let relative = path.strip_prefix(root)?;
            safe_relative(relative)?;
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.file_type().is_symlink() {
                return Err(format!("payload symlinks are not allowed: {}", path.display()).into());
            }
            if metadata.is_dir() {
                visit(root, &path, files)?;
            } else {
                files.insert(
                    relative
                        .to_str()
                        .ok_or("non-UTF-8 payload path")?
                        .replace('\\', "/"),
                    sha256(&path)?,
                );
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    visit(root, root, &mut files)?;
    Ok(files)
}

pub fn validate_binary(path: &Path, target: Target) -> Result<()> {
    let metadata = regular(path)?;
    if metadata.len() < 64 {
        return Err(format!("binary is empty or truncated: {}", path.display()).into());
    }
    if target.os() != "windows" && !executable(&metadata) {
        return Err(format!("binary is not executable: {}", path.display()).into());
    }
    let mut file = File::open(path)?;
    let mut header = vec![0; metadata.len().min(4096) as usize];
    file.read_exact(&mut header)?;
    match target.os() {
        "linux" => {
            let machine = if target == Target::LinuxX64 {
                62u16
            } else {
                183u16
            };
            if &header[..4] != b"\x7fELF"
                || header[4] != 2
                || header[5] != 1
                || u16::from_le_bytes([header[18], header[19]]) != machine
            {
                return Err(
                    format!("not an ELF64 {} binary: {}", target.arch(), path.display()).into(),
                );
            }
        }
        "windows" => {
            if &header[..2] != b"MZ" {
                return Err("Windows binary lacks the PE DOS header".into());
            }
            let offset = u32::from_le_bytes(header[60..64].try_into()?) as u64;
            if offset < 64 || offset + 6 > metadata.len() {
                return Err("invalid Windows PE header offset".into());
            }
            file.seek(SeekFrom::Start(offset))?;
            let mut pe = [0; 6];
            file.read_exact(&mut pe)?;
            if &pe[..4] != b"PE\0\0" || u16::from_le_bytes([pe[4], pe[5]]) != 0x8664 {
                return Err("not a Windows x86_64 PE binary".into());
            }
        }
        "macos" => {
            let magic = u32::from_be_bytes(header[..4].try_into()?);
            if target == Target::MacUniversal {
                let entry_size = match magic {
                    0xcafebabe => 20usize,
                    0xcafebabf => 32usize,
                    _ => return Err("macOS universal binary lacks a fat Mach-O header".into()),
                };
                let count = u32::from_be_bytes(header[4..8].try_into()?) as usize;
                if count != 2 || 8 + count * entry_size > header.len() {
                    return Err(
                        "universal Mach-O must contain exactly the x86_64 and arm64 slices".into(),
                    );
                }
                let mut cpus = Vec::new();
                for index in 0..count {
                    let start = 8 + index * entry_size;
                    cpus.push(u32::from_be_bytes(header[start..start + 4].try_into()?));
                    let (offset, size) = if entry_size == 20 {
                        (
                            u32::from_be_bytes(header[start + 8..start + 12].try_into()?) as u64,
                            u32::from_be_bytes(header[start + 12..start + 16].try_into()?) as u64,
                        )
                    } else {
                        (
                            u64::from_be_bytes(header[start + 8..start + 16].try_into()?),
                            u64::from_be_bytes(header[start + 16..start + 24].try_into()?),
                        )
                    };
                    if size < 32
                        || offset < (8 + count * entry_size) as u64
                        || offset
                            .checked_add(size)
                            .is_none_or(|end| end > metadata.len())
                    {
                        return Err("universal Mach-O slice lies outside the file".into());
                    }
                }
                cpus.sort();
                if cpus != [0x0100_0007, 0x0100_000c] {
                    return Err("universal Mach-O is missing an x86_64 or arm64 slice".into());
                }
            } else {
                let cpu = match magic {
                    0xcffaedfe => u32::from_le_bytes(header[4..8].try_into()?),
                    0xfeedfacf => u32::from_be_bytes(header[4..8].try_into()?),
                    _ => return Err("not a 64-bit Mach-O executable".into()),
                };
                let expected = if target == Target::MacX64 {
                    0x0100_0007
                } else {
                    0x0100_000c
                };
                if cpu != expected {
                    return Err("Mach-O architecture does not match the requested target".into());
                }
            }
        }
        _ => return Err("unsupported executable platform".into()),
    }
    Ok(())
}

pub fn render_info(release: &ReleaseConfig, version: &semver::Version) -> Result<String> {
    let short = format!("{}.{}.{}", version.major, version.minor, version.patch);
    let mut template = include_str!("../../packaging/macos/Info.plist.in").to_owned();
    for (token, value) in [
        ("PRODUCT_NAME", release.product_name.as_str()),
        ("IDENTIFIER", release.identifier.as_str()),
        ("BINARY_NAME", release.binary_name.as_str()),
        ("SHORT_VERSION", short.as_str()),
        (
            "MINIMUM_MACOS_VERSION",
            release.minimum_macos_version.as_str(),
        ),
    ] {
        template = template.replace(&format!("@{token}@"), &xml(value));
    }
    if template.contains('@') {
        return Err("unresolved macOS plist template token".into());
    }
    Ok(template)
}

fn xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release() -> ReleaseConfig {
        serde_json::from_str(include_str!("../../packaging/release.json")).unwrap()
    }

    #[test]
    fn layouts_pin_gui_and_headless_cli_contract_on_all_platforms() {
        let release = release();
        let linux = required_paths(&release, Target::LinuxX64);
        assert!(linux.contains(&PathBuf::from("usr/bin/pdf-compressor")));
        assert!(linux.contains(&PathBuf::from("usr/bin/pdf-compressor-cli")));
        let windows = required_paths(&release, Target::WindowsX64);
        assert!(windows.contains(&PathBuf::from("app.exe")));
        assert!(windows.contains(&PathBuf::from("binaries/pdf-compressor-cli.exe")));
        assert!(!windows.contains(&PathBuf::from("pdf-compressor.exe")));
        let mac = required_paths(&release, Target::MacUniversal);
        assert!(mac.contains(&PathBuf::from(
            "PDF Compressor.app/Contents/MacOS/pdf-compressor"
        )));
        assert!(mac.contains(&PathBuf::from(
            "PDF Compressor.app/Contents/Resources/binaries/pdf-compressor-cli"
        )));
        for path in linux.iter().chain(&windows).chain(&mac) {
            safe_relative(path).unwrap();
        }
    }

    #[test]
    fn linux_stage_copies_both_binaries_integration_and_all_legal_texts() {
        let target_dir = tempfile::tempdir().unwrap();
        let context = crate::test_context(target_dir.path());
        let target = Target::LinuxX64;
        fs::create_dir_all(context.bin_dir(target)).unwrap();
        // Header-only input fixtures test copying/layout, never an installer or
        // executable application. No external command runs in this test.
        let mut bytes = [0; 64];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[5] = 1;
        bytes[18] = 62;
        for cli in [false, true] {
            fs::write(context.binary(target, cli), bytes).unwrap();
            mode(&context.binary(target, cli), 0o755).unwrap();
        }
        let payload = context.storage.root.join("tmp/linux-layout");
        context.storage.ensure_dir(&payload, 0o755).unwrap();
        stage_linux(&context, target, &payload).unwrap();
        validate_layout(&payload, &context.release, target).unwrap();
        for name in LEGAL_FILES {
            regular(&payload.join("usr/share/licenses/pdf-compressor").join(name)).unwrap();
        }
        fs::remove_file(payload.join("usr/share/licenses/pdf-compressor/LICENSE-LUCIDE.txt"))
            .unwrap();
        assert!(validate_layout(&payload, &context.release, target).is_err());
        assert!(!payload.join("usr/bin/app").exists());
    }

    #[test]
    fn windows_stage_renames_only_gui_and_requires_every_legal_text() {
        let target_dir = tempfile::tempdir().unwrap();
        let context = crate::test_context(target_dir.path());
        let target = Target::WindowsX64;
        fs::create_dir_all(context.bin_dir(target)).unwrap();
        let mut bytes = [0; 128];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60..64].copy_from_slice(&64u32.to_le_bytes());
        bytes[64..68].copy_from_slice(b"PE\0\0");
        bytes[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        for cli in [false, true] {
            fs::write(context.binary(target, cli), bytes).unwrap();
        }
        let payload = context.storage.root.join("tmp/windows-layout");
        context.storage.ensure_dir(&payload, 0o755).unwrap();
        stage_windows(&context, target, &payload).unwrap();
        validate_layout(&payload, &context.release, target).unwrap();
        assert!(!payload.join("pdf-compressor.exe").exists());
        assert!(payload.join("app.exe").is_file());
        assert!(payload.join("binaries/pdf-compressor-cli.exe").is_file());
        for name in LEGAL_FILES {
            regular(&payload.join(name)).unwrap();
        }
        fs::remove_file(payload.join("LICENSE-APACHE.txt")).unwrap();
        assert!(validate_layout(&payload, &context.release, target).is_err());
    }

    #[test]
    fn missing_payload_files_fail_before_packaging() {
        let directory = tempfile::tempdir().unwrap();
        assert!(validate_layout(directory.path(), &release(), Target::WindowsX64).is_err());
    }

    #[test]
    fn plist_has_canonical_version_and_escapes_xml() {
        let mut release = release();
        release.product_name = "PDF & Compressor".into();
        let plist = render_info(&release, &semver::Version::parse("1.0.0-rc.1").unwrap()).unwrap();
        assert!(plist.contains("<string>PDF &amp; Compressor</string>"));
        assert!(plist.contains("<key>CFBundleShortVersionString</key><string>1.0.0</string>"));
        assert!(plist.contains("<string>pdf-compressor</string>"));
        assert!(!plist.contains('@'));
    }

    #[test]
    fn executable_architecture_checks_do_not_execute_binaries() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("binary");
        let mut elf = [0; 64];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        elf[5] = 1;
        elf[18] = 62;
        fs::write(&file, elf).unwrap();
        mode(&file, 0o755).unwrap();
        validate_binary(&file, Target::LinuxX64).unwrap();
        assert!(validate_binary(&file, Target::LinuxArm64).is_err());
        assert!(validate_binary(&file, Target::WindowsX64).is_err());
        elf[18] = 183;
        fs::write(&file, elf).unwrap();
        validate_binary(&file, Target::LinuxArm64).unwrap();
    }
}
