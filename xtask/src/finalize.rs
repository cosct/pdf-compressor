use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use minisign_verify::PublicKey;
use serde::{Deserialize, Serialize};

use crate::archive::{validate_mac_tar, validate_magic};
use crate::bundle::UNSIGNED_MARKER;
use crate::config::{validate_tag, Context, ReleaseConfig};
use crate::fsutil::{entries, regular, sha256};
use crate::signing::{detached_path, existing_signature, public_key, verify_file, Signer};
use crate::target::{Format, Target};
use crate::Result;

#[derive(Clone, Debug)]
pub struct Asset {
    pub name: String,
    pub format: Option<Format>,
    pub keys: Vec<&'static str>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Manifest {
    pub version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pub_date: Option<String>,
    pub platforms: BTreeMap<String, PlatformArtifact>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub struct PlatformArtifact {
    pub url: String,
    pub signature: String,
}

pub fn release_assets(release: &ReleaseConfig, version: &semver::Version) -> Result<Vec<Asset>> {
    let version = version.to_string();
    let asset = |format: Format, target, keys: Vec<&'static str>| -> Result<Asset> {
        Ok(Asset {
            name: format.asset_name(&release.product_name, &version, target)?,
            format: Some(format),
            keys,
        })
    };
    Ok(vec![
        asset(Format::Deb, Target::LinuxX64, vec!["linux-x86_64-deb"])?,
        asset(
            Format::AppImage,
            Target::LinuxX64,
            vec!["linux-x86_64-appimage", "linux-x86_64"],
        )?,
        asset(
            Format::Nsis,
            Target::WindowsX64,
            vec!["windows-x86_64-nsis", "windows-x86_64"],
        )?,
        asset(
            Format::AppTar,
            Target::MacUniversal,
            vec!["darwin-x86_64", "darwin-aarch64"],
        )?,
        asset(Format::Dmg, Target::MacUniversal, vec![])?,
        Asset {
            name: format!("{}_{version}_amd64.pkg.tar.zst", release.linux_package_name),
            format: None,
            keys: vec![],
        },
    ])
}

pub fn finalize(
    context: &Context,
    provided: Option<&Path>,
    tag: &str,
    notes_file: Option<&Path>,
    pub_date: Option<&str>,
    force: bool,
) -> Result<()> {
    validate_tag(tag, &context.version)?;
    if let Some(date) = pub_date {
        validate_date(date)?;
    }
    let notes = notes_file
        .map(|path| -> Result<String> {
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                context.workspace.join(path)
            };
            if regular(&path)?.len() > 1024 * 1024 {
                return Err("release notes exceed 1 MiB".into());
            }
            Ok(fs::read_to_string(path)?)
        })
        .transpose()?;
    let directory = context.storage.assets_dir(&context.workspace, provided)?;
    let assets = release_assets(&context.release, &context.version)?;
    require_assets(&directory, &assets)?;
    for asset in &assets {
        let path = directory.join(&asset.name);
        context.storage.check(&path)?;
        validate_magic(&path, asset.format)?;
        if asset.format == Some(Format::AppTar) {
            validate_mac_tar(context, &path)?;
        }
    }
    // Missing/old assets fail before a private key is even read. Sign immutable
    // snapshots and verify original hashes again before any final metadata write.
    let work = context.storage.temp("finalize-")?;
    let snapshot = work.path().join("snapshot");
    context.storage.ensure_dir(&snapshot, 0o700)?;
    let mut original_hashes = BTreeMap::new();
    for asset in &assets {
        let source = directory.join(&asset.name);
        let before = sha256(&source)?;
        context
            .storage
            .copy(&source, &snapshot.join(&asset.name), 0o600)?;
        if sha256(&snapshot.join(&asset.name))? != before {
            return Err("asset changed while it was copied for signing".into());
        }
        original_hashes.insert(asset.name.clone(), before);
    }
    let key = public_key(&context.release.updater_public_key)?;
    let signer = Signer::from_environment(context)?;
    let mut signatures = BTreeMap::new();
    let mut to_sign = Vec::new();
    for asset in assets.iter().filter(|asset| !asset.keys.is_empty()) {
        let source = directory.join(&asset.name);
        let signature_file = detached_path(&source);
        context.storage.check(&signature_file)?;
        if signature_file.exists() && (!force || signer.is_none()) {
            let encoded = existing_signature(&key, &source)?;
            verify_file(&key, &snapshot.join(&asset.name), &encoded)?;
            signatures.insert(asset.name.clone(), encoded);
        } else if signer.is_some() {
            to_sign.push(snapshot.join(&asset.name));
        } else {
            return Err(format!(
                "missing signature for {}; formal finalize cannot be unsigned",
                asset.name
            )
            .into());
        }
    }
    if !to_sign.is_empty() {
        let signed = signer
            .as_ref()
            .ok_or("no release signer")?
            .sign_many(&to_sign)?;
        for (path, encoded) in to_sign.iter().zip(signed) {
            verify_file(&key, path, &encoded)?;
            signatures.insert(
                path.file_name()
                    .and_then(|name| name.to_str())
                    .ok_or("non-UTF-8 asset name")?
                    .into(),
                encoded,
            );
        }
    }
    let manifest = make_manifest(
        &context.release,
        &context.version,
        tag,
        &assets,
        &signatures,
        notes,
        pub_date.map(str::to_owned),
    )?;
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    manifest_bytes.push(b'\n');
    context
        .storage
        .write_new(&snapshot.join("latest.json"), &manifest_bytes, 0o644)?;
    let manifest_signature = sign_metadata(
        &key,
        signer.as_ref(),
        &snapshot.join("latest.json"),
        &directory,
    )?;
    let mut generated = BTreeMap::<String, Vec<u8>>::new();
    for (name, encoded) in &signatures {
        generated.insert(format!("{name}.sig"), format!("{encoded}\n").into_bytes());
    }
    generated.insert(
        "latest.json.sig".into(),
        format!("{manifest_signature}\n").into_bytes(),
    );
    for (name, bytes) in &generated {
        context
            .storage
            .write_new(&snapshot.join(name), bytes, 0o644)?;
    }
    generated.insert("latest.json".into(), manifest_bytes);
    let mut hashes = original_hashes.clone();
    for name in generated.keys() {
        hashes.insert(name.clone(), sha256(&snapshot.join(name))?);
    }
    // Checksums cover every fixed release asset (including dmg + Arch zst), the
    // four updater signatures, and the signed manifest. In particular, NEVER
    // create a .pkg.tar.zst.sig: pacman interprets that suffix as OpenPGP. DMG and
    // zst are authenticated by this signed checksum file. Neither sums nor its
    // own .sig can be included recursively in the checksum file.
    let sums = checksum_text(&hashes);
    context
        .storage
        .write_new(&snapshot.join("SHA256SUMS"), sums.as_bytes(), 0o644)?;
    let sums_signature = sign_metadata(
        &key,
        signer.as_ref(),
        &snapshot.join("SHA256SUMS"),
        &directory,
    )?;
    generated.insert("SHA256SUMS".into(), sums.into_bytes());
    generated.insert(
        "SHA256SUMS.sig".into(),
        format!("{sums_signature}\n").into_bytes(),
    );
    for (name, bytes) in &generated {
        let destination = directory.join(name);
        context.storage.check(&destination)?;
        if destination.exists() && !force && fs::read(&destination)? != *bytes {
            return Err(format!(
                "final output already exists with different bytes (use --force): {}",
                destination.display()
            )
            .into());
        }
    }
    for (name, hash) in &original_hashes {
        if sha256(&directory.join(name))? != *hash {
            return Err(format!(
                "release asset {name} changed during signing; no manifest was published"
            )
            .into());
        }
    }
    // Publish latest.json last. Until then there is no new advertised updater
    // manifest even if a write fails part way through the detached outputs.
    for (name, bytes) in generated
        .iter()
        .filter(|(name, _)| name.as_str() != "latest.json")
    {
        publish_bytes(context, &directory.join(name), bytes, force)?;
    }
    publish_bytes(
        context,
        &directory.join("latest.json"),
        &generated["latest.json"],
        force,
    )?;
    for asset in assets.iter().filter(|asset| !asset.keys.is_empty()) {
        existing_signature(&key, &directory.join(&asset.name))?;
    }
    existing_signature(&key, &directory.join("latest.json"))?;
    existing_signature(&key, &directory.join("SHA256SUMS"))?;
    for (name, expected) in &hashes {
        if sha256(&directory.join(name))? != *expected {
            return Err(format!("checksum changed after finalize: {name}").into());
        }
    }
    let marker = directory.join(UNSIGNED_MARKER);
    context.storage.check(&marker)?;
    if marker.exists() {
        regular(&marker)?;
        fs::remove_file(marker)?;
    }
    eprintln!("Finalized {}: four signed updater payloads, six assets covered by signed SHA256SUMS, signed latest.json in {}", context.version, directory.display());
    Ok(())
}

fn sign_metadata(
    key: &PublicKey,
    signer: Option<&Signer>,
    snapshot: &Path,
    source_directory: &Path,
) -> Result<String> {
    let encoded = if let Some(signer) = signer {
        signer.sign(snapshot)?
    } else {
        let path = detached_path(
            &source_directory.join(snapshot.file_name().ok_or("metadata has no filename")?),
        );
        if regular(&path)?.len() > 16 * 1024 {
            return Err("metadata signature is oversized".into());
        }
        fs::read_to_string(&path).map_err(|error| format!("missing signed metadata {}: {error}; formal finalize requires the signing secret or precomputed verified signatures", path.display()))?.trim().to_owned()
    };
    verify_file(key, snapshot, &encoded)?;
    Ok(encoded)
}

fn publish_bytes(context: &Context, path: &Path, bytes: &[u8], force: bool) -> Result<()> {
    if path.exists() && !force && fs::read(path)? == bytes {
        return Ok(());
    }
    context.storage.write_atomic(path, bytes, force)
}

pub fn require_assets(directory: &Path, assets: &[Asset]) -> Result<()> {
    let mut allowed: BTreeSet<String> = [
        "latest.json",
        "latest.json.sig",
        "SHA256SUMS",
        "SHA256SUMS.sig",
        UNSIGNED_MARKER,
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for asset in assets {
        regular(&directory.join(&asset.name))?;
        allowed.insert(asset.name.clone());
        if !asset.keys.is_empty() {
            allowed.insert(format!("{}.sig", asset.name));
        }
    }
    for path in entries(directory)? {
        regular(&path)?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("non-UTF-8 release asset filename")?;
        if !allowed.contains(name) {
            return Err(format!("unexpected release file {name:?}; finalize only accepts the fixed GPUI release inventory").into());
        }
    }
    Ok(())
}

pub fn make_manifest(
    release: &ReleaseConfig,
    version: &semver::Version,
    tag: &str,
    assets: &[Asset],
    signatures: &BTreeMap<String, String>,
    notes: Option<String>,
    pub_date: Option<String>,
) -> Result<Manifest> {
    validate_tag(tag, version)?;
    let mut platforms = BTreeMap::new();
    for asset in assets {
        if asset.keys.is_empty() {
            continue;
        }
        let signature = signatures
            .get(&asset.name)
            .filter(|signature| !signature.trim().is_empty())
            .ok_or_else(|| format!("asset {} has no verified signature", asset.name))?;
        crate::signing::signature(signature)?;
        for target in &asset.keys {
            let entry = PlatformArtifact {
                url: format!(
                    "{}/download/{}/{}",
                    release.releases_url.trim_end_matches('/'),
                    url_segment(tag),
                    url_segment(&asset.name)
                ),
                signature: signature.clone(),
            };
            if platforms.insert((*target).into(), entry).is_some() {
                return Err("duplicate updater platform key".into());
            }
        }
    }
    Ok(Manifest {
        version: version.to_string(),
        notes,
        pub_date,
        platforms,
    })
}

pub fn checksum_text(hashes: &BTreeMap<String, String>) -> String {
    hashes
        .iter()
        .map(|(name, hash)| format!("{hash}  {name}\n"))
        .collect()
}

fn url_segment(value: &str) -> String {
    let mut encoded = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

pub fn validate_date(date: &str) -> Result<()> {
    let bytes = date.as_bytes();
    if bytes.len() != 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes[19] != b'Z'
    {
        return Err("--pub-date must be YYYY-MM-DDTHH:MM:SSZ in UTC".into());
    }
    let number =
        |start, end| -> Result<u32> { Ok(std::str::from_utf8(&bytes[start..end])?.parse()?) };
    let year = number(0, 4)?;
    let month = number(5, 7)?;
    let day = number(8, 10)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 0,
    };
    if !(1970..=9999).contains(&year)
        || day == 0
        || day > days
        || number(11, 13)? > 23
        || number(14, 16)? > 59
        || number(17, 19)? > 59
    {
        return Err("--pub-date has an invalid UTC date/time".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signing::fixtures::TEXT;

    fn release() -> ReleaseConfig {
        serde_json::from_str(include_str!("../../packaging/release.json")).unwrap()
    }

    #[test]
    fn fixed_release_inventory_includes_arch_and_all_native_bundle_formats() {
        let assets = release_assets(&release(), &semver::Version::parse("1.0.0").unwrap()).unwrap();
        assert_eq!(assets.len(), 6);
        assert!(assets
            .iter()
            .any(|asset| asset.name == "pdf-compressor_1.0.0_amd64.pkg.tar.zst"));
        assert!(assets
            .iter()
            .any(|asset| asset.name == "PDF.Compressor_1.0.0_universal.dmg"));
        assert!(!assets.iter().any(|asset| asset.name.contains("tauri")));
    }

    #[test]
    fn updater_target_map_uses_one_universal_tar_and_explicit_linux_windows_formats() {
        let release = release();
        let version = semver::Version::parse("1.0.0").unwrap();
        let assets = release_assets(&release, &version).unwrap();
        let signatures = assets
            .iter()
            .map(|asset| {
                (
                    asset.name.clone(),
                    crate::signing::encode_signature(TEXT).unwrap(),
                )
            })
            .collect();
        let manifest = make_manifest(
            &release,
            &version,
            "v1.0.0",
            &assets,
            &signatures,
            None,
            None,
        )
        .unwrap();
        assert_eq!(manifest.platforms.len(), 7);
        assert_eq!(
            manifest.platforms["darwin-x86_64"],
            manifest.platforms["darwin-aarch64"]
        );
        assert!(manifest.platforms["darwin-aarch64"]
            .url
            .ends_with("PDF.Compressor.app.tar.gz"));
        assert_eq!(
            manifest.platforms["linux-x86_64"],
            manifest.platforms["linux-x86_64-appimage"]
        );
        assert!(manifest.platforms["linux-x86_64-deb"]
            .url
            .ends_with("_amd64.deb"));
        assert_eq!(
            manifest.platforms["windows-x86_64"],
            manifest.platforms["windows-x86_64-nsis"]
        );
        assert!(manifest.platforms["windows-x86_64"]
            .url
            .ends_with("_x64-setup.exe"));
        assert!(make_manifest(
            &release,
            &version,
            "v1.0.0",
            &assets,
            &BTreeMap::new(),
            None,
            None
        )
        .is_err());
    }

    #[test]
    fn finalize_inventory_rejects_missing_assets_and_unknown_legacy_outputs() {
        let directory = tempfile::tempdir().unwrap();
        let assets = release_assets(&release(), &semver::Version::parse("1.0.0").unwrap()).unwrap();
        assert!(require_assets(directory.path(), &assets).is_err());
        // These are inventory-only byte fixtures, never bundle/installer output.
        for asset in &assets {
            fs::write(directory.path().join(&asset.name), b"test").unwrap();
        }
        require_assets(directory.path(), &assets).unwrap();
        fs::write(directory.path().join("old-installer.exe"), b"test").unwrap();
        assert!(require_assets(directory.path(), &assets).is_err());
        fs::remove_file(directory.path().join("old-installer.exe")).unwrap();
        fs::remove_file(
            directory
                .path()
                .join("pdf-compressor_1.0.0_amd64.pkg.tar.zst"),
        )
        .unwrap();
        assert!(require_assets(directory.path(), &assets).is_err());
    }

    #[test]
    fn formal_finalize_missing_assets_never_writes_a_manifest_or_fake_signatures() {
        let target_dir = tempfile::tempdir().unwrap();
        let context = crate::test_context(target_dir.path());
        assert!(finalize(&context, None, "v1.0.0", None, None, false).is_err());
        for name in [
            "latest.json",
            "latest.json.sig",
            "SHA256SUMS",
            "SHA256SUMS.sig",
        ] {
            assert!(!context.dist_dir().join(name).exists());
        }
        assert!(entries(&context.dist_dir()).unwrap().is_empty());
    }

    #[test]
    fn checksums_are_sorted_and_include_all_release_assets() {
        let hashes = BTreeMap::from([
            (
                "pdf-compressor_1.0.0_amd64.pkg.tar.zst".into(),
                "b".repeat(64),
            ),
            ("PDF.Compressor.app.tar.gz".into(), "a".repeat(64)),
        ]);
        let text = checksum_text(&hashes);
        assert!(text.starts_with(&format!("{}  PDF.Compressor.app.tar.gz\n", "a".repeat(64))));
        assert!(text.ends_with("  pdf-compressor_1.0.0_amd64.pkg.tar.zst\n"));
    }

    #[test]
    fn publication_date_validation_is_strict_and_offline() {
        validate_date("2026-12-18T04:00:00Z").unwrap();
        validate_date("2024-02-29T00:00:00Z").unwrap();
        for value in [
            "2026-02-29T00:00:00Z",
            "2026-12-18T24:00:00Z",
            "2026-12-18T00:00:00+00:00",
            "2026-12-18\n00:00:00Z",
        ] {
            assert!(validate_date(value).is_err());
        }
    }
}
