use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use crate::archive::{
    archive_path, inspect_plain_tar, safe_link, squashfs_offset, validate_mac_tar, validate_magic,
};
use crate::config::Context;
use crate::fsutil::{entries, mode, regular};
use crate::stage::{executable_paths, required_paths, validate_binary, validate_layout};
use crate::target::{Format, Target};
use crate::{bundle, tools, Result};

pub fn verify(
    context: &Context,
    target: Target,
    selected: Option<Format>,
    provided: Option<&Path>,
) -> Result<()> {
    let assets = context.storage.assets_dir(&context.workspace, provided)?;
    for format in target.formats(selected)? {
        let asset = assets.join(context.asset_name(target, format)?);
        verify_asset(context, target, format, &asset)?;
        eprintln!("Verified {}", asset.display());
    }
    Ok(())
}

pub fn verify_asset(context: &Context, target: Target, format: Format, asset: &Path) -> Result<()> {
    context.storage.check(asset)?;
    validate_magic(asset, Some(format))?;
    match format {
        Format::Deb => verify_deb(context, target, asset),
        Format::AppImage => verify_appimage(context, target, asset),
        Format::Nsis => verify_nsis(context, asset),
        Format::AppTar => validate_mac_tar(context, asset),
        Format::Dmg => verify_dmg(context, asset),
    }
}

fn verify_deb(context: &Context, target: Target, asset: &Path) -> Result<()> {
    for (field, expected) in [
        ("Package", context.release.linux_package_name.clone()),
        ("Version", bundle::deb_version(&context.version)),
        ("Architecture", target.deb_arch()?.into()),
    ] {
        let actual = tools::utf8(
            tools::command("dpkg-deb", &context.workspace)
                .arg("--field")
                .arg(asset)
                .arg(field),
            "Check Debian package metadata",
        )?;
        if actual.trim() != expected {
            return Err(format!(
                "Debian {field} mismatch: expected {expected:?}, found {:?}",
                actual.trim()
            )
            .into());
        }
    }
    let work = context.storage.temp("verify-deb-")?;
    let tarfile = work.path().join("data.tar");
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tarfile)?;
    tools::run(
        tools::command("dpkg-deb", work.path())
            .arg("--fsys-tarfile")
            .arg(asset)
            .stdout(file),
        "Read the Debian payload without installing it",
    )?;
    let listing = inspect_plain_tar(File::open(&tarfile)?)?;
    for path in required_paths(&context.release, target) {
        if listing.get(&path) != Some(&true) {
            return Err(format!("Debian package is missing {}", path.display()).into());
        }
    }
    let payload = work.path().join("payload");
    context.storage.ensure_dir(&payload, 0o700)?;
    tools::run(
        tools::command("dpkg-deb", work.path())
            .arg("--extract")
            .arg(asset)
            .arg(&payload),
        "Extract the validated Debian payload into an isolated directory",
    )?;
    validate_layout(&payload, &context.release, target)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImageReader {
    Unsquashfs,
    SevenZip,
}

#[derive(Debug)]
struct ImageEntry {
    mode: String,
    size: Option<u64>,
}

fn verify_appimage(context: &Context, target: Target, asset: &Path) -> Result<()> {
    let offset = squashfs_offset(asset)?;
    let preferred = tools::command("unsquashfs", &context.workspace)
        .args(["-ll", "-no-progress", "-o", &offset.to_string()])
        .arg(asset)
        .output();
    let (reader, paths) = match preferred {
        Ok(output) => {
            if !output.status.success() {
                // Never hide corruption, bad offsets, or a broken installed tool
                // by retrying with a more permissive archive reader.
                return Err(format!(
                    "unsquashfs failed ({}): {}",
                    output.status,
                    String::from_utf8_lossy(&output.stderr)
                )
                .into());
            }
            let paths = squashfs_listing(&String::from_utf8(output.stdout)?)?
                .into_iter()
                .map(|(path, mode)| (path, ImageEntry { mode, size: None }))
                .collect();
            (ImageReader::Unsquashfs, paths)
        }
        Err(error)
            if may_use_seven_zip(
                error.kind(),
                std::env::var_os("UNSQUASHFS").is_some_and(|value| !value.is_empty()),
            ) =>
        {
            eprintln!("unsquashfs is unavailable; verify the actual SquashFS payload with 7-Zip");
            let listing = tools::utf8(
                tools::command("7z", &context.workspace)
                    .args(["l", "-slt", "-sccUTF-8", "--"])
                    .arg(asset),
                "List the actual AppImage SquashFS payload with 7-Zip",
            )?;
            (
                ImageReader::SevenZip,
                seven_zip_squashfs_listing(&listing, offset)?,
            )
        }
        Err(error) => {
            return Err(format!(
                "cannot run unsquashfs: {error}; install squashfs-tools or correct UNSQUASHFS"
            )
            .into())
        }
    };
    validate_image_layout(&paths, &context.release, target)?;
    if reader == ImageReader::SevenZip {
        validate_seven_zip_links(context, asset, &paths)?;
    }
    let work = context.storage.temp("verify-appimage-")?;
    for (path, output, executable) in [
        ("AppRun", work.path().join("AppRun"), false),
        ("usr/bin/pdf-compressor", work.path().join("gui"), true),
        ("usr/bin/pdf-compressor-cli", work.path().join("cli"), true),
    ] {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output)?;
        let mut command = match reader {
            ImageReader::Unsquashfs => {
                let mut command = tools::command("unsquashfs", work.path());
                command
                    .args(["-cat", "-o", &offset.to_string()])
                    .arg(asset)
                    .arg(path);
                command
            }
            ImageReader::SevenZip => seven_zip_read(work.path(), asset, Path::new(path)),
        };
        tools::run(
            command.stdout(file),
            "Read an AppImage payload file without executing it",
        )?;
        if let Some(expected) = paths[Path::new(path)].size {
            if regular(&output)?.len() != expected {
                return Err(
                    "7-Zip extracted payload size does not match the archive metadata".into(),
                );
            }
        }
        if executable {
            mode(&output, 0o755)?;
            validate_binary(&output, target)?;
        } else if fs::read(&output)? != fs::read(context.workspace.join("packaging/linux/AppRun"))?
        {
            return Err("AppImage contains the wrong AppRun entry point".into());
        }
    }
    Ok(())
}

fn may_use_seven_zip(kind: std::io::ErrorKind, explicit_unsquashfs: bool) -> bool {
    kind == std::io::ErrorKind::NotFound && !explicit_unsquashfs
}

fn validate_image_layout(
    paths: &BTreeMap<PathBuf, ImageEntry>,
    release: &crate::config::ReleaseConfig,
    target: Target,
) -> Result<()> {
    let mut required = required_paths(release, target);
    required.extend(
        [
            "AppRun",
            "pdf-compressor.desktop",
            "pdf-compressor.png",
            ".DirIcon",
        ]
        .into_iter()
        .map(PathBuf::from),
    );
    for path in required {
        if paths
            .get(&path)
            .is_none_or(|entry| !entry.mode.starts_with('-'))
        {
            return Err(format!(
                "AppImage is missing regular payload file {}",
                path.display()
            )
            .into());
        }
    }
    for path in [
        "AppRun",
        "usr/bin/pdf-compressor",
        "usr/bin/pdf-compressor-cli",
    ] {
        if paths
            .get(Path::new(path))
            .is_none_or(|entry| !entry.mode.contains('x'))
        {
            return Err(format!("AppImage file is not executable: {path}").into());
        }
    }
    Ok(())
}

fn seven_zip_read(cwd: &Path, asset: &Path, member: &Path) -> std::process::Command {
    let mut command = tools::command("7z", cwd);
    // No archive tree is unpacked. Stdout goes to our fixed private filename;
    // archive symlink ancestors cannot redirect a write. Disable both wildcard
    // matching and option parsing; selectors beginning with @/- are rejected.
    command
        .args(["e", "-so", "-spd", "--"])
        .arg(asset)
        .arg(member);
    command
}

fn seven_zip_squashfs_listing(
    listing: &str,
    expected_offset: u64,
) -> Result<BTreeMap<PathBuf, ImageEntry>> {
    let mut header = BTreeMap::new();
    let mut fields = BTreeMap::new();
    let mut paths = BTreeMap::new();
    let mut payload = false;
    for line in listing.lines() {
        if line.trim() == "----------" {
            if payload {
                return Err("duplicate 7-Zip payload delimiter".into());
            }
            payload = true;
            continue;
        }
        if !payload {
            if let Some((key, value)) = line.split_once(" = ") {
                if matches!(key, "Type" | "Offset")
                    && header.insert(key.to_owned(), value.to_owned()).is_some()
                {
                    return Err("duplicate 7-Zip archive type/offset".into());
                }
            }
        } else if line.is_empty() {
            insert_seven_zip_entry(&mut paths, &mut fields)?;
        } else {
            let (key, value) = line
                .split_once(" = ")
                .ok_or("malformed 7-Zip archive entry")?;
            if fields.insert(key.to_owned(), value.to_owned()).is_some() {
                return Err("duplicate 7-Zip entry field".into());
            }
        }
    }
    insert_seven_zip_entry(&mut paths, &mut fields)?;
    if !payload
        || header.get("Type").map(String::as_str) != Some("SquashFS")
        || header
            .get("Offset")
            .and_then(|value| value.parse::<u64>().ok())
            != Some(expected_offset)
    {
        return Err(
            "7-Zip must identify the actual SquashFS archive at the validated AppImage offset"
                .into(),
        );
    }
    if paths.is_empty() {
        return Err("7-Zip returned no SquashFS payload entries".into());
    }
    Ok(paths)
}

fn insert_seven_zip_entry(
    paths: &mut BTreeMap<PathBuf, ImageEntry>,
    fields: &mut BTreeMap<String, String>,
) -> Result<()> {
    if fields.is_empty() {
        return Ok(());
    }
    let name = fields.get("Path").ok_or("7-Zip entry has no path")?;
    let normalized = name.replace('\\', "/");
    let path = archive_path(normalized.as_bytes())?;
    let selector = path.to_str().ok_or("non-UTF-8 7-Zip selector")?;
    if selector.starts_with(['-', '@']) {
        return Err("unsafe 7-Zip option/listfile archive selector".into());
    }
    let mode = fields
        .get("Mode")
        .ok_or("7-Zip entry lacks POSIX permissions/type")?;
    validate_image_mode(mode)?;
    let directory = mode.starts_with('d');
    if fields.get("Folder").map(String::as_str) != Some(if directory { "+" } else { "-" })
        || fields.contains_key("Hard Link")
        || (fields.contains_key("Symbolic Link") && !mode.starts_with('l'))
    {
        return Err("7-Zip archive entry type is inconsistent or a hardlink".into());
    }
    let size = if directory {
        None
    } else {
        Some(
            fields
                .get("Size")
                .ok_or("7-Zip entry has no size")?
                .parse::<u64>()?,
        )
    };
    if size.is_some_and(|size| size > 2 * 1024 * 1024 * 1024)
        || (mode.starts_with('l') && size.is_none_or(|size| size == 0 || size > 4096))
    {
        return Err("7-Zip payload entry size exceeds the verification limit".into());
    }
    if paths
        .insert(
            path,
            ImageEntry {
                mode: mode.clone(),
                size,
            },
        )
        .is_some()
    {
        return Err("duplicate AppImage payload path".into());
    }
    if paths.len() > 100_000 {
        return Err("AppImage contains too many payload entries".into());
    }
    fields.clear();
    Ok(())
}

fn validate_image_mode(mode: &str) -> Result<()> {
    if mode.len() != 10
        || !mode.starts_with(['-', 'd', 'l'])
        || !mode.as_bytes()[1..]
            .iter()
            .all(|byte| b"rwxstST-".contains(byte))
    {
        return Err("AppImage contains a special file or malformed POSIX mode".into());
    }
    Ok(())
}

fn validate_seven_zip_links(
    context: &Context,
    asset: &Path,
    paths: &BTreeMap<PathBuf, ImageEntry>,
) -> Result<()> {
    for (path, entry) in paths
        .iter()
        .filter(|(_, entry)| entry.mode.starts_with('l'))
    {
        // SquashFS 7-Zip listings report link type and size, but not the target.
        // `e -so` returns the actual stored target bytes, not a followed host file.
        let target = tools::capture(
            &mut seven_zip_read(&context.workspace, asset, path),
            "Read an AppImage symlink target without creating it",
        )?
        .stdout;
        validate_seven_zip_link(path, entry.size, &target)?;
    }
    Ok(())
}

fn validate_seven_zip_link(path: &Path, size: Option<u64>, target: &[u8]) -> Result<()> {
    if Some(target.len() as u64) != size {
        return Err("AppImage symlink size differs from 7-Zip metadata".into());
    }
    safe_link(path, std::str::from_utf8(target)?)
}

fn squashfs_listing(listing: &str) -> Result<BTreeMap<PathBuf, String>> {
    let mut paths = BTreeMap::new();
    for line in listing.lines() {
        let Some(index) = line.find("squashfs-root/") else {
            continue;
        };
        let text = &line[index + "squashfs-root/".len()..];
        let (name, link) = text
            .split_once(" -> ")
            .map_or((text, None), |(name, target)| (name, Some(target)));
        let path = archive_path(name.as_bytes())?;
        if let Some(link) = link {
            safe_link(&path, link)?;
        }
        let mode = line
            .split_whitespace()
            .next()
            .ok_or("malformed unsquashfs listing")?;
        validate_image_mode(mode)?;
        if paths.insert(path, mode.into()).is_some() {
            return Err("duplicate AppImage payload path".into());
        }
    }
    if paths.is_empty() {
        return Err("unsquashfs returned no payload files".into());
    }
    Ok(paths)
}

fn verify_nsis(context: &Context, asset: &Path) -> Result<()> {
    let listing = tools::utf8(
        tools::command("7z", &context.workspace)
            .args(["l", "-slt"])
            .arg(asset),
        "List NSIS installer payload without starting the installer",
    )?;
    validate_7z_listing(&listing)?;
    let work = context.storage.temp("verify-nsis-")?;
    let payload = work.path().join("payload");
    context.storage.ensure_dir(&payload, 0o700)?;
    tools::capture(
        tools::command("7z", work.path())
            .args(["x", "-y"])
            .arg(format!("-o{}", payload.display()))
            .arg(asset),
        "Extract the validated NSIS payload into an isolated directory",
    )?;
    let mut applications = Vec::new();
    find_regular(&payload, "app.exe", &mut applications)?;
    if applications.len() != 1 {
        return Err("NSIS installer must contain exactly one app.exe GUI payload".into());
    }
    let main = &applications[0];
    let installed = main.parent().ok_or("NSIS main executable has no parent")?;
    validate_binary(main, Target::WindowsX64)?;
    validate_binary(
        &installed.join("binaries/pdf-compressor-cli.exe"),
        Target::WindowsX64,
    )?;
    for name in crate::stage::LEGAL_FILES {
        regular(&installed.join(name))?;
    }
    let mut legacy_names = Vec::new();
    find_regular(&payload, "pdf-compressor.exe", &mut legacy_names)?;
    if !legacy_names.is_empty() {
        return Err("NSIS payload incorrectly installs a second/legacy GUI binary name".into());
    }
    Ok(())
}

fn validate_7z_listing(listing: &str) -> Result<()> {
    let mut payload = false;
    let mut count = 0;
    for line in listing.lines() {
        if line.trim() == "----------" {
            payload = true;
            continue;
        }
        if !payload {
            continue;
        }
        if let Some(path) = line.strip_prefix("Path = ") {
            archive_path(path.replace('\\', "/").as_bytes())?;
            count += 1;
        }
        if line.starts_with("Symbolic Link = ") || line.starts_with("Hard Link = ") {
            return Err("NSIS installer contains a symlink or hardlink".into());
        }
    }
    if count == 0 {
        return Err("7-Zip returned no NSIS payload entries".into());
    }
    Ok(())
}

fn find_regular(directory: &Path, name: &str, found: &mut Vec<PathBuf>) -> Result<()> {
    for path in entries(directory)? {
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            return Err("installer extraction contains a symlink".into());
        }
        if metadata.is_dir() {
            find_regular(&path, name, found)?;
        } else {
            regular(&path)?;
            if path.file_name().is_some_and(|file| file == name) {
                found.push(path);
            }
        }
    }
    Ok(())
}

fn verify_dmg(context: &Context, asset: &Path) -> Result<()> {
    if std::env::consts::OS != "macos" {
        return Err("DMG payload verification requires hdiutil on a native macOS runner".into());
    }
    tools::run(
        tools::command("hdiutil", &context.workspace)
            .arg("verify")
            .arg(asset),
        "Verify the disk image checksum",
    )?;
    let work = context.storage.temp("verify-dmg-")?;
    let mount = work.path().join("mount");
    context.storage.ensure_dir(&mount, 0o700)?;
    tools::run(
        tools::command("hdiutil", work.path())
            .args([
                "attach",
                "-readonly",
                "-nobrowse",
                "-noautoopen",
                "-mountpoint",
            ])
            .arg(&mount)
            .arg(asset),
        "Mount the disk image read-only without opening the app",
    )?;
    let validation = (|| -> Result<()> {
        validate_layout(&mount, &context.release, Target::MacUniversal)?;
        let (gui, cli) = executable_paths(&mount, &context.release, Target::MacUniversal);
        for binary in [gui, cli] {
            tools::run(
                tools::command("lipo", work.path()).arg(binary).args([
                    "-verify_arch",
                    "x86_64",
                    "arm64",
                ]),
                "Verify universal architecture slices in the DMG payload",
            )?;
        }
        tools::run(
            tools::command("codesign", work.path())
                .args(["--verify", "--deep", "--strict"])
                .arg(mount.join(context.release.app_name())),
            "Verify the DMG app's ad-hoc code signature",
        )?;
        let applications = fs::read_link(mount.join("Applications"))?;
        if applications != Path::new("/Applications") {
            return Err("DMG Applications link has the wrong target".into());
        }
        Ok(())
    })();
    // Always detach our own read-only mount, including a failed payload check.
    let detached = detach_dmg(work.path(), &mount);
    validation?;
    detached
}

fn detach_dmg(cwd: &Path, mount: &Path) -> Result<()> {
    let mut last_error = None;
    for attempt in 0..5 {
        match tools::run(
            tools::command("hdiutil", cwd).arg("detach").arg(mount),
            "Detach the isolated read-only disk image",
        ) {
            Ok(()) => return Ok(()),
            Err(error) => {
                last_error = Some(error);
                if attempt < 4 {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                }
            }
        }
    }
    tools::run(
        tools::command("hdiutil", cwd)
            .args(["detach", "-force"])
            .arg(mount),
        "Force-detach the isolated read-only disk image",
    )
    .map_err(|force_error| {
        if let Some(previous) = last_error {
            format!("{previous}; force detach also failed: {force_error}").into()
        } else {
            force_error
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn technical_listing(entries: &[(&str, &str, u64)]) -> String {
        let mut listing = "Path = /isolated/fixture.AppImage\nType = SquashFS\nOffset = 128\nFile System = SquashFS 4.0\n\n----------\n".to_owned();
        for (path, mode, size) in entries {
            listing.push_str(&format!(
                "Path = {path}\nFolder = {}\nSize = {size}\nMode = {mode}\n\n",
                if mode.starts_with('d') { "+" } else { "-" }
            ));
        }
        listing
    }

    #[test]
    fn seven_zip_requires_real_squashfs_type_offset_and_unique_safe_entry_fields() {
        let listing = technical_listing(&[("usr/bin/pdf-compressor", "-rwxr-xr-x", 64)]);
        let paths = seven_zip_squashfs_listing(&listing, 128).unwrap();
        assert_eq!(paths[Path::new("usr/bin/pdf-compressor")].size, Some(64));
        let windows_listing = technical_listing(&[(r"usr\bin\pdf-compressor", "-rwxr-xr-x", 64)]);
        let windows_paths = seven_zip_squashfs_listing(&windows_listing, 128).unwrap();
        assert_eq!(
            windows_paths[Path::new("usr/bin/pdf-compressor")].size,
            Some(64)
        );
        assert!(seven_zip_squashfs_listing(&listing, 129).is_err());
        assert!(
            seven_zip_squashfs_listing(&listing.replace("Type = SquashFS", "Type = ELF"), 128)
                .is_err()
        );
        assert!(seven_zip_squashfs_listing(
            &listing.replace("Mode = -rwxr-xr-x", "Mode = -rwxr-xr-x\nMode = -rwxr-xr-x"),
            128
        )
        .is_err());
        let duplicate =
            technical_listing(&[("AppRun", "-rwxr-xr-x", 64), ("AppRun", "-rwxr-xr-x", 64)]);
        assert!(seven_zip_squashfs_listing(&duplicate, 128).is_err());
        for path in [
            "../escape",
            "/absolute",
            "C:/escape",
            "@/home/user/private",
            "-o/tmp/escape",
        ] {
            assert!(seven_zip_squashfs_listing(
                &technical_listing(&[(path, "-rw-r--r--", 64)]),
                128
            )
            .is_err());
        }
        for mode in ["prwxr-xr-x", "crw-r--r--", "-rwxr-xr-x extra", "-?????????"] {
            assert!(
                seven_zip_squashfs_listing(&technical_listing(&[("entry", mode, 64)]), 128)
                    .is_err()
            );
        }
        assert!(
            seven_zip_squashfs_listing(&listing.replace("Folder = -", "Folder = +"), 128).is_err()
        );
    }

    #[test]
    fn seven_zip_still_requires_our_complete_layout_and_executable_permissions() {
        let release: crate::config::ReleaseConfig =
            serde_json::from_str(include_str!("../../packaging/release.json")).unwrap();
        let mut required = required_paths(&release, Target::LinuxX64);
        required.extend(
            [
                "AppRun",
                "pdf-compressor.desktop",
                "pdf-compressor.png",
                ".DirIcon",
            ]
            .into_iter()
            .map(PathBuf::from),
        );
        let entries: Vec<_> = required
            .iter()
            .map(|path| {
                (
                    path.to_str().unwrap(),
                    if path.starts_with("usr/bin") || path == Path::new("AppRun") {
                        "-rwxr-xr-x"
                    } else {
                        "-rw-r--r--"
                    },
                    64,
                )
            })
            .collect();
        let mut paths = seven_zip_squashfs_listing(&technical_listing(&entries), 128).unwrap();
        validate_image_layout(&paths, &release, Target::LinuxX64).unwrap();
        paths
            .get_mut(Path::new("usr/bin/pdf-compressor-cli"))
            .unwrap()
            .mode = "-rw-r--r--".into();
        assert!(validate_image_layout(&paths, &release, Target::LinuxX64).is_err());
        paths.remove(Path::new("usr/bin/pdf-compressor-cli"));
        assert!(validate_image_layout(&paths, &release, Target::LinuxX64).is_err());
        // A native-sounding archive name or a different application's ELF is
        // never evidence that the PDF Compressor GUI/CLI payload is present.
        let other = seven_zip_squashfs_listing(
            &technical_listing(&[("usr/bin/app", "-rwxr-xr-x", 64)]),
            128,
        )
        .unwrap();
        assert!(validate_image_layout(&other, &release, Target::LinuxX64).is_err());
    }

    #[test]
    fn seven_zip_link_target_bytes_are_checked_without_creating_any_links() {
        let path = Path::new("usr/lib/libfoo.so");
        let target = b"libfoo.so.1";
        validate_seven_zip_link(path, Some(target.len() as u64), target).unwrap();
        assert!(validate_seven_zip_link(path, Some(1), target).is_err());
        for target in [
            b"/etc/passwd".as_slice(),
            b"../../../escape",
            b"C:\\escape",
            b"bad\0target",
        ] {
            assert!(validate_seven_zip_link(path, Some(target.len() as u64), target).is_err());
        }
        let listing = technical_listing(&[("usr/lib/libfoo.so", "lrwxrwxrwx", 4097)]);
        assert!(seven_zip_squashfs_listing(&listing, 128).is_err());
        assert!(seven_zip_squashfs_listing(
            &technical_listing(&[("usr/lib/libfoo.so", "lrwxrwxrwx", 0)]),
            128
        )
        .is_err());
    }

    #[test]
    fn seven_zip_fallback_is_only_for_a_missing_default_tool_and_never_unpacks_paths() {
        use std::io::ErrorKind;
        assert!(may_use_seven_zip(ErrorKind::NotFound, false));
        assert!(!may_use_seven_zip(ErrorKind::NotFound, true));
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::InvalidData,
            ErrorKind::Other,
        ] {
            assert!(!may_use_seven_zip(kind, false));
        }
        let command = seven_zip_read(
            Path::new("/"),
            Path::new("/isolated/fixture.AppImage"),
            Path::new("usr/bin/pdf-compressor"),
        );
        let args: Vec<_> = command
            .get_args()
            .map(|value| value.to_str().unwrap())
            .collect();
        assert_eq!(
            args,
            [
                "e",
                "-so",
                "-spd",
                "--",
                "/isolated/fixture.AppImage",
                "usr/bin/pdf-compressor"
            ]
        );
    }

    #[test]
    #[ignore = "requires XTASK_TEST_APPIMAGE pointing to the pinned appimagetool SDK and 7-Zip with SquashFS support"]
    fn seven_zip_reads_the_real_sdk_archive_but_does_not_claim_it_is_our_gui_payload() {
        let asset = PathBuf::from(
            std::env::var_os("XTASK_TEST_APPIMAGE")
                .expect("set XTASK_TEST_APPIMAGE to the pinned appimagetool SDK"),
        );
        let target = tempfile::tempdir().unwrap();
        let context = crate::test_context(target.path());
        let offset = squashfs_offset(&asset).unwrap();
        assert!(offset > 0);
        let listing = tools::utf8(
            tools::command("7z", &context.workspace)
                .args(["l", "-slt", "-sccUTF-8", "--"])
                .arg(&asset),
            "Read actual SDK SquashFS metadata",
        )
        .unwrap();
        let paths = seven_zip_squashfs_listing(&listing, offset).unwrap();
        validate_seven_zip_links(&context, &asset, &paths).unwrap();
        assert!(validate_image_layout(&paths, &context.release, Target::LinuxX64).is_err());
        let work = context.storage.temp("sdk-squashfs-test-").unwrap();
        for (member, name, binary) in [
            ("AppRun", "apprun", false),
            ("usr/bin/appimagetool", "sdk-elf", true),
        ] {
            let output = work.path().join(name);
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&output)
                .unwrap();
            tools::run(
                seven_zip_read(work.path(), &asset, Path::new(member)).stdout(file),
                "Read SDK test bytes without executing them",
            )
            .unwrap();
            assert_eq!(
                Some(regular(&output).unwrap().len()),
                paths[Path::new(member)].size
            );
            if binary {
                mode(&output, 0o755).unwrap();
                validate_binary(&output, Target::LinuxX64).unwrap();
            } else {
                assert!(fs::read(output).unwrap().starts_with(b"#!"));
            }
        }
    }

    #[test]
    fn installer_listing_cannot_escape_the_isolated_extraction_directory() {
        validate_7z_listing("Path = /absolute/installer.exe\n----------\nPath = $INSTDIR\\app.exe\nPath = $INSTDIR\\binaries\\pdf-compressor-cli.exe\n").unwrap();
        for path in [
            "../../escape",
            "/absolute",
            "C:\\escape",
            "$INSTDIR\\..\\..\\escape",
        ] {
            assert!(validate_7z_listing(&format!("----------\nPath = {path}\n")).is_err());
        }
        assert!(
            validate_7z_listing("----------\nPath = app.exe\nSymbolic Link = /etc/passwd\n")
                .is_err()
        );
    }

    #[test]
    fn appimage_listing_validates_relative_library_links_and_paths() {
        let good = "-rwxr-xr-x root/root 128 2026-12-18 00:00 squashfs-root/usr/bin/pdf-compressor\nlrwxrwxrwx root/root 0 2026-12-18 00:00 squashfs-root/usr/lib/libfoo.so -> libfoo.so.1\n";
        let paths = squashfs_listing(good).unwrap();
        assert_eq!(paths[Path::new("usr/bin/pdf-compressor")], "-rwxr-xr-x");
        assert!(squashfs_listing(&good.replace("libfoo.so.1", "../../../etc/passwd")).is_err());
        assert!(squashfs_listing(&good.replace("usr/bin/pdf-compressor", "../escape")).is_err());
    }
}
