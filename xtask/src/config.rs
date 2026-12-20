use std::fs;
use std::path::{Path, PathBuf};

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::fsutil::{canonical_path, regular, safe_relative, Storage};
use crate::target::{Format, Target};
use crate::{tools, Result};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseConfig {
    pub product_name: String,
    pub identifier: String,
    pub binary_name: String,
    pub cli_binary_name: String,
    pub windows_installed_binary: String,
    pub linux_package_name: String,
    pub updater_public_key: String,
    pub releases_url: String,
    pub update_manifest_url: String,
    pub homepage: String,
    pub minimum_macos_version: String,
}

#[derive(Debug, Deserialize)]
pub struct Metadata {
    pub workspace_root: PathBuf,
    pub target_directory: PathBuf,
    pub packages: Vec<CargoPackage>,
}

#[derive(Debug, Deserialize)]
pub struct CargoPackage {
    pub name: String,
    pub version: String,
    pub manifest_path: PathBuf,
    pub targets: Vec<CargoTarget>,
}

#[derive(Debug, Deserialize)]
pub struct CargoTarget {
    pub name: String,
    pub kind: Vec<String>,
}

#[derive(Debug)]
pub struct Context {
    pub workspace: PathBuf,
    pub storage: Storage,
    pub release: ReleaseConfig,
    pub version: Version,
}

impl Context {
    pub fn load() -> Result<Self> {
        let workspace = canonical_path(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .ok_or("xtask has no workspace parent")?,
        )?;
        let metadata: Metadata = serde_json::from_slice(
            &tools::capture(
                tools::command("cargo", &workspace)
                    .args([
                        "metadata",
                        "--locked",
                        "--no-deps",
                        "--format-version",
                        "1",
                        "--manifest-path",
                    ])
                    .arg(workspace.join("Cargo.toml")),
                "Read locked Cargo workspace metadata",
            )?
            .stdout,
        )?;
        if canonical_path(&metadata.workspace_root)? != workspace {
            return Err("cargo metadata resolved a different workspace".into());
        }
        #[derive(Deserialize)]
        struct NodePackage {
            version: String,
        }
        let package: NodePackage =
            serde_json::from_slice(&fs::read(workspace.join("package.json"))?)?;
        let version = canonical_version(&package.version)?;
        let release: ReleaseConfig =
            serde_json::from_slice(&fs::read(workspace.join("packaging/release.json"))?)?;
        release.validate()?;
        validate_packages(&metadata, &workspace, &release, &version)?;
        let storage = Storage::new(&metadata.target_directory)?;
        Ok(Self {
            workspace,
            storage,
            release,
            version,
        })
    }

    pub fn version_text(&self) -> String {
        self.version.to_string()
    }

    pub fn bin_dir(&self, target: Target) -> PathBuf {
        self.storage.target.join(target.triple()).join("release")
    }

    pub fn binary(&self, target: Target, cli: bool) -> PathBuf {
        let name = if cli {
            &self.release.cli_binary_name
        } else {
            &self.release.binary_name
        };
        self.bin_dir(target)
            .join(format!("{name}{}", target.executable_suffix()))
    }

    pub fn stage_dir(&self, target: Target) -> PathBuf {
        self.storage.root.join("stage").join(target.triple())
    }

    pub fn dist_dir(&self) -> PathBuf {
        self.storage.root.join("dist")
    }

    pub fn asset_name(&self, target: Target, format: Format) -> Result<String> {
        format.asset_name(&self.release.product_name, &self.version_text(), target)
    }

    pub fn paths(&self, target: Target) -> Result<serde_json::Value> {
        let builds: Vec<_> = target
            .build_targets()
            .into_iter()
            .map(|target| {
                serde_json::json!({
                    "target": target.triple(),
                    "binary_directory": self.bin_dir(target),
                    "gui_binary": self.binary(target, false),
                    "cli_binary": self.binary(target, true),
                })
            })
            .collect();
        let formats = target.formats(None).unwrap_or_default();
        let assets: Vec<_> = formats
            .into_iter()
            .map(|format| self.asset_name(target, format))
            .collect::<Result<_>>()?;
        Ok(serde_json::json!({
            "workspace_root": self.workspace,
            "version": self.version_text(),
            "target": target.triple(),
            "target_directory": self.storage.target,
            "work_directory": self.storage.root,
            "stage_directory": self.stage_dir(target),
            "dist_directory": self.dist_dir(),
            "builds": builds,
            "assets": assets,
        }))
    }
}

impl ReleaseConfig {
    pub fn validate(&self) -> Result<()> {
        component(&self.product_name)?;
        for name in [
            &self.binary_name,
            &self.cli_binary_name,
            &self.windows_installed_binary,
            &self.linux_package_name,
        ] {
            component(name)?;
            if !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
            {
                return Err(format!("binary/package name is not portable: {name:?}").into());
            }
        }
        // Desktop integration and the deliberately stable Windows installer
        // contract use these names. Configuration drift must fail, not silently
        // produce a menu or an updater that invokes a nonexistent executable.
        if self.binary_name != "pdf-compressor"
            || self.cli_binary_name != "pdf-compressor-cli"
            || self.windows_installed_binary != "app.exe"
            || self.linux_package_name != "pdf-compressor"
        {
            return Err(
                "release.json binary names do not match the GPUI installation contract".into(),
            );
        }
        if self.identifier.is_empty()
            || self.identifier.starts_with('.')
            || self.identifier.ends_with('.')
            || self.identifier.contains("..")
            || !self
                .identifier
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
        {
            return Err("release identifier must be a reverse-DNS identifier".into());
        }
        for url in [
            &self.releases_url,
            &self.update_manifest_url,
            &self.homepage,
        ] {
            https_url(url)?;
        }
        if self.updater_public_key.trim().is_empty() {
            return Err("release updater public key is empty".into());
        }
        let parts: Vec<_> = self.minimum_macos_version.split('.').collect();
        if !(2..=3).contains(&parts.len())
            || parts
                .iter()
                .any(|part| part.is_empty() || part.parse::<u16>().is_err())
        {
            return Err("minimum_macos_version must be a numeric major.minor[.patch]".into());
        }
        Ok(())
    }

    pub fn app_name(&self) -> String {
        format!("{}.app", self.product_name)
    }
}

pub fn canonical_version(raw: &str) -> Result<Version> {
    let version = Version::parse(raw)?;
    if version.to_string() != raw {
        return Err("package.json version is not canonical SemVer".into());
    }
    Ok(version)
}

pub fn validate_tag(tag: &str, version: &Version) -> Result<()> {
    if tag != format!("v{version}") {
        return Err(
            format!("release tag {tag:?} must exactly match v{version} from package.json").into(),
        );
    }
    Ok(())
}

pub fn component(value: &str) -> Result<()> {
    safe_relative(Path::new(value))?;
    if Path::new(value).components().count() != 1
        || value.contains(['"', '*', '?', '<', '>', '|'])
        || value.ends_with([' ', '.'])
        || value.len() > 120
    {
        return Err(format!("not a portable filename component: {value:?}").into());
    }
    Ok(())
}

pub fn https_url(url: &str) -> Result<()> {
    let rest = url
        .strip_prefix("https://")
        .ok_or("release URLs must use HTTPS")?;
    let host = rest.split('/').next().unwrap_or_default();
    if host.is_empty()
        || host.contains(['@', '#', '?', '\\'])
        || url.contains(['#', '\\'])
        || url.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(format!("unsafe release URL {url:?}").into());
    }
    Ok(())
}

fn validate_packages(
    metadata: &Metadata,
    root: &Path,
    release: &ReleaseConfig,
    version: &Version,
) -> Result<()> {
    for (name, binary) in [
        ("pdf-compressor-gui", Some(release.binary_name.as_str())),
        ("pdf-core", Some(release.cli_binary_name.as_str())),
        ("pdf-core-ffi", None),
        ("xtask", None),
    ] {
        let package = metadata
            .packages
            .iter()
            .find(|package| package.name == name)
            .ok_or_else(|| format!("required workspace package {name} is absent"))?;
        regular(&package.manifest_path)?;
        let manifest_path = canonical_path(&package.manifest_path)?;
        if !manifest_path.starts_with(root) || package.version != version.to_string() {
            return Err(format!(
                "workspace package {name} must have version {version} from package.json (found {})",
                package.version
            )
            .into());
        }
        if let Some(binary) = binary {
            if !package
                .targets
                .iter()
                .any(|target| target.name == binary && target.kind.iter().any(|kind| kind == "bin"))
            {
                return Err(
                    format!("Cargo metadata has no binary target {binary} in {name}").into(),
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn release() -> ReleaseConfig {
        serde_json::from_str(include_str!("../../packaging/release.json")).unwrap()
    }

    #[test]
    fn root_version_and_tag_are_canonical_and_exact() {
        let version = canonical_version("1.0.0").unwrap();
        validate_tag("v1.0.0", &version).unwrap();
        for raw in ["v1.0.0", "1.0", "01.0.0", "1.0.0\n", "1.0.0/../../app"] {
            assert!(canonical_version(raw).is_err());
        }
        for tag in ["1.0.0", "v0.99.0", "v1.0.0\n"] {
            assert!(validate_tag(tag, &version).is_err());
        }
        assert_eq!(
            canonical_version("1.0.0-rc.1").unwrap().pre.as_str(),
            "rc.1"
        );
    }

    #[test]
    fn checked_in_release_configuration_has_no_path_or_name_drift() {
        release().validate().unwrap();
        let mut unsafe_config = release();
        unsafe_config.product_name = "../PDF Compressor".into();
        assert!(unsafe_config.validate().is_err());
        unsafe_config = release();
        unsafe_config.windows_installed_binary = "pdf-compressor.exe".into();
        assert!(unsafe_config.validate().is_err());
        unsafe_config = release();
        unsafe_config.homepage = "https://user:password@example.test/app".into();
        assert!(unsafe_config.validate().is_err());
    }
}
