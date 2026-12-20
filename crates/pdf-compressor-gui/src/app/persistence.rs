//! Best-effort GUI state persistence. Only source paths, per-job settings,
//! theme and locale are written; passwords, results, run state and selection
//! are intentionally session-only.

use std::{
    fmt, fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};

use super::{
    job::Job,
    prefs::Preferences,
    queue::{Queue, QueueMutation},
    settings::Settings,
};

pub const QUEUE_STATE_FILE_NAME: &str = "gui-state.json";
pub const QUEUE_STATE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistedEntry {
    pub source_path: String,
    #[serde(default)]
    pub settings: Settings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PersistedGuiState {
    pub version: u32,
    pub entries: Vec<PersistedEntry>,
    pub preferences: Preferences,
}

impl Default for PersistedGuiState {
    fn default() -> Self {
        Self {
            version: QUEUE_STATE_VERSION,
            entries: Vec::new(),
            preferences: Preferences::default(),
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PersistedQueue<'a> {
    version: u32,
    entries: Vec<PersistedEntryRef<'a>>,
    preferences: &'a Preferences,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PersistedEntryRef<'a> {
    source_path: &'a str,
    settings: &'a Settings,
}

/// A missing state is different from an unreadable, corrupt or newer state.
/// Only missing/valid state is writable; the others must not be overwritten by
/// an empty default queue during startup or shutdown.
#[derive(Debug)]
pub enum GuiStateError {
    Io(std::io::Error),
    Corrupt(String),
    FutureVersion(u64),
}

impl fmt::Display for GuiStateError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(formatter),
            Self::Corrupt(reason) => write!(
                formatter,
                "GUI state is corrupt; the original file is preserved: {reason}"
            ),
            Self::FutureVersion(version) => write!(
                formatter,
                "GUI state version {version} is newer than supported version {QUEUE_STATE_VERSION}; the original file is preserved"
            ),
        }
    }
}
impl std::error::Error for GuiStateError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

/// The native GUI's legacy v0 is a bare array; v1 is a versioned object.
/// This does not import or promise migration from WebView localStorage.
pub fn parse_gui_state_json(raw: &str) -> Result<PersistedGuiState, GuiStateError> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|error| GuiStateError::Corrupt(error.to_string()))?;
    let (entries, preferences) = if let Some(entries) = value.as_array() {
        (entries, Preferences::default())
    } else {
        let version = value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| GuiStateError::Corrupt("missing or invalid version".into()))?;
        if version > u64::from(QUEUE_STATE_VERSION) {
            return Err(GuiStateError::FutureVersion(version));
        }
        if version != u64::from(QUEUE_STATE_VERSION) {
            return Err(GuiStateError::Corrupt(
                "unsupported legacy object format".into(),
            ));
        }
        let entries = value
            .get("entries")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| GuiStateError::Corrupt("entries must be an array".into()))?;
        let preferences = match value.get("preferences") {
            Some(value) => serde_json::from_value(value.clone())
                .map_err(|error| GuiStateError::Corrupt(format!("invalid preferences: {error}")))?,
            None => Preferences::default(),
        };
        (entries, preferences)
    };
    Ok(PersistedGuiState {
        version: QUEUE_STATE_VERSION,
        entries: parse_entries(entries)?,
        preferences,
    })
}

fn parse_entries(entries: &[serde_json::Value]) -> Result<Vec<PersistedEntry>, GuiStateError> {
    let mut parsed = Vec::new();
    for (index, value) in entries.iter().enumerate() {
        let mut entry: PersistedEntry = serde_json::from_value(value.clone())
            .map_err(|error| GuiStateError::Corrupt(format!("invalid entry {index}: {error}")))?;
        let trimmed = entry.source_path.trim();
        if trimmed.contains('\0') {
            return Err(GuiStateError::Corrupt(format!(
                "invalid source path in entry {index}"
            )));
        }
        if trimmed.is_empty() || !super::format::is_pdf(Path::new(trimmed)) {
            continue;
        }
        entry.source_path = trimmed.to_owned();
        entry.settings = entry.settings.normalize();
        parsed.push(entry);
    }
    Ok(parsed)
}

/// Queue-only compatibility helper used by legacy-array migration tests.
pub fn parse_queue_json(raw: &str) -> Vec<PersistedEntry> {
    parse_gui_state_json(raw)
        .map(|state| state.entries)
        .unwrap_or_default()
}

pub fn gui_state_json(
    jobs: &[Job],
    preferences: &Preferences,
) -> Result<String, serde_json::Error> {
    let entries = jobs
        .iter()
        .filter(|job| super::format::is_pdf(&job.source_path))
        .filter_map(|job| {
            let source_path = job.source_path.to_str()?;
            (!source_path.trim().is_empty()).then_some(PersistedEntryRef {
                source_path,
                settings: &job.settings,
            })
        })
        .collect();
    serde_json::to_string(&PersistedQueue {
        version: QUEUE_STATE_VERSION,
        entries,
        preferences,
    })
}

pub fn queue_json(jobs: &[Job]) -> Result<String, serde_json::Error> {
    gui_state_json(jobs, &Preferences::default())
}

pub fn restore_queue(
    queue: &mut Queue,
    entries: &[PersistedEntry],
) -> (QueueMutation, Vec<super::job::JobId>) {
    let restored = entries
        .iter()
        .map(|entry| (PathBuf::from(&entry.source_path), entry.settings.clone()))
        .collect::<Vec<_>>();
    queue.add_paths(
        entries
            .iter()
            .map(|entry| PathBuf::from(&entry.source_path)),
        &restored,
    )
}

/// Session queue sits alongside `quick-profile.json` and the preset config in
/// the shared OS configuration directory, without creating it until a write.
pub fn default_queue_state_path() -> Result<PathBuf, pdf_core::AppError> {
    let profile_path = pdf_core::quick_profile::default_quick_profile_path()?;
    let parent = profile_path.parent().ok_or_else(|| {
        pdf_core::AppError::Config("Unable to resolve application config directory.".to_owned())
    })?;
    Ok(parent.join(QUEUE_STATE_FILE_NAME))
}

pub fn load_gui_state_at(path: &Path) -> Result<PersistedGuiState, GuiStateError> {
    match fs::read_to_string(path) {
        Ok(raw) => parse_gui_state_json(&raw),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(PersistedGuiState::default())
        }
        Err(error) => Err(GuiStateError::Io(error)),
    }
}

pub fn load_queue_at(path: &Path) -> Result<Vec<PersistedEntry>, GuiStateError> {
    load_gui_state_at(path).map(|state| state.entries)
}

pub fn save_gui_state_at(
    path: &Path,
    jobs: &[Job],
    preferences: &Preferences,
) -> Result<(), pdf_core::AppError> {
    let bytes = gui_state_json(jobs, preferences).map_err(serialize_error)?;
    write_gui_state_json_at(path, &bytes)
}

fn serialize_error(error: serde_json::Error) -> pdf_core::AppError {
    pdf_core::AppError::Config(format!("Failed to serialize GUI state: {error}"))
}

fn write_gui_state_json_at(path: &Path, bytes: &str) -> Result<(), pdf_core::AppError> {
    let parent = path.parent().ok_or_else(|| {
        pdf_core::AppError::Config(format!(
            "Unable to resolve parent directory for GUI state: {}",
            path.display()
        ))
    })?;
    fs::create_dir_all(parent)?;
    pdf_core::atomic_file::write(path, bytes.as_bytes())
}

fn snapshot_gui_state(jobs: &[Job], preferences: &Preferences) -> PersistedGuiState {
    let entries = jobs
        .iter()
        .filter(|job| super::format::is_pdf(&job.source_path))
        .filter_map(|job| {
            let source_path = job.source_path.to_str()?;
            (!source_path.trim().is_empty()).then(|| PersistedEntry {
                source_path: source_path.to_owned(),
                settings: job.settings.clone(),
            })
        })
        .collect();
    PersistedGuiState {
        version: QUEUE_STATE_VERSION,
        entries,
        preferences: preferences.clone(),
    }
}

/// Debounced saves and the exit flush share one serialized writer. Snapshots
/// are staged immediately, not after the debounce, so shutdown cannot lose an
/// edit or race an older atomic-file rename. JSON formatting runs inside
/// `write_pending` on the background worker thread rather than on the UI thread.
/// None/protected paths do no I/O.
#[derive(Clone)]
pub struct GuiStateWriter {
    path: Option<PathBuf>,
    slot: Arc<Mutex<WriteSlot>>,
}

struct WriteSlot {
    enabled: bool,
    closed: bool,
    revision: u64,
    pending: Option<PersistedGuiState>,
    saved: Option<PersistedGuiState>,
}

impl GuiStateWriter {
    pub fn new(path: Option<PathBuf>, writable: bool) -> Self {
        Self {
            slot: Arc::new(Mutex::new(WriteSlot {
                enabled: writable && path.is_some(),
                closed: false,
                revision: 0,
                pending: None,
                saved: None,
            })),
            path,
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, WriteSlot>, pdf_core::AppError> {
        self.slot
            .lock()
            .map_err(|_| pdf_core::AppError::Config("GUI state writer is unavailable.".into()))
    }

    pub fn stage(
        &self,
        jobs: &[Job],
        preferences: &Preferences,
    ) -> Result<Option<u64>, pdf_core::AppError> {
        let mut slot = self.lock()?;
        if !slot.enabled || slot.closed {
            return Ok(None);
        }
        let snapshot = snapshot_gui_state(jobs, preferences);
        Ok(stage_snapshot(&mut slot, snapshot))
    }

    pub fn write_if_current(&self, revision: u64) -> Result<(), pdf_core::AppError> {
        let mut slot = self.lock()?;
        if !slot.closed && slot.revision == revision {
            self.write_pending(&mut slot)?;
        }
        Ok(())
    }

    /// Flush any already-staged snapshot, primarily useful for controlled
    /// lifecycle tests. Production exit uses finish with the final live state.
    pub fn flush(&self) -> Result<(), pdf_core::AppError> {
        let mut slot = self.lock()?;
        self.write_pending(&mut slot)
    }

    pub fn finish(
        &self,
        jobs: &[Job],
        preferences: &Preferences,
    ) -> Result<(), pdf_core::AppError> {
        let mut slot = self.lock()?;
        if !slot.enabled {
            return Ok(());
        }
        if !slot.closed {
            stage_snapshot(&mut slot, snapshot_gui_state(jobs, preferences));
            slot.closed = true;
        }
        self.write_pending(&mut slot)
    }

    fn write_pending(&self, slot: &mut WriteSlot) -> Result<(), pdf_core::AppError> {
        if !slot.enabled {
            return Ok(());
        }
        if let (Some(path), Some(snapshot)) = (&self.path, &slot.pending) {
            let json = serde_json::to_string(snapshot).map_err(serialize_error)?;
            // The mutex remains held through the atomic write/rename.
            write_gui_state_json_at(path, &json)?;
            slot.saved = slot.pending.take();
        }
        Ok(())
    }
}

fn stage_snapshot(slot: &mut WriteSlot, snapshot: PersistedGuiState) -> Option<u64> {
    if slot.pending.as_ref() == Some(&snapshot) {
        return Some(slot.revision);
    }
    if slot.pending.is_none() && slot.saved.as_ref() == Some(&snapshot) {
        return None;
    }
    slot.revision = slot.revision.wrapping_add(1);
    slot.pending = Some(snapshot);
    Some(slot.revision)
}

pub fn save_queue_at(path: &Path, jobs: &[Job]) -> Result<(), pdf_core::AppError> {
    save_gui_state_at(path, jobs, &Preferences::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    use crate::app::{
        job::JobStatus,
        prefs::{LocalePreference, ThemePreference},
        settings::Preset,
    };

    #[test]
    fn writes_versioned_queue_and_omits_transient_job_fields() {
        let mut queue = Queue::new();
        let (_, ids) = queue.add_paths(
            [PathBuf::from("/tmp/a.pdf"), PathBuf::from("/tmp/note.txt")],
            &[],
        );
        queue.find_mut(ids[0]).unwrap().password = Some("secret".into());
        queue.find_mut(ids[0]).unwrap().status = JobStatus::Success;
        let preferences = Preferences {
            theme: ThemePreference::Dark,
            locale: LocalePreference::English,
        };
        let json = gui_state_json(&queue.jobs, &preferences).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["version"], QUEUE_STATE_VERSION);
        assert_eq!(value["entries"].as_array().unwrap().len(), 1);
        assert_eq!(value["preferences"]["theme"], "dark");
        assert_eq!(value["preferences"]["locale"], "english");
        assert!(value["entries"][0].get("password").is_none());
        assert!(value["entries"][0].get("status").is_none());
    }

    #[test]
    fn reads_legacy_array_and_normalizes_each_entry() {
        let entries = parse_queue_json(
            r#"[{"sourcePath":" /tmp/a.PDF ","settings":{"preset":"maximum","imageQuality":200,"outputDir":"  ","targetFileSizeMb":-1}},{"sourcePath":"/tmp/no.txt","settings":{}}]"#,
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].source_path, "/tmp/a.PDF");
        assert_eq!(entries[0].settings.preset, Preset::Maximum);
        assert_eq!(entries[0].settings.image_quality, 100);
        assert_eq!(entries[0].settings.output_dir, None);
        assert_eq!(entries[0].settings.target_file_size_mb, None);
    }

    #[test]
    fn malformed_or_unknown_queue_is_ignored() {
        assert!(parse_queue_json("no json").is_empty());
        assert!(parse_queue_json(r#"{"version":2,"entries":[]}"#).is_empty());
        assert!(
            parse_queue_json(r#"{"version":1,"entries":[null,{"sourcePath":"","settings":{}}]}"#)
                .is_empty()
        );
    }

    #[test]
    fn missing_preferences_migrate_to_system_defaults() {
        let state = parse_gui_state_json(r#"{"version":1,"entries":[]}"#).unwrap();
        assert_eq!(state.preferences, Preferences::default());
    }

    #[test]
    fn corrupt_future_and_missing_states_are_distinct() {
        assert!(matches!(
            parse_gui_state_json("not json"),
            Err(GuiStateError::Corrupt(_))
        ));
        assert!(matches!(
            parse_gui_state_json(r#"{"version":2,"entries":[]}"#),
            Err(GuiStateError::FutureVersion(2))
        ));
        assert!(matches!(
            parse_gui_state_json(r#"{"version":1,"entries":null}"#),
            Err(GuiStateError::Corrupt(_))
        ));
        assert!(matches!(
            parse_gui_state_json(r#"{"version":1,"entries":[{"sourcePath":"/tmp/a.pdf"},null]}"#),
            Err(GuiStateError::Corrupt(_))
        ));
        let dir = tempfile::tempdir().unwrap();
        assert!(
            load_gui_state_at(&dir.path().join("missing.json"))
                .unwrap()
                .entries
                .is_empty()
        );
    }

    #[test]
    fn protected_writer_preserves_corrupt_and_future_files_even_on_exit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui-state.json");
        for raw in [
            "not json",
            r#"{"version":99,"entries":[{"sourcePath":"/tmp/a.pdf"}]}"#,
            r#"{"version":1,"entries":[null]}"#,
        ] {
            std::fs::write(&path, raw).unwrap();
            assert!(load_gui_state_at(&path).is_err());
            let writer = GuiStateWriter::new(Some(path.clone()), false);
            assert_eq!(writer.stage(&[], &Preferences::default()).unwrap(), None);
            writer.finish(&[], &Preferences::default()).unwrap();
            assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        }
    }

    #[test]
    fn exit_flush_writes_latest_snapshot_and_invalidates_older_debounces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui-state.json");
        let writer = GuiStateWriter::new(Some(path.clone()), true);
        let mut queue = Queue::new();
        queue.add_paths([dir.path().join("a.pdf")], &[]);
        let old = writer
            .stage(&queue.jobs, &Preferences::default())
            .unwrap()
            .unwrap();
        queue.jobs[0].settings.image_quality = 41;
        let prefs = Preferences {
            theme: ThemePreference::Dark,
            locale: LocalePreference::English,
        };
        writer.finish(&queue.jobs, &prefs).unwrap();
        writer.write_if_current(old).unwrap();
        let state = load_gui_state_at(&path).unwrap();
        assert_eq!(state.entries[0].settings.image_quality, 41);
        assert_eq!(state.preferences, prefs);
        assert_eq!(writer.stage(&[], &Preferences::default()).unwrap(), None);
    }

    #[test]
    fn concurrent_debounce_and_exit_share_one_writer_and_latest_revision_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui-state.json");
        let writer = GuiStateWriter::new(Some(path.clone()), true);
        let mut queue = Queue::new();
        queue.add_paths([dir.path().join("a.pdf")], &[]);
        let revision = writer
            .stage(&queue.jobs, &Preferences::default())
            .unwrap()
            .unwrap();
        let old_writer = writer.clone();
        let worker = std::thread::spawn(move || old_writer.write_if_current(revision).unwrap());
        queue.jobs[0].settings.image_quality = 37;
        writer.finish(&queue.jobs, &Preferences::default()).unwrap();
        worker.join().unwrap();
        assert_eq!(
            load_gui_state_at(&path).unwrap().entries[0]
                .settings
                .image_quality,
            37
        );
    }

    #[test]
    fn disabled_state_path_never_resolves_or_writes_real_configuration() {
        let writer = GuiStateWriter::new(None, true);
        assert_eq!(writer.stage(&[], &Preferences::default()).unwrap(), None);
        writer.flush().unwrap();
        writer.finish(&[], &Preferences::default()).unwrap();
        assert!(writer.path.is_none());
    }

    #[test]
    fn atomic_save_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui-state.json");
        let mut queue = Queue::new();
        queue.add_paths([PathBuf::from("/tmp/a.pdf")], &[]);
        save_queue_at(&path, &queue.jobs).unwrap();
        assert_eq!(load_queue_at(&path).unwrap().len(), 1);
        assert!(dir.path().join("gui-state.json").exists());
    }

    #[test]
    fn staging_unchanged_snapshot_skips_redundant_revision_and_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gui-state.json");
        let writer = GuiStateWriter::new(Some(path.clone()), true);
        let mut queue = Queue::new();
        queue.add_paths([dir.path().join("a.pdf")], &[]);
        let prefs = Preferences::default();

        let rev1 = writer.stage(&queue.jobs, &prefs).unwrap().unwrap();
        // Staging identical state while pending keeps the same revision.
        assert_eq!(writer.stage(&queue.jobs, &prefs).unwrap(), Some(rev1));
        writer.write_if_current(rev1).unwrap();
        // Staging identical state after flush is skipped completely.
        assert_eq!(writer.stage(&queue.jobs, &prefs).unwrap(), None);

        queue.jobs[0].settings.image_quality = 55;
        let rev2 = writer.stage(&queue.jobs, &prefs).unwrap().unwrap();
        assert_ne!(rev2, rev1);
        writer.write_if_current(rev2).unwrap();
        assert_eq!(
            load_gui_state_at(&path).unwrap().entries[0]
                .settings
                .image_quality,
            55
        );
    }
}
