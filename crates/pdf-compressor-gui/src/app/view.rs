use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    time::{Duration, Instant},
};

use async_channel::Receiver;
use gpui::prelude::*;
use gpui::{
    AnyWindowHandle, App, Bounds, Context, Entity, FocusHandle, PathPromptOptions, Pixels, Point,
    Window, WindowBounds, WindowOptions, px, size,
};
use gpui_component::TitleBar;
use gpui_component::input::{InputEvent, InputState};
use gpui_kit::base::slider::{SliderEvent, SliderState, SliderValue};
use pdf_core::{BilevelCodec, models::ProgressUpdate};

pub(crate) mod copy;
pub(crate) mod design;
mod overlays;
pub(crate) mod primitives;
mod queue_panel;
mod settings_panel;
mod shell;
#[cfg(test)]
mod visual;

use super::{
    engine,
    job::{JobId, JobStatus},
    locale::{self, Text},
    notices::{Notice, NoticeContext, NoticeTone},
    outputs::SessionOutputs,
    persistence,
    prefs::{LocalePreference, Preferences, ThemePreference},
    presets::Presets,
    queue::{Queue, QueueMutation},
    quick_profile::{ColorMode, TargetUnit},
    quick_profile_view::{QuickProfileEvent, QuickProfilePaths, QuickProfileView},
    scheduler::{CancelToken, Scheduler, analysis_concurrency, compression_concurrency},
    settings::{MAX_TARGET_SIZE_MB, MIN_TARGET_SIZE_MB, Preset, Settings},
    update_view::{UpdateServices, UpdateView},
};

#[cfg(test)]
type OutputOpener =
    std::sync::Arc<dyn Fn(&std::path::Path, bool) -> Result<(), pdf_core::AppError> + Send + Sync>;

pub struct AppView {
    queue: Queue,
    scheduler: Scheduler,
    analysis_running: bool,
    analysis_workers: usize,
    compression_targets: VecDeque<JobId>,
    compression_workers: usize,
    compression_limit: usize,
    active_workers: Vec<Receiver<()>>,
    preferences: Preferences,
    settings_open: bool,
    advanced_open: bool,
    target_mode: bool,
    target_invalid: bool,
    target_unit: TargetUnit,
    main_unit_open: bool,
    main_unit_index: usize,
    main_unit_focus: FocusHandle,
    main_unit_trigger: FocusHandle,
    native_available: bool,
    input_window: AnyWindowHandle,
    output_dir_input: Entity<InputState>,
    target_size_input: Entity<InputState>,
    quality_input: Entity<InputState>,
    percent_input: Entity<InputState>,
    quality_slider: Entity<SliderState>,
    percent_slider: Entity<SliderState>,
    quality_invalid: bool,
    percent_invalid: bool,
    editing_quality: bool,
    editing_percent: bool,
    quality_draft_dirty: bool,
    percent_draft_dirty: bool,
    syncing_inputs: bool,
    preset_saving: bool,
    presets_load_failed: bool,
    control_focus: HashMap<&'static str, FocusHandle>,
    password_input: Entity<InputState>,
    password_for: Option<(JobId, u64)>,
    dismissed_password: Option<(JobId, u64)>,
    context_menu: Option<(JobId, Point<Pixels>)>,
    context_focus: FocusHandle,
    row_focus: HashMap<JobId, FocusHandle>,
    toasts: super::toasts::Toasts,
    toast_timer_generation: u64,
    outputs: SessionOutputs,
    state_writer: persistence::GuiStateWriter,
    restore_complete: bool,
    restoring_entries: Vec<persistence::PersistedEntry>,
    pending_external_paths: Vec<PathBuf>,
    #[cfg(test)]
    _config_fixture: tempfile::TempDir,
    quick_profile: Option<Entity<QuickProfileView>>,
    quick_profile_paths: Option<QuickProfilePaths>,
    update_view: Option<Entity<UpdateView>>,
    update_services: Option<UpdateServices>,
    #[cfg(test)]
    output_opener: Option<OutputOpener>,
    last_error: Option<Notice>,
}

impl AppView {
    pub fn build(window: &mut Window, cx: &mut App) -> Entity<Self> {
        #[cfg(not(test))]
        let (state_path, presets_result) = (
            persistence::default_queue_state_path().ok(),
            Presets::load_default(),
        );
        #[cfg(test)]
        let (state_path, presets_result) = (None, Ok(Presets::default()));
        Self::build_with_environment(window, cx, state_path, presets_result)
    }

    #[cfg(test)]
    fn build_with_state_path(
        window: &mut Window,
        cx: &mut App,
        state_path: Option<PathBuf>,
    ) -> Entity<Self> {
        // A fixture path is not permission to read shared user configuration.
        Self::build_with_environment(window, cx, state_path, Ok(Presets::default()))
    }

    fn build_with_environment(
        window: &mut Window,
        cx: &mut App,
        state_path: Option<PathBuf>,
        presets_result: Result<Presets, pdf_core::AppError>,
    ) -> Entity<Self> {
        let mut queue = Queue::new();
        let (presets_load_failed, preset_error) = match presets_result {
            Ok(presets) => {
                queue.presets = presets;
                queue.draft_settings = queue.presets.settings_for(Preset::Balanced);
                (false, None)
            }
            Err(error) => (
                true,
                Some(Notice::from(error).with_context(NoticeContext::PresetLoad)),
            ),
        };
        let mut restored_entries = Vec::new();
        let mut preferences = Preferences::default();
        let mut restore_error = None;
        if let Some(path) = state_path.as_deref() {
            match persistence::load_gui_state_at(path) {
                Ok(state) => {
                    preferences = state.preferences;
                    restored_entries = state.entries;
                }
                Err(error) => {
                    let error = match error {
                        persistence::GuiStateError::Io(error) => pdf_core::AppError::Io(error),
                        error => pdf_core::AppError::Config(error.to_string()),
                    };
                    restore_error =
                        Some(Notice::from(error).with_context(NoticeContext::QueueRestore));
                }
            }
        }
        apply_preferences(&preferences, Some(window), cx);
        let output_dir_input = cx
            .new(|cx| InputState::new(window, cx).placeholder(locale::text(Text::OutputDirectory)));
        let target_size_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(locale::text(Text::TargetMb)));
        let quality_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(queue.draft_settings.image_quality.to_string())
        });
        let percent_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(queue.draft_settings.max_image_size_percent.to_string())
        });
        let quality_slider = cx.new(|_| {
            SliderState::new()
                .min(1.0)
                .max(100.0)
                .step(1.0)
                .default_value(f32::from(queue.draft_settings.image_quality))
        });
        let percent_slider = cx.new(|_| {
            SliderState::new()
                .min(5.0)
                .max(100.0)
                .step(1.0)
                .default_value(f32::from(queue.draft_settings.max_image_size_percent))
        });
        let password_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(locale::text(Text::PdfPassword)));
        let mut toasts = super::toasts::Toasts::default();
        let now = cx.background_executor().now();
        if let Some(notice) = &restore_error {
            toasts.push_at(notice.clone(), now);
        }
        if let Some(notice) = &preset_error {
            toasts.push_at(notice.clone(), now);
        }
        let state_writer = persistence::GuiStateWriter::new(state_path, restore_error.is_none());
        let last_error = preset_error.or(restore_error);
        let restore_complete = restored_entries.is_empty();
        #[cfg(test)]
        let config_fixture =
            tempfile::tempdir().expect("create isolated GUI configuration fixture");
        #[cfg(test)]
        let quick_profile_paths = Some(QuickProfilePaths {
            profile: config_fixture.path().join("quick-profile.json"),
            presets: config_fixture.path().join("preset-user-config.json"),
        });
        #[cfg(not(test))]
        let quick_profile_paths = None;
        let mut view = Self {
            queue,
            scheduler: Scheduler::default(),
            analysis_running: false,
            analysis_workers: 0,
            compression_targets: VecDeque::new(),
            compression_workers: 0,
            compression_limit: 0,
            active_workers: Vec::new(),
            preferences,
            settings_open: false,
            advanced_open: true,
            target_mode: false,
            target_invalid: false,
            target_unit: TargetUnit::Mb,
            main_unit_open: false,
            main_unit_index: 1,
            main_unit_focus: cx.focus_handle(),
            main_unit_trigger: cx.focus_handle(),
            native_available: true,
            input_window: window.window_handle(),
            output_dir_input,
            target_size_input,
            quality_input,
            percent_input,
            quality_slider,
            percent_slider,
            quality_invalid: false,
            percent_invalid: false,
            editing_quality: false,
            editing_percent: false,
            quality_draft_dirty: false,
            percent_draft_dirty: false,
            syncing_inputs: false,
            preset_saving: false,
            presets_load_failed,
            control_focus: HashMap::new(),
            password_input,
            password_for: None,
            dismissed_password: None,
            context_menu: None,
            context_focus: cx.focus_handle(),
            row_focus: HashMap::new(),
            toasts,
            toast_timer_generation: 0,
            outputs: SessionOutputs::default(),
            state_writer,
            restore_complete,
            restoring_entries: restored_entries.clone(),
            pending_external_paths: Vec::new(),
            #[cfg(test)]
            _config_fixture: config_fixture,
            quick_profile: None,
            quick_profile_paths,
            update_view: None,
            update_services: None,
            #[cfg(test)]
            output_opener: None,
            last_error,
        };
        let entries = std::mem::take(&mut restored_entries);
        let window_handle = window.window_handle();
        let entity = cx.new(|cx| {
            cx.observe_window_appearance(window, |view: &mut Self, window, cx| {
                view.system_appearance_changed(window.appearance(), Some(window), cx);
            })
            .detach();
            for (field, slider) in [
                ("quality", view.quality_slider.clone()),
                ("size-percent", view.percent_slider.clone()),
            ] {
                cx.subscribe(&slider, move |view: &mut Self, _, event, cx| {
                    if let SliderEvent::Change(SliderValue::Single(value)) = event {
                        view.set_number(field, f64::from(*value), cx);
                    }
                })
                .detach();
            }
            for (field, input) in [
                ("quality", view.quality_input.clone()),
                ("size-percent", view.percent_input.clone()),
            ] {
                cx.subscribe_in(
                    &input,
                    window,
                    move |view: &mut Self, _, event, window, cx| match event {
                        InputEvent::Focus => match field {
                            "quality" => view.editing_quality = true,
                            "size-percent" => view.editing_percent = true,
                            _ => unreachable!(),
                        },
                        InputEvent::Blur | InputEvent::PressEnter { .. } => {
                            match field {
                                "quality" => {
                                    view.editing_quality = false;
                                    view.quality_draft_dirty = false;
                                }
                                "size-percent" => {
                                    view.editing_percent = false;
                                    view.percent_draft_dirty = false;
                                }
                                _ => unreachable!(),
                            }
                            view.apply_number_input(field, window, cx);
                        }
                        InputEvent::Change => {
                            if !view.syncing_inputs {
                                match field {
                                    "quality" => {
                                        view.quality_invalid = false;
                                        view.quality_draft_dirty = true;
                                    }
                                    "size-percent" => {
                                        view.percent_invalid = false;
                                        view.percent_draft_dirty = true;
                                    }
                                    _ => unreachable!(),
                                }
                                cx.notify();
                            }
                        }
                    },
                )
                .detach();
            }
            cx.subscribe_in(
                &view.target_size_input,
                window,
                |view: &mut Self, _, event, window, cx| match event {
                    InputEvent::Blur | InputEvent::PressEnter { .. } => {
                        view.commit_target_size(window, cx);
                    }
                    InputEvent::Change => {
                        if !view.syncing_inputs {
                            view.target_invalid = false;
                            cx.notify();
                        }
                    }
                    InputEvent::Focus => {}
                },
            )
            .detach();
            view.schedule_toast_expiry(cx);
            view
        });
        if !restore_complete {
            let weak = entity.downgrade();
            cx.spawn(async move |cx| {
                let existing = cx
                    .background_executor()
                    .spawn(async move {
                        let original_count = entries.len();
                        let existing = entries
                            .into_iter()
                            .filter(|entry| match std::fs::metadata(&entry.source_path) {
                                Ok(_) => true,
                                Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
                                // Only prune entries proven missing (NotFound);
                                // keep EACCES / EIO / unmounted paths so
                                // autosave does not permanently drop settings.
                                Err(_) => true,
                            })
                            .collect::<Vec<_>>();
                        (original_count, existing)
                    })
                    .await;
                let _ = cx.update_window(window_handle, |_, window, cx| {
                    weak.update(cx, |view, cx| {
                        let (original_count, entries) = existing;
                        if original_count > entries.len() {
                            let mut notice =
                                Notice::local("queue:restoredMissing", NoticeTone::Warning);
                            notice.values.insert(
                                "count".into(),
                                (original_count - entries.len()).to_string(),
                            );
                            view.push_toast(notice, cx);
                        }
                        let (_, ids) = persistence::restore_queue(&mut view.queue, &entries);
                        for id in ids {
                            view.scheduler.queue_analysis(id);
                        }
                        // Restore saved settings before admitting any argv, IPC,
                        // Finder/open-url, browse or drop paths for the same PDF.
                        view.restore_complete = true;
                        view.restoring_entries.clear();
                        view.drain_external_paths(cx);
                        view.sync_selected_inputs(window, cx);
                        view.save_queue(cx);
                        view.start_next_analysis(cx);
                        cx.notify();
                    })
                });
            })
            .detach();
        }
        entity
    }

    fn selected_settings(&self) -> Settings {
        self.queue
            .selected_job()
            .map(|job| job.settings.clone())
            .unwrap_or_else(|| self.queue.draft_settings.clone())
    }

    fn sync_number_sliders(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let settings = self.selected_settings();
        for (slider, value) in [
            (&self.quality_slider, f32::from(settings.image_quality)),
            (
                &self.percent_slider,
                f32::from(settings.max_image_size_percent),
            ),
        ] {
            if slider.read(cx).value() != SliderValue::Single(value) {
                slider.update(cx, |slider, cx| slider.set_value(value, window, cx));
            }
        }
    }

    fn sync_number_inputs(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let settings = self.selected_settings();
        self.syncing_inputs = true;
        self.quality_input.update(cx, |input, cx| {
            input.set_value(settings.image_quality.to_string(), window, cx);
        });
        self.percent_input.update(cx, |input, cx| {
            input.set_value(settings.max_image_size_percent.to_string(), window, cx);
        });
        self.syncing_inputs = false;
        self.sync_number_sliders(window, cx);
        self.quality_invalid = false;
        self.percent_invalid = false;
        self.quality_draft_dirty = false;
        self.percent_draft_dirty = false;
    }

    fn sync_selected_inputs(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let settings = self.selected_settings();
        self.target_mode = settings.target_file_size_mb.is_some();
        self.target_invalid = false;
        let output_dir = settings.output_dir.unwrap_or_default();
        let target_size = settings
            .target_file_size_mb
            .map(|value| match self.target_unit {
                TargetUnit::Kb => value * 1024.0,
                TargetUnit::Mb => value,
                TargetUnit::Gb => value / 1024.0,
            })
            .map(|value| value.to_string())
            .unwrap_or_default();
        self.syncing_inputs = true;
        self.output_dir_input
            .update(cx, |input, cx| input.set_value(output_dir, window, cx));
        self.target_size_input
            .update(cx, |input, cx| input.set_value(target_size, window, cx));
        self.syncing_inputs = false;
        self.sync_number_inputs(window, cx);
    }

    /// Sync recommended quality/percent after background analysis finishes
    /// without clobbering in-progress draft edits or target-size/output-dir
    /// inputs (analysis never alters target size or output directory).
    fn sync_analysis_inputs(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let settings = self.selected_settings();
        let sync_quality =
            !self.editing_quality && !self.quality_draft_dirty && !self.quality_invalid;
        let sync_percent =
            !self.editing_percent && !self.percent_draft_dirty && !self.percent_invalid;
        self.syncing_inputs = true;
        if sync_quality {
            self.quality_input.update(cx, |input, cx| {
                input.set_value(settings.image_quality.to_string(), window, cx);
            });
            let value = f32::from(settings.image_quality);
            if self.quality_slider.read(cx).value() != SliderValue::Single(value) {
                self.quality_slider
                    .update(cx, |slider, cx| slider.set_value(value, window, cx));
            }
        }
        if sync_percent {
            self.percent_input.update(cx, |input, cx| {
                input.set_value(settings.max_image_size_percent.to_string(), window, cx);
            });
            let value = f32::from(settings.max_image_size_percent);
            if self.percent_slider.read(cx).value() != SliderValue::Single(value) {
                self.percent_slider
                    .update(cx, |slider, cx| slider.set_value(value, window, cx));
            }
        }
        self.syncing_inputs = false;
    }

    fn defer_sync_analysis_inputs(&self, cx: &mut Context<'_, Self>) {
        let window_handle = self.input_window;
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    view.sync_analysis_inputs(window, cx);
                    cx.notify();
                });
            });
        });
    }

    fn defer_sync_selected_inputs(&self, cx: &mut Context<'_, Self>) {
        let window_handle = self.input_window;
        let weak = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    view.sync_selected_inputs(window, cx);
                    cx.notify();
                });
            });
        });
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if let Some(panel) = &self.quick_profile {
            if !panel.read(cx).is_busy() {
                panel.update(cx, |panel, cx| panel.reload(window, cx));
            }
        } else {
            let panel = QuickProfileView::build(window, cx, self.quick_profile_paths.clone());
            cx.observe(&panel, |_, _, cx| cx.notify()).detach();
            cx.subscribe(&panel, |view, _, event, cx| {
                let QuickProfileEvent::Notice(notice) = event;
                view.push_toast(notice.clone(), cx);
                cx.notify();
            })
            .detach();
            self.quick_profile = Some(panel);
        }
        if self.update_view.is_none() {
            // Building the manual updater never initiates a network request.
            let panel = UpdateView::build(cx, self.update_services.clone());
            cx.observe(&panel, |_, _, cx| cx.notify()).detach();
            self.update_view = Some(panel);
        }
        self.settings_open = true;
        self.advanced_open = true;
        self.sync_number_inputs(window, cx);
        cx.notify();
    }

    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.settings_open {
            // Keep both entities and in-flight work even when returning mid-save.
            self.settings_open = false;
            cx.notify();
        } else {
            self.open_settings(window, cx);
        }
    }

    fn set_theme(&mut self, preference: ThemePreference, cx: &mut Context<'_, Self>) {
        self.preferences.theme = preference;
        apply_preferences(&self.preferences, None, cx);
        if let Some(panel) = &self.quick_profile {
            panel.update(cx, |_, cx| cx.notify());
        }
        if let Some(panel) = &self.update_view {
            panel.update(cx, |_, cx| cx.notify());
        }
        self.save_queue(cx);
        cx.notify();
    }

    fn system_appearance_changed(
        &mut self,
        appearance: gpui::WindowAppearance,
        window: Option<&mut Window>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.preferences.theme != ThemePreference::System {
            return;
        }
        use gpui_component::theme::Theme;
        let mode = effective_theme_mode(self.preferences.theme, appearance);
        if Theme::global(cx).mode == mode {
            return;
        }
        Theme::change(mode, window, cx);
        if let Some(panel) = &self.quick_profile {
            panel.update(cx, |_, cx| cx.notify());
        }
        if let Some(panel) = &self.update_view {
            panel.update(cx, |_, cx| cx.notify());
        }
        // This changes the effective theme only. Persisted System stays System,
        // and an OS notification is not a user preference edit or a disk save.
        cx.notify();
    }

    fn set_locale(
        &mut self,
        preference: LocalePreference,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.preferences.locale = preference;
        locale::set_locale(preference);
        for (input, text) in [
            (&self.output_dir_input, Text::OutputDirectory),
            (&self.target_size_input, Text::TargetMb),
            (&self.password_input, Text::PdfPassword),
        ] {
            input.update(cx, |input, cx| {
                input.set_placeholder(locale::text(text), window, cx);
            });
        }
        if let Some(panel) = &self.quick_profile {
            panel.update(cx, |_, cx| cx.notify());
        }
        if let Some(panel) = &self.update_view {
            panel.update(cx, |_, cx| cx.notify());
        }
        self.save_queue(cx);
        cx.notify();
    }

    fn report_global_error(&mut self, notice: Notice, cx: &mut Context<'_, Self>) {
        self.last_error = Some(notice.clone());
        self.push_toast(notice, cx);
        cx.notify();
    }

    pub(super) fn push_toast(&mut self, notice: Notice, cx: &mut Context<'_, Self>) -> u64 {
        let now = cx.background_executor().now();
        let id = self.toasts.push_at(notice, now);
        self.schedule_toast_expiry(cx);
        id
    }

    #[cfg(test)]
    pub(super) fn push_toast_with_title(
        &mut self,
        notice: Notice,
        title: impl Into<String>,
        cx: &mut Context<'_, Self>,
    ) -> u64 {
        let now = cx.background_executor().now();
        let id = self
            .toasts
            .push_with_title_at(notice, Some(title.into()), now);
        self.schedule_toast_expiry(cx);
        id
    }

    pub(super) fn pause_toast(&mut self, id: u64, cx: &mut Context<'_, Self>) -> bool {
        let now = cx.background_executor().now();
        let changed = self.toasts.pause_at(id, now);
        if changed {
            self.schedule_toast_expiry(cx);
        }
        changed
    }

    pub(super) fn resume_toast(&mut self, id: u64, cx: &mut Context<'_, Self>) -> bool {
        let now = cx.background_executor().now();
        let changed = self.toasts.resume_at(id, now);
        if changed {
            self.schedule_toast_expiry(cx);
        }
        changed
    }

    pub(super) fn schedule_toast_expiry(&mut self, cx: &mut Context<'_, Self>) {
        self.toast_timer_generation = self.toast_timer_generation.wrapping_add(1);
        let Some(deadline) = self.toasts.next_deadline() else {
            return;
        };
        let generation = self.toast_timer_generation;
        let now = cx.background_executor().now();
        let delay = deadline.saturating_duration_since(now);
        cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let _ = this.update(cx, |this, cx| {
                if this.toast_timer_generation != generation {
                    return;
                }
                let now = cx.background_executor().now();
                if this.toasts.expire(now) {
                    cx.notify();
                }
                this.schedule_toast_expiry(cx);
            });
        })
        .detach();
    }

    fn save_queue(&mut self, cx: &mut Context<'_, Self>) {
        if !self.restore_complete {
            return;
        }
        let revision = match self.state_writer.stage(&self.queue.jobs, &self.preferences) {
            Ok(Some(revision)) => revision,
            Ok(None) => return,
            Err(error) => {
                self.report_global_error(
                    Notice::from(error).with_context(NoticeContext::QueueSave),
                    cx,
                );
                return;
            }
        };
        let writer = self.state_writer.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(800))
                .await;
            let result = cx
                .background_executor()
                .spawn(async move { writer.write_if_current(revision) })
                .await;
            if let Err(error) = result {
                let _ = this.update(cx, |this, cx| {
                    this.report_global_error(
                        Notice::from(error).with_context(NoticeContext::QueueSave),
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    /// Cancel all in-flight analysis/compression workers and return handles
    /// that resolve once each blocking worker thread exits (after dropping its
    /// `OutputClaimGuard` / temporary files).
    pub(crate) fn begin_shutdown(&mut self) -> Vec<Receiver<()>> {
        self.scheduler.begin_cancel();
        self.compression_targets.clear();
        self.active_workers
            .drain(..)
            .filter(|rx| !rx.is_closed())
            .collect()
    }

    /// Called while a strong view is still held by the runtime's quit observer,
    /// including LastWindowClosed. No detached write is left behind at exit.
    pub(crate) fn flush_on_exit(&mut self) -> Result<(), pdf_core::AppError> {
        if self.restore_complete && self.pending_external_paths.is_empty() {
            return self
                .state_writer
                .finish(&self.queue.jobs, &self.preferences);
        }
        let mut snapshot = Queue::new();
        snapshot.draft_settings = self.queue.draft_settings.clone();
        if self.restore_complete {
            snapshot.jobs = self.queue.jobs.clone();
        } else {
            persistence::restore_queue(&mut snapshot, &self.restoring_entries);
        }
        // The snapshot is unlocked even if a live compression run is locked.
        // Pending, already-admitted paths survive for the next native launch.
        snapshot.add_paths(self.pending_external_paths.clone(), &[]);
        self.state_writer.finish(&snapshot.jobs, &self.preferences)
    }

    pub(crate) fn buffer_external_paths(&mut self, paths: Vec<PathBuf>) {
        self.pending_external_paths
            .extend(paths.into_iter().filter(|path| super::format::is_pdf(path)));
    }

    fn drain_external_paths(&mut self, cx: &mut Context<'_, Self>) {
        if self.restore_complete
            && !self.queue.is_locked()
            && !self.pending_external_paths.is_empty()
        {
            let paths = std::mem::take(&mut self.pending_external_paths);
            self.add_paths(paths, cx);
        }
    }

    pub fn receive_external_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<'_, Self>) {
        // The runtime raises/restores the actual window before this call. An
        // empty request is still an activation, but must not mutate the queue.
        if paths.is_empty() {
            return;
        }
        if !self.restore_complete || self.queue.is_locked() {
            self.buffer_external_paths(paths);
        } else {
            self.drain_external_paths(cx);
            self.add_paths(paths, cx);
        }
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<'_, Self>) {
        if !self.restore_complete {
            self.buffer_external_paths(paths);
            return;
        }
        if self.queue.is_locked() {
            self.push_toast(Notice::local("queue:locked", NoticeTone::Warning), cx);
            cx.notify();
            return;
        }
        let paths = paths
            .into_iter()
            .filter(|path| super::format::is_pdf(path))
            .collect::<Vec<_>>();
        let (mutation, ids) = self.queue.add_paths(paths, &[]);
        if mutation == QueueMutation::Locked {
            self.push_toast(Notice::local("queue:locked", NoticeTone::Warning), cx);
            cx.notify();
            return;
        }
        for id in ids {
            self.scheduler.queue_analysis(id);
        }
        self.save_queue(cx);
        cx.notify();
        self.start_next_analysis(cx);
    }

    fn browse(&mut self, cx: &mut Context<'_, Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = picked.await else { return };
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(paths)) => this.add_paths(paths, cx),
                Ok(None) => {}
                Err(error) => {
                    this.report_global_error(
                        Notice::detail(format!("{error:#}"))
                            .with_context(NoticeContext::FilePicker),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn start_next_analysis(&mut self, cx: &mut Context<'_, Self>) {
        if self.scheduler.cancellation_in_flight()
            || self.scheduler.compression_running()
            || (self.analysis_running && self.analysis_workers == 0)
        {
            return;
        }
        let total_pending =
            self.scheduler.active_analysis_len() + self.scheduler.queued_analysis_len();
        let limit = analysis_concurrency(
            total_pending,
            std::thread::available_parallelism().map_or(4, usize::from),
        );
        let mut started = 0usize;
        while let Some(id) = self.scheduler.pop_analysis_with_limit(limit) {
            let Some((token, path, settings, password)) = self.queue.begin_analysis(id) else {
                self.scheduler.finish_analysis(id);
                continue;
            };
            self.analysis_workers += 1;
            self.analysis_running = true;
            started += 1;
            let cancel = CancelToken::new();
            self.scheduler.register_token(id, cancel.clone());
            let (tx, rx) = async_channel::unbounded::<ProgressUpdate>();
            self.start_progress_pump(id, token, path.clone(), rx, cx);
            let (done_tx, done_rx) = async_channel::bounded::<()>(1);
            self.active_workers.retain(|rx| !rx.is_closed());
            self.active_workers.push(done_rx);

            cx.spawn(async move |this, cx| {
                let path_for_worker = path.clone();
                let cancel_flag = cancel.flag();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let _done = done_tx;
                        engine::analyze(
                            &path_for_worker,
                            password.as_deref(),
                            &settings,
                            &cancel_flag,
                            |update| {
                                let _ = tx.send_blocking(update);
                            },
                        )
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.active_workers.retain(|rx| !rx.is_closed());
                    this.scheduler.unregister_token(id, &cancel);
                    this.scheduler.finish_analysis(id);
                    this.analysis_workers = this.analysis_workers.saturating_sub(1);
                    this.analysis_running = this.analysis_workers > 0;
                    if this.scheduler.cancellation_in_flight() {
                        this.finish_cancel_if_idle(cx);
                    } else {
                        match result {
                            Ok(analysis) => {
                                for note in analysis.notices.clone() {
                                    if matches!(note.level.as_str(), "warning" | "danger") {
                                        this.push_toast(note.into(), cx);
                                    }
                                }
                                if this.queue.finish_analysis(id, token, &path, analysis)
                                    && this.queue.selected == Some(id)
                                {
                                    this.defer_sync_analysis_inputs(cx);
                                }
                            }
                            Err(error) => {
                                this.compression_targets.retain(|target| *target != id);
                                if this.queue.fail(id, token, &path, error)
                                    && let Some(error) =
                                        this.queue.find(id).and_then(|job| job.error.clone())
                                {
                                    this.push_toast(error.into(), cx);
                                }
                            }
                        }
                    }
                    this.save_queue(cx);
                    cx.notify();
                    this.start_next_analysis(cx);
                });
            })
            .detach();
        }
        if started > 0 {
            cx.notify();
        } else if self.analysis_workers == 0 && !self.scheduler.has_pending_analysis() {
            self.start_pending_compression(cx);
        }
    }

    fn start_progress_pump(
        &self,
        id: JobId,
        token: u64,
        path: PathBuf,
        rx: Receiver<ProgressUpdate>,
        cx: &mut Context<'_, Self>,
    ) {
        const PROGRESS_THROTTLE: Duration = Duration::from_millis(33);
        cx.spawn(async move |this, cx| {
            let mut last_notify: Option<Instant> = None;
            let mut last_displayed: Option<(String, i32)> = None;
            let mut suppressed = false;
            let mut trailing_flush: Option<gpui::Task<()>> = None;

            while let Ok(first) = rx.recv().await {
                let mut warning_notes = Vec::new();
                let mut latest = first;
                if let Some(note) = latest.message.take()
                    && matches!(note.level.as_str(), "warning" | "danger")
                {
                    warning_notes.push(note);
                }
                while let Ok(mut next) = rx.try_recv() {
                    if let Some(note) = next.message.take()
                        && matches!(note.level.as_str(), "warning" | "danger")
                    {
                        warning_notes.push(note);
                    }
                    latest = next;
                }

                let clamped = if latest.percent.is_finite() {
                    latest.percent.clamp(0.0, 100.0)
                } else {
                    0.0
                };
                let displayed_percent = clamped.round() as i32;
                let now = cx.background_executor().now();
                let phase_changed = last_displayed
                    .as_ref()
                    .is_none_or(|(phase, _)| phase != &latest.phase);
                let percent_changed = last_displayed
                    .as_ref()
                    .is_none_or(|(_, percent)| *percent != displayed_percent);
                let completed = displayed_percent >= 100;
                let interval_elapsed = last_notify
                    .is_none_or(|prev| now.saturating_duration_since(prev) >= PROGRESS_THROTTLE);
                let should_notify = !warning_notes.is_empty()
                    || phase_changed
                    || completed
                    || (percent_changed && interval_elapsed);
                let phase_for_cache = should_notify.then(|| latest.phase.clone());

                let alive = this
                    .update(cx, |this, cx| {
                        if !this.scheduler.cancellation_in_flight() {
                            for note in warning_notes {
                                this.push_toast(note.into(), cx);
                            }
                            this.queue.apply_progress(id, token, &path, latest);
                            if should_notify {
                                cx.notify();
                            }
                        }
                    })
                    .is_ok();
                if !alive {
                    return;
                }

                if let Some(phase) = phase_for_cache {
                    trailing_flush = None;
                    last_notify = Some(now);
                    last_displayed = Some((phase, displayed_percent));
                    suppressed = false;
                } else if percent_changed {
                    suppressed = true;
                    if trailing_flush.is_none() {
                        let remaining = last_notify.map_or(Duration::ZERO, |prev| {
                            PROGRESS_THROTTLE.saturating_sub(now.saturating_duration_since(prev))
                        });
                        let trailing_this = this.clone();
                        trailing_flush = Some(cx.spawn(async move |cx| {
                            if !remaining.is_zero() {
                                cx.background_executor().timer(remaining).await;
                            }
                            let _ = trailing_this.update(cx, |_, cx| cx.notify());
                        }));
                    }
                }
            }
            drop(trailing_flush);
            if suppressed {
                let _ = this.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    fn choose_preset(&mut self, preset: Preset, window: &mut Window, cx: &mut Context<'_, Self>) {
        let mut settings = self.queue.presets.settings_for(preset);
        if let Some(current) = self.queue.selected_job() {
            settings.output_dir = current.settings.output_dir.clone();
            settings.target_file_size_mb = None;
        } else {
            settings.output_dir = self.queue.draft_settings.output_dir.clone();
            settings.target_file_size_mb = None;
        }
        settings.preset = preset;
        self.queue.update_selected_settings(settings);
        self.target_mode = false;
        self.sync_selected_inputs(window, cx);
        self.save_queue(cx);
        cx.notify();
    }

    fn save_current_preset(&mut self, cx: &mut Context<'_, Self>) {
        if self.preset_saving || self.presets_load_failed || self.queue.is_locked() {
            return;
        }
        let settings = self.selected_settings();
        self.queue
            .presets
            .replace_profile(settings.preset, settings);
        self.persist_presets(cx);
    }

    fn reset_preset_defaults(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.preset_saving || self.queue.is_locked() {
            return;
        }
        let current = self.selected_settings();
        let defaults = Presets::default();
        let mut settings = defaults.settings_for(current.preset);
        // Reset all saved recipes, while leaving this job's destination,
        // analysis reference and target mode/budget outside the recipe alone.
        settings.output_dir = current.output_dir;
        settings.reference_max_image_edge_px = current.reference_max_image_edge_px;
        settings.target_file_size_mb = current.target_file_size_mb;
        self.queue.presets = defaults;
        self.queue.update_selected_settings(settings);
        self.sync_number_inputs(window, cx);
        self.save_queue(cx);
        self.persist_presets(cx);
    }

    fn persist_presets(&mut self, cx: &mut Context<'_, Self>) {
        self.preset_saving = true;
        let presets = self.queue.presets.clone();
        let window_handle = self.input_window;
        #[cfg(test)]
        let fixture_path = self
            .quick_profile_paths
            .as_ref()
            .map(|paths| paths.presets.clone());
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(not(test))]
                    {
                        presets.save_default()?;
                    }
                    #[cfg(test)]
                    {
                        let path = fixture_path.ok_or_else(|| {
                            pdf_core::AppError::Config(
                                "The isolated preset fixture path is unavailable.".into(),
                            )
                        })?;
                        pdf_core::preset_config::write_preset_config_at(
                            &path,
                            &presets.to_payload(),
                        )?;
                    }
                    Ok::<_, pdf_core::AppError>(presets)
                })
                .await;
            let _ = cx.update_window(window_handle, |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.preset_saving = false;
                    match result {
                        Ok(saved_presets) => {
                            this.presets_load_failed = false;
                            if let Some(panel) = &this.quick_profile {
                                panel.update(cx, |panel, cx| {
                                    panel.sync_presets(saved_presets, window, cx);
                                });
                            }
                            this.push_toast(Notice::local("preset:saved", NoticeTone::Success), cx);
                        }
                        Err(error) => {
                            this.report_global_error(super::notices::Notice::from(error), cx);
                        }
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    fn apply_settings_to_all(&mut self, cx: &mut Context<'_, Self>) {
        if self.queue.apply_selected_settings_to_all() {
            self.save_queue(cx);
            cx.notify();
        }
    }

    fn update_number_setting(
        &mut self,
        field: &'static str,
        value: f64,
        cx: &mut Context<'_, Self>,
    ) -> Option<String> {
        if !value.is_finite() || self.queue.is_locked() {
            return None;
        }
        let mut settings = self.selected_settings();
        let display = match field {
            "quality" => {
                settings.image_quality = value.round().clamp(1.0, 100.0) as u8;
                self.quality_invalid = false;
                settings.image_quality.to_string()
            }
            "size-percent" => {
                settings.max_image_size_percent = value.round().clamp(5.0, 100.0) as u16;
                self.percent_invalid = false;
                settings.max_image_size_percent.to_string()
            }
            _ => return None,
        };
        // Manual parameter editing changes the recipe, not its preset identity.
        self.queue.update_selected_settings(settings);
        self.save_queue(cx);
        cx.notify();
        Some(display)
    }

    fn set_number(&mut self, field: &'static str, value: f64, cx: &mut Context<'_, Self>) {
        let Some(display) = self.update_number_setting(field, value, cx) else {
            return;
        };
        let input = match field {
            "quality" => self.quality_input.clone(),
            "size-percent" => self.percent_input.clone(),
            _ => return,
        };
        let raw = input.read(cx).value().to_string();
        let selected = self.queue.selected;
        let window_handle = self.input_window;
        let weak = cx.weak_entity();
        // Slider callbacks intentionally need only Context. Defer the matching
        // input update until the active window/entity borrows have been released.
        cx.defer(move |cx| {
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = weak.update(cx, |view, cx| {
                    if view.queue.selected != selected {
                        return;
                    }
                    let settings = view.selected_settings();
                    let current = match field {
                        "quality" => settings.image_quality.to_string(),
                        "size-percent" => settings.max_image_size_percent.to_string(),
                        _ => return,
                    };
                    if current != display {
                        return;
                    }
                    view.sync_number_sliders(window, cx);
                    if raw != display && input.read(cx).value().as_ref() == raw.as_str() {
                        input.update(cx, |input, cx| input.set_value(display, window, cx));
                    }
                });
            });
        });
    }

    fn apply_number_input(
        &mut self,
        field: &'static str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.queue.is_locked() {
            return;
        }
        let settings = self.selected_settings();
        let (input, minimum, invalid, committed) = match field {
            "quality" => (
                self.quality_input.clone(),
                1,
                self.quality_invalid,
                settings.image_quality.to_string(),
            ),
            "size-percent" => (
                self.percent_input.clone(),
                5,
                self.percent_invalid,
                settings.max_image_size_percent.to_string(),
            ),
            _ => return,
        };
        let value = input.read(cx).value();
        // Blur after Enter is not another browser change event. Keep the
        // invalid appearance until an actual edit clears it.
        if invalid && value.as_ref() == committed {
            return;
        }
        let value = value
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|value| (minimum..=100).contains(value));
        if let Some(value) = value {
            // A successful text commit also keeps its exact draft spelling.
            let _ = self.update_number_setting(field, f64::from(value), cx);
            self.sync_number_sliders(window, cx);
        } else {
            // Vue rebinds :value after the invalid flag changes, restoring the
            // committed number while retaining the validation border.
            let settings = self.selected_settings();
            let display = match field {
                "quality" => {
                    self.quality_invalid = true;
                    settings.image_quality.to_string()
                }
                "size-percent" => {
                    self.percent_invalid = true;
                    settings.max_image_size_percent.to_string()
                }
                _ => unreachable!(),
            };
            input.update(cx, |input, cx| input.set_value(display, window, cx));
            cx.notify();
        }
    }

    fn target_size_mb(&self, cx: &App) -> Option<f64> {
        let value = self.target_size_input.read(cx).value();
        let value = value.trim().parse::<f64>().ok()?;
        let mb = match self.target_unit {
            TargetUnit::Kb => value / 1024.0,
            TargetUnit::Mb => value,
            TargetUnit::Gb => value * 1024.0,
        };
        (mb.is_finite() && (MIN_TARGET_SIZE_MB..=MAX_TARGET_SIZE_MB).contains(&mb)).then_some(mb)
    }

    fn main_target_invalid(&self, cx: &App) -> bool {
        self.target_mode && (self.target_invalid || self.target_size_mb(cx).is_none())
    }

    fn commit_target_size(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if !self.target_mode || self.queue.is_locked() {
            return;
        }
        let committed = self.selected_settings().target_file_size_mb.map(|mb| {
            match self.target_unit {
                TargetUnit::Kb => mb * 1024.0,
                TargetUnit::Mb => mb,
                TargetUnit::Gb => mb / 1024.0,
            }
            .to_string()
        });
        if self.target_invalid
            && committed.as_deref() == Some(self.target_size_input.read(cx).value().as_ref())
        {
            return;
        }
        if self.target_size_mb(cx).is_some() {
            self.target_invalid = false;
            self.apply_target_size(cx);
        } else {
            self.target_invalid = true;
            if let Some(mb) = self.selected_settings().target_file_size_mb {
                let value = match self.target_unit {
                    TargetUnit::Kb => mb * 1024.0,
                    TargetUnit::Mb => mb,
                    TargetUnit::Gb => mb / 1024.0,
                };
                self.target_size_input.update(cx, |input, cx| {
                    input.set_value(value.to_string(), window, cx);
                });
            }
            cx.notify();
        }
    }

    pub(super) fn choose_target(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.queue.is_locked() {
            return;
        }
        if self.target_size_input.read(cx).value().trim().is_empty() {
            self.target_size_input
                .update(cx, |input, cx| input.set_value("5", window, cx));
        }
        self.target_mode = true;
        self.apply_target_size(cx);
    }

    fn choose_target_unit(
        &mut self,
        unit: TargetUnit,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.queue.is_locked() {
            return;
        }
        if let Some(mb) = self.target_size_mb(cx)
            && unit != self.target_unit
        {
            let value = match unit {
                TargetUnit::Kb => mb * 1024.0,
                TargetUnit::Mb => mb,
                TargetUnit::Gb => mb / 1024.0,
            };
            self.target_unit = unit;
            self.target_invalid = false;
            self.target_size_input.update(cx, |input, cx| {
                input.set_value(value.to_string(), window, cx)
            });
        }
        // Unit selection changes only presentation. The committed Settings
        // budget, invalid raw text, and same-unit spelling all stay untouched.
        cx.notify();
    }

    fn apply_target_size(&mut self, cx: &mut Context<'_, Self>) {
        if !self.target_mode || self.queue.is_locked() {
            return;
        }
        if let Some(target) = self.target_size_mb(cx) {
            let mut settings = self.selected_settings();
            settings.target_file_size_mb = Some(target);
            self.queue.update_selected_settings(settings);
            self.save_queue(cx);
        }
        cx.notify();
    }

    fn set_color_mode(&mut self, mode: ColorMode, cx: &mut Context<'_, Self>) {
        if self.queue.is_locked() {
            return;
        }
        let mut settings = self.selected_settings();
        (settings.grayscale, settings.bilevel_codec) = match mode {
            ColorMode::Color => (false, BilevelCodec::CcittG4),
            ColorMode::Gray => (true, BilevelCodec::Jpeg),
            ColorMode::BlackWhite => (true, BilevelCodec::CcittG4),
        };
        self.queue.update_selected_settings(settings);
        self.save_queue(cx);
        cx.notify();
    }

    pub(super) fn password_prompt(&self) -> Option<(JobId, u64, bool, String)> {
        let job = self.queue.selected_job()?;
        let error = job.error.as_ref()?;
        let wrong = match error.code.as_str() {
            "error.passwordRequired" => false,
            "error.wrongPassword" => true,
            _ => return None,
        };
        if self.dismissed_password == Some((job.id, job.run_token)) {
            return None;
        }
        Some((job.id, job.run_token, wrong, job.file_name.clone()))
    }

    fn dismiss_password(&mut self, cx: &mut Context<'_, Self>) {
        if let Some((id, token, _, _)) = self.password_prompt() {
            self.dismissed_password = Some((id, token));
        }
        self.password_for = None;
        cx.notify();
    }

    fn submit_password(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.queue.is_locked() {
            self.push_toast(Notice::local("queue:locked", NoticeTone::Warning), cx);
            cx.notify();
            return;
        }
        let Some(id) = self.queue.selected else {
            return;
        };
        let password = self.password_input.read(cx).value().to_string();
        if !self.queue.submit_password(id, password) {
            return;
        }
        self.dismissed_password = None;
        self.password_for = None;
        self.password_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.scheduler.queue_analysis(id);
        self.start_next_analysis(cx);
        cx.notify();
    }

    fn browse_output_dir(&mut self, cx: &mut Context<'_, Self>) {
        if self.queue.is_locked() {
            return;
        }
        let target_job = self.queue.selected;
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(result) = picked.await else { return };
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(mut paths)) => {
                    if this.queue.is_locked() {
                        return;
                    }
                    let Some(path) = paths.pop() else {
                        return;
                    };
                    let output_dir = Some(path.to_string_lossy().into_owned());
                    let synced_value = match target_job {
                        Some(id) => {
                            let Some(job) = this.queue.find_mut(id) else {
                                return;
                            };
                            let mut settings = job.settings.clone();
                            settings.output_dir = output_dir;
                            let settings = settings.normalize();
                            job.recommended_settings.output_dir = settings.output_dir.clone();
                            let display = settings.output_dir.clone().unwrap_or_default();
                            job.settings = settings;
                            (this.queue.selected == Some(id)).then_some(display)
                        }
                        None => {
                            let mut settings = this.queue.draft_settings.clone();
                            settings.output_dir = output_dir;
                            let settings = settings.normalize();
                            let display = settings.output_dir.clone().unwrap_or_default();
                            this.queue.draft_settings = settings;
                            this.queue.selected.is_none().then_some(display)
                        }
                    };
                    if let Some(value) = synced_value {
                        let window_handle = this.input_window;
                        let input = this.output_dir_input.clone();
                        cx.defer(move |cx| {
                            let _ = cx.update_window(window_handle, |_, window, cx| {
                                input.update(cx, |input, cx| input.set_value(value, window, cx));
                            });
                        });
                    }
                    this.save_queue(cx);
                    cx.notify();
                }
                Ok(None) => {}
                Err(error) => {
                    this.report_global_error(
                        Notice::detail(format!("{error:#}"))
                            .with_context(NoticeContext::DirectoryPicker),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn select_job(&mut self, id: JobId, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.queue.select(id) {
            self.sync_selected_inputs(window, cx);
            cx.notify();
        }
    }

    fn open_context_menu(
        &mut self,
        id: JobId,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let has_output = self.queue.find(id).is_some_and(|job| {
            job.status == JobStatus::Success
                && job.result.as_ref().is_some_and(|result| {
                    result.output_was_smaller && !result.output_path.is_empty()
                })
        });
        if !has_output {
            self.close_context_menu(window, cx);
            return;
        }
        self.select_job(id, window, cx);
        self.context_menu = Some((id, position));
        self.context_focus.focus(window, cx);
        cx.notify();
    }

    fn close_context_menu(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some((id, _)) = self.context_menu.take() else {
            return;
        };
        if let Some(focus) = self.row_focus.get(&id) {
            focus.focus(window, cx);
        } else {
            window.blur(cx);
        }
        cx.notify();
    }

    fn dismiss_toast(&mut self, id: u64, cx: &mut Context<'_, Self>) {
        if self.toasts.dismiss(id) {
            self.schedule_toast_expiry(cx);
            cx.notify();
        }
    }

    fn open_output(&mut self, id: JobId, reveal: bool, cx: &mut Context<'_, Self>) {
        let Some(path) = self
            .queue
            .find(id)
            .and_then(|job| job.result.as_ref())
            .filter(|result| result.output_was_smaller && !result.output_path.is_empty())
            .map(|result| PathBuf::from(&result.output_path))
        else {
            return;
        };
        let canonical = match if reveal {
            self.outputs.resolve_reveal(&path)
        } else {
            self.outputs.resolve_open(&path)
        } {
            Ok(canonical) => canonical,
            Err(error) => {
                self.push_toast(super::notices::Notice::from(error), cx);
                cx.notify();
                return;
            }
        };
        #[cfg(test)]
        let custom_opener = self.output_opener.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    #[cfg(test)]
                    if let Some(opener) = custom_opener {
                        return opener(&canonical, reveal);
                    }
                    if reveal {
                        SessionOutputs::reveal_resolved(&canonical)
                    } else {
                        SessionOutputs::open_resolved(&canonical)
                    }
                })
                .await;
            if let Err(error) = result {
                let _ = this.update(cx, |this, cx| {
                    this.push_toast(super::notices::Notice::from(error), cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn set_bool_setting(&mut self, name: &'static str, value: bool, cx: &mut Context<'_, Self>) {
        let mut settings = self
            .queue
            .selected_job()
            .map(|job| job.settings.clone())
            .unwrap_or_else(|| self.queue.draft_settings.clone());
        match name {
            "optimize-images" => settings.optimize_images = value,
            "compress-streams" => settings.compress_streams = value,
            "strip-metadata" => settings.strip_metadata = value,
            "grayscale" => settings.grayscale = value,
            "subset-fonts" => settings.subset_fonts = value,
            "cmyk-conversion" => settings.cmyk_conversion = value,
            _ => return,
        }
        self.queue.update_selected_settings(settings);
        self.save_queue(cx);
        cx.notify();
    }

    fn toggle_bool_setting(&mut self, name: &'static str, cx: &mut Context<'_, Self>) {
        let current = self
            .queue
            .selected_job()
            .map(|job| &job.settings)
            .unwrap_or(&self.queue.draft_settings);
        let value = match name {
            "optimize-images" => !current.optimize_images,
            "compress-streams" => !current.compress_streams,
            "strip-metadata" => !current.strip_metadata,
            "grayscale" => !current.grayscale,
            "subset-fonts" => !current.subset_fonts,
            "cmyk-conversion" => !current.cmyk_conversion,
            _ => return,
        };
        self.set_bool_setting(name, value, cx);
    }

    fn remove_job(&mut self, id: JobId, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.queue.remove(id) == QueueMutation::Changed {
            self.scheduler.cancel_job(id);
            self.compression_targets.retain(|target| *target != id);
            self.row_focus.remove(&id);
            if self.context_menu.is_some_and(|(menu_id, _)| menu_id == id) {
                self.context_menu = None;
            }
            if self.password_for.is_some_and(|(pw_id, _)| pw_id == id) {
                self.password_for = None;
            }
            if self
                .dismissed_password
                .is_some_and(|(pw_id, _)| pw_id == id)
            {
                self.dismissed_password = None;
            }
            self.sync_selected_inputs(window, cx);
            self.save_queue(cx);
            cx.notify();
        }
    }

    fn compress_selected(&mut self, cx: &mut Context<'_, Self>) {
        self.compression_targets = self.queue.selected_compression_target().into();
        self.start_pending_compression(cx);
    }

    fn compress_all(&mut self, cx: &mut Context<'_, Self>) {
        self.compression_targets = self.queue.pending_compression_targets().into();
        self.start_pending_compression(cx);
    }

    fn start_pending_compression(&mut self, cx: &mut Context<'_, Self>) {
        if self.scheduler.cancellation_in_flight()
            || self.analysis_running
            || self.analysis_workers > 0
        {
            return;
        }
        if !self.scheduler.compression_running() {
            if self.queue.is_locked() || self.compression_targets.is_empty() {
                return;
            }
            // Drain all pending analysis work before starting compression workers.
            // Jobs without prior analysis are queued here, matching the web
            // shell's per-worker analyze-on-demand behavior at the boundary.
            let needs_analysis: Vec<JobId> = self
                .compression_targets
                .iter()
                .copied()
                .filter(|id| {
                    self.queue
                        .find(*id)
                        .is_some_and(|job| job.analysis.is_none())
                })
                .collect();
            for id in needs_analysis {
                self.scheduler.queue_analysis(id);
            }
            if self.scheduler.has_pending_analysis() {
                self.start_next_analysis(cx);
                return;
            }
            if !self.scheduler.begin_compression() {
                return;
            }
            self.queue.compression_running = true;
            self.compression_limit = compression_concurrency(
                self.compression_targets.len(),
                std::thread::available_parallelism().map_or(4, usize::from),
            );
        }
        let previous_selected = self.queue.selected;
        while self.compression_workers < self.compression_limit {
            let Some(id) = self.compression_targets.pop_front() else {
                break;
            };
            self.queue.select(id);
            let Some((token, path, settings, password, scanned)) = self.queue.begin_compression(id)
            else {
                continue;
            };
            let cancel = CancelToken::new();
            self.scheduler.register_token(id, cancel.clone());
            self.compression_workers += 1;
            let (tx, rx) = async_channel::unbounded::<ProgressUpdate>();
            self.start_progress_pump(id, token, path.clone(), rx, cx);
            let (done_tx, done_rx) = async_channel::bounded::<()>(1);
            self.active_workers.retain(|rx| !rx.is_closed());
            self.active_workers.push(done_rx);
            cx.spawn(async move |this, cx| {
                let worker_path = path.clone();
                let cancel_flag = cancel.flag();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let _done = done_tx;
                        engine::compress(
                            &worker_path,
                            password.as_deref(),
                            &settings,
                            scanned,
                            cancel_flag,
                            |update| {
                                let _ = tx.send_blocking(update);
                            },
                        )
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    this.active_workers.retain(|rx| !rx.is_closed());
                    this.scheduler.unregister_token(id, &cancel);
                    this.compression_workers = this.compression_workers.saturating_sub(1);
                    if this.scheduler.cancellation_in_flight() {
                        this.finish_cancel_if_idle(cx);
                    } else {
                        match result {
                            Ok(result) => {
                                let notes = result.notices.clone();
                                let output_path = result.output_path.clone();
                                let has_output =
                                    result.output_was_smaller && !output_path.is_empty();
                                let accepted =
                                    this.queue.finish_compression(id, token, &path, result);
                                if accepted && has_output {
                                    this.outputs.register(output_path);
                                }
                                for note in notes {
                                    if matches!(note.level.as_str(), "warning" | "danger") {
                                        this.push_toast(note.into(), cx);
                                    }
                                }
                                if accepted && scanned {
                                    this.push_toast(
                                        Notice::local("scan:pipeline", NoticeTone::Neutral),
                                        cx,
                                    );
                                }
                            }
                            Err(error) => {
                                if this.queue.fail(id, token, &path, error)
                                    && let Some(error) =
                                        this.queue.find(id).and_then(|job| job.error.clone())
                                {
                                    this.push_toast(error.into(), cx);
                                }
                            }
                        }
                        this.start_pending_compression(cx);
                    }
                    this.save_queue(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        if self.queue.selected != previous_selected {
            self.defer_sync_selected_inputs(cx);
        }
        if self.compression_workers == 0 && self.compression_targets.is_empty() {
            self.scheduler.finish_compression();
            self.queue.compression_running = false;
            self.compression_limit = 0;
            self.drain_external_paths(cx);
        }
        cx.notify();
    }

    fn cancel(&mut self, cx: &mut Context<'_, Self>) {
        if !self.analysis_running
            && self.analysis_workers == 0
            && !self.scheduler.compression_running()
        {
            return;
        }
        self.scheduler.begin_cancel();
        self.compression_targets.clear();
        self.queue.cancellation_in_flight = true;
        self.queue.cancel_running_jobs();
        cx.notify();
        self.finish_cancel_if_idle(cx);
    }

    fn finish_cancel_if_idle(&mut self, cx: &mut Context<'_, Self>) {
        if self.scheduler.cancellation_in_flight()
            && self.analysis_workers == 0
            && self.compression_workers == 0
        {
            self.scheduler.finish_cancel();
            self.analysis_running = false;
            self.queue.cancellation_in_flight = false;
            self.queue.compression_running = false;
            self.compression_limit = 0;
            self.drain_external_paths(cx);
        }
    }
}

fn effective_theme_mode(
    preference: ThemePreference,
    appearance: gpui::WindowAppearance,
) -> gpui_component::theme::ThemeMode {
    use gpui_component::theme::ThemeMode;
    match preference {
        ThemePreference::System => appearance.into(),
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
    }
}

fn apply_preferences(preferences: &Preferences, window: Option<&mut Window>, cx: &mut App) {
    use gpui_component::theme::Theme;
    let appearance = window
        .as_ref()
        .map(|window| window.appearance())
        .unwrap_or_else(|| cx.window_appearance());
    Theme::change(
        effective_theme_mode(preferences.theme, appearance),
        window,
        cx,
    );
    locale::set_locale(preferences.locale);
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.render_shell(window, cx)
    }
}

pub fn main_window_options(cx: &mut App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1200.), px(860.)), cx);
    WindowOptions {
        app_id: Some("pdf-compressor".into()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(1200.), px(800.))),
        window_decorations: Some(gpui::WindowDecorations::Client),
        ..TitleBar::window_options()
    }
}

#[cfg(test)]
#[path = "view/view_tests.rs"]
mod tests;
