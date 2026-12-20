use std::fs;

use serde::{Deserialize, Serialize};

use crate::cli::BuildPackage;
use crate::config::Context;
use crate::fsutil::sha256;
use crate::stage::validate_binary;
use crate::target::Target;
use crate::{tools, Result};

pub const FEATURES: &str = "jpx,cmyk-cms";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct BuildRecord {
    version: String,
    target: String,
    package: String,
    binary: String,
    profile: String,
    features: String,
    sha256: String,
}

pub fn build(context: &Context, target: Target, selected: BuildPackage) -> Result<()> {
    for target in target.build_targets() {
        for cli in [false, true] {
            if (cli && selected == BuildPackage::Gui) || (!cli && selected == BuildPackage::Cli) {
                continue;
            }
            let package = if cli {
                "pdf-core"
            } else {
                "pdf-compressor-gui"
            };
            let binary = if cli {
                &context.release.cli_binary_name
            } else {
                &context.release.binary_name
            };
            let mut command = tools::command("cargo", &context.workspace);
            command
                .args([
                    "build",
                    "--release",
                    "--locked",
                    "--package",
                    package,
                    "--bin",
                    binary,
                    "--features",
                    FEATURES,
                    "--target",
                    target.triple(),
                    "--target-dir",
                ])
                .arg(&context.storage.target);
            if target.os() == "macos" {
                command.env(
                    "MACOSX_DEPLOYMENT_TARGET",
                    &context.release.minimum_macos_version,
                );
            }
            tools::run(
                &mut command,
                &format!(
                    "Build {binary} for {} with release features",
                    target.triple()
                ),
            )?;
            let path = context.binary(target, cli);
            validate_binary(&path, target)?;
            let record = BuildRecord {
                version: context.version_text(),
                target: target.triple().into(),
                package: package.into(),
                binary: binary.clone(),
                profile: "release".into(),
                features: FEATURES.into(),
                sha256: sha256(&path)?,
            };
            context.storage.write_atomic(
                &record_path(context, target, cli),
                &serde_json::to_vec_pretty(&record)?,
                true,
            )?;
        }
    }
    Ok(())
}

pub fn verify_build(context: &Context, target: Target, cli: bool) -> Result<()> {
    let path = context.binary(target, cli);
    validate_binary(&path, target)?;
    let record_path = record_path(context, target, cli);
    context.storage.check(&record_path)?;
    let record: BuildRecord =
        serde_json::from_slice(&fs::read(&record_path).map_err(|error| {
            format!(
                "missing xtask build record {}: {error}; run xtask build --package {} --target {}",
                record_path.display(),
                if cli { "cli" } else { "gui" },
                target.triple()
            )
        })?)?;
    let binary = if cli {
        &context.release.cli_binary_name
    } else {
        &context.release.binary_name
    };
    let package = if cli {
        "pdf-core"
    } else {
        "pdf-compressor-gui"
    };
    if record.version != context.version_text()
        || record.target != target.triple()
        || record.binary != *binary
        || record.package != package
        || record.profile != "release"
        || record.features != FEATURES
        || record.sha256 != sha256(&path)?
    {
        return Err(format!(
            "stale or modified build for {}; rebuild it with xtask",
            path.display()
        )
        .into());
    }
    Ok(())
}

fn record_path(context: &Context, target: Target, cli: bool) -> std::path::PathBuf {
    context
        .storage
        .root
        .join("build")
        .join(target.triple())
        .join(if cli { "cli.json" } else { "gui.json" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_features_are_not_an_optional_or_legacy_backend_switch() {
        assert_eq!(FEATURES, "jpx,cmyk-cms");
        assert_eq!(Target::MacUniversal.build_targets().len(), 2);
    }
}
