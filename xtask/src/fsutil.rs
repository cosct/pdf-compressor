use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::{NamedTempFile, TempDir};

use crate::Result;

#[derive(Debug)]
pub struct Storage {
    pub target: PathBuf,
    pub root: PathBuf,
}

pub struct Lock {
    path: PathBuf,
    _file: File,
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Storage {
    pub fn new(target: &Path) -> Result<Self> {
        if !target.is_absolute()
            || target
                .components()
                .any(|part| matches!(part, Component::ParentDir))
        {
            return Err("cargo metadata returned an unsafe target_directory".into());
        }
        fs::create_dir_all(target)?;
        let target = canonical_path(target)?;
        let root = target.join("xtask");
        match fs::symlink_metadata(&root) {
            Ok(metadata) if !metadata.is_dir() || metadata.file_type().is_symlink() => {
                return Err(format!(
                    "isolated output root is not a real directory: {}",
                    root.display()
                )
                .into());
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&root)?,
            Err(error) => return Err(error.into()),
        }
        mode(&root, 0o700)?;
        #[cfg(windows)]
        secure_windows_root(&root)?;
        let storage = Self { target, root };
        storage.ensure_dir(&storage.root.join("tmp"), 0o700)?;
        storage.ensure_dir(&storage.root.join("stage"), 0o700)?;
        storage.ensure_dir(&storage.root.join("dist"), 0o755)?;
        Ok(storage)
    }

    pub fn check(&self, path: &Path) -> Result<()> {
        let relative = path.strip_prefix(&self.root).map_err(|_| {
            format!(
                "output must stay inside {}: {}",
                self.root.display(),
                path.display()
            )
        })?;
        if relative.as_os_str().is_empty() {
            if fs::symlink_metadata(&self.root)?.file_type().is_symlink() {
                return Err("isolated output root became a symlink".into());
            }
            return Ok(());
        }
        safe_relative(relative)?;
        let mut current = self.root.clone();
        if fs::symlink_metadata(&current)?.file_type().is_symlink() {
            return Err("isolated output root became a symlink".into());
        }
        for part in relative.components() {
            current.push(part.as_os_str());
            match fs::symlink_metadata(&current) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(format!(
                        "refusing symlink in managed output: {}",
                        current.display()
                    )
                    .into());
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub fn ensure_dir(&self, path: &Path, permissions: u32) -> Result<()> {
        self.check(path)?;
        let relative = path.strip_prefix(&self.root)?;
        let mut current = self.root.clone();
        for part in relative.components() {
            current.push(part.as_os_str());
            match fs::create_dir(&current) {
                Ok(()) => mode(&current, permissions)?,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    let metadata = fs::symlink_metadata(&current)?;
                    if !metadata.is_dir() || metadata.file_type().is_symlink() {
                        return Err(
                            format!("not a real output directory: {}", current.display()).into(),
                        );
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    pub fn temp(&self, prefix: &str) -> Result<TempDir> {
        let parent = self.root.join("tmp");
        self.check(&parent)?;
        let directory = tempfile::Builder::new().prefix(prefix).tempdir_in(parent)?;
        mode(directory.path(), 0o700)?;
        Ok(directory)
    }

    pub fn lock(&self) -> Result<Lock> {
        let path = self.root.join(".lock");
        self.check(&path)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        private_options(&mut options);
        let mut file = options.open(&path).map_err(|error| format!("cannot acquire {}: {error}; another xtask may be running (remove only a confirmed stale lock)", path.display()))?;
        writeln!(file, "{}", std::process::id())?;
        Ok(Lock { path, _file: file })
    }

    pub fn copy(&self, source: &Path, destination: &Path, permissions: u32) -> Result<()> {
        regular(source)?;
        self.check(destination)?;
        self.ensure_dir(
            destination
                .parent()
                .ok_or("copy destination has no parent")?,
            0o755,
        )?;
        let mut input = File::open(source)?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(destination)?;
        std::io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        mode(destination, permissions)?;
        Ok(())
    }

    pub fn copy_tree(&self, source: &Path, destination: &Path) -> Result<()> {
        let metadata = fs::symlink_metadata(source)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(
                format!("copy source is not a real directory: {}", source.display()).into(),
            );
        }
        self.ensure_dir(destination, 0o755)?;
        for entry in entries(source)? {
            let metadata = fs::symlink_metadata(&entry)?;
            let destination =
                destination.join(entry.file_name().ok_or("source entry has no name")?);
            if metadata.is_dir() && !metadata.file_type().is_symlink() {
                self.copy_tree(&entry, &destination)?;
            } else if metadata.is_file() && !metadata.file_type().is_symlink() {
                self.copy(&entry, &destination, file_mode(&metadata))?;
            } else {
                return Err(
                    format!("refusing nonregular staging input: {}", entry.display()).into(),
                );
            }
        }
        Ok(())
    }

    pub fn write_new(&self, path: &Path, data: &[u8], permissions: u32) -> Result<()> {
        self.check(path)?;
        self.ensure_dir(path.parent().ok_or("output file has no parent")?, 0o755)?;
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        private_options(&mut options);
        let mut file = options.open(path)?;
        file.write_all(data)?;
        file.sync_all()?;
        mode(path, permissions)?;
        Ok(())
    }

    pub fn publish(&self, source: &Path, destination: &Path, force: bool) -> Result<()> {
        self.check(source)?;
        regular(source)?;
        self.check(destination)?;
        self.ensure_dir(destination.parent().ok_or("output has no parent")?, 0o755)?;
        if destination.exists() {
            regular(destination)?;
            if !force {
                return Err(format!(
                    "output already exists (use --force to replace): {}",
                    destination.display()
                )
                .into());
            }
        }
        // A no-clobber link is atomic even if another process creates the name
        // after our check. All sources live on the same target-local filesystem.
        // Rust's std::fs::rename atomically replaces regular files on both Unix
        // and Windows (SetFileInformationByHandle/MoveFileExW), so never delete
        // destination before renaming.
        if force {
            fs::rename(source, destination)?;
        } else {
            fs::hard_link(source, destination)?;
            fs::remove_file(source)?;
        }
        Ok(())
    }

    pub fn write_atomic(&self, destination: &Path, data: &[u8], force: bool) -> Result<()> {
        self.check(destination)?;
        self.ensure_dir(destination.parent().ok_or("output has no parent")?, 0o755)?;
        if destination.exists() {
            regular(destination)?;
            if !force {
                return Err(format!(
                    "output already exists (use --force to replace): {}",
                    destination.display()
                )
                .into());
            }
        }
        let mut file = NamedTempFile::new_in(self.root.join("tmp"))?;
        file.write_all(data)?;
        file.as_file().sync_all()?;
        mode(file.path(), 0o644)?;
        // Close the handle before persisting so Windows does not reject replace
        // due to an open handle, and let tempfile clear FILE_ATTRIBUTE_TEMPORARY
        // and perform atomic MoveFileExW.
        let temp_path = file.into_temp_path();
        if force {
            temp_path
                .persist(destination)
                .map_err(|error| error.error)?;
        } else {
            temp_path
                .persist_noclobber(destination)
                .map_err(|error| error.error)?;
        }
        Ok(())
    }

    pub fn assets_dir(&self, workspace: &Path, provided: Option<&Path>) -> Result<PathBuf> {
        let path = match provided {
            Some(path) if path.is_absolute() => strip_windows_verbatim(path),
            Some(path) => workspace.join(path),
            None => self.root.join("dist"),
        };
        if path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(format!("unsafe asset directory path: {}", path.display()).into());
        }
        let metadata = fs::symlink_metadata(&path)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(format!(
                "asset directory is not a real directory: {}",
                path.display()
            )
            .into());
        }
        let canonical_root = canonical_path(&self.root)?;
        // Reject any symlink inside the managed output root even if it loops
        // back inside the root; allow host-level root aliases above the root
        // (such as macOS /tmp -> /private/tmp or /var -> /private/var).
        let mut cursor = path.as_path();
        while let Some(parent) = cursor.parent() {
            if fs::symlink_metadata(cursor)?.file_type().is_symlink()
                && !parent.as_os_str().is_empty()
                && canonical_path(parent)?.starts_with(&canonical_root)
            {
                return Err(
                    format!("refusing symlink in managed output: {}", cursor.display()).into(),
                );
            }
            if parent == cursor {
                break;
            }
            cursor = parent;
        }
        let canonical = canonical_path(&path)?;
        if !canonical.starts_with(&canonical_root) {
            return Err(format!(
                "output must stay inside {}: {}",
                self.root.display(),
                path.display()
            )
            .into());
        }
        self.check(&canonical)?;
        Ok(canonical)
    }
}

pub fn strip_windows_verbatim(path: &Path) -> PathBuf {
    if let Some(raw) = path.to_str() {
        if let Some(rest) = raw.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            let bytes = rest.as_bytes();
            if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
                return PathBuf::from(rest);
            }
        }
        return path.to_path_buf();
    }
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        let wide: Vec<u16> = path.as_os_str().encode_wide().collect();
        const UNC_PREFIX: &[u16] = &[
            b'\\' as u16,
            b'\\' as u16,
            b'?' as u16,
            b'\\' as u16,
            b'U' as u16,
            b'N' as u16,
            b'C' as u16,
            b'\\' as u16,
        ];
        const VERBATIM_PREFIX: &[u16] = &[b'\\' as u16, b'\\' as u16, b'?' as u16, b'\\' as u16];
        if let Some(rest) = wide.strip_prefix(UNC_PREFIX) {
            let mut normalized = vec![b'\\' as u16, b'\\' as u16];
            normalized.extend_from_slice(rest);
            return PathBuf::from(OsString::from_wide(&normalized));
        }
        if let Some(rest) = wide.strip_prefix(VERBATIM_PREFIX) {
            if rest.len() >= 2
                && rest[0] <= 0x7f
                && (rest[0] as u8).is_ascii_alphabetic()
                && rest[1] == b':' as u16
            {
                return PathBuf::from(OsString::from_wide(rest));
            }
        }
    }
    path.to_path_buf()
}

pub fn canonical_path(path: &Path) -> Result<PathBuf> {
    Ok(strip_windows_verbatim(&path.canonicalize()?))
}

#[cfg(any(windows, test))]
fn parse_whoami_sid(stdout: &[u8]) -> Result<String> {
    let output = String::from_utf8_lossy(stdout);
    let line = output
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .ok_or("missing Windows SID")?
        .trim();
    let (_, raw_sid) = line.rsplit_once(',').ok_or("missing Windows SID")?;
    let sid = raw_sid.trim().trim_matches('"');
    let Some(rest) = sid.strip_prefix("S-1-") else {
        return Err("invalid current Windows SID".into());
    };
    if rest.is_empty()
        || !rest
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err("invalid current Windows SID".into());
    }
    Ok(sid.to_owned())
}

#[cfg(windows)]
fn secure_windows_root(root: &Path) -> Result<()> {
    // chmod has no DACL semantics on Windows. Restrict the one managed root
    // with native tools so newly created stages, snapshots, and key files inherit
    // current-user access, not permissions from a shared Cargo target folder.
    use std::process::{Command, Stdio};
    let identity = Command::new("whoami")
        .args(["/user", "/fo", "csv", "/nh"])
        .env_remove("TAURI_SIGNING_PRIVATE_KEY")
        .env_remove("TAURI_SIGNING_PRIVATE_KEY_PASSWORD")
        .stdin(Stdio::null())
        .output()?;
    if !identity.status.success() {
        return Err("cannot determine the current Windows SID".into());
    }
    let sid = parse_whoami_sid(&identity.stdout)?;
    let permissions = Command::new("icacls")
        .arg(root)
        .args(["/inheritance:r", "/grant:r"])
        .arg(format!("*{sid}:(OI)(CI)F"))
        .env_remove("TAURI_SIGNING_PRIVATE_KEY")
        .env_remove("TAURI_SIGNING_PRIVATE_KEY_PASSWORD")
        .stdin(Stdio::null())
        .output()?;
    if !permissions.status.success() {
        return Err("cannot restrict the Windows xtask output directory ACL".into());
    }
    Ok(())
}

pub fn safe_relative(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() {
        return Err("empty relative path".into());
    }
    for part in path.components() {
        match part {
            Component::Normal(value) => {
                let text = value.to_str().ok_or("non-UTF-8 payload path")?;
                if text.is_empty()
                    || text.contains(['\\', ':'])
                    || text.chars().any(char::is_control)
                {
                    return Err(format!("unsafe portable path component {text:?}").into());
                }
            }
            _ => return Err(format!("unsafe relative path {}", path.display()).into()),
        }
    }
    Ok(())
}

pub fn regular(path: &Path) -> Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("required file {}: {error}", path.display()))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(format!("required file is not a regular file: {}", path.display()).into());
    }
    Ok(metadata)
}

pub fn entries(path: &Path) -> Result<Vec<PathBuf>> {
    let mut entries = fs::read_dir(path)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort();
    Ok(entries)
}

pub fn sha256(path: &Path) -> Result<String> {
    regular(path)?;
    let mut file = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

pub fn mode(path: &Path, permissions: u32) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(permissions))?;
    }
    #[cfg(not(unix))]
    let _ = (path, permissions);
    Ok(())
}

pub fn executable(metadata: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        true
    }
}

fn file_mode(metadata: &fs::Metadata) -> u32 {
    if executable(metadata) {
        0o755
    } else {
        0o644
    }
}

fn private_options(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = options;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_cannot_escape_output_root_or_use_windows_prefixes() {
        let target = tempfile::tempdir().unwrap();
        let storage = Storage::new(target.path()).unwrap();
        for value in [
            "../outside",
            "stage/../../outside",
            "/tmp/outside",
            "C:\\outside",
            "stage/name\nfile",
        ] {
            assert!(storage.check(&storage.root.join(value)).is_err(), "{value}");
        }
        assert!(storage.check(&target.path().join("outside")).is_err());
        assert!(storage
            .check(
                &storage
                    .root
                    .join("stage/PDF Compressor.app/Contents/MacOS/pdf-compressor")
            )
            .is_ok());
    }

    #[test]
    fn outputs_refuse_overwrite_without_explicit_force() {
        let target = tempfile::tempdir().unwrap();
        let storage = Storage::new(target.path()).unwrap();
        let destination = storage.root.join("dist/artifact");
        storage.write_atomic(&destination, b"old", false).unwrap();
        assert!(storage.write_atomic(&destination, b"new", false).is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"old");
        storage.write_atomic(&destination, b"new", true).unwrap();
        assert_eq!(fs::read(&destination).unwrap(), b"new");
        assert_eq!(
            sha256(&destination).unwrap(),
            "11507a0e2f5e69d5dfa40a62a1bd7b6ee57e6bcd85c67c9b8431b36fff21c437"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_never_redirect_writes_or_output_roots() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let target = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let storage = Storage::new(target.path()).unwrap();
        symlink(outside.path(), storage.root.join("dist/escape")).unwrap();
        assert!(storage
            .write_new(&storage.root.join("dist/escape/file"), b"bad", 0o644)
            .is_err());
        assert!(!outside.path().join("file").exists());
        assert_eq!(
            fs::metadata(&storage.root).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let other_target = tempfile::tempdir().unwrap();
        symlink(outside.path(), other_target.path().join("xtask")).unwrap();
        assert!(Storage::new(other_target.path()).is_err());
    }

    #[test]
    fn lock_is_exclusive_and_released_on_drop() {
        let target = tempfile::tempdir().unwrap();
        let storage = Storage::new(target.path()).unwrap();
        let lock = storage.lock().unwrap();
        assert!(storage.lock().is_err());
        drop(lock);
        assert!(storage.lock().is_ok());
    }

    #[test]
    fn strip_windows_verbatim_normalizes_drive_and_unc_paths() {
        assert_eq!(
            strip_windows_verbatim(Path::new(r"\\?\C:\Users\ci\repo")),
            PathBuf::from(r"C:\Users\ci\repo")
        );
        assert_eq!(
            strip_windows_verbatim(Path::new(r"\\?\UNC\server\share\dir")),
            PathBuf::from(r"\\server\share\dir")
        );
        assert_eq!(
            strip_windows_verbatim(Path::new(r"C:\Users\ci\repo")),
            PathBuf::from(r"C:\Users\ci\repo")
        );
        assert_eq!(
            strip_windows_verbatim(Path::new(r"\\?\Volume{1234}\foo")),
            PathBuf::from(r"\\?\Volume{1234}\foo")
        );
        assert_eq!(
            strip_windows_verbatim(Path::new("/tmp/normal")),
            PathBuf::from("/tmp/normal")
        );
    }

    #[test]
    fn parse_whoami_sid_tolerates_non_utf8_username_and_rejects_malformed_sids() {
        assert_eq!(
            parse_whoami_sid(
                b"\"DESKTOP\\alice\",\"S-1-5-21-3623811015-3361044348-30300820-1013\"\r\n"
            )
            .unwrap(),
            "S-1-5-21-3623811015-3361044348-30300820-1013"
        );
        assert_eq!(
            parse_whoami_sid(b"\"HOST\\\xc4\xe3\xba\xc3,user\",\"S-1-5-21-12345-67890-1001\"\r\n")
                .unwrap(),
            "S-1-5-21-12345-67890-1001"
        );
        for invalid in [
            b"".as_slice(),
            b"\"S-1-5-21-1001\"\r\n",
            b"\"user\",\"not-a-sid\"\r\n",
            b"\"user\",\"S-1-\"\r\n",
            b"\"user\",\"S-1-5--1\"\r\n",
            b"\"user\",\"S-1-5-S\"\r\n",
        ] {
            assert!(parse_whoami_sid(invalid).is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn assets_dir_accepts_root_ancestor_alias_but_rejects_escaping_or_managed_symlinks() {
        use std::os::unix::fs::symlink;
        let real = tempfile::tempdir().unwrap();
        let alias_parent = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir_all(outside.path().join("sub")).unwrap();
        symlink(real.path(), alias_parent.path().join("tmp-alias")).unwrap();

        let storage = Storage::new(&real.path().join("target")).unwrap();
        let aliased_dist = alias_parent.path().join("tmp-alias/target/xtask/dist");
        assert_eq!(
            storage
                .assets_dir(real.path(), Some(&aliased_dist))
                .unwrap(),
            storage.root.join("dist")
        );

        // Symlink inside managed root pointing outside must fail.
        symlink(outside.path(), storage.root.join("dist/escape")).unwrap();
        assert!(storage
            .assets_dir(real.path(), Some(&storage.root.join("dist/escape")))
            .is_err());
        assert!(storage
            .assets_dir(real.path(), Some(&storage.root.join("dist/escape/sub")))
            .is_err());

        // Symlink inside managed root looping back inside managed root must fail.
        fs::create_dir_all(storage.root.join("dist/sub")).unwrap();
        symlink(storage.root.join("dist"), storage.root.join("dist-loop")).unwrap();
        assert!(storage
            .assets_dir(real.path(), Some(&storage.root.join("dist-loop")))
            .is_err());
        assert!(storage
            .assets_dir(real.path(), Some(&storage.root.join("dist-loop/sub")))
            .is_err());

        // Symlink directly at the requested directory path must fail.
        symlink(
            storage.root.join("dist"),
            outside.path().join("direct-link"),
        )
        .unwrap();
        assert!(storage
            .assets_dir(real.path(), Some(&outside.path().join("direct-link")))
            .is_err());
    }
}
