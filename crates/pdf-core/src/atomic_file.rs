//! Same-directory atomic replacement. The temporary owns exactly one path;
//! failures never remove the previous destination or scan sibling files.
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

use crate::AppError;

/// Buffer capacity for streaming atomic writes (256 KiB amortizes write
/// syscalls while staying tiny compared to a serialized PDF).
const STREAM_WRITE_BUF_CAPACITY: usize = 256 * 1024;

pub fn write(path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    write_checked(path, bytes, || Ok(()))
}

/// Check cancellation after writing/syncing, immediately before committing.
/// Once persist succeeds the new file is committed and must be reported as such.
pub fn write_checked(
    path: &Path,
    bytes: &[u8],
    before_commit: impl FnOnce() -> Result<(), AppError>,
) -> Result<(), AppError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    before_commit()?;
    // persist replaces atomically on supported platforms, including Windows.
    // On error the owned temporary is dropped; the old target stays intact.
    temp.persist(path)
        .map_err(|error| AppError::Io(error.error))?;
    Ok(())
}

/// Stream output directly into an exclusive same-directory temporary file,
/// flush and fsync, run `before_commit` on the produced value, and atomically
/// replace `path` only when `before_commit` returns `Ok(true)`.
///
/// Returning `Ok(false)` or `Err(_)` from `before_commit` (or an error from
/// `write_fn`) drops and removes only the owned temporary file while keeping
/// any existing destination and sibling files intact.
pub fn write_stream_checked<T>(
    path: &Path,
    write_fn: impl FnOnce(&mut BufWriter<&mut File>) -> Result<T, AppError>,
    before_commit: impl FnOnce(&T) -> Result<bool, AppError>,
) -> Result<(T, bool), AppError> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    let value = {
        let mut writer = BufWriter::with_capacity(STREAM_WRITE_BUF_CAPACITY, temp.as_file_mut());
        let value = write_fn(&mut writer)?;
        writer.flush()?;
        value
    };
    temp.as_file().sync_all()?;
    if !before_commit(&value)? {
        return Ok((value, false));
    }
    temp.persist(path)
        .map_err(|error| AppError::Io(error.error))?;
    Ok((value, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_before_commit_preserves_old_file_and_cleans_only_owned_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.pdf");
        let sibling = dir.path().join("out.pdf.user-backup.tmp");
        std::fs::write(&path, b"old").unwrap();
        std::fs::write(&sibling, b"backup").unwrap();
        let result = write_checked(&path, b"new", || Err(AppError::Cancelled("test".into())));
        assert!(matches!(result, Err(AppError::Cancelled(_))));
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::read(&sibling).unwrap(), b"backup");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn failed_replace_preserves_destination_and_removes_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("destination");
        std::fs::create_dir(&path).unwrap();
        assert!(write(&path, b"new").is_err());
        assert!(path.is_dir());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn replaces_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        write(&path, b"old").unwrap();
        write(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
    }

    #[test]
    fn stream_write_commits_when_approved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamed.pdf");
        std::fs::write(&path, b"previous").unwrap();
        let (written, committed) = write_stream_checked(
            &path,
            |writer| {
                writer.write_all(b"streamed-payload")?;
                Ok(16u64)
            },
            |&len| Ok(len == 16),
        )
        .unwrap();
        assert_eq!(written, 16);
        assert!(committed);
        assert_eq!(std::fs::read(&path).unwrap(), b"streamed-payload");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn stream_write_discard_preserves_old_target_and_cleans_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.pdf");
        let sibling = dir.path().join("out.pdf.keep.tmp");
        std::fs::write(&path, b"old").unwrap();
        std::fs::write(&sibling, b"backup").unwrap();
        let (written, committed) = write_stream_checked(
            &path,
            |writer| {
                writer.write_all(b"not-smaller")?;
                Ok(11u64)
            },
            |_| Ok(false),
        )
        .unwrap();
        assert_eq!(written, 11);
        assert!(!committed);
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::read(&sibling).unwrap(), b"backup");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn stream_write_cancellation_preserves_old_target_and_cleans_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.pdf");
        let sibling = dir.path().join("out.pdf.user.tmp");
        std::fs::write(&path, b"old").unwrap();
        std::fs::write(&sibling, b"user").unwrap();
        let result = write_stream_checked(
            &path,
            |writer| {
                writer.write_all(b"new-bytes")?;
                Ok(9u64)
            },
            |_| Err(AppError::Cancelled("stream-cancel".into())),
        );
        assert!(matches!(result, Err(AppError::Cancelled(_))));
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
        assert_eq!(std::fs::read(&sibling).unwrap(), b"user");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
