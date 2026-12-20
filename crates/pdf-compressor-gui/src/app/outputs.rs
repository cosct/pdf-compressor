use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use pdf_core::AppError;

#[derive(Debug, Clone, Default)]
pub struct SessionOutputs {
    paths: Arc<Mutex<HashSet<PathBuf>>>,
}

impl SessionOutputs {
    pub fn register(&self, path: impl AsRef<Path>) -> bool {
        let Ok(canonical) = path.as_ref().canonicalize() else {
            return false;
        };
        if !canonical.is_file() || !super::format::is_pdf(&canonical) {
            return false;
        }
        self.paths
            .lock()
            .map(|mut paths| {
                paths.insert(canonical);
                true
            })
            .unwrap_or(false)
    }

    #[allow(dead_code)]
    pub fn contains(&self, path: impl AsRef<Path>) -> bool {
        let Ok(canonical) = path.as_ref().canonicalize() else {
            return false;
        };
        self.paths
            .lock()
            .map(|paths| paths.contains(&canonical))
            .unwrap_or(false)
    }

    fn resolve_verified(&self, path: &Path, action: &str) -> Result<PathBuf, AppError> {
        let canonical = match path.canonicalize() {
            Ok(canonical) => canonical,
            Err(_) => {
                let was_registered = self
                    .paths
                    .lock()
                    .map(|paths| paths.contains(path))
                    .unwrap_or(false);
                if was_registered {
                    return Err(AppError::MissingInput(path.to_owned()));
                }
                return Err(AppError::Config(format!(
                    "Only files produced during this session can be {action}."
                )));
            }
        };
        let registered = self
            .paths
            .lock()
            .map(|paths| paths.contains(&canonical))
            .unwrap_or(false);
        if !registered {
            return Err(AppError::Config(format!(
                "Only files produced during this session can be {action}."
            )));
        }
        if !canonical.is_file() || !super::format::is_pdf(&canonical) {
            return Err(AppError::InvalidPdfPath(canonical));
        }
        Ok(canonical)
    }

    pub fn resolve_open(&self, path: impl AsRef<Path>) -> Result<PathBuf, AppError> {
        self.resolve_verified(path.as_ref(), "opened")
    }

    pub fn resolve_reveal(&self, path: impl AsRef<Path>) -> Result<PathBuf, AppError> {
        self.resolve_verified(path.as_ref(), "revealed")
    }

    pub fn open_resolved(canonical: &Path) -> Result<(), AppError> {
        opener::open(canonical).map_err(|error| AppError::Opener(error.to_string()))
    }

    pub fn reveal_resolved(canonical: &Path) -> Result<(), AppError> {
        opener::reveal(canonical).map_err(|error| AppError::Opener(error.to_string()))
    }

    #[allow(dead_code)]
    pub fn open(&self, path: impl AsRef<Path>) -> Result<(), AppError> {
        let canonical = self.resolve_open(path)?;
        Self::open_resolved(&canonical)
    }

    #[allow(dead_code)]
    pub fn reveal(&self, path: impl AsRef<Path>) -> Result<(), AppError> {
        let canonical = self.resolve_reveal(path)?;
        Self::reveal_resolved(&canonical)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_accepts_only_registered_outputs_and_canonicalizes() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("output.pdf");
        std::fs::write(&file, b"%PDF-1.5").unwrap();
        let registry = SessionOutputs::default();
        assert!(!registry.contains(&file));
        assert!(registry.register(&file));
        assert!(registry.contains(&file));
        assert!(!registry.contains(dir.path().join("other.pdf")));
        let canonical = file.canonicalize().unwrap();
        assert_eq!(registry.resolve_open(&file).unwrap(), canonical);
        assert_eq!(registry.resolve_reveal(&file).unwrap(), canonical);
    }

    #[test]
    fn register_rejects_missing_directory_and_non_pdf_paths() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.pdf");
        let text = dir.path().join("note.txt");
        let pdf_dir = dir.path().join("fake.pdf");
        std::fs::write(&text, b"hello").unwrap();
        std::fs::create_dir(&pdf_dir).unwrap();

        let registry = SessionOutputs::default();
        assert!(!registry.register(&missing));
        assert!(!registry.register(&text));
        assert!(!registry.register(&pdf_dir));
        assert!(!registry.contains(&missing));
        assert!(!registry.contains(&text));
        assert!(!registry.contains(&pdf_dir));
        assert!(matches!(
            registry.resolve_open(&missing),
            Err(AppError::Config(_))
        ));
        assert!(matches!(
            registry.resolve_reveal(&text),
            Err(AppError::Config(_))
        ));
    }

    #[test]
    fn deleted_or_directory_replaced_registered_output_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("output.PDF");
        std::fs::write(&file, b"%PDF-1.5").unwrap();
        let canonical = file.canonicalize().unwrap();
        let registry = SessionOutputs::default();
        assert!(registry.register(&file));

        std::fs::remove_file(&file).unwrap();
        assert!(matches!(
            registry.resolve_open(&canonical),
            Err(AppError::MissingInput(_))
        ));

        // Replacing the registered path with a directory must fail the is_file() guard.
        std::fs::create_dir(&file).unwrap();
        assert!(matches!(
            registry.resolve_open(&file),
            Err(AppError::InvalidPdfPath(_))
        ));
        assert!(matches!(
            registry.resolve_reveal(&file),
            Err(AppError::InvalidPdfPath(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_replacement_cannot_escape_session_whitelist() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("output.pdf");
        let victim_pdf = dir.path().join("victim.pdf");
        let victim_script = dir.path().join("victim.sh");
        std::fs::write(&output, b"%PDF-1.5").unwrap();
        std::fs::write(&victim_pdf, b"%PDF-1.5").unwrap();
        std::fs::write(&victim_script, b"#!/bin/sh\n").unwrap();

        let registry = SessionOutputs::default();
        assert!(registry.register(&output));

        // Swap the registered output for a symlink to an unregistered PDF.
        std::fs::remove_file(&output).unwrap();
        symlink(&victim_pdf, &output).unwrap();
        assert!(!registry.contains(&output));
        assert!(matches!(
            registry.resolve_open(&output),
            Err(AppError::Config(_))
        ));
        assert!(matches!(
            registry.resolve_reveal(&output),
            Err(AppError::Config(_))
        ));

        // Swap for a symlink to a non-PDF file.
        std::fs::remove_file(&output).unwrap();
        symlink(&victim_script, &output).unwrap();
        assert!(matches!(
            registry.resolve_open(&output),
            Err(AppError::Config(_))
        ));
    }
}
