use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::Context;
use crate::fsutil::{entries, mode, regular, strip_windows_verbatim};
use crate::stage::{executable_paths, verify_stage};
use crate::target::{Format, Target};
use crate::{tools, verify, Result};

pub const UNSIGNED_MARKER: &str = "UNSIGNED.json";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Unsigned {
    version: String,
    signed: bool,
    updater_manifest: Option<String>,
    assets: BTreeSet<String>,
}

pub fn bundle(
    context: &Context,
    target: Target,
    selected: Option<Format>,
    force: bool,
) -> Result<()> {
    let payload = verify_stage(context, target)?;
    let formats = target.formats(selected)?;
    for format in formats {
        let name = context.asset_name(target, format)?;
        let destination = context.dist_dir().join(&name);
        context.storage.check(&destination)?;
        if destination.exists() && !force {
            return Err(format!(
                "bundle already exists (use --force): {}",
                destination.display()
            )
            .into());
        }
        if context.dist_dir().join("latest.json").exists() && !force {
            return Err("dist has finalized release metadata; use a fresh target directory or explicitly --force".into());
        }
        let work = context.storage.temp("bundle-")?;
        let output = work.path().join(&name);
        match format {
            Format::Deb => deb(context, target, &payload, work.path(), &output)?,
            Format::AppImage => appimage(context, target, &payload, work.path(), &output)?,
            Format::Nsis => nsis(context, &payload, &output)?,
            Format::AppTar => app_tar(context, &payload, &output)?,
            Format::Dmg => dmg(context, &payload, work.path(), &output)?,
        }
        mode(
            &output,
            if format == Format::AppImage {
                0o755
            } else {
                0o644
            },
        )?;
        verify::verify_asset(context, target, format, &output)?;
        // Invalidation happens only after the new bytes have passed payload
        // validation. A forced local rebuild can never retain stale signatures.
        for name in [
            format!("{name}.sig"),
            "latest.json".into(),
            "latest.json.sig".into(),
            "SHA256SUMS".into(),
            "SHA256SUMS.sig".into(),
        ] {
            let path = context.dist_dir().join(name);
            context.storage.check(&path)?;
            if path.exists() {
                if !force {
                    return Err(
                        "dist contains signed release output; explicit --force is required".into(),
                    );
                }
                regular(&path)?;
                fs::remove_file(path)?;
            }
        }
        context.storage.publish(&output, &destination, force)?;
        unsigned_marker(context, &name)?;
        eprintln!(
            "UNSIGNED local bundle: {} (no updater manifest generated)",
            destination.display()
        );
    }
    Ok(())
}

fn unsigned_marker(context: &Context, name: &str) -> Result<()> {
    let path = context.dist_dir().join(UNSIGNED_MARKER);
    context.storage.check(&path)?;
    let mut marker = if path.exists() {
        regular(&path)?;
        let marker: Unsigned = serde_json::from_slice(&fs::read(&path)?)?;
        if marker.version != context.version_text()
            || marker.signed
            || marker.updater_manifest.is_some()
        {
            return Err("existing unsigned marker has a different version or signing state".into());
        }
        marker
    } else {
        Unsigned {
            version: context.version_text(),
            signed: false,
            updater_manifest: None,
            assets: BTreeSet::new(),
        }
    };
    marker.assets.insert(name.into());
    context
        .storage
        .write_atomic(&path, &serde_json::to_vec_pretty(&marker)?, true)
}

fn deb(
    context: &Context,
    target: Target,
    payload: &Path,
    work: &Path,
    output: &Path,
) -> Result<()> {
    if std::env::consts::OS != "linux" || std::env::consts::ARCH != target.arch() {
        return Err(
            "Debian package dependency resolution must run on a native Linux runner of the selected architecture"
                .into(),
        );
    }
    let root = work.join("deb-root");
    context.storage.copy_tree(payload, &root)?;
    context.storage.ensure_dir(&work.join("debian"), 0o755)?;
    context.storage.write_new(&work.join("debian/control"), b"Source: pdf-compressor\nSection: utils\nPriority: optional\nMaintainer: PDF Compressor contributors <noreply@users.noreply.github.com>\n\nPackage: pdf-compressor\nArchitecture: any\nDescription: Local-first native GPUI PDF compressor\n", 0o644)?;
    let (gui, cli) = executable_paths(&root, &context.release, target);
    let shlibs = tools::utf8(
        tools::command("dpkg-shlibdeps", work)
            .args(["--ignore-missing-info", "-O", "-e"])
            .arg(&gui)
            .arg("-e")
            .arg(&cli),
        "Calculate Debian runtime dependencies",
    )?;
    let calculated = shlibs
        .lines()
        .find_map(|line| line.strip_prefix("shlibs:Depends="))
        .ok_or("dpkg-shlibdeps returned no shlibs:Depends field")?;
    let mut dependencies: BTreeSet<String> = calculated
        .split(',')
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .collect();
    // GPUI dynamically opens some platform libraries, so they do not all appear
    // in DT_NEEDED/shlibdeps. No GTK or webview runtime is part of this payload.
    dependencies.extend(
        [
            "libfontconfig1",
            "libfreetype6",
            "libxcb1",
            "libxkbcommon0",
            "libxkbcommon-x11-0",
            "libwayland-client0",
            "libwayland-cursor0",
            "libegl1",
            "libvulkan1",
            "hicolor-icon-theme",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    let control = format!("Package: {}\nVersion: {}\nArchitecture: {}\nSection: utils\nPriority: optional\nMaintainer: PDF Compressor contributors <noreply@users.noreply.github.com>\nInstalled-Size: {}\nDepends: {}\nRecommends: mesa-vulkan-drivers | vulkan-icd, fonts-noto-core\nHomepage: {}\nDescription: Local-first native GPUI PDF compressor\n Compress PDF files locally with the GPUI desktop application and bundled\n headless CLI, including file-manager quick-compress actions.\n",
        context.release.linux_package_name, deb_version(&context.version), target.deb_arch()?,
        installed_size(&root)?.div_ceil(1024), dependencies.into_iter().collect::<Vec<_>>().join(", "), context.release.homepage);
    context
        .storage
        .write_new(&root.join("DEBIAN/control"), control.as_bytes(), 0o644)?;
    tools::run(
        tools::command("dpkg-deb", work)
            .args(["--build", "--root-owner-group", "-Zxz"])
            .arg(&root)
            .arg(output),
        "Build the native Debian package",
    )
}

pub fn deb_version(version: &semver::Version) -> String {
    let mut result = format!("{}.{}.{}", version.major, version.minor, version.patch);
    if !version.pre.is_empty() {
        result.push('~');
        result.push_str(version.pre.as_str());
    }
    if !version.build.is_empty() {
        result.push('+');
        result.push_str(version.build.as_str());
    }
    result
}

fn installed_size(root: &Path) -> Result<u64> {
    let mut total = 0u64;
    for path in entries(root)? {
        let metadata = fs::symlink_metadata(&path)?;
        let size = if metadata.is_dir() {
            installed_size(&path)?
        } else {
            regular(&path)?.len()
        };
        total = total
            .checked_add(size)
            .ok_or("installed payload size overflow")?;
    }
    Ok(total)
}

fn appimage(
    context: &Context,
    target: Target,
    payload: &Path,
    work: &Path,
    output: &Path,
) -> Result<()> {
    if std::env::consts::OS != "linux" || std::env::consts::ARCH != target.arch() {
        return Err("AppImage dependency deployment must run on a native Linux runner of the selected architecture".into());
    }
    let appdir = work.join("AppDir");
    context.storage.copy_tree(payload, &appdir)?;
    let (gui, cli) = executable_paths(payload, &context.release, target);
    let mut command = tools::command("linuxdeploy", work);
    command
        .arg("--appdir")
        .arg(&appdir)
        .arg("--executable")
        .arg(gui)
        .arg("--executable")
        .arg(cli)
        .arg("--desktop-file")
        .arg(payload.join("usr/share/applications/pdf-compressor.desktop"))
        .arg("--icon-file")
        .arg(context.workspace.join("packaging/icons/icon.png"))
        .arg("--icon-filename")
        .arg("pdf-compressor")
        .arg("--custom-apprun")
        .arg(context.workspace.join("packaging/linux/AppRun"))
        .env("APPIMAGE_EXTRACT_AND_RUN", "1")
        // Cargo already strips the shipped binaries. The deployment tool's
        // bundled strip cannot read modern RELR sections in host libraries.
        // Its supported NO_STRIP switch still deploys dependencies and RPATHs.
        .env("NO_STRIP", "1");
    // These user-space libraries can be dlopen'ed and are not reliably
    // discovered from DT_NEEDED. Host GPU/display driver loaders (libEGL.so.1,
    // libvulkan.so.1, libwayland-client.so.0) stay on the host per AppImage
    // policy so older build-image loaders do not break newer host drivers.
    for library in dynamic_linux_libraries(work, target)? {
        command.arg("--library").arg(library);
    }
    tools::run(
        &mut command,
        "Deploy native GUI/CLI dependencies into the AppDir",
    )?;
    let apprun = appdir.join("AppRun");
    context.storage.check(&apprun)?;
    if fs::read(&apprun)? != fs::read(context.workspace.join("packaging/linux/AppRun"))? {
        return Err("linuxdeploy did not preserve the custom AppRun".into());
    }
    mode(&apprun, 0o755)?;
    // Preserve the exact desktop/icon names even across linuxdeploy versions.
    for (source, destination) in [
        (
            payload.join("usr/share/applications/pdf-compressor.desktop"),
            appdir.join("pdf-compressor.desktop"),
        ),
        (
            context.workspace.join("packaging/icons/icon.png"),
            appdir.join("pdf-compressor.png"),
        ),
        (
            context.workspace.join("packaging/icons/icon.png"),
            appdir.join(".DirIcon"),
        ),
    ] {
        context.storage.check(
            destination
                .parent()
                .ok_or("AppImage metadata has no parent")?,
        )?;
        match fs::symlink_metadata(&destination) {
            Ok(metadata) if metadata.file_type().is_symlink() || metadata.is_file() => {
                fs::remove_file(&destination)?
            }
            Ok(_) => return Err("AppImage root metadata path is not a file".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        context.storage.copy(&source, &destination, 0o644)?;
    }
    tools::run(
        tools::command("appimagetool", work)
            .arg(&appdir)
            .arg(output)
            .env("ARCH", target.arch())
            .env("APPIMAGE_EXTRACT_AND_RUN", "1"),
        "Build the final AppImage with appimagetool",
    )
}

fn dynamic_linux_libraries(work: &Path, target: Target) -> Result<Vec<PathBuf>> {
    let listing = tools::utf8(
        tools::command("ldconfig", work).arg("-p"),
        "Locate dynamically loaded GPUI platform libraries",
    )?;
    let mut libraries = Vec::new();
    for name in [
        "libxkbcommon.so.0",
        "libxkbcommon-x11.so.0",
        "libwayland-cursor.so.0",
    ] {
        let path = parse_ldconfig_library(&listing, name, target)?;
        validate_elf_library(&path, target)?;
        libraries.push(path);
    }
    Ok(libraries)
}

fn ldconfig_arch_marker(target: Target) -> Result<&'static str> {
    match target {
        Target::LinuxX64 => Ok("x86-64"),
        Target::LinuxArm64 => Ok("AArch64"),
        _ => Err("ldconfig library lookup is only defined for Linux targets".into()),
    }
}

fn parse_ldconfig_library(listing: &str, name: &str, target: Target) -> Result<PathBuf> {
    let arch_marker = ldconfig_arch_marker(target)?;
    listing
        .lines()
        .find_map(|line| {
            let (left, path) = line.split_once(" => ")?;
            let trimmed = left.trim();
            let (soname, flags) = trimmed.split_once(" (")?;
            if soname != name {
                return None;
            }
            let flags = flags.strip_suffix(')')?;
            if !flags
                .split(',')
                .map(str::trim)
                .any(|flag| flag == arch_marker)
            {
                return None;
            }
            Some(PathBuf::from(path.trim()))
        })
        .ok_or_else(|| {
            format!(
                "missing native GPUI runtime library {name} ({arch_marker}); install its development/runtime package"
            )
            .into()
        })
}

fn validate_elf_library(path: &Path, target: Target) -> Result<()> {
    use std::io::Read;
    let expected_machine = match target {
        Target::LinuxX64 => 62u16,
        Target::LinuxArm64 => 183u16,
        _ => return Err("ELF library validation is only defined for Linux targets".into()),
    };
    let mut file = fs::File::open(path)?;
    let mut header = [0u8; 64];
    file.read_exact(&mut header)?;
    if &header[..4] != b"\x7fELF"
        || header[4] != 2
        || header[5] != 1
        || u16::from_le_bytes([header[18], header[19]]) != expected_machine
    {
        return Err(format!(
            "runtime library is not ELF64 {}: {}",
            target.arch(),
            path.display()
        )
        .into());
    }
    Ok(())
}

fn nsis(context: &Context, payload: &Path, output: &Path) -> Result<()> {
    if !context.version.pre.is_empty() || !context.version.build.is_empty() {
        return Err("NSIS VERSION requires a stable numeric major.minor.patch release".into());
    }
    let payload = strip_windows_verbatim(payload);
    let output = strip_windows_verbatim(output);
    let icon = payload.join("icon.ico");
    let script = strip_windows_verbatim(&context.workspace)
        .join("packaging")
        .join("windows")
        .join("installer.nsi");
    let prefix = if cfg!(windows) { "/" } else { "-" };
    let mut command = tools::command("makensis", &context.workspace);
    command
        .arg(format!("{prefix}V2"))
        .arg(format!("{prefix}DVERSION={}", context.version))
        .arg(format!("{prefix}DPAYLOAD_DIR={}", payload.display()))
        .arg(format!("{prefix}DOUTPUT_FILE={}", output.display()))
        .arg(format!("{prefix}DICON_FILE={}", icon.display()))
        .arg(script);
    tools::run(
        &mut command,
        "Compile the standalone NSIS installer with makensis",
    )
}

fn app_tar(context: &Context, payload: &Path, output: &Path) -> Result<()> {
    tools::run(
        tools::command("tar", &context.workspace)
            .arg("-czf")
            .arg(output)
            .arg("-C")
            .arg(payload)
            .arg(context.release.app_name())
            .env("COPYFILE_DISABLE", "1"),
        "Archive one universal .app root for the updater",
    )
}

fn dmg(context: &Context, payload: &Path, work: &Path, output: &Path) -> Result<()> {
    if std::env::consts::OS != "macos" {
        return Err("DMG creation requires a native macOS runner and hdiutil".into());
    }
    let volume = work.join("volume");
    context.storage.copy_tree(
        &payload.join(context.release.app_name()),
        &volume.join(context.release.app_name()),
    )?;
    #[cfg(unix)]
    std::os::unix::fs::symlink("/Applications", volume.join("Applications"))?;
    tools::run(
        tools::command("hdiutil", work)
            .args(["create", "-volname"])
            .arg(&context.release.product_name)
            .arg("-srcfolder")
            .arg(&volume)
            .args(["-fs", "HFS+", "-format", "UDZO"])
            .arg(output),
        "Create the universal macOS disk image",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deb_prerelease_versions_sort_before_the_stable_release() {
        assert_eq!(
            deb_version(&semver::Version::parse("1.0.0").unwrap()),
            "1.0.0"
        );
        assert_eq!(
            deb_version(&semver::Version::parse("1.0.0-rc.1+build.7").unwrap()),
            "1.0.0~rc.1+build.7"
        );
    }

    #[test]
    fn ldconfig_lookup_filters_by_target_architecture_and_validates_elf_header() {
        let multilib = "\
\tlibxkbcommon.so.0 (libc6) => /usr/lib32/libxkbcommon.so.0
\tlibxkbcommon.so.0 (libc6,x86-64) => /usr/lib/x86_64-linux-gnu/libxkbcommon.so.0
\tlibwayland-cursor.so.0 (libc6,AArch64) => /usr/lib/aarch64-linux-gnu/libwayland-cursor.so.0
";
        assert_eq!(
            parse_ldconfig_library(multilib, "libxkbcommon.so.0", Target::LinuxX64).unwrap(),
            PathBuf::from("/usr/lib/x86_64-linux-gnu/libxkbcommon.so.0")
        );
        assert!(parse_ldconfig_library(multilib, "libxkbcommon.so.0", Target::LinuxArm64).is_err());
        assert_eq!(
            parse_ldconfig_library(multilib, "libwayland-cursor.so.0", Target::LinuxArm64).unwrap(),
            PathBuf::from("/usr/lib/aarch64-linux-gnu/libwayland-cursor.so.0")
        );

        let directory = tempfile::tempdir().unwrap();
        let lib = directory.path().join("libsample.so.0");
        let mut elf = [0u8; 64];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        elf[5] = 1;
        elf[18..20].copy_from_slice(&62u16.to_le_bytes());
        fs::write(&lib, elf).unwrap();
        validate_elf_library(&lib, Target::LinuxX64).unwrap();
        assert!(validate_elf_library(&lib, Target::LinuxArm64).is_err());

        // 32-bit ELF (ELFCLASS32 / EM_386) must be rejected.
        elf[4] = 1;
        elf[18..20].copy_from_slice(&3u16.to_le_bytes());
        fs::write(&lib, elf).unwrap();
        assert!(validate_elf_library(&lib, Target::LinuxX64).is_err());
    }
}
