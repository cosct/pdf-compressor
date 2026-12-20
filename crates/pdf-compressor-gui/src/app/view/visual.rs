//! Opt-in PNG captures of the production AppView, not TestAppContext's fake text.
//!
//! Requires installed Latin/CJK fonts and a working GPU headless renderer. Run
//! these ignored tests explicitly with PDF_COMPRESSOR_VISUAL_OUT set to an
//! absolute directory. A missing font, renderer, or output directory is a test
//! error, never a successful skip. PNGs prove rendering, not pixel parity.
//! Each PNG has a JSON sidecar containing measured geometry, font resolution and
//! DPR. Optional PDF_COMPRESSOR_VISUAL_SCENES/SIZE/THEME/LOCALE filters (also
//! accepted without the prefix) select a smaller matrix; counts report only
//! captures actually written, separately from the computed default plan.

use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    AnyWindowHandle, App, Bounds, Context, ElementId, Entity, FontId, FontRun, FontWeight,
    HeadlessAppContext, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Platform, PlatformInput, PlatformTextSystem, RenderGlyphParams, Result,
    ScrollDelta, ScrollEvent, Window, WindowBounds, WindowOptions, point, px, size,
};
use gpui_component::{TitleBar, theme::Theme};
use gpui_kit::base::test_support;
use tempfile::TempDir;

use super::{AppView, LocalePreference, Preset, Presets, QuickProfilePaths, ThemePreference};
use crate::app::{
    job::{JobId, JobStatus},
    notices::{Notice, NoticeTone},
    queue::Queue,
    settings::Settings,
    update_client::{CheckError, MetadataFetcher},
    update_view::UpdateServices,
    updater::{self, UpdateManifest},
};
use crate::test_support::HeadlessRenderContext;
use pdf_core::{
    AppError, AppErrorPayload,
    models::{AnalysisResponse, CompressionResponse, ProgressUpdate},
};

const OUTPUT_ENV: &str = "PDF_COMPRESSOR_VISUAL_OUT";
const CHILD_ENV: &str = "PDF_COMPRESSOR_VISUAL_CHILD";
const CONFIG_ENV: &str = "PDF_COMPRESSOR_VISUAL_CONFIG";
const VERBOSE_ENV: &str = "PDF_COMPRESSOR_VISUAL_VERBOSE";

// Frozen display/model fixtures retained from the retired Vue reference.
// No reference document or output path is opened.
const REFERENCE_DIRECTORY: &str = "/home/reference/Documents";
const REFERENCE_PATHS: [&str; 4] = [
    "/home/reference/Documents/Annual Report 2025.pdf",
    "/home/reference/Documents/Product Catalog.pdf",
    "/home/reference/Documents/Meeting Notes.pdf",
    "/home/reference/Documents/Research Paper.pdf",
];
const ARCHIVED_REPORT: &str = "/home/reference/Documents/Archived Report.pdf";
const SCROLL_EXTRA_PATHS: [&str; 4] = [
    "/home/reference/Documents/Annual Report 2025 (2).pdf",
    "/home/reference/Documents/Product Catalog (2).pdf",
    "/home/reference/Documents/Meeting Notes (2).pdf",
    "/home/reference/Documents/Research Paper (2).pdf",
];

// Existing production identities, not synthetic layout probes. Default logs
// retain their real bounds without repeating every ancestor path/control ID.
const KEY_REGION_IDS: &[&str] = &[
    "app-shell",
    "app-header",
    "shell-frame",
    "settings-toggle",
    "upload-panel",
    "dropzone",
    "queue-shell",
    "queue",
    "rail-panel",
    "activity-panel",
    "activity-status",
    "activity-notes",
    "output-directory-value",
    "browse",
    "compress-all",
    "compress-selected",
    "cancel",
    "output-dir",
    "target-size-mb",
    "main-target-entry",
    "main-unit-menu",
    "main-unit-options",
    "main-unit-kb",
    "main-unit-mb",
    "main-unit-gb",
    "settings-view",
    "settings-page",
    "settings-heading",
    "appearance-card",
    "theme-options",
    "locale-options",
    "compression-presets",
    "compression-settings-card",
    "save-preset-defaults",
    "reset-preset-defaults",
    "quality-input",
    "percent-input",
    "quality-slider",
    "percent-slider",
    "advanced-settings",
    "advanced-settings-content",
    "advanced-toggle",
    "cmyk-build-capability-note",
    "quick-profile-panel",
    "quick-mode-options",
    "quick-color-options",
    "quick-target-entry",
    "quick-target-value",
    "quick-target",
    "quick-save",
    "quick-profile-footer",
    "quick-unit-menu",
    "quick-unit-options",
    "quick-unit-kb",
    "quick-unit-mb",
    "quick-unit-gb",
    "updates-panel",
    "updates-status",
    "toast-viewport",
    "password",
    "password-card",
    "password-overlay",
    "queue-context-menu",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scene {
    Empty,
    Settings,
    Selected,
    Analyzing,
    Ready,
    Compressing,
    Success,
    Error,
    Multi,
    Target,
    Advanced,
    Password,
    Toast,
    Menu,
    Scroll,
    InvalidMain,
    InvalidSettings,
    SavingPreset,
    SavingQuick,
    SavingBoth,
    UnitMenu,
    QuickUnitMenu,
}

const VIEWPORTS: &[(u32, u32)] = &[(1200, 860), (1200, 800), (1440, 900)];
const THEMES: &[ThemePreference] = &[ThemePreference::Dark, ThemePreference::Light];
const LOCALES: &[LocalePreference] = &[
    LocalePreference::ChineseSimplified,
    LocalePreference::English,
];
const PAGE_SCENES: &[Scene] = &[Scene::Empty, Scene::Settings];
const SEEDED_SCENES: &[Scene] = &[
    Scene::Selected,
    Scene::Analyzing,
    Scene::Ready,
    Scene::Compressing,
    Scene::Success,
    Scene::Error,
    Scene::Multi,
    Scene::Target,
    Scene::Advanced,
    Scene::Password,
    Scene::Toast,
    Scene::Menu,
    Scene::Scroll,
    Scene::InvalidMain,
    Scene::InvalidSettings,
    Scene::SavingPreset,
    Scene::SavingQuick,
    Scene::SavingBoth,
    Scene::UnitMenu,
    Scene::QuickUnitMenu,
];

impl Scene {
    fn name(self) -> &'static str {
        match self {
            Self::Empty => "main-empty",
            Self::Settings => "settings",
            Self::Selected => "selected",
            Self::Analyzing => "analyzing",
            Self::Ready => "ready",
            Self::Compressing => "compressing",
            Self::Success => "success",
            Self::Error => "error",
            Self::Multi => "multi",
            Self::Target => "target",
            Self::Advanced => "advanced",
            Self::Password => "password",
            Self::Toast => "toast",
            Self::Menu => "menu",
            Self::Scroll => "scroll",
            Self::InvalidMain => "invalid-main",
            Self::InvalidSettings => "invalid-settings",
            Self::SavingPreset => "saving-preset",
            Self::SavingQuick => "saving-quick",
            Self::SavingBoth => "saving-both",
            Self::UnitMenu => "unit-menu",
            Self::QuickUnitMenu => "quick-unit-menu",
        }
    }

    fn parse(name: &str) -> Result<Self> {
        let name = match name {
            "empty" => "main-empty",
            "queue" | "multi-file" => "multi",
            "processing" => "compressing",
            "invalid" => "invalid-main",
            "saving" => "saving-quick",
            "toasts" => "toast",
            "menus" => "menu",
            "unit" => "unit-menu",
            "quick-unit" => "quick-unit-menu",
            "advanced-closed" => "advanced",
            _ => name,
        };
        PAGE_SCENES
            .iter()
            .chain(SEEDED_SCENES)
            .copied()
            .find(|scene| scene.name() == name)
            .ok_or_else(|| io::Error::other(format!("unknown visual scene: {name}")).into())
    }

    fn reference_case(self) -> Option<&'static str> {
        match self {
            Self::Empty | Self::UnitMenu | Self::QuickUnitMenu => Some("empty"),
            Self::Selected => None,
            Self::Multi | Self::Scroll => Some("queue"),
            Self::Menu => Some("menus"),
            Self::InvalidMain | Self::InvalidSettings => Some("invalid"),
            Self::SavingPreset | Self::SavingQuick | Self::SavingBoth => Some("saving"),
            _ => Some(self.name()),
        }
    }

    fn reference_query(self) -> Option<&'static str> {
        match self {
            Self::Advanced => Some("case=advanced&advanced=closed"),
            Self::InvalidMain => Some("case=invalid&invalid=target&invalidValue=0"),
            Self::InvalidSettings => Some("case=invalid&view=settings&invalid=all&invalidValue=0"),
            Self::SavingPreset => Some("case=saving&saving=preset"),
            Self::SavingQuick => Some("case=saving&saving=quick"),
            Self::SavingBoth => Some("case=saving&saving=both"),
            Self::Menu => Some("case=menus&menu=queue"),
            Self::Scroll => Some("case=queue&files=8"),
            Self::UnitMenu => Some("menu=unit"),
            Self::QuickUnitMenu => Some("menu=quick-unit"),
            _ => None,
        }
    }

    fn reference_difference(self) -> Option<&'static str> {
        match self {
            Self::Selected => Some("supplemental selected job before analysis; no browser case"),
            Self::Scroll => Some(
                "eight documents with repeated source metrics; browser uses the same repeated source fixture paths",
            ),
            Self::SavingPreset | Self::SavingQuick | Self::SavingBoth => Some(
                "native background saving fields are frozen test-only state, not actual asynchronous save tasks",
            ),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct CaptureCase {
    width: u32,
    height: u32,
    theme: ThemePreference,
    locale: LocalePreference,
    native_available: bool,
}

impl CaptureCase {
    fn locale_name(self) -> &'static str {
        match self.locale {
            LocalePreference::English => "en",
            LocalePreference::ChineseSimplified => "zh-CN",
            LocalePreference::System => unreachable!("visual captures use an explicit locale"),
        }
    }

    fn theme_name(self) -> &'static str {
        match self.theme {
            ThemePreference::Light => "light",
            ThemePreference::Dark => "dark",
            ThemePreference::System => unreachable!("visual captures use an explicit theme"),
        }
    }

    fn filename(self, scene: Scene, dpr: f32) -> String {
        // Preserve the existing native=false browser-preview filenames. The new
        // native empty/settings counterparts must never overwrite that reference.
        let native = if self.native_available && PAGE_SCENES.contains(&scene) {
            "-native"
        } else {
            ""
        };
        format!(
            "{}{native}-{}-{}-{}x{}-dpr{dpr}.png",
            scene.name(),
            self.theme_name(),
            self.locale_name(),
            self.width,
            self.height
        )
    }
}

#[derive(Clone, Copy)]
struct CaptureSpec {
    case: CaptureCase,
    scene: Scene,
}

#[derive(Clone, Copy)]
enum CaptureGroup {
    Pages,
    Seeded,
}

impl CaptureGroup {
    fn plan(self) -> Vec<CaptureSpec> {
        let (scenes, native): (&[Scene], &[bool]) = match self {
            Self::Pages => (PAGE_SCENES, &[false, true]),
            Self::Seeded => (SEEDED_SCENES, &[true]),
        };
        let mut plan = Vec::new();
        for &(width, height) in VIEWPORTS {
            for &locale in LOCALES {
                for &theme in THEMES {
                    for &native_available in native {
                        for &scene in scenes {
                            plan.push(CaptureSpec {
                                case: CaptureCase {
                                    width,
                                    height,
                                    theme,
                                    locale,
                                    native_available,
                                },
                                scene,
                            });
                        }
                    }
                }
            }
        }
        plan
    }
}

#[derive(Default)]
struct CaptureFilters {
    scenes: Option<Vec<(Scene, Option<bool>)>>,
    sizes: Option<Vec<(u32, u32)>>,
    themes: Option<Vec<ThemePreference>>,
    locales: Option<Vec<LocalePreference>>,
}

fn filter_env(name: &str) -> Result<Option<String>> {
    for key in [format!("PDF_COMPRESSOR_VISUAL_{name}"), name.to_owned()] {
        match std::env::var(&key) {
            Ok(value) => return Ok(Some(value)),
            Err(std::env::VarError::NotPresent) => {}
            Err(error) => return Err(io::Error::other(format!("invalid {key}: {error}")).into()),
        }
    }
    Ok(None)
}

fn filter_values(value: Option<&str>) -> Result<Option<Vec<&str>>> {
    let Some(value) = value else { return Ok(None) };
    if value.trim() == "all" {
        return Ok(None);
    }
    let values: Vec<_> = value
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
        .collect();
    if values.is_empty() {
        return Err(
            io::Error::other("a visual filter must not be empty; omit it or use all").into(),
        );
    }
    Ok(Some(values))
}

impl CaptureFilters {
    fn from_env() -> Result<Self> {
        let scenes = filter_env("SCENES")?;
        let size = filter_env("SIZE")?;
        let theme = filter_env("THEME")?;
        let locale = filter_env("LOCALE")?;
        Self::parse(
            scenes.as_deref(),
            size.as_deref(),
            theme.as_deref(),
            locale.as_deref(),
        )
    }

    fn parse(
        scenes: Option<&str>,
        size: Option<&str>,
        theme: Option<&str>,
        locale: Option<&str>,
    ) -> Result<Self> {
        let scenes = filter_values(scenes)?
            .map(|values| {
                values
                    .into_iter()
                    .map(|value| {
                        let (name, native) = if let Some(name) = value.strip_suffix("-native") {
                            (name, Some(true))
                        } else if let Some(name) = value.strip_suffix("-browser-preview") {
                            (name, Some(false))
                        } else {
                            (value, None)
                        };
                        Ok((Scene::parse(name)?, native))
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        let sizes = filter_values(size)?
            .map(|values| {
                values
                    .into_iter()
                    .map(|value| {
                        let (width, height) = value
                            .split_once('x')
                            .ok_or_else(|| io::Error::other("SIZE must use WIDTHxHEIGHT"))?;
                        let size = (width.parse::<u32>()?, height.parse::<u32>()?);
                        if !VIEWPORTS.contains(&size) {
                            return Err(io::Error::other(format!(
                                "unsupported visual SIZE: {value}"
                            ))
                            .into());
                        }
                        Ok(size)
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        let themes = filter_values(theme)?
            .map(|values| {
                values
                    .into_iter()
                    .map(|value| match value {
                        "dark" => Ok(ThemePreference::Dark),
                        "light" => Ok(ThemePreference::Light),
                        _ => Err(io::Error::other(format!("unknown visual THEME: {value}")).into()),
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        let locales = filter_values(locale)?
            .map(|values| {
                values
                    .into_iter()
                    .map(|value| match value {
                        "en" => Ok(LocalePreference::English),
                        "zh" | "zh-CN" => Ok(LocalePreference::ChineseSimplified),
                        _ => {
                            Err(io::Error::other(format!("unknown visual LOCALE: {value}")).into())
                        }
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?;
        Ok(Self {
            scenes,
            sizes,
            themes,
            locales,
        })
    }

    fn includes(&self, spec: &CaptureSpec) -> bool {
        self.scenes.as_ref().is_none_or(|scenes| {
            scenes.iter().any(|(scene, native)| {
                *scene == spec.scene
                    && native.is_none_or(|value| value == spec.case.native_available)
            })
        }) && self
            .sizes
            .as_ref()
            .is_none_or(|sizes| sizes.contains(&(spec.case.width, spec.case.height)))
            && self
                .themes
                .as_ref()
                .is_none_or(|themes| themes.contains(&spec.case.theme))
            && self
                .locales
                .as_ref()
                .is_none_or(|locales| locales.contains(&spec.case.locale))
    }

    fn summary(&self) -> serde_json::Value {
        serde_json::json!({
            "scenes": self.scenes.as_ref().map(|scenes| scenes.iter().map(|(scene, native)| serde_json::json!({ "scene": scene.name(), "native": native })).collect::<Vec<_>>()),
            "sizes": self.sizes,
            "themes": self.themes.as_ref().map(|themes| themes.iter().map(|theme| format!("{theme:?}").to_ascii_lowercase()).collect::<Vec<_>>()),
            "locales": self.locales.as_ref().map(|locales| locales.iter().map(|locale| match locale { LocalePreference::English => "en", LocalePreference::ChineseSimplified => "zh-CN", LocalePreference::System => unreachable!() }).collect::<Vec<_>>()),
        })
    }
}

fn visual_verbose() -> bool {
    std::env::var(VERBOSE_ENV).as_deref() == Ok("1")
}

fn short_id(id: &ElementId) -> String {
    match id {
        ElementId::Name(name) => name.to_string(),
        _ => format!("{id:?}"),
    }
}

fn key_region_id(id: &ElementId, view: &AppView) -> bool {
    if let ElementId::Name(name) = id {
        let name: &str = name.as_ref();
        return KEY_REGION_IDS.contains(&name)
            || name.starts_with("theme-")
            || name.starts_with("locale-");
    }
    view.queue.jobs.iter().any(|job| {
        id == &ElementId::from(("job", job.id.0))
            || id == &ElementId::from(("job-progress", job.id.0))
    }) || view
        .toasts
        .items()
        .iter()
        .any(|toast| id == &ElementId::from(("toast", toast.id)))
}

fn registration_hint(window: &Window) -> String {
    if visual_verbose() {
        test_support::registered_paths(window)
    } else {
        format!(
            "{} observed IDs; set {VERBOSE_ENV}=1 for complete paths",
            test_support::snapshots(window).len()
        )
    }
}

fn fixture_summary(view: &AppView, cx: &App) -> serde_json::Value {
    let jobs: Vec<_> = view
        .queue
        .jobs
        .iter()
        .map(|job| {
            serde_json::json!({
                "path": job.source_path,
                "status": format!("{:?}", job.status).to_ascii_lowercase(),
                "phase": job.progress.phase.as_str(),
                "percent": job.progress.percent,
                "pages": job.analysis.as_ref().map(|analysis| analysis.page_count),
                "fileBytes": job.analysis.as_ref().map(|analysis| analysis.file_size_bytes),
                "analysisNotes": job.analysis.as_ref().map(|analysis| analysis.notices.len()),
                "outputPath": job.result.as_ref().map(|result| &result.output_path),
                "outputBytes": job.result.as_ref().map(|result| result.compressed_size_bytes),
                "compressionNotes": job.result.as_ref().map(|result| result.notices.len()),
                "targetMb": job.settings.target_file_size_mb,
                "error": job.error,
            })
        })
        .collect();
    let toasts: Vec<_> = view
        .toasts
        .items()
        .iter()
        .map(|toast| {
            serde_json::json!({
                "code": toast.notice.code,
                "tone": format!("{:?}", toast.notice.tone).to_ascii_lowercase(),
                "explicitTitle": toast.title,
                "body": crate::app::messages::notice_text(&toast.notice),
                "paused": toast.paused,
            })
        })
        .collect();
    serde_json::json!({
        "count": jobs.len(),
        "selectedPath": view.queue.selected_job().map(|job| &job.source_path),
        "compressionWorkers": view.compression_workers,
        "controls": {
            "settingsOpen": view.settings_open,
            "advancedOpen": view.advanced_open,
            "mainTargetMode": view.target_mode,
            "mainTargetInvalid": view.main_target_invalid(cx),
            "qualityInvalid": view.quality_invalid,
            "percentInvalid": view.percent_invalid,
            "presetSaving": view.preset_saving,
            "quickBusy": view.quick_profile.as_ref().map(|panel| panel.read(cx).is_busy()),
            "quickSaving": view.quick_profile.as_ref().map(|panel| panel.read(cx).is_saving_for_visual()),
            "quickUnitOpen": view.quick_profile.as_ref().map(|panel| panel.read(cx).is_unit_menu_open_for_visual()),
            "mainUnitOpen": view.main_unit_open,
            "contextMenuOpen": view.context_menu.is_some(),
        },
        "inputValues": {
            "mainTarget": view.target_size_input.read(cx).value().to_string(),
            "quality": view.quality_input.read(cx).value().to_string(),
            "percent": view.percent_input.read(cx).value().to_string(),
        },
        "jobs": jobs,
        "toasts": toasts,
    })
}

struct OfflineUpdates;

impl MetadataFetcher for OfflineUpdates {
    fn fetch(&self) -> std::result::Result<UpdateManifest, CheckError> {
        updater::parse_manifest(
            r#"{"version":"1.0.0","notes":"Offline visual fixture","platforms":{}}"#,
        )
        .map_err(CheckError::InvalidManifest)
    }
}

fn offline_update_services() -> UpdateServices {
    UpdateServices {
        fetcher: Arc::new(OfflineUpdates),
        // An accidental click must not launch a browser, even in a screenshot test.
        open_releases: Arc::new(|_| Err("browser opening is disabled in visual captures".into())),
    }
}

fn output_directory() -> Result<PathBuf> {
    let path = std::env::var_os(OUTPUT_ENV)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other(format!("set {OUTPUT_ENV} to an absolute directory")))?;
    if !path.is_absolute() {
        return Err(
            io::Error::other(format!("{OUTPUT_ENV} must be absolute: {}", path.display())).into(),
        );
    }
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

/// Separate processes also isolate rust-i18n's process-wide locale from the
/// ordinary unit tests. Only this child receives a temporary configuration root;
/// no process-wide set_var or production configuration edits are needed.
fn run_isolated(test_name: &str) -> Result<bool> {
    output_directory()?;
    if std::env::var(CHILD_ENV).as_deref() == Ok(test_name) {
        let root = std::env::var_os(CONFIG_ENV)
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::other("missing isolated visual configuration root"))?;
        let expected = root.join("pdf-compressor/quick-profile.json");
        let actual = pdf_core::quick_profile::default_quick_profile_path()?;
        if actual != expected {
            return Err(io::Error::other(format!(
                "platform did not honor the isolated configuration root: {} != {}",
                actual.display(),
                expected.display()
            ))
            .into());
        }
        return Ok(false);
    }

    let sandbox = tempfile::tempdir()?;
    // On Linux dirs-next uses XDG_CONFIG_HOME. Other platforms without this
    // isolation contract fail the check above before constructing AppView.
    let config = sandbox.path().join("config");
    let app_config = config.join("pdf-compressor");
    std::fs::create_dir_all(&app_config)?;
    // Precreate the preset to prevent resolve_preset_config_path from migrating
    // an install-directory legacy file into this otherwise empty sandbox.
    write_profiles(&QuickProfilePaths {
        profile: app_config.join("quick-profile.json"),
        presets: app_config.join("preset-user-config.json"),
    })?;
    let output = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            test_name,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_ENV, test_name)
        .env(CONFIG_ENV, &config)
        .env("XDG_CONFIG_HOME", &config)
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    print!("{stdout}");
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    if !output.status.success() {
        return Err(
            io::Error::other(format!("isolated visual test failed: {}", output.status)).into(),
        );
    }
    // A misspelled --exact filter also exits successfully with zero tests. It
    // must not masquerade as successful capture or accept stale output PNGs.
    if !stdout
        .lines()
        .any(|line| line.starts_with("VISUAL_CAPTURE_COMPLETE "))
    {
        return Err(
            io::Error::other("isolated child produced no completed PNG capture matrix").into(),
        );
    }
    Ok(true)
}

fn write_profiles(paths: &QuickProfilePaths) -> Result<()> {
    pdf_core::preset_config::write_preset_config_at(
        &paths.presets,
        &Presets::default().to_payload(),
    )?;
    pdf_core::quick_profile::write_quick_profile_at(
        &paths.profile,
        &pdf_core::models::QuickProfilePayload::default(),
    )?;
    Ok(())
}

struct CaptureWindow {
    window: AnyWindowHandle,
    view: Entity<AppView>,
    actions: Vec<serde_json::Value>,
    // Retain injected JSON paths for all asynchronous settings loads.
    _files: TempDir,
}

struct CaptureHarness {
    cx: HeadlessAppContext,
    text_system: Arc<dyn PlatformTextSystem>,
    output: PathBuf,
    // Keep the native text backend's owner alive. Windows themselves belong to
    // HeadlessAppContext's TestPlatform with the real renderer factory retained.
    _platform: Rc<dyn Platform>,
}

impl CaptureHarness {
    fn new() -> Result<Self> {
        let output = output_directory()?;
        let headless = HeadlessRenderContext::new()?;
        Ok(Self {
            cx: headless.cx,
            text_system: headless.platform_text_system,
            output,
            _platform: headless._platform,
        })
    }

    fn open(&mut self, case: CaptureCase) -> Result<CaptureWindow> {
        let files = tempfile::tempdir()?;
        let paths = QuickProfilePaths {
            profile: files.path().join("quick-profile.json"),
            presets: files.path().join("preset-user-config.json"),
        };
        write_profiles(&paths)?;
        let task = self.cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: point(px(0.), px(0.)),
                        size: size(px(case.width as f32), px(case.height as f32)),
                    })),
                    focus: false,
                    show: false,
                    ..TitleBar::window_options()
                },
                cx,
                move |window, cx| {
                    // None disables queue restoration/persistence. The production
                    // builder's None branch uses built-in, not user, presets.
                    let view = AppView::build_with_state_path(window, cx, None);
                    view.update(cx, |view, cx| {
                        view.queue.presets = Presets::default();
                        view.queue.draft_settings =
                            view.queue.presets.settings_for(Preset::Balanced);
                        view.quick_profile_paths = Some(paths);
                        view.update_services = Some(offline_update_services());
                        view.native_available = case.native_available;
                        view.set_theme(case.theme, cx);
                        view.set_locale(case.locale, window, cx);
                        view.sync_selected_inputs(window, cx);
                    });
                    view
                },
            )
        });
        let (window, view) = self.cx.foreground_executor.block_test(task)?;
        let mut capture = CaptureWindow {
            window,
            view,
            actions: Vec::new(),
            _files: files,
        };
        // TestWindow starts inactive. Its normal activation callback enables
        // real Focus/Blur/Enter dispatch; do not fake the flag or show an OS window.
        self.cx
            .update_window(capture.window, |_, window, _| window.activate_window())?;
        self.settle(capture.window)?;
        let active = self
            .cx
            .update_window(capture.window, |_, window, _| window.is_window_active())?;
        if !active {
            return Err(io::Error::other("offscreen window activation did not complete").into());
        }
        capture.actions.push(serde_json::json!({ "kind": "activate-offscreen-window", "windowActive": active, "requestedShow": false }));
        let descriptor = super::design::font(FontWeight::NORMAL);
        let resolved_font = self.cx.text_system().resolve_font(&descriptor);
        verify_real_glyphs(self.text_system.as_ref(), resolved_font, case.locale)?;
        Ok(capture)
    }

    fn settle(&mut self, window: AnyWindowHandle) -> Result<()> {
        // Drawing can start icon/asset loads; drain those tasks, then repaint.
        // This advances no real clock and does not sleep or run engine workers.
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.cx.update_window(window, |_, window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            })?;
        }
        self.cx.run_until_parked();
        self.cx.update_window(window, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })?;
        Ok(())
    }

    fn capture(
        &mut self,
        capture: &CaptureWindow,
        case: CaptureCase,
        scene: Scene,
    ) -> Result<PathBuf> {
        self.settle(capture.window)?;
        let active = self
            .cx
            .update_window(capture.window, |_, window, _| window.is_window_active())?;
        if !active {
            return Err(
                io::Error::other("capture window lost its real active focus lifecycle").into(),
            );
        }
        let verbose = visual_verbose();
        let (viewport, dpr, family, regions, registered_count, registered_paths, fixture) =
            self.cx.update_window(capture.window, |_, window, cx| {
                let view = capture.view.read(cx);
                let mut elements = test_support::snapshots(window);
                let registered_count = elements.len();
                elements.sort_by_key(|element| {
                    (
                        element.path().last().map(short_id),
                        element.bounds().origin.y,
                        element.bounds().origin.x,
                    )
                });
                let regions: Vec<_> = elements
                    .iter()
                    .filter(|element| {
                        verbose
                            || element
                                .path()
                                .last()
                                .is_some_and(|id| key_region_id(id, view))
                    })
                    .map(|element| {
                        let bounds = element.bounds();
                        let mut region = serde_json::json!({
                            "id": element.path().last().map(short_id),
                            "x": f32::from(bounds.origin.x),
                            "y": f32::from(bounds.origin.y),
                            "width": f32::from(bounds.size.width),
                            "height": f32::from(bounds.size.height),
                            "visible": element.visible(),
                        });
                        if verbose {
                            region["idPath"] = format!("{:?}", element.path()).into();
                        }
                        region
                    })
                    .collect();
                (
                    window.viewport_size(),
                    window.scale_factor(),
                    Theme::global(cx).font_family.to_string(),
                    regions,
                    registered_count,
                    verbose.then(|| test_support::registered_paths(window)),
                    fixture_summary(view, cx),
                )
            })?;
        if registered_count == 0 || regions.is_empty() {
            return Err(
                io::Error::other("production capture has no observed control bounds").into(),
            );
        }
        if viewport != size(px(case.width as f32), px(case.height as f32)) {
            return Err(
                io::Error::other(format!("unexpected logical viewport: {viewport:?}")).into(),
            );
        }
        if !dpr.is_finite() || (dpr - 2.0).abs() > f32::EPSILON {
            return Err(io::Error::other(format!(
                "expected TestWindow's actual default DPR=2, got {dpr}"
            ))
            .into());
        }
        let image = self
            .cx
            .capture_screenshot(capture.window)
            .map_err(|error| {
                io::Error::other(format!(
                    "real GPU PNG capture failed for {}: {error:#}",
                    scene.name()
                ))
            })?;
        let expected = viewport.to_device_pixels(dpr);
        if image.width() != expected.width.0 as u32 || image.height() != expected.height.0 as u32 {
            return Err(io::Error::other(format!(
                "PNG size {}x{} does not match logical {}x{} at DPR {dpr}",
                image.width(),
                image.height(),
                case.width,
                case.height
            ))
            .into());
        }
        let first = image.get_pixel(0, 0);
        if !image.pixels().any(|pixel| pixel[3] != 0) || image.pixels().all(|pixel| pixel == first)
        {
            return Err(io::Error::other("GPU returned an empty or uniform image").into());
        }
        let path = self.output.join(case.filename(scene, dpr));
        if path.exists() || path.with_extension("json").exists() {
            return Err(io::Error::other(format!(
                "capture would replace prior evidence: {}; use a new output directory",
                path.display()
            ))
            .into());
        }
        // RgbaImage comes from GPUI; do not introduce a separate image dependency.
        image.save(&path)?;
        let mut key_ids: Vec<_> = regions
            .iter()
            .filter_map(|region| region["id"].as_str().map(str::to_owned))
            .collect();
        key_ids.sort();
        key_ids.dedup();
        let font_metadata = self.font_metadata(case.locale)?;
        let sidecar = path.with_extension("json");
        let mut metadata = serde_json::json!({
            "schemaVersion": 1,
            "appVersion": env!("CARGO_PKG_VERSION"),
            "desktopRuntime": { "package": "gpui", "version": "0.3.0", "kit": "1.0.0", "component": "1.0.0" },
            "referenceSource": "archived Vue baseline; no legacy frontend is running",
            "path": path,
            "sidecar": sidecar,
            "scene": scene.name(),
            "referenceCase": scene.reference_case(),
            "referenceQuery": scene.reference_query(),
            "referenceDifference": scene.reference_difference(),
            "theme": case.theme_name(),
            "locale": case.locale_name(),
            "nativeAvailable": case.native_available,
            "variant": if case.native_available { "native" } else { "native-capability-disabled-fixture" },
            "cmykCmsBuild": cfg!(feature = "cmyk-cms"),
            "requestedFontFamily": super::design::FONT_FAMILY,
            "themeFontFamily": family,
            "fontResolution": "real platform shaping/rasterization with GPUI fallback",
            "font": font_metadata,
            "stateSource": if matches!(scene, Scene::SavingPreset | Scene::SavingQuick | Scene::SavingBoth) {
                "frozen test-only native saving fields; no asynchronous save task was started"
            } else if matches!(scene, Scene::Empty | Scene::Settings | Scene::Advanced | Scene::UnitMenu | Scene::QuickUnitMenu) {
                "isolated production AppView and real window input events"
            } else {
                "seeded core models and real window input events; no PDF engine workers were run"
            },
            "logicalWidth": f32::from(viewport.width),
            "logicalHeight": f32::from(viewport.height),
            "pngWidth": image.width(),
            "pngHeight": image.height(),
            "dpr": dpr,
            "registeredIdCount": registered_count,
            "keyIds": key_ids,
            "geometryNote": if registered_count == 0 {
                "no observed IDs; only the actual viewport geometry is available"
            } else if regions.is_empty() {
                "observed controls exist, but no key region IDs were observed; enable PDF_COMPRESSOR_VISUAL_VERBOSE=1 for full paths"
            } else {
                "actual logical bounds from gpui-base snapshots; short key IDs by default"
            },
            "logicalRegions": regions,
            "queueFixture": fixture,
            "actions": capture.actions,
        });
        if let Some(paths) = registered_paths {
            metadata["registeredPaths"] = paths.into();
        }
        std::fs::write(&sidecar, serde_json::to_vec_pretty(&metadata)?)?;
        if verbose {
            println!("VISUAL_CAPTURE {metadata}");
        } else {
            println!(
                "VISUAL_CAPTURE {}",
                serde_json::json!({
                    "path": path, "sidecar": sidecar, "scene": scene.name(),
                    "variant": metadata["variant"], "theme": case.theme_name(),
                    "locale": case.locale_name(), "logicalWidth": metadata["logicalWidth"],
                    "logicalHeight": metadata["logicalHeight"], "pngWidth": image.width(),
                    "pngHeight": image.height(), "dpr": dpr, "registeredIdCount": registered_count,
                    "font": metadata["font"],
                })
            );
        }
        Ok(path)
    }

    fn font_metadata(&self, locale: LocalePreference) -> Result<serde_json::Value> {
        // Match the actual root body descriptor, including its explicit CJK
        // fallbacks, rather than mistaking Theme's default family for the UI font.
        let descriptor = super::design::font(FontWeight::NORMAL);
        let text_system = self.cx.text_system();
        let font_id = text_system.resolve_font(&descriptor);
        verify_real_glyphs(self.text_system.as_ref(), font_id, locale)?;
        let resolved = text_system.get_font_for_id(font_id);
        let metrics = self.text_system.font_metrics(font_id);
        let samples: &[&str] = if locale == LocalePreference::ChineseSimplified {
            &["Wim", "压缩"]
        } else {
            &["Wim"]
        };
        let shaped: Vec<_> = samples.iter().map(|sample| {
            let layout = self.text_system.layout_line(sample, px(14.), &[FontRun { len: sample.len(), font_id }]);
            serde_json::json!({
                "text": sample, "width": f32::from(layout.width),
                "runs": layout.runs.iter().map(|run| serde_json::json!({
                    "fontId": run.font_id.0,
                    "cachedDescriptorFamily": text_system.get_font_for_id(run.font_id).map(|font| font.family.to_string()),
                    "glyphIds": run.glyphs.iter().map(|glyph| glyph.id.0).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            })
        }).collect();
        Ok(serde_json::json!({
            "requestedFamily": descriptor.family.to_string(),
            "requestedFallbacks": format!("{:?}", descriptor.fallbacks),
            "resolvedFontId": font_id.0,
            "resolvedDescriptorFamily": resolved.map(|font| font.family.to_string()),
            "bodyFontSize": 14., "bodyLineHeight": 20., "weight": descriptor.weight.0,
            "unitsPerEm": metrics.units_per_em, "ascent": metrics.ascent,
            "descent": metrics.descent, "capHeight": metrics.cap_height, "xHeight": metrics.x_height,
            "shapedSamples": shaped, "rasterizationVerified": true,
            "availableFontFamilyCount": self.text_system.all_font_names().len(),
            "resolutionNote": "IDs and metrics come from the native text backend; cached descriptors are not guaranteed to name an OS fallback face, and null means that face is not exposed by GPUI's cache",
        }))
    }

    fn seed(&mut self, capture: &mut CaptureWindow, scene: Scene) -> Result<()> {
        println!("VISUAL_SCENE_BEGIN {}", scene.name());
        self.cx.update_window(capture.window, |_, window, cx| {
            capture
                .view
                .update(cx, |view, cx| seed_scene(view, scene, window, cx))
        })??;
        self.settle(capture.window)?;
        println!("VISUAL_SCENE_READY_FOR_INPUT {}", scene.name());
        match scene {
            Scene::Menu => self.open_menu(capture)?,
            Scene::Scroll => self.scroll_queue(capture)?,
            Scene::Advanced => {
                self.open_settings(capture)?;
                if self.cx.update(|cx| capture.view.read(cx).advanced_open) {
                    self.click_control(capture, "advanced-toggle")?;
                }
                self.cx
                    .update(|cx| assert!(!capture.view.read(cx).advanced_open));
            }
            Scene::InvalidMain => {
                self.click_control(capture, "preset-target")?;
                self.type_input(capture, "target-size-mb", "2")?;
                self.type_input(capture, "target-size-mb", "0")?;
                self.cx.update(|cx| -> Result<()> {
                    let view = capture.view.read(cx);
                    if !view.main_target_invalid(cx) || view.target_size_input.read(cx).value().as_ref() != "2" {
                        return Err(io::Error::other(format!(
                            "invalid-main did not restore the committed value with its error: target_mode={}, raw={:?}, accepted_target={:?}, actions={}",
                            view.target_mode, view.target_size_input.read(cx).value(),
                            view.selected_settings().target_file_size_mb,
                            serde_json::to_string(&capture.actions)?,
                        )).into());
                    }
                    Ok(())
                })?;
            }
            Scene::InvalidSettings => {
                self.open_settings(capture)?;
                self.type_input(capture, "quality-input", "0")?;
                // The browser fixture commits change without focusing a field.
                // Use real background clicks to commit native blur and leave
                // the invalid screenshot unfocused, not a controller shortcut.
                self.click_control(capture, "settings-heading")?;
                self.type_input(capture, "percent-input", "0")?;
                self.click_control(capture, "settings-heading")?;
                self.click_control(capture, "quick-target")?;
                self.type_input(capture, "quick-target-value", "0")?;
                self.click_control(capture, "settings-heading")?;
                self.cx.update(|cx| -> Result<()> {
                    let view = capture.view.read(cx);
                    let quality = view.quality_input.read(cx).value();
                    let percent = view.percent_input.read(cx).value();
                    if !view.quality_invalid || !view.percent_invalid || quality.as_ref() != "60" || percent.as_ref() != "68" {
                        return Err(io::Error::other(format!(
                            "invalid-settings did not commit invalid fields: quality_invalid={}, percent_invalid={}, quality_raw={quality:?}, percent_raw={percent:?}, actions={}",
                            view.quality_invalid, view.percent_invalid,
                            serde_json::to_string(&capture.actions)?,
                        )).into());
                    }
                    Ok(())
                })?;
            }
            Scene::SavingPreset | Scene::SavingQuick | Scene::SavingBoth => {
                self.open_settings(capture)?;
                self.freeze_saving(capture, scene)?;
            }
            Scene::UnitMenu => {
                self.click_control(capture, "preset-target")?;
                self.type_input(capture, "target-size-mb", "2")?;
                self.click_control(capture, "main-unit-menu")?;
                self.cx
                    .update(|cx| assert!(capture.view.read(cx).main_unit_open));
                self.require_visible(capture, &["main-unit-kb", "main-unit-mb", "main-unit-gb"])?;
            }
            Scene::QuickUnitMenu => {
                self.open_settings(capture)?;
                self.click_control(capture, "quick-target")?;
                self.click_control(capture, "quick-unit-menu")?;
                self.cx.update(|cx| {
                    let quick = capture.view.read(cx).quick_profile.as_ref().unwrap();
                    assert!(quick.read(cx).is_unit_menu_open_for_visual());
                });
                self.require_visible(
                    capture,
                    &["quick-unit-kb", "quick-unit-mb", "quick-unit-gb"],
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    fn require_visible(&mut self, capture: &CaptureWindow, ids: &[&'static str]) -> Result<()> {
        self.cx
            .update_window(capture.window, |_, window, _| -> Result<()> {
                for &id in ids {
                    let element = test_support::find(window, &[], &ElementId::from(id))
                        .ok_or_else(|| {
                            io::Error::other(format!(
                                "missing real control {id}: {}",
                                registration_hint(window)
                            ))
                        })?;
                    if !element.visible() {
                        return Err(
                            io::Error::other(format!("real control {id} is not visible")).into(),
                        );
                    }
                }
                Ok(())
            })?
    }

    fn click_control(&mut self, capture: &mut CaptureWindow, id: &'static str) -> Result<()> {
        self.settle(capture.window)?;
        self.require_visible(capture, &[id])?;
        let position = self.cx.update_window(capture.window, |_, window, cx| {
            let position = crate::test_support::center_of(window, id);
            crate::test_support::click_window(window, id, cx);
            position
        })?;
        capture.actions.push(serde_json::json!({
            "kind": "pointer-click", "id": id,
            "x": f32::from(position.x), "y": f32::from(position.y),
        }));
        self.settle(capture.window)
    }

    fn type_input(
        &mut self,
        capture: &mut CaptureWindow,
        id: &'static str,
        value: &str,
    ) -> Result<()> {
        self.click_control(capture, id)?;
        // Window::dispatch_action defers the focused action. Drain it in a
        // separate update before typing, or text appends to the old value.
        self.cx.update_window(capture.window, |_, window, cx| {
            window.dispatch_action(Box::new(gpui_component::input::SelectAll), cx);
        })?;
        self.settle(capture.window)?;
        self.cx
            .update_window(capture.window, |_, window, cx| -> Result<()> {
                // Text still goes through the native window's input handler.
                for ch in value.chars() {
                    let keystroke =
                        Keystroke::parse_with_os(&ch.to_string(), cx.platform_info().os)?;
                    if !window.dispatch_keystroke(keystroke, cx) {
                        return Err(io::Error::other(format!(
                            "native input did not handle {ch:?} for {id}"
                        ))
                        .into());
                    }
                }
                // dispatch_keystroke adds simulated IME text. Enter is a
                // control key, not a newline edit after the commit callback.
                let enter = Keystroke::parse_with_os("enter", cx.platform_info().os)?;
                window.dispatch_event(
                    PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: enter.clone(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke: enter }),
                    cx,
                );
                Ok(())
            })??;
        capture
            .actions
            .push(serde_json::json!({ "kind": "select-all-text-enter", "id": id, "value": value }));
        self.settle(capture.window)
    }

    fn open_menu(&mut self, capture: &mut CaptureWindow) -> Result<()> {
        let position = self
            .cx
            .update_window(capture.window, |_, window, cx| -> Result<_> {
                let id = capture
                    .view
                    .read(cx)
                    .queue
                    .selected
                    .ok_or_else(|| io::Error::other("menu fixture has no selected PDF"))?;
                let row = test_support::find(window, &[], &ElementId::from(("job", id.0)))
                    .ok_or_else(|| {
                        io::Error::other("menu requires an observed production job row")
                    })?;
                if !row.visible() {
                    return Err(io::Error::other("menu's production job row is not visible").into());
                }
                let bounds = row.bounds();
                // Match the reference fixture's pointer anchor, not the row center.
                let position = point(
                    (bounds.origin.x + px(32.))
                        .min(window.viewport_size().width - px(230.))
                        .max(px(8.)),
                    (bounds.origin.y + px(36.))
                        .min(window.viewport_size().height - px(110.))
                        .max(px(8.)),
                );
                println!(
                    "VISUAL_INPUT {}",
                    serde_json::json!({
                        "kind": "right-click", "phase": "before-dispatch",
                        "x": f32::from(position.x), "y": f32::from(position.y),
                    })
                );
                window.dispatch_event(
                    PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: None,
                        modifiers: Modifiers::default(),
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseDown(MouseDownEvent {
                        button: MouseButton::Right,
                        position,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                        first_mouse: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::MouseUp(MouseUpEvent {
                        button: MouseButton::Right,
                        position,
                        modifiers: Modifiers::default(),
                        click_count: 1,
                    }),
                    cx,
                );
                println!(
                    "VISUAL_INPUT {}",
                    serde_json::json!({
                        "kind": "right-click", "phase": "after-dispatch",
                        "menuOpen": capture.view.read(cx).context_menu.is_some(),
                    })
                );
                if capture.view.read(cx).context_menu.is_none() {
                    return Err(
                        io::Error::other("real right-click did not open the queue menu").into(),
                    );
                }
                Ok(position)
            })??;
        capture.actions.push(serde_json::json!({ "kind": "right-click", "x": f32::from(position.x), "y": f32::from(position.y) }));
        self.settle(capture.window)?;
        self.require_visible(capture, &["queue-context-menu"])
    }

    fn open_settings(&mut self, capture: &mut CaptureWindow) -> Result<()> {
        if !self.cx.update(|cx| capture.view.read(cx).settings_open) {
            self.click_control(capture, "settings-toggle")?;
        }
        self.cx.update(|cx| -> Result<()> {
            if capture.view.read(cx).settings_open {
                Ok(())
            } else {
                Err(io::Error::other("real navigation click did not open settings").into())
            }
        })?;
        self.settle(capture.window)
    }

    fn freeze_saving(&mut self, capture: &mut CaptureWindow, scene: Scene) -> Result<()> {
        let preset = matches!(scene, Scene::SavingPreset | Scene::SavingBoth);
        let quick = matches!(scene, Scene::SavingQuick | Scene::SavingBoth);
        self.cx.update_window(capture.window, |_, _, cx| {
            capture.view.update(cx, |view, cx| -> Result<()> {
                if preset {
                    view.preset_saving = true;
                }
                if quick {
                    let panel = view
                        .quick_profile
                        .as_ref()
                        .ok_or_else(|| io::Error::other("saving fixture has no quick panel"))?;
                    panel.update(cx, |panel, cx| -> Result<()> {
                        if panel.is_busy() {
                            return Err(io::Error::other(
                                "quick profile has not finished its temporary-file load",
                            )
                            .into());
                        }
                        panel.set_saving_for_visual(true, cx);
                        assert!(panel.is_saving_for_visual());
                        Ok(())
                    })?;
                }
                cx.notify();
                Ok(())
            })
        })??;
        capture.actions.push(serde_json::json!({
            "kind": "freeze-test-only-saving", "preset": preset, "quick": quick,
            "asyncTaskStarted": false,
        }));
        self.settle(capture.window)
    }

    fn scroll_queue(&mut self, capture: &mut CaptureWindow) -> Result<()> {
        let (first, last, before, position) =
            self.cx
                .update_window(capture.window, |_, window, cx| -> Result<_> {
                    let jobs = &capture.view.read(cx).queue.jobs;
                    if jobs.len() <= 5 {
                        return Err(
                            io::Error::other("scroll fixture needs more than five files").into(),
                        );
                    }
                    let first = jobs.first().unwrap().id;
                    let last = jobs.last().unwrap().id;
                    let row = test_support::find(window, &[], &ElementId::from(("job", first.0)))
                        .ok_or_else(|| io::Error::other("missing first scroll row"))?;
                    let before = row.bounds().origin.y;
                    let queue = test_support::find(window, &[], &ElementId::from("queue"))
                        .ok_or_else(|| io::Error::other("missing real queue scroll viewport"))?;
                    let position = queue.bounds().center();
                    window.dispatch_event(
                        PlatformInput::MouseMove(MouseMoveEvent {
                            position,
                            pressed_button: None,
                            modifiers: Modifiers::default(),
                        }),
                        cx,
                    );
                    window.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position,
                            delta: ScrollDelta::Pixels(point(px(0.), px(-600.))),
                            ..Default::default()
                        }),
                        cx,
                    );
                    Ok((first, last, before, position))
                })??;
        self.settle(capture.window)?;
        let (after, last_visible) =
            self.cx
                .update_window(capture.window, |_, window, _| -> Result<_> {
                    let first = test_support::find(window, &[], &ElementId::from(("job", first.0)))
                        .ok_or_else(|| io::Error::other("missing first row after scroll"))?;
                    let last = test_support::find(window, &[], &ElementId::from(("job", last.0)))
                        .ok_or_else(|| io::Error::other("missing last row after scroll"))?;
                    Ok((first.bounds().origin.y, last.visible()))
                })??;
        if after >= before || !last_visible {
            return Err(io::Error::other(format!("native scroll did not reveal the last row: first y {before:?} -> {after:?}, last visible={last_visible}")).into());
        }
        capture.actions.push(serde_json::json!({
            "kind": "scroll", "deltaY": -600., "x": f32::from(position.x), "y": f32::from(position.y),
            "firstRowYBefore": f32::from(before), "firstRowYAfter": f32::from(after), "lastRowVisible": last_visible,
        }));
        Ok(())
    }

    fn close(&mut self, capture: CaptureWindow) -> Result<()> {
        self.cx
            .update_window(capture.window, |_, window, _| window.remove_window())?;
        drop(capture);
        self.cx.run_until_parked();
        Ok(())
    }
}

/// Check actual shaped, rasterized glyphs, including CJK fallback. Merely having
/// some non-background UI pixels would not detect NoopTextSystem's fake text.
fn verify_real_glyphs(
    text_system: &dyn PlatformTextSystem,
    font_id: FontId,
    locale: LocalePreference,
) -> Result<()> {
    let samples: &[&str] = match locale {
        LocalePreference::ChineseSimplified => &["Wim", "压缩"],
        LocalePreference::English => &["Wim"],
        LocalePreference::System => unreachable!("visual captures use an explicit locale"),
    };
    for sample in samples {
        let layout = text_system.layout_line(
            sample,
            px(16.),
            &[FontRun {
                len: sample.len(),
                font_id,
            }],
        );
        if layout.width <= px(0.) || layout.runs.iter().all(|run| run.glyphs.is_empty()) {
            return Err(io::Error::other(format!("real font could not shape {sample:?}")).into());
        }
        for run in &layout.runs {
            for glyph in &run.glyphs {
                if glyph.id.0 == 0 {
                    return Err(io::Error::other(format!(
                        "missing real glyph in {sample:?}; install Latin/CJK fonts"
                    ))
                    .into());
                }
                let params = RenderGlyphParams {
                    font_id: run.font_id,
                    glyph_id: glyph.id,
                    font_size: px(16.),
                    subpixel_variant: point(0, 0),
                    scale_factor: 2.0,
                    is_emoji: glyph.is_emoji,
                    subpixel_rendering: false,
                    dilation: 0,
                };
                let bounds = text_system.glyph_raster_bounds(&params)?;
                let (bitmap_size, bitmap) = text_system.rasterize_glyph(&params, bounds)?;
                if bitmap_size.width.0 <= 0
                    || bitmap_size.height.0 <= 0
                    || !bitmap.iter().any(|byte| *byte != 0)
                {
                    return Err(io::Error::other(format!(
                        "font produced no real glyph pixels for {sample:?}"
                    ))
                    .into());
                }
            }
        }
    }
    Ok(())
}

/// Freeze the actual queue/controller state at the checkpoints in
/// scripts/visual-reference/cases.mjs, without launching pdf-core workers.
/// Selected and the eight-file scroll are supplemental. Interactive settings,
/// invalid inputs and menus are prepared by the harness through real input.
pub(super) fn seed_scene(
    view: &mut AppView,
    scene: Scene,
    window: &mut Window,
    cx: &mut Context<'_, AppView>,
) -> Result<()> {
    if !view.queue.jobs.is_empty() {
        return Err(io::Error::other("seed each scene in a fresh isolated AppView").into());
    }
    if matches!(scene, Scene::Empty | Scene::Settings) {
        return Err(io::Error::other("empty/settings scenes do not need queue fixtures").into());
    }
    if matches!(
        scene,
        Scene::Advanced
            | Scene::SavingPreset
            | Scene::SavingQuick
            | Scene::SavingBoth
            | Scene::UnitMenu
            | Scene::QuickUnitMenu
    ) {
        // These reference scenes have an empty queue. The harness navigates and
        // opens controls through real events, then freezes only saving fields.
        return Ok(());
    }
    if scene == Scene::Toast {
        seed_reference_toasts(view)?;
        cx.notify();
        return Ok(());
    }
    let paths: Vec<_> = if scene == Scene::Scroll {
        REFERENCE_PATHS
            .iter()
            .chain(SCROLL_EXTRA_PATHS.iter())
            .copied()
            .collect()
    } else if matches!(
        scene,
        Scene::Multi | Scene::Analyzing | Scene::Compressing | Scene::Success | Scene::Menu
    ) {
        REFERENCE_PATHS.to_vec()
    } else {
        REFERENCE_PATHS[..1].to_vec()
    };
    let (_, ids) = view
        .queue
        .add_paths(paths.iter().map(|path| PathBuf::from(*path)), &[]);
    let id = *ids
        .first()
        .ok_or_else(|| io::Error::other("could not seed a selected PDF"))?;
    if !matches!(scene, Scene::Selected | Scene::Analyzing | Scene::Password) {
        for id in &ids {
            seed_ready(&mut view.queue, *id)?;
        }
    }
    match scene {
        Scene::Selected => {}
        Scene::Analyzing => {
            // The browser's FIFO analysis is held on the first document; the
            // other three documents are still selected/queued, without analysis.
            for id in &ids {
                view.scheduler.queue_analysis(*id);
            }
            if view.scheduler.pop_analysis() != Some(id) {
                return Err(io::Error::other("could not seed the analysis scheduler").into());
            }
            let (token, path, _, _) = view
                .queue
                .begin_analysis(id)
                .ok_or_else(|| io::Error::other("could not seed analyzing state"))?;
            if !view
                .queue
                .apply_progress(id, token, &path, ProgressUpdate::new("analyzing", 37.0))
            {
                return Err(io::Error::other("could not seed held analysis progress").into());
            }
            view.analysis_running = true;
        }
        Scene::Ready
        | Scene::Multi
        | Scene::Scroll
        | Scene::InvalidMain
        | Scene::InvalidSettings => {}
        Scene::Compressing => {
            // Match the reference's two-worker run: first two held at 42/68%,
            // the remaining two keep their analyzed Ready state.
            for (&id, percent) in ids.iter().take(2).zip([42.0, 68.0]) {
                let (token, path, _, _, _) = view
                    .queue
                    .begin_compression(id)
                    .ok_or_else(|| io::Error::other("could not seed compressing state"))?;
                if !view.queue.apply_progress(
                    id,
                    token,
                    &path,
                    ProgressUpdate::new("compressing", percent),
                ) {
                    return Err(io::Error::other("could not seed held compression progress").into());
                }
            }
            view.compression_targets = ids.iter().skip(2).copied().collect();
            view.queue.compression_running = true;
            if !view.scheduler.begin_compression() {
                return Err(io::Error::other("could not seed the compression scheduler").into());
            }
            view.compression_workers = 2;
            view.compression_limit = 2;
        }
        Scene::Success | Scene::Menu => {
            for id in &ids {
                seed_success(&mut view.queue, *id)?;
            }
        }
        Scene::Error => {
            let detail = if view.preferences.locale == LocalePreference::ChineseSimplified {
                "输出目录不可写。"
            } else {
                "The output directory is not writable."
            };
            let error = seed_error(
                &mut view.queue,
                id,
                AppError::Io(io::Error::other(detail)),
                true,
                "Unable to write the compressed PDF to the output directory.",
            )?;
            // Browser compressJob keeps analysis, records error.io and pushes
            // one danger toast; it does not add a separate global notice.
            view.toasts.push(Notice::from(error));
        }
        Scene::Target => {
            view.target_mode = true;
            view.target_size_input
                .update(cx, |input, cx| input.set_value("2", window, cx));
            view.apply_target_size(cx);
        }
        Scene::Password => {
            let error = seed_error(
                &mut view.queue,
                id,
                AppError::PasswordRequired,
                false,
                "This PDF needs an open password.",
            )?;
            let mut notice = Notice::from(error);
            // normalizeError in the browser uses danger even for password errors.
            notice.tone = NoticeTone::Danger;
            view.toasts.push(notice);
            view.password_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            if !view.queue.selected_needs_password() {
                return Err(io::Error::other("password fixture did not request a password").into());
            }
        }
        Scene::Empty
        | Scene::Settings
        | Scene::Advanced
        | Scene::Toast
        | Scene::SavingPreset
        | Scene::SavingQuick
        | Scene::SavingBoth
        | Scene::UnitMenu
        | Scene::QuickUnitMenu => {
            unreachable!("handled before seeding")
        }
    }
    // addSourcePaths selects the first job; cases.mjs also restores that
    // selection after starting/completing compression. Multi maps to `queue`.
    if !view.queue.select(id) {
        return Err(io::Error::other("could not select the first reference PDF").into());
    }
    view.sync_selected_inputs(window, cx);
    pause_toasts(view)?;
    cx.notify();
    Ok(())
}

fn reference_analysis(path: &Path) -> Result<AnalysisResponse> {
    let index = REFERENCE_PATHS
        .iter()
        .position(|candidate| path == Path::new(candidate))
        .or_else(|| {
            SCROLL_EXTRA_PATHS
                .iter()
                .position(|candidate| path == Path::new(candidate))
        })
        .ok_or_else(|| {
            io::Error::other(format!("unknown reference document: {}", path.display()))
        })?;
    Ok(AnalysisResponse {
        file_size_bytes: [12_582_912.0, 8_388_608.0, 1_258_291.0, 4_194_304.0][index],
        page_count: [24, 48, 6, 18][index],
        image_object_count: [18, 42, 2, 8][index],
        document_kind: if index == 2 { "text-native" } else { "mixed" }.into(),
        scanned_confidence: 12.0,
        image_coverage: [64.0, 82.0, 8.0, 35.0][index],
        estimated_savings_percent: [58.0, 64.0, 18.0, 42.0][index],
        recommended_preset: if index == 2 {
            "conservative"
        } else {
            "balanced"
        }
        .into(),
        max_image_edge_px: 2400,
        recommended_max_image_size_px: 1920,
        recommended_image_quality: 72,
        is_likely_scanned: false,
        // The reference deliberately supplies no notes; do not invent backend
        // warnings or scanned-pipeline notices to fill the activity report.
        notices: Vec::new(),
    })
}

fn reference_compression(path: &Path, settings: &Settings) -> Result<CompressionResponse> {
    let original_size_bytes = reference_analysis(path)?.file_size_bytes;
    // Positive sizes: f64::round matches the mock's Math.round(size * 0.42).
    let compressed_size_bytes = (original_size_bytes * 0.42).round();
    let directory = settings
        .output_dir
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or(REFERENCE_DIRECTORY);
    let base = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".pdf"))
        .ok_or_else(|| io::Error::other("reference output requires a PDF file name"))?;
    Ok(CompressionResponse {
        output_path: format!("{directory}/{base}.compressed.pdf"),
        original_size_bytes,
        compressed_size_bytes,
        saved_bytes: original_size_bytes - compressed_size_bytes,
        savings_percent: 58.0,
        elapsed_ms: 1840,
        images_recompressed: 16,
        images_skipped: 2,
        images_deduplicated: 3,
        streams_compressed: 24,
        metadata_removed: true,
        output_was_smaller: true,
        notices: Vec::new(),
    })
}

fn seed_ready(queue: &mut Queue, id: JobId) -> Result<()> {
    let (token, path, _, _) = queue
        .begin_analysis(id)
        .ok_or_else(|| io::Error::other("could not start analysis fixture"))?;
    if !queue.finish_analysis(id, token, &path, reference_analysis(&path)?) {
        return Err(io::Error::other("could not finish analysis fixture").into());
    }
    if queue.find(id).map(|job| job.status) != Some(JobStatus::Ready) {
        return Err(io::Error::other("analysis fixture is not ready").into());
    }
    Ok(())
}

fn seed_success(queue: &mut Queue, id: JobId) -> Result<()> {
    let (token, path, settings, _, _) = queue
        .begin_compression(id)
        .ok_or_else(|| io::Error::other("could not start compression fixture"))?;
    if !queue.finish_compression(id, token, &path, reference_compression(&path, &settings)?) {
        return Err(io::Error::other("could not finish compression fixture").into());
    }
    Ok(())
}

fn seed_error(
    queue: &mut Queue,
    id: JobId,
    error: AppError,
    during_compression: bool,
    fallback: &str,
) -> Result<AppErrorPayload> {
    let started = if during_compression {
        queue
            .begin_compression(id)
            .map(|(token, path, _, _, _)| (token, path))
    } else {
        queue
            .begin_analysis(id)
            .map(|(token, path, _, _)| (token, path))
    };
    let (token, path) = started.ok_or_else(|| io::Error::other("could not start error fixture"))?;
    if !queue.fail(id, token, &path, error) {
        return Err(io::Error::other("could not finish error fixture").into());
    }
    let payload = queue
        .find_mut(id)
        .and_then(|job| job.error.as_mut())
        .ok_or_else(|| io::Error::other("error fixture has no payload"))?;
    payload.fallback = fallback.to_owned();
    Ok(payload.clone())
}

fn seed_reference_toasts(view: &mut AppView) -> Result<()> {
    // cases.mjs reports notices before adding any source paths. Preserve order,
    // reference IDs, tones and localized bodies using the real Toasts model.
    view.toasts
        .push(Notice::from(AppError::MissingInput(PathBuf::from(
            ARCHIVED_REPORT,
        ))));
    for (code, tone, title, body) in [
        (
            "reference:queue-locked",
            NoticeTone::Warning,
            "upload.lockedTag",
            "composable.errors.queueLocked",
        ),
        (
            "reference:preset-saved",
            NoticeTone::Success,
            "settings.presetSavedTitle",
            "settings.presetSavedBody",
        ),
    ] {
        let mut notice = Notice::local(code, tone);
        notice.fallback = super::copy::text(body);
        view.toasts
            .push_with_title(notice, super::copy::text(title));
    }
    pause_toasts(view)
}

fn pause_toasts(view: &mut AppView) -> Result<()> {
    let ids: Vec<_> = view.toasts.items().iter().map(|toast| toast.id).collect();
    for id in ids {
        if !view.toasts.pause(id) {
            return Err(io::Error::other("could not pause a reference toast").into());
        }
    }
    Ok(())
}

fn run_capture_matrix(test_name: &str, group: CaptureGroup) -> Result<()> {
    let filters = CaptureFilters::from_env()?;
    let pages = CaptureGroup::Pages.plan();
    let seeded = CaptureGroup::Seeded.plan();
    if !pages
        .iter()
        .chain(&seeded)
        .any(|spec| filters.includes(spec))
    {
        return Err(io::Error::other(
            "visual filters match no supported scene/variant combination",
        )
        .into());
    }
    let group_matches = match group {
        CaptureGroup::Pages => &pages,
        CaptureGroup::Seeded => &seeded,
    }
    .iter()
    .any(|spec| filters.includes(spec));
    if !group_matches {
        return Err(
            io::Error::other("visual filters match no scene in the requested test group").into(),
        );
    }
    if run_isolated(test_name)? {
        return Ok(());
    }
    let default_total = pages.len() + seeded.len();
    let default_plan = match group {
        CaptureGroup::Pages => pages,
        CaptureGroup::Seeded => seeded,
    };
    let default_count = default_plan.len();
    let selected: Vec<_> = default_plan
        .into_iter()
        .filter(|spec| filters.includes(spec))
        .collect();
    let planned_count = selected.len();
    println!(
        "VISUAL_CAPTURE_PLAN {}",
        serde_json::json!({
            "selectedPlannedCount": planned_count, "defaultGroupPlannedCount": default_count,
            "defaultTotalPlannedCount": default_total, "filters": filters.summary(),
            "note": "planned counts only; VISUAL_CAPTURE_COMPLETE reports files actually written",
        })
    );
    let mut written = Vec::new();
    let mut sidecars = Vec::new();
    let mut unique = HashSet::new();
    if !selected.is_empty() {
        let mut harness = CaptureHarness::new()?;
        for spec in selected {
            let mut capture = harness.open(spec.case)?;
            match spec.scene {
                Scene::Empty => {}
                Scene::Settings => harness.open_settings(&mut capture)?,
                _ => harness.seed(&mut capture, spec.scene)?,
            }
            let path = harness.capture(&capture, spec.case, spec.scene)?;
            assert!(
                path.is_file(),
                "missing freshly captured PNG: {}",
                path.display()
            );
            assert!(
                unique.insert(path.clone()),
                "duplicate capture filename: {}",
                path.display()
            );
            let sidecar = path.with_extension("json");
            let metadata: serde_json::Value = serde_json::from_slice(&std::fs::read(&sidecar)?)?;
            assert_eq!(metadata["scene"].as_str(), Some(spec.scene.name()));
            assert_eq!(
                metadata["nativeAvailable"].as_bool(),
                Some(spec.case.native_available)
            );
            assert_eq!(
                metadata["logicalWidth"].as_f64(),
                Some(f64::from(spec.case.width))
            );
            assert_eq!(
                metadata["logicalHeight"].as_f64(),
                Some(f64::from(spec.case.height))
            );
            assert!(metadata["dpr"].as_f64().is_some_and(|value| value > 0.));
            assert!(metadata["font"]["rasterizationVerified"].as_bool() == Some(true));
            written.push(path);
            sidecars.push(sidecar);
            harness.close(capture)?;
        }
    }
    assert_eq!(written.len(), planned_count);
    assert_eq!(sidecars.len(), written.len());
    println!(
        "VISUAL_CAPTURE_COMPLETE {}",
        serde_json::json!({
            "count": written.len(), "sidecarCount": sidecars.len(), "paths": written, "sidecars": sidecars,
            "selectedPlannedCount": planned_count, "defaultGroupPlannedCount": default_count,
            "defaultTotalPlannedCount": default_total, "defaultGroupExecuted": planned_count == default_count,
            "filteredOutGroup": planned_count == 0, "filters": filters.summary(),
        })
    );
    Ok(())
}

#[test]
#[ignore = "Requires real Latin/CJK system fonts and a GPU headless renderer; set PDF_COMPRESSOR_VISUAL_OUT and run explicitly with --ignored"]
fn capture_empty_and_settings() -> Result<()> {
    run_capture_matrix(
        "app::view::visual::capture_empty_and_settings",
        CaptureGroup::Pages,
    )
}

#[test]
#[ignore = "Requires real Latin/CJK system fonts and a GPU headless renderer; set PDF_COMPRESSOR_VISUAL_OUT and run explicitly with --ignored"]
fn capture_seeded_states() -> Result<()> {
    run_capture_matrix(
        "app::view::visual::capture_seeded_states",
        CaptureGroup::Seeded,
    )
}

fn tag_interaction_capture(path: PathBuf, tag: &str, detail: serde_json::Value) -> Result<PathBuf> {
    let sidecar = path.with_extension("json");
    let mut metadata: serde_json::Value = serde_json::from_slice(&std::fs::read(&sidecar)?)?;
    let original = metadata["scene"]
        .as_str()
        .ok_or_else(|| io::Error::other("capture has no scene"))?
        .to_owned();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::other("capture has no file name"))?;
    let suffix = name
        .strip_prefix(&original)
        .ok_or_else(|| io::Error::other("capture name does not match its scene"))?;
    let tagged = path.with_file_name(format!("{tag}{suffix}"));
    let tagged_sidecar = tagged.with_extension("json");
    if tagged.exists() || tagged_sidecar.exists() {
        return Err(io::Error::other(format!(
            "interaction capture would replace prior evidence: {}; use a new output directory",
            tagged.display()
        ))
        .into());
    }
    metadata["sourceScene"] = original.into();
    metadata["scene"] = tag.into();
    metadata["path"] = serde_json::to_value(&tagged)?;
    metadata["sidecar"] = serde_json::to_value(&tagged_sidecar)?;
    metadata["interactionDetail"] = detail;
    std::fs::rename(path, &tagged)?;
    std::fs::rename(sidecar, &tagged_sidecar)?;
    std::fs::write(tagged_sidecar, serde_json::to_vec_pretty(&metadata)?)?;
    Ok(tagged)
}

#[test]
#[ignore = "Requires real fonts and a native headless renderer; set PDF_COMPRESSOR_VISUAL_OUT and run explicitly with --ignored"]
fn capture_interaction_details() -> Result<()> {
    if run_isolated("app::view::visual::capture_interaction_details")? {
        return Ok(());
    }
    let mut harness = CaptureHarness::new()?;
    // Intermediate base-scene names must not overwrite the normal page matrix.
    harness.output = harness.output.join("interaction-details");
    std::fs::create_dir_all(&harness.output)?;
    let mut paths = Vec::new();
    for &locale in LOCALES {
        for &theme in THEMES {
            for locked in [false, true] {
                let case = CaptureCase {
                    width: 1200,
                    height: 860,
                    theme,
                    locale,
                    native_available: true,
                };
                let mut capture = harness.open(case)?;
                let scene = if locked {
                    Scene::Compressing
                } else {
                    Scene::Empty
                };
                if locked {
                    harness.seed(&mut capture, scene)?;
                }
                let geometry = harness.cx.update_window(capture.window, |_, window, cx| -> Result<_> {
                    let position = test_support::find(window, &[], &ElementId::from("upload-panel"))
                        .ok_or_else(|| io::Error::other("upload panel is not observed"))?.bounds().center();
                    let path = if locked { REFERENCE_PATHS[0] } else { "/home/reference/Documents/not-a-pdf.txt" };
                    window.dispatch_event(PlatformInput::FileDrop(gpui::FileDropEvent::Entered {
                        position, paths: gpui::ExternalPaths(vec![PathBuf::from(path)].into()),
                    }), cx);
                    crate::test_support::render_frame(window, cx);
                    window.dispatch_event(PlatformInput::FileDrop(gpui::FileDropEvent::Submit { position }), cx);
                    crate::test_support::render_frame(window, cx);
                    let feedback = test_support::find(window, &[], &ElementId::from("drop-feedback"))
                        .ok_or_else(|| io::Error::other("real drop did not render its warning"))?;
                    if !feedback.visible() { return Err(io::Error::other("drop warning is not visible").into()); }
                    let bounds = feedback.bounds();
                    Ok(serde_json::json!({ "x": f32::from(bounds.origin.x), "y": f32::from(bounds.origin.y),
                        "width": f32::from(bounds.size.width), "height": f32::from(bounds.size.height) }))
                })??;
                capture.actions.push(serde_json::json!({ "kind": "file-drop", "locked": locked, "initialWarningGeometry": geometry }));
                harness.settle(capture.window)?;
                let geometry = harness.cx.update_window(capture.window, |_, window, _| -> Result<_> {
                    let bounds = test_support::find(window, &[], &ElementId::from("drop-feedback"))
                        .ok_or_else(|| io::Error::other("settled drop warning is not observed"))?.bounds();
                    Ok(serde_json::json!({ "x": f32::from(bounds.origin.x), "y": f32::from(bounds.origin.y),
                        "width": f32::from(bounds.size.width), "height": f32::from(bounds.size.height) }))
                })??;
                let path = harness.capture(&capture, case, scene)?;
                paths.push(tag_interaction_capture(path, if locked { "drop-locked" } else { "drop-invalid" },
                    serde_json::json!({ "warningVisible": true, "warningGeometry": geometry, "expirySeconds": 6 }))?);
                harness.close(capture)?;
            }
        }
    }
    for &theme in THEMES {
        let case = CaptureCase {
            width: 1440,
            height: 900,
            theme,
            locale: LocalePreference::English,
            native_available: true,
        };
        let mut capture = harness.open(case)?;
        harness.open_settings(&mut capture)?;
        harness.click_control(&mut capture, "quality-input")?;
        harness
            .cx
            .update_window(capture.window, |_, window, cx| -> Result<()> {
                let key = Keystroke::parse_with_os("tab", cx.platform_info().os)?;
                window.dispatch_event(
                    PlatformInput::KeyDown(gpui::KeyDownEvent {
                        keystroke: key.clone(),
                        is_held: false,
                        prefer_character_input: false,
                    }),
                    cx,
                );
                window.dispatch_event(
                    PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke: key }),
                    cx,
                );
                Ok(())
            })??;
        harness.settle(capture.window)?;
        harness
            .cx
            .update_window(capture.window, |_, window, cx| -> Result<()> {
                let focus = capture
                    .view
                    .read(cx)
                    .control_focus
                    .get("quality-slider")
                    .ok_or_else(|| io::Error::other("quality range has no focus handle"))?;
                if !focus.is_focused(window) || !window.last_input_was_keyboard() {
                    return Err(io::Error::other("real Tab did not focus the quality range").into());
                }
                Ok(())
            })??;
        capture.actions.push(serde_json::json!({ "kind": "key-down-up", "key": "tab", "focusedControl": "quality-slider" }));
        let path = harness.capture(&capture, case, Scene::Settings)?;
        paths.push(tag_interaction_capture(
            path,
            "range-focus",
            serde_json::json!({ "focusedControl": "quality-slider", "inputModality": "keyboard" }),
        )?);
        harness.close(capture)?;
    }
    assert_eq!(paths.len(), 10);
    println!(
        "VISUAL_CAPTURE_COMPLETE {}",
        serde_json::json!({ "count": paths.len(), "sidecarCount": paths.len(), "paths": paths })
    );
    Ok(())
}

#[test]
fn capture_plan_contract() -> Result<()> {
    let pages = CaptureGroup::Pages.plan();
    let seeded = CaptureGroup::Seeded.plan();
    let axes = VIEWPORTS.len() * THEMES.len() * LOCALES.len();
    assert_eq!(pages.len(), axes * PAGE_SCENES.len() * 2);
    assert_eq!(seeded.len(), axes * SEEDED_SCENES.len());
    let names: HashSet<_> = pages
        .iter()
        .chain(&seeded)
        .map(|spec| spec.case.filename(spec.scene, 2.))
        .collect();
    assert_eq!(names.len(), pages.len() + seeded.len());
    let filters = CaptureFilters::parse(
        Some("main-empty-native,settings-browser-preview"),
        Some("1200x800"),
        Some("light"),
        Some("zh"),
    )?;
    let selected: Vec<_> = pages.iter().filter(|spec| filters.includes(spec)).collect();
    assert_eq!(selected.len(), 2);
    assert!(
        selected.iter().all(|spec| spec.case.height == 800
            && spec.case.locale == LocalePreference::ChineseSimplified)
    );
    let native = selected
        .iter()
        .find(|spec| spec.case.native_available)
        .unwrap();
    let preview = selected
        .iter()
        .find(|spec| !spec.case.native_available)
        .unwrap();
    assert!(native.case.filename(native.scene, 2.).contains("-native-"));
    assert_eq!(
        preview.case.filename(preview.scene, 2.),
        "settings-light-zh-CN-1200x800-dpr2.png"
    );
    for name in [
        "empty",
        "settings",
        "queue",
        "analyzing",
        "ready",
        "compressing",
        "success",
        "error",
        "target",
        "password",
        "toast",
        "multi-file",
        "processing",
        "invalid",
        "advanced",
        "saving",
        "toasts",
        "menus",
    ] {
        Scene::parse(name)?;
    }
    assert!(CaptureFilters::parse(Some("typo"), None, None, None).is_err());
    assert!(CaptureFilters::parse(None, Some("0x0"), None, None).is_err());
    assert!(CaptureFilters::parse(None, None, Some("system"), None).is_err());
    assert!(CaptureFilters::parse(None, None, None, Some("unknown")).is_err());
    assert!(CaptureFilters::parse(Some(""), None, None, None).is_err());
    let files = tempfile::tempdir()?;
    let source = files.path().join("source-fixture.bin");
    let target = files.path().join("tagged-fixture.bin");
    std::fs::write(&source, b"new evidence")?;
    std::fs::write(source.with_extension("json"), br#"{"scene":"source"}"#)?;
    std::fs::write(&target, b"prior evidence")?;
    assert!(tag_interaction_capture(source.clone(), "tagged", serde_json::Value::Null).is_err());
    assert_eq!(std::fs::read(&source)?, b"new evidence");
    assert_eq!(std::fs::read(&target)?, b"prior evidence");
    println!(
        "VISUAL_DEFAULT_PLAN {}",
        serde_json::json!({
            "pages": pages.len(), "seeded": seeded.len(), "total": pages.len() + seeded.len(),
            "note": "computed plan contract; no screenshots were rendered by this test",
        })
    );
    Ok(())
}
