use serde::Serialize;

use crate::Result;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Target {
    LinuxX64,
    LinuxArm64,
    WindowsX64,
    MacX64,
    MacArm64,
    MacUniversal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Deb,
    AppImage,
    Nsis,
    Dmg,
    AppTar,
}

impl Target {
    pub fn host() -> Result<Self> {
        match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "x86_64") => Ok(Self::LinuxX64),
            ("linux", "aarch64") => Ok(Self::LinuxArm64),
            ("windows", "x86_64") => Ok(Self::WindowsX64),
            ("macos", "x86_64") => Ok(Self::MacX64),
            ("macos", "aarch64") => Ok(Self::MacArm64),
            _ => Err("this host has no supported desktop release target; specify --target".into()),
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "x86_64-unknown-linux-gnu" => Ok(Self::LinuxX64),
            "aarch64-unknown-linux-gnu" => Ok(Self::LinuxArm64),
            "x86_64-pc-windows-msvc" => Ok(Self::WindowsX64),
            "x86_64-apple-darwin" => Ok(Self::MacX64),
            "aarch64-apple-darwin" => Ok(Self::MacArm64),
            "universal-apple-darwin" => Ok(Self::MacUniversal),
            _ => Err(format!("unsupported desktop target {value:?}").into()),
        }
    }

    pub fn triple(self) -> &'static str {
        match self {
            Self::LinuxX64 => "x86_64-unknown-linux-gnu",
            Self::LinuxArm64 => "aarch64-unknown-linux-gnu",
            Self::WindowsX64 => "x86_64-pc-windows-msvc",
            Self::MacX64 => "x86_64-apple-darwin",
            Self::MacArm64 => "aarch64-apple-darwin",
            Self::MacUniversal => "universal-apple-darwin",
        }
    }

    pub fn os(self) -> &'static str {
        match self {
            Self::LinuxX64 | Self::LinuxArm64 => "linux",
            Self::WindowsX64 => "windows",
            Self::MacX64 | Self::MacArm64 | Self::MacUniversal => "macos",
        }
    }

    pub fn arch(self) -> &'static str {
        match self {
            Self::LinuxX64 | Self::WindowsX64 | Self::MacX64 => "x86_64",
            Self::LinuxArm64 | Self::MacArm64 => "aarch64",
            Self::MacUniversal => "universal",
        }
    }

    pub fn deb_arch(self) -> Result<&'static str> {
        match self {
            Self::LinuxX64 => Ok("amd64"),
            Self::LinuxArm64 => Ok("arm64"),
            _ => Err("Debian architecture is only defined for Linux targets".into()),
        }
    }

    pub fn build_targets(self) -> Vec<Self> {
        if self == Self::MacUniversal {
            vec![Self::MacX64, Self::MacArm64]
        } else {
            vec![self]
        }
    }

    pub fn executable_suffix(self) -> &'static str {
        if self == Self::WindowsX64 {
            ".exe"
        } else {
            ""
        }
    }

    pub fn formats(self, selected: Option<Format>) -> Result<Vec<Format>> {
        let formats = match self {
            Self::LinuxX64 | Self::LinuxArm64 => vec![Format::Deb, Format::AppImage],
            Self::WindowsX64 => vec![Format::Nsis],
            Self::MacUniversal => vec![Format::AppTar, Format::Dmg],
            Self::MacX64 | Self::MacArm64 => {
                return Err("macOS release bundles require --target universal-apple-darwin; native slices can be built/staged separately".into());
            }
        };
        match selected {
            Some(format) if formats.contains(&format) => Ok(vec![format]),
            Some(format) => Err(format!(
                "{} is not a bundle format for {}",
                format.name(),
                self.triple()
            )
            .into()),
            None => Ok(formats),
        }
    }
}

impl Format {
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "deb" => Ok(Self::Deb),
            "appimage" => Ok(Self::AppImage),
            "nsis" => Ok(Self::Nsis),
            "dmg" => Ok(Self::Dmg),
            "app-tar" => Ok(Self::AppTar),
            _ => Err(format!("unsupported bundle format {value:?}").into()),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Deb => "deb",
            Self::AppImage => "appimage",
            Self::Nsis => "nsis",
            Self::Dmg => "dmg",
            Self::AppTar => "app-tar",
        }
    }

    pub fn asset_name(self, product: &str, version: &str, target: Target) -> Result<String> {
        // Preserve existing release asset names so an explicitly authorized
        // native release replaces old installers rather than adding duplicates.
        // These names are unrelated to the installed executable/package names.
        let prefix = product.replace(' ', ".");
        let name = match self {
            Self::Deb => format!("{prefix}_{version}_{}.deb", target.deb_arch()?),
            Self::AppImage => format!("{prefix}_{version}_{}.AppImage", target.deb_arch()?),
            Self::Nsis => format!("{prefix}_{version}_x64-setup.exe"),
            Self::Dmg => format!("{prefix}_{version}_universal.dmg"),
            Self::AppTar => format!("{prefix}.app.tar.gz"),
        };
        Ok(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_paths_only_use_allowlisted_real_triples() {
        for target in [
            Target::LinuxX64,
            Target::LinuxArm64,
            Target::WindowsX64,
            Target::MacX64,
            Target::MacArm64,
            Target::MacUniversal,
        ] {
            assert_eq!(Target::parse(target.triple()).unwrap(), target);
            assert!(!target.triple().contains('/'));
        }
        for value in [
            "../release/app",
            "x86_64-unknown-linux-musl",
            "universal-apple-darwin/../../app",
            "",
        ] {
            assert!(Target::parse(value).is_err());
        }
        assert_eq!(
            Target::MacUniversal.build_targets(),
            vec![Target::MacX64, Target::MacArm64]
        );
    }

    #[test]
    fn fixed_artifact_names_and_formats_match_native_layouts() {
        assert_eq!(
            Format::Deb
                .asset_name("PDF Compressor", "1.0.0", Target::LinuxX64)
                .unwrap(),
            "PDF.Compressor_1.0.0_amd64.deb"
        );
        assert_eq!(
            Format::Nsis
                .asset_name("PDF Compressor", "1.0.0", Target::WindowsX64)
                .unwrap(),
            "PDF.Compressor_1.0.0_x64-setup.exe"
        );
        assert_eq!(
            Format::AppTar
                .asset_name("PDF Compressor", "1.0.0", Target::MacUniversal)
                .unwrap(),
            "PDF.Compressor.app.tar.gz"
        );
        assert!(Target::LinuxX64.formats(Some(Format::Nsis)).is_err());
        assert!(Target::MacArm64.formats(Some(Format::Dmg)).is_err());
    }
}
