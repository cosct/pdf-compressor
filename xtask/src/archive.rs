use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;

use crate::config::{Context, ReleaseConfig};
use crate::fsutil::{regular, safe_relative};
use crate::stage::{render_info, required_paths};
use crate::target::{Format, Target};
use crate::Result;

pub fn validate_magic(path: &Path, format: Option<Format>) -> Result<()> {
    let metadata = regular(path)?;
    if metadata.len() < 16 {
        return Err(format!("release asset is empty or truncated: {}", path.display()).into());
    }
    let mut file = File::open(path)?;
    let mut header = [0; 16];
    file.read_exact(&mut header)?;
    let valid = match format {
        Some(Format::Deb) => &header[..8] == b"!<arch>\n",
        Some(Format::AppImage) => &header[..4] == b"\x7fELF" && &header[8..11] == b"AI\x02",
        Some(Format::Nsis) => &header[..2] == b"MZ",
        Some(Format::AppTar) => &header[..3] == b"\x1f\x8b\x08",
        Some(Format::Dmg) => {
            if metadata.len() < 512 {
                false
            } else {
                file.seek(SeekFrom::End(-512))?;
                let mut trailer = [0; 4];
                file.read_exact(&mut trailer)?;
                &trailer == b"koly"
            }
        }
        None => &header[..4] == b"\x28\xb5\x2f\xfd", // Fixed Arch .pkg.tar.zst asset.
    };
    if !valid {
        return Err(format!(
            "release asset has the wrong file format: {}",
            path.display()
        )
        .into());
    }
    Ok(())
}

pub fn validate_mac_tar(context: &Context, path: &Path) -> Result<()> {
    validate_magic(path, Some(Format::AppTar))?;
    inspect_mac_tar(
        GzDecoder::new(File::open(path)?),
        &context.release,
        &context.version,
    )
}

pub fn inspect_mac_tar(
    reader: impl Read,
    release: &ReleaseConfig,
    version: &semver::Version,
) -> Result<()> {
    let mut archive = tar::Archive::new(reader);
    let app = release.app_name();
    let required = required_paths(release, Target::MacUniversal);
    let mut seen = BTreeMap::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = archive_path(&entry.path_bytes())?;
        if path != Path::new(&app) && !path.starts_with(&app) {
            return Err("macOS updater tar must have exactly one top-level .app directory".into());
        }
        let kind = entry.header().entry_type();
        if !kind.is_dir() && !kind.is_file() {
            return Err(format!(
                "macOS updater tar contains a link or special file: {}",
                path.display()
            )
            .into());
        }
        if seen.insert(path.clone(), kind.is_file()).is_some() {
            return Err(format!("duplicate archive path {}", path.display()).into());
        }
        if seen.len() > 100_000 {
            return Err("archive contains too many entries".into());
        }
        if path == Path::new(&app).join("Contents/Info.plist") {
            if entry.size() > 1024 * 1024 {
                return Err("Info.plist is oversized".into());
            }
            let mut info = String::new();
            entry.read_to_string(&mut info)?;
            if info != render_info(release, version)? {
                return Err("updater tar Info.plist version/configuration is stale".into());
            }
        }
        if path == required[0] || path == required[1] {
            if !kind.is_file() || entry.header().mode()? & 0o111 == 0 {
                return Err("updater tar executable is not a regular executable file".into());
            }
            let size = entry.size();
            let mut prefix = vec![0; size.min(4096) as usize];
            entry.read_exact(&mut prefix)?;
            validate_universal_prefix(&prefix, size)?;
        }
    }
    for path in required {
        if seen.get(&path) != Some(&true) {
            return Err(
                format!("updater tar is missing required payload {}", path.display()).into(),
            );
        }
    }
    Ok(())
}

pub fn inspect_plain_tar(reader: impl Read) -> Result<BTreeMap<PathBuf, bool>> {
    let mut archive = tar::Archive::new(reader);
    let mut seen = BTreeMap::new();
    for entry in archive.entries()? {
        let entry = entry?;
        let raw = entry.path_bytes();
        if raw.as_ref() == b"./" || raw.as_ref() == b"." {
            continue;
        }
        let path = archive_path(&raw)?;
        let kind = entry.header().entry_type();
        if !kind.is_dir() && !kind.is_file() {
            return Err(format!(
                "package tar contains a link or special file: {}",
                path.display()
            )
            .into());
        }
        if seen.insert(path.clone(), kind.is_file()).is_some() {
            return Err(format!("duplicate package path {}", path.display()).into());
        }
        if seen.len() > 100_000 {
            return Err("package contains too many entries".into());
        }
    }
    Ok(seen)
}

pub fn archive_path(raw: &[u8]) -> Result<PathBuf> {
    let raw = std::str::from_utf8(raw)?;
    let raw = raw.strip_prefix("./").unwrap_or(raw).trim_end_matches('/');
    let path = PathBuf::from(raw);
    safe_relative(&path)?;
    Ok(path)
}

pub fn safe_link(path: &Path, target: &str) -> Result<()> {
    if target.is_empty()
        || target.starts_with(['/', '\\'])
        || target.contains(['\\', ':'])
        || target.chars().any(char::is_control)
    {
        return Err("unsafe absolute or nonportable package symlink target".into());
    }
    let mut depth = path
        .parent()
        .map_or(0, |parent| parent.components().count());
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." if depth > 0 => depth -= 1,
            ".." => return Err("package symlink escapes its payload root".into()),
            _ => depth += 1,
        }
    }
    Ok(())
}

fn validate_universal_prefix(header: &[u8], length: u64) -> Result<()> {
    if header.len() < 48 {
        return Err("updater executable is truncated".into());
    }
    let size = match u32::from_be_bytes(header[..4].try_into()?) {
        0xcafebabe => 20usize,
        0xcafebabf => 32usize,
        _ => return Err("updater tar must contain universal Mach-O GUI and CLI binaries".into()),
    };
    let count = u32::from_be_bytes(header[4..8].try_into()?) as usize;
    if count != 2 || header.len() < 8 + count * size {
        return Err("updater executable is missing one universal slice".into());
    }
    let mut cpus = Vec::new();
    for index in 0..count {
        let start = 8 + index * size;
        cpus.push(u32::from_be_bytes(header[start..start + 4].try_into()?));
        let (offset, bytes) = if size == 20 {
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
        if bytes < 32
            || offset < (8 + count * size) as u64
            || offset.checked_add(bytes).is_none_or(|end| end > length)
        {
            return Err("updater universal slice lies outside its executable".into());
        }
    }
    cpus.sort();
    if cpus != [0x0100_0007, 0x0100_000c] {
        return Err("updater executable lacks x86_64/arm64".into());
    }
    Ok(())
}

pub fn squashfs_offset(path: &Path) -> Result<u64> {
    validate_magic(path, Some(Format::AppImage))?;
    let length = regular(path)?.len();
    // Type-2 runtimes are small. Bound the search and validate a complete v4
    // superblock instead of executing the AppImage's embedded runtime.
    let mut bytes = Vec::new();
    File::open(path)?
        .take(32 * 1024 * 1024 + 96)
        .read_to_end(&mut bytes)?;
    for (offset, header) in bytes.windows(96).enumerate() {
        if &header[..4] != b"hsqs" || offset < 64 {
            continue;
        }
        let block = u32::from_le_bytes(header[12..16].try_into()?);
        let log = u16::from_le_bytes(header[22..24].try_into()?);
        let compression = u16::from_le_bytes(header[20..22].try_into()?);
        let used = u64::from_le_bytes(header[40..48].try_into()?);
        if u32::from_le_bytes(header[4..8].try_into()?) > 0
            && (4096..=1024 * 1024).contains(&block)
            && block.is_power_of_two()
            && block.trailing_zeros() == u32::from(log)
            && (1..=6).contains(&compression)
            && &header[28..32] == b"\x04\0\0\0"
            && used >= 96
            && (offset as u64)
                .checked_add(used)
                .is_some_and(|end| end <= length)
        {
            return Ok(offset as u64);
        }
    }
    Err("AppImage has no valid bounded SquashFS v4 payload".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::render_info;

    fn release() -> ReleaseConfig {
        serde_json::from_str(include_str!("../../packaging/release.json")).unwrap()
    }

    fn universal() -> Vec<u8> {
        let mut bytes = vec![0; 128];
        bytes[..4].copy_from_slice(&0xcafebabeu32.to_be_bytes());
        bytes[4..8].copy_from_slice(&2u32.to_be_bytes());
        for (start, cpu, offset) in [(8, 0x0100_0007u32, 64u32), (28, 0x0100_000cu32, 96u32)] {
            bytes[start..start + 4].copy_from_slice(&cpu.to_be_bytes());
            bytes[start + 8..start + 12].copy_from_slice(&offset.to_be_bytes());
            bytes[start + 12..start + 16].copy_from_slice(&32u32.to_be_bytes());
        }
        bytes
    }

    fn append(builder: &mut tar::Builder<Vec<u8>>, path: &str, bytes: &[u8], mode: u32) {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(mode);
        header.set_cksum();
        builder.append_data(&mut header, path, bytes).unwrap();
    }

    #[test]
    fn mac_updater_tar_has_one_app_root_both_universal_binaries_and_matching_version() {
        let release = release();
        let version = semver::Version::parse("1.0.0").unwrap();
        let mut archive = tar::Builder::new(Vec::new());
        for (index, path) in required_paths(&release, Target::MacUniversal)
            .iter()
            .enumerate()
        {
            let bytes = if index < 2 {
                universal()
            } else if path.ends_with("Contents/Info.plist") {
                render_info(&release, &version).unwrap().into_bytes()
            } else {
                b"fixture".to_vec()
            };
            append(
                &mut archive,
                path.to_str().unwrap(),
                &bytes,
                if index < 2 { 0o755 } else { 0o644 },
            );
        }
        let bytes = archive.into_inner().unwrap();
        inspect_mac_tar(bytes.as_slice(), &release, &version).unwrap();
        assert!(inspect_mac_tar(
            bytes.as_slice(),
            &release,
            &semver::Version::parse("2.0.0").unwrap()
        )
        .is_err());
        let mut archive = tar::Builder::new(Vec::new());
        append(&mut archive, "extra-file", b"bad", 0o644);
        assert!(
            inspect_mac_tar(archive.into_inner().unwrap().as_slice(), &release, &version).is_err()
        );
    }

    #[test]
    fn duplicate_missing_or_unsafe_archive_paths_fail_closed() {
        for raw in [
            b"../escape".as_slice(),
            b"/absolute",
            b"PDF Compressor.app/../escape",
            b"C:\\escape",
        ] {
            assert!(archive_path(raw).is_err());
        }
        let mut archive = tar::Builder::new(Vec::new());
        append(&mut archive, "file", b"first", 0o644);
        append(&mut archive, "file", b"last", 0o644);
        assert!(inspect_plain_tar(archive.into_inner().unwrap().as_slice()).is_err());
        let mut archive = tar::Builder::new(Vec::new());
        append(
            &mut archive,
            "PDF Compressor.app/Contents/Info.plist",
            b"wrong",
            0o644,
        );
        assert!(inspect_mac_tar(
            archive.into_inner().unwrap().as_slice(),
            &release(),
            &semver::Version::parse("1.0.0").unwrap()
        )
        .is_err());
        assert!(safe_link(Path::new("usr/lib/libexample.so"), "../../../etc/escape").is_err());
        safe_link(Path::new("usr/lib/libexample.so"), "libexample.so.1").unwrap();
    }

    #[test]
    fn appimage_offset_is_found_without_running_any_code() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("fixture.AppImage");
        let mut bytes = vec![0; 512];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes[8..11].copy_from_slice(b"AI\x02");
        let offset = 128;
        let header = &mut bytes[offset..offset + 96];
        header[..4].copy_from_slice(b"hsqs");
        header[4..8].copy_from_slice(&4u32.to_le_bytes());
        header[12..16].copy_from_slice(&4096u32.to_le_bytes());
        header[20..22].copy_from_slice(&1u16.to_le_bytes());
        header[22..24].copy_from_slice(&12u16.to_le_bytes());
        header[28..32].copy_from_slice(b"\x04\0\0\0");
        header[40..48].copy_from_slice(&96u64.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        assert_eq!(squashfs_offset(&path).unwrap(), 128);
        bytes[offset + 28] = 3;
        std::fs::write(&path, bytes).unwrap();
        assert!(squashfs_offset(&path).is_err());
    }
}
