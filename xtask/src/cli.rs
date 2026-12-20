use std::ffi::OsString;
use std::path::PathBuf;

use crate::target::{Format, Target};
use crate::Result;

pub const HELP: &str = "\
Native GPUI release packaging (no webview bundler)

Usage: cargo run --locked -p xtask -- <command> [options]

Commands:
  paths       Print resolved Cargo build/stage/dist paths as JSON
  build       Build GUI, CLI, or both; always release + locked + jpx,cmyk-cms
  stage       Stage already-built binaries and validate the installation layout
  bundle      Package an existing stage and verify each final payload
  package     Build both binaries, stage, bundle, and verify (unsigned locally)
  verify      Verify final bundle payloads without installing or launching the app
  finalize    Require all six release assets, sign, independently verify, and
              write latest.json, detached .sig files, and SHA256SUMS

Options:
  --target <triple>          Default: the xtask host target; mac releases use
                            universal-apple-darwin (both real Rust targets)
  --package <gui|cli|all>    build only; default all
  --format <format>         bundle/package/verify; default all for the target
                            deb, appimage, nsis, dmg, app-tar, all
  --assets-dir <directory>  verify/finalize; default <Cargo target>/xtask/dist
                            Must be a real directory inside <target>/xtask
  --tag <vVERSION>          finalize only; required and must match package.json
  --notes-file <file>       finalize only; UTF-8 release notes
  --pub-date <UTC date>     finalize only; YYYY-MM-DDTHH:MM:SSZ (optional)
  --force                   Explicitly replace this tool's stages/output files
  --help                    Print this help without invoking Cargo metadata

Tool paths may be set with LINUXDEPLOY, APPIMAGETOOL, MAKENSIS, SEVEN_ZIP,
MINISIGN, DPKG_DEB, DPKG_SHLIBDEPS, UNSQUASHFS, HDIUTIL, LIPO, CODESIGN, TAR.
Build/stage/bundle outputs are isolated under Cargo metadata's actual target
 directory. There is no legacy binary fallback. Local bundles are explicitly
 unsigned; only finalize creates updater metadata. finalize accepts minisign
 text or outer-base64 text in TAURI_SIGNING_PRIVATE_KEY (never a key filename),
 and sends TAURI_SIGNING_PRIVATE_KEY_PASSWORD only through a private stdin pipe.
Without a signing secret, existing updater/manifest/checksum .sig files must all
 verify with release.json's fixed public key. The four updater assets use legacy
 outer-base64 .sig files; DMG and Arch zst are covered by signed SHA256SUMS (never
 a .pkg.tar.zst.sig, which pacman would mistake for OpenPGP).
No command installs, uploads, or starts a real update.
";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Help,
    Paths,
    Build,
    Stage,
    Bundle,
    Package,
    Verify,
    Finalize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BuildPackage {
    Gui,
    Cli,
    All,
}

#[derive(Debug)]
pub struct Args {
    pub action: Action,
    pub target: Target,
    pub package: BuildPackage,
    pub format: Option<Format>,
    pub assets_dir: Option<PathBuf>,
    pub tag: Option<String>,
    pub notes_file: Option<PathBuf>,
    pub pub_date: Option<String>,
    pub force: bool,
}

impl Args {
    pub fn parse(values: impl IntoIterator<Item = OsString>) -> Result<Self> {
        let values: Vec<_> = values.into_iter().collect();
        let mut args = Self {
            action: Action::Help,
            target: Target::host()?,
            package: BuildPackage::All,
            format: None,
            assets_dir: None,
            tag: None,
            notes_file: None,
            pub_date: None,
            force: false,
        };
        if values.is_empty()
            || values
                .iter()
                .any(|value| value == "--help" || value == "-h")
        {
            return Ok(args);
        }
        args.action = match text(&values[0])? {
            "help" => return Ok(args),
            "paths" => Action::Paths,
            "build" => Action::Build,
            "stage" => Action::Stage,
            "bundle" => Action::Bundle,
            "package" => Action::Package,
            "verify" => Action::Verify,
            "finalize" => Action::Finalize,
            other => return Err(format!("unknown xtask command {other:?}; use --help").into()),
        };
        let mut seen = std::collections::BTreeSet::new();
        let mut index = 1;
        while index < values.len() {
            let flag = text(&values[index])?;
            if !seen.insert(flag.to_owned()) {
                return Err(format!("duplicate option {flag}").into());
            }
            if flag == "--force" {
                args.force = true;
                index += 1;
                continue;
            }
            let value = values
                .get(index + 1)
                .ok_or_else(|| format!("{flag} needs a value"))?;
            if text(value)?.starts_with("--") {
                return Err(format!("{flag} needs a value").into());
            }
            match flag {
                "--target" => args.target = Target::parse(text(value)?)?,
                "--package" if args.action == Action::Build => {
                    args.package = match text(value)? {
                        "gui" => BuildPackage::Gui,
                        "cli" => BuildPackage::Cli,
                        "all" => BuildPackage::All,
                        other => return Err(format!("unknown build package {other:?}").into()),
                    };
                }
                "--format"
                    if matches!(
                        args.action,
                        Action::Bundle | Action::Package | Action::Verify
                    ) =>
                {
                    args.format = if text(value)? == "all" {
                        None
                    } else {
                        Some(Format::parse(text(value)?)?)
                    };
                }
                "--assets-dir" if matches!(args.action, Action::Finalize | Action::Verify) => {
                    args.assets_dir = Some(PathBuf::from(value));
                }
                "--tag" if args.action == Action::Finalize => {
                    args.tag = Some(text(value)?.to_owned())
                }
                "--notes-file" if args.action == Action::Finalize => {
                    args.notes_file = Some(PathBuf::from(value))
                }
                "--pub-date" if args.action == Action::Finalize => {
                    args.pub_date = Some(text(value)?.to_owned())
                }
                _ => {
                    return Err(format!("unsupported option {flag:?} for {:?}", args.action).into())
                }
            }
            index += 2;
        }
        if args.force && matches!(args.action, Action::Paths | Action::Build | Action::Verify) {
            return Err("--force only applies to stage, bundle, package, and finalize".into());
        }
        if args.action == Action::Finalize && args.tag.is_none() {
            return Err("finalize requires --tag vVERSION".into());
        }
        if matches!(
            args.action,
            Action::Bundle | Action::Package | Action::Verify
        ) {
            args.target.formats(args.format)?;
        }
        Ok(args)
    }
}

fn text(value: &OsString) -> Result<&str> {
    value
        .to_str()
        .ok_or_else(|| "option names and values must be UTF-8".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(values: &[&str]) -> Result<Args> {
        Args::parse(values.iter().map(OsString::from))
    }

    #[test]
    fn independent_gui_and_cli_builds_are_explicit() {
        assert_eq!(
            parse(&["build", "--package", "gui"]).unwrap().package,
            BuildPackage::Gui
        );
        assert_eq!(
            parse(&["build", "--package", "cli"]).unwrap().package,
            BuildPackage::Cli
        );
        assert_eq!(parse(&["package"]).unwrap().package, BuildPackage::All);
    }

    #[test]
    fn rejects_ignored_unknown_and_duplicate_options() {
        assert!(parse(&["stage", "--package", "gui"]).is_err());
        assert!(parse(&["finalize", "--unsigned"]).is_err());
        assert!(parse(&["build", "--target", "../../tmp"]).is_err());
        assert!(parse(&["stage", "--force", "--force"]).is_err());
        assert!(parse(&["finalize"]).is_err());
    }

    #[test]
    fn help_needs_no_workspace_or_signing_key() {
        assert_eq!(parse(&["finalize", "--help"]).unwrap().action, Action::Help);
    }
}
