use super::super::messages;
use super::*;
use gpui::{TestAppContext, point};

fn open(cx: &mut TestAppContext) -> Entity<AppView> {
    open_with_window(cx).1
}

fn open_with_window(cx: &mut TestAppContext) -> (gpui::AnyWindowHandle, Entity<AppView>) {
    open_with_state_path(cx, None)
}

fn open_with_state_path(
    cx: &mut TestAppContext,
    path: Option<PathBuf>,
) -> (gpui::AnyWindowHandle, Entity<AppView>) {
    open_with_size_and_state_path(cx, 1200., 860., path)
}

fn open_with_size_and_state_path(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
    path: Option<PathBuf>,
) -> (gpui::AnyWindowHandle, Entity<AppView>) {
    let opening = cx.update(|cx| {
        gpui_kit::init(cx);
        let bounds = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(width), px(height)),
        };
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..TitleBar::window_options()
            },
            cx,
            move |window, cx| AppView::build_with_state_path(window, cx, path),
        )
    });
    cx.foreground_executor()
        .block_test(opening)
        .expect("open headless app window")
}

fn wait_until(
    cx: &mut TestAppContext,
    view: &Entity<AppView>,
    mut ready: impl FnMut(&AppView) -> bool,
) {
    for _ in 0..1_000 {
        cx.run_until_parked();
        if cx.update(|cx| ready(view.read(cx))) {
            return;
        }
        cx.executor().advance_clock(Duration::from_millis(10));
    }
    panic!("timed out waiting for app state");
}

fn fixture(dir: &tempfile::TempDir, name: &str) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, pdf_core::testutil::jpeg_page_pdf_bytes(600, 400, 88))
        .expect("write PDF fixture");
    path
}

#[gpui::test]
fn early_external_intake_waits_for_restore_and_preserves_saved_settings(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let saved_path = fixture(&dir, "saved.pdf");
    let incoming_path = fixture(&dir, "incoming.PDF");
    let state_path = dir.path().join("gui-state.json");
    let state = persistence::PersistedGuiState {
        entries: vec![persistence::PersistedEntry {
            source_path: saved_path.to_str().unwrap().into(),
            settings: Settings {
                image_quality: 42,
                ..Settings::default()
            },
        }],
        ..persistence::PersistedGuiState::default()
    };
    std::fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();
    let early = vec![saved_path.clone(), incoming_path.clone()];
    let observed_restore = std::rc::Rc::new(std::cell::Cell::new(false));
    let observer = observed_restore.clone();
    let observed_path = saved_path.clone();
    let opening = cx.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(main_window_options(cx), cx, move |window, cx| {
            let view = AppView::build_with_state_path(window, cx, Some(state_path));
            view.update(cx, |view, cx| {
                assert!(!view.restore_complete);
                assert_eq!(view.restoring_entries[0].settings.image_quality, 42);
                view.receive_external_paths(early, cx);
                assert!(view.queue.jobs.is_empty());
                assert_eq!(view.pending_external_paths.len(), 2);
            });
            // Observe the real restore notification before finish_analysis
            // consumes the one-use restored-settings marker.
            cx.observe(&view, move |view, cx| {
                let view = view.read(cx);
                if view.restore_complete
                    && let Some(saved) = view
                        .queue
                        .jobs
                        .iter()
                        .find(|job| job.source_path == observed_path)
                    && saved.settings_restored
                {
                    assert_eq!(saved.settings.image_quality, 42);
                    observer.set(true);
                }
            })
            .detach();
            view
        })
    });
    let (_, view) = cx.foreground_executor().block_test(opening).unwrap();
    wait_until(cx, &view, |view| {
        view.restore_complete && !view.analysis_running
    });
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.queue.jobs.len(), 2);
        let saved = view
            .queue
            .jobs
            .iter()
            .find(|job| job.source_path == saved_path)
            .unwrap();
        assert!(
            observed_restore.get(),
            "restored settings must be seeded before analysis consumes them"
        );
        assert_eq!(saved.settings.image_quality, 42);
        assert!(saved.analysis.is_some());
        assert!(
            !saved.settings_restored,
            "finish_analysis consumes this one-use marker without replacing saved settings"
        );
        assert_eq!(view.queue.jobs[1].source_path, incoming_path);
        assert!(view.pending_external_paths.is_empty());
    });
}

#[gpui::test]
fn exit_before_restore_completion_keeps_loaded_settings_and_early_paths(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let saved_path = fixture(&dir, "saved.pdf");
    let incoming_path = fixture(&dir, "incoming.pdf");
    let state_path = dir.path().join("gui-state.json");
    let state = persistence::PersistedGuiState {
        entries: vec![persistence::PersistedEntry {
            source_path: saved_path.to_str().unwrap().into(),
            settings: Settings {
                image_quality: 39,
                ..Settings::default()
            },
        }],
        ..persistence::PersistedGuiState::default()
    };
    std::fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();
    let build_path = state_path.clone();
    let opening = cx.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(main_window_options(cx), cx, move |window, cx| {
            let view = AppView::build_with_state_path(window, cx, Some(build_path));
            view.update(cx, |view, cx| {
                assert!(!view.restore_complete);
                view.receive_external_paths(vec![saved_path, incoming_path], cx);
                view.flush_on_exit().unwrap();
            });
            view
        })
    });
    cx.foreground_executor().block_test(opening).unwrap();
    let saved = persistence::load_gui_state_at(&state_path).unwrap();
    assert_eq!(saved.entries.len(), 2);
    assert_eq!(saved.entries[0].settings.image_quality, 39);
}

#[gpui::test]
fn strong_quit_observer_flushes_last_edit_after_main_window_is_gone(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let state_path = dir.path().join("gui-state.json");
    let (window, view) = open_with_state_path(cx, Some(state_path.clone()));
    let (sender, receiver) = async_channel::bounded(1);
    cx.update(|cx| {
        cx.set_quit_mode(gpui::QuitMode::LastWindowClosed);
        crate::runtime::install_exit_flush(&view, &receiver, cx);
        view.update(cx, |view, cx| {
            view.queue.add_paths([dir.path().join("a.pdf")], &[]);
            view.queue.jobs[0].settings.image_quality = 43;
            view.queue.compression_running = true;
            view.set_theme(ThemePreference::Dark, cx);
        });
        crate::runtime::admit_paths(&sender, vec![dir.path().join("already-acknowledged.PDF")])
            .unwrap();
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    });
    drop(view);
    assert!(!state_path.exists(), "no debounce clock has advanced");
    cx.update(|cx| cx.shutdown());
    let state = persistence::load_gui_state_at(&state_path).unwrap();
    assert_eq!(state.entries.len(), 2);
    assert_eq!(state.entries[0].settings.image_quality, 43);
    assert!(
        state.entries[1]
            .source_path
            .ends_with("already-acknowledged.PDF")
    );
    assert_eq!(state.preferences.theme, ThemePreference::Dark);
    assert!(receiver.is_closed());
    assert!(sender.try_send(Vec::new()).is_err());
}

#[gpui::test]
fn gui_edits_and_exit_do_not_overwrite_corrupt_or_future_state(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    for (name, raw) in [
        ("corrupt.json", "not json"),
        ("future.json", r#"{"version":99,"entries":[]}"#),
    ] {
        let path = dir.path().join(name);
        std::fs::write(&path, raw).unwrap();
        let (_, view) = open_with_state_path(cx, Some(path.clone()));
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                assert!(view.last_error.is_some());
                view.set_theme(ThemePreference::Dark, cx);
                view.flush_on_exit().unwrap();
            })
        });
        assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
    }
}

#[test]
fn effective_theme_helper_preserves_manual_overrides_and_vibrant_modes() {
    use gpui::WindowAppearance;
    use gpui_component::theme::ThemeMode;
    assert_eq!(
        effective_theme_mode(ThemePreference::System, WindowAppearance::VibrantDark),
        ThemeMode::Dark
    );
    assert_eq!(
        effective_theme_mode(ThemePreference::System, WindowAppearance::VibrantLight),
        ThemeMode::Light
    );
    assert_eq!(
        effective_theme_mode(ThemePreference::Light, WindowAppearance::Dark),
        ThemeMode::Light
    );
    assert_eq!(
        effective_theme_mode(ThemePreference::Dark, WindowAppearance::Light),
        ThemeMode::Dark
    );
}

#[gpui::test]
fn system_theme_callback_changes_effective_theme_without_persisting_an_override(
    cx: &mut TestAppContext,
) {
    use gpui::WindowAppearance;
    use gpui_component::theme::{Theme, ThemeMode};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gui-state.json");
    let (window, view) = open_with_state_path(cx, Some(path.clone()));
    cx.update(|cx| {
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |view, cx| {
                    view.system_appearance_changed(WindowAppearance::Dark, Some(window), cx);
                })
            })
            .unwrap();
        assert_eq!(Theme::global(cx).mode, ThemeMode::Dark);
        assert_eq!(view.read(cx).preferences.theme, ThemePreference::System);
    });
    assert!(
        !path.exists(),
        "OS theme notifications must not schedule state writes"
    );
    cx.update(|cx| {
        view.update(cx, |view, cx| view.set_theme(ThemePreference::Light, cx));
        window
            .update(cx, |_, window, cx| {
                view.update(cx, |view, cx| {
                    view.system_appearance_changed(WindowAppearance::Dark, Some(window), cx);
                })
            })
            .unwrap();
        assert_eq!(Theme::global(cx).mode, ThemeMode::Light);
        view.update(cx, |view, cx| {
            view.set_theme(ThemePreference::System, cx);
            view.system_appearance_changed(WindowAppearance::VibrantDark, None, cx);
            view.flush_on_exit().unwrap();
        });
    });
    assert_eq!(
        persistence::load_gui_state_at(&path)
            .unwrap()
            .preferences
            .theme,
        ThemePreference::System
    );
}

#[gpui::test]
fn empty_intake_and_native_reopen_target_the_existing_window_without_queue_mutation(
    cx: &mut TestAppContext,
) {
    let (window, view) = open_with_window(cx);
    let (sender, receiver) = async_channel::bounded(2);
    cx.update(|cx| {
        view.update(cx, |view, _| {
            view.queue
                .add_paths([PathBuf::from("/tmp/session.pdf")], &[]);
        });
        crate::runtime::dispatch_paths(window, &view, Vec::new(), cx).unwrap();
        crate::runtime::handle_reopen(Some(window), &sender, cx).unwrap();
        assert_eq!(view.read(cx).queue.jobs.len(), 1);
        assert_eq!(view.read(cx).preferences, Preferences::default());
        assert_eq!(cx.windows().len(), 1);
        assert!(receiver.try_recv().is_err());
        crate::runtime::handle_reopen(None, &sender, cx).unwrap();
        assert!(receiver.try_recv().unwrap().is_empty());
    });
}

#[gpui::test]
fn busy_external_intake_is_buffered_then_imported_after_unlock(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(&dir, "incoming.pdf");
    let view = open(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.queue.compression_running = true;
            view.receive_external_paths(vec![path.clone()], cx);
            assert!(view.queue.jobs.is_empty());
            assert_eq!(view.pending_external_paths, vec![path.clone()]);
            view.queue.compression_running = false;
            view.drain_external_paths(cx);
        })
    });
    wait_until(cx, &view, |view| {
        !view.analysis_running && view.queue.jobs.len() == 1
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).queue.jobs[0].source_path.clone()),
        path
    );
}

#[gpui::test]
fn native_file_url_callback_uses_the_shared_async_pdf_intake(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = fixture(&dir, "文档 with space.PDF");
    let (window, view) = open_with_window(cx);
    let (sender, receiver) = async_channel::bounded(2);
    crate::runtime::admit_open_urls(
        &sender,
        vec![url::Url::from_file_path(&path).unwrap().to_string()],
    )
    .unwrap();
    let paths = receiver.try_recv().unwrap();
    cx.update(|cx| crate::runtime::dispatch_paths(window, &view, paths, cx).unwrap());
    wait_until(cx, &view, |view| {
        !view.analysis_running && view.queue.jobs.len() == 1
    });
    assert_eq!(
        cx.update(|cx| view.read(cx).queue.jobs[0].source_path.clone()),
        path
    );
}

#[gpui::test]
fn no_state_path_preset_save_uses_only_the_isolated_fixture(cx: &mut TestAppContext) {
    let view = open(cx);
    let path = cx.update(|cx| {
        view.read(cx)
            .quick_profile_paths
            .as_ref()
            .unwrap()
            .presets
            .clone()
    });
    cx.update(|cx| view.update(cx, |view, cx| view.persist_presets(cx)));
    wait_until(cx, &view, |view| !view.preset_saving);
    assert!(path.exists());
    assert!(path.starts_with(cx.update(|cx| view.read(cx)._config_fixture.path().to_owned())));
}

#[gpui::test]
fn settings_toggle_reopens_a_single_update_check_without_changing_queue(cx: &mut TestAppContext) {
    use crate::{
        app::{
            update_client::{CheckError, MetadataFetcher},
            update_view::CheckState,
            updater,
        },
        test_support::click,
    };
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    struct Fetcher {
        calls: Arc<AtomicUsize>,
    }
    impl MetadataFetcher for Fetcher {
        fn fetch(&self) -> Result<updater::UpdateManifest, CheckError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            updater::parse_manifest(r#"{"version":"9.0.0","notes":"Project release, not a GPUI installer","platforms":{}}"#)
                .map_err(CheckError::InvalidManifest)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let opened = Arc::new(Mutex::new(Vec::new()));
    let recorded = opened.clone();
    let (window, view) = open_with_size_and_state_path(cx, 1200., 980., None);
    cx.run_until_parked();
    let before = cx.update(|cx| {
        view.update(cx, |view, _| {
            view.quick_profile_paths = Some(QuickProfilePaths {
                profile: dir.path().join("quick-profile.json"),
                presets: dir.path().join("preset-user-config.json"),
            });
            view.update_services = Some(UpdateServices {
                fetcher: Arc::new(Fetcher {
                    calls: calls.clone(),
                }),
                open_releases: Arc::new(move |url| {
                    recorded.lock().unwrap().push(url.to_owned());
                    Ok(())
                }),
            });
            view.queue
                .add_paths([PathBuf::from("/tmp/unchanged.pdf")], &[]);
            view.queue.selected_job().unwrap().settings.clone()
        })
    });

    click(cx, window, "settings-toggle");
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let (panel, quick) = cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.settings_open && view.advanced_open);
        (
            view.update_view.clone().unwrap(),
            view.quick_profile.clone().unwrap(),
        )
    });
    click(cx, window, "updates-check");
    click(cx, window, "updates-check");
    click(cx, window, "settings-toggle");
    cx.update(|cx| {
        assert!(!view.read(cx).settings_open);
        assert_eq!(panel.read(cx).state(), &CheckState::Checking);
        assert_eq!(
            view.read(cx).quick_profile.as_ref().unwrap().entity_id(),
            quick.entity_id()
        );
    });
    click(cx, window, "settings-toggle");
    cx.update(|cx| {
        assert!(view.read(cx).settings_open);
        assert_eq!(
            view.read(cx).update_view.as_ref().unwrap().entity_id(),
            panel.entity_id()
        );
        assert_eq!(panel.read(cx).state(), &CheckState::Checking);
    });
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    cx.update(|cx| {
        assert!(matches!(
            panel.read(cx).state(),
            CheckState::Checked {
                decision: updater::UpdateDecision::UnsupportedPlatform { .. },
                ..
            }
        ))
    });
    click(cx, window, "updates-releases");
    cx.run_until_parked();
    assert_eq!(*opened.lock().unwrap(), [updater::RELEASES_PAGE]);
    click(cx, window, "settings-toggle");
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(!view.settings_open);
        assert_eq!(view.queue.jobs.len(), 1);
        assert_eq!(view.queue.selected_job().unwrap().settings, before);
        assert_eq!(
            view.queue.selected_job().unwrap().status,
            JobStatus::Selected
        );
        assert!(!view.analysis_running && !view.scheduler.compression_running());
    });
    click(cx, window, "settings-toggle");
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    cx.update(|cx| assert!(matches!(panel.read(cx).state(), CheckState::Checked { .. })));
}

#[gpui::test]
fn language_switch_refreshes_existing_messages_and_preserves_inputs(cx: &mut TestAppContext) {
    use crate::test_support::{click, render_frame};
    use gpui_kit::base::test_support;

    // rust-i18n and gpui-component share a process-wide locale. Exercise
    // actual global switches alone, not against other headless windows.
    const ISOLATED: &str = "PDF_COMPRESSOR_I18N_TEST_ISOLATED";
    if std::env::var_os(ISOLATED).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "app::view::tests::language_switch_refreshes_existing_messages_and_preserves_inputs",
                "--nocapture",
                "--test-threads=1",
            ])
            .env(ISOLATED, "1")
            .output()
            .expect("run isolated locale test");
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    struct UpdateFixture;
    impl super::super::update_client::MetadataFetcher for UpdateFixture {
        fn fetch(
            &self,
        ) -> Result<super::super::updater::UpdateManifest, super::super::update_client::CheckError>
        {
            super::super::updater::parse_manifest(
                r#"{"version":"9.0.0","notes":"literal %{error}","platforms":{}}"#,
            )
            .map_err(super::super::update_client::CheckError::InvalidManifest)
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let state_path = dir.path().join("gui-state.json");
    let state = persistence::PersistedGuiState {
        preferences: Preferences {
            locale: LocalePreference::ChineseSimplified,
            ..Preferences::default()
        },
        ..persistence::PersistedGuiState::default()
    };
    std::fs::write(&state_path, serde_json::to_vec(&state).unwrap()).unwrap();
    locale::set_locale(LocalePreference::English);
    let (window, view) = open_with_state_path(cx, Some(state_path.clone()));
    cx.run_until_parked();
    cx.update(|cx| {
        let app = view.read(cx);
        assert_eq!(locale::current(), "zh-CN");
        assert_eq!(&*gpui_component::locale(), "zh-CN");
        assert_eq!(
            app.output_dir_input
                .read(cx)
                .presentation()
                .placeholder()
                .to_string(),
            "输出目录"
        );
        assert_eq!(
            app.target_size_input
                .read(cx)
                .presentation()
                .placeholder()
                .to_string(),
            "目标大小（MB）"
        );
    });
    cx.update(|cx| {
        view.update(cx, |view, _| {
            view.quick_profile_paths = Some(QuickProfilePaths {
                profile: dir.path().join("quick-profile.json"),
                presets: dir.path().join("preset-user-config.json"),
            });
            // Settings opens both cached entities, so install services first.
            view.update_services = Some(UpdateServices {
                fetcher: std::sync::Arc::new(UpdateFixture),
                open_releases: std::sync::Arc::new(|_| panic!("no browser in locale tests")),
            });
        });
    });
    click(cx, window, "settings-toggle");
    cx.run_until_parked();
    let (quick, updates) = cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.settings_open);
        (
            view.quick_profile.clone().unwrap(),
            view.update_view.clone().unwrap(),
        )
    });

    let before = cx
        .update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| {
                let (_, ids) = view.queue.add_paths([PathBuf::from("/tmp/i18n.pdf")], &[]);
                let job = view.queue.find_mut(ids[0]).unwrap();
                job.status = JobStatus::Error;
                job.error = Some(pdf_core::AppError::WrongPassword.into());
                let settings = job.settings.clone();
                // Keep the error but dismiss its modal so settings stays usable.
                view.dismiss_password(cx);
                view.toasts
                    .push(Notice::from(pdf_core::AppError::MissingInput(
                        "/tmp/%{path}.pdf".into(),
                    )));
                view.toasts
                    .push(Notice::local("preset:saved", NoticeTone::Success));
                view.last_error =
                    Some(Notice::detail("raw %{error}").with_context(NoticeContext::FilePicker));
                view.output_dir_input.update(cx, |input, cx| {
                    input.set_value("/draft/%{path}", window, cx)
                });
                view.target_size_input
                    .update(cx, |input, cx| input.set_value("2.", window, cx));
                view.password_input
                    .update(cx, |input, cx| input.set_value("secret", window, cx));
                cx.notify();
                settings
            })
        })
        .unwrap();

    for (button, language, output_hint, password_hint, saved, error_prefix) in [
        (
            "locale-en",
            "en",
            "Output directory",
            "PDF password",
            "Preset defaults saved.",
            "File picker failed:",
        ),
        (
            "locale-zh-cn",
            "zh-CN",
            "输出目录",
            "PDF 密码",
            "预设默认值已保存。",
            "文件选择失败：",
        ),
    ] {
        if button == "locale-zh-cn" {
            // Existing toasts intentionally cover this upper-right control.
            // Native focus/Space activation remains available behind them.
            cx.update_window(window, |_, window, cx| {
                let focus = view.read(cx).control_focus["locale-zh-cn"].clone();
                focus.focus(window, cx);
            })
            .unwrap();
            crate::test_support::press_key(cx, window, "space");
        } else {
            click(cx, window, button);
        }
        cx.update_window(window, |_, window, cx| {
            render_frame(window, cx);
            let view = view.read(cx);
            assert_eq!(
                view.output_dir_input
                    .read(cx)
                    .presentation()
                    .placeholder()
                    .to_string(),
                output_hint
            );
            assert_eq!(
                view.password_input
                    .read(cx)
                    .presentation()
                    .placeholder()
                    .to_string(),
                password_hint
            );
            assert_eq!(locale::current(), language);
            assert_eq!(&*gpui_component::locale(), language);
            assert_eq!(
                view.output_dir_input.read(cx).value().to_string(),
                "/draft/%{path}"
            );
            assert_eq!(view.target_size_input.read(cx).value().to_string(), "2.");
            assert_eq!(view.password_input.read(cx).value().to_string(), "secret");
            assert_eq!(view.queue.selected_job().unwrap().settings, before);
            assert_eq!(view.toasts.items().len(), 2);
            assert_eq!(messages::notice_text(&view.toasts.items()[1].notice), saved);
            assert!(
                messages::notice_text(&view.toasts.items()[0].notice).ends_with("/tmp/%{path}.pdf")
            );
            assert!(
                messages::notice_text(view.last_error.as_ref().unwrap()).starts_with(error_prefix)
            );
            assert!(
                messages::notice_text(view.last_error.as_ref().unwrap()).ends_with("raw %{error}")
            );
            assert_eq!(
                view.queue
                    .selected_job()
                    .unwrap()
                    .error
                    .as_ref()
                    .unwrap()
                    .code,
                "error.wrongPassword"
            );
        })
        .unwrap();
    }

    click(cx, window, "quick-save");
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.set_locale(LocalePreference::English, window, cx)
        });
        render_frame(window, cx);
        let label = test_support::find(window, &[], &gpui::ElementId::from("quick-save")).unwrap();
        assert_eq!(label.label(), Some("Save quick settings"));
    })
    .unwrap();
    click(cx, window, "settings-toggle");
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(!view.settings_open);
        assert_eq!(
            view.quick_profile.as_ref().unwrap().entity_id(),
            quick.entity_id()
        );
        assert_eq!(
            view.update_view.as_ref().unwrap().entity_id(),
            updates.entity_id()
        );
    });
    click(cx, window, "settings-toggle");
    click(cx, window, "updates-check");
    cx.run_until_parked();
    let checked = cx.update(|cx| updates.read(cx).state().clone());
    assert!(matches!(
        checked,
        super::super::update_view::CheckState::Checked { .. }
    ));
    for (button, label) in [
        ("locale-zh-cn", "检查更新"),
        ("locale-en", "Check for updates"),
    ] {
        if button == "locale-zh-cn" {
            cx.update_window(window, |_, window, cx| {
                let focus = view.read(cx).control_focus["locale-zh-cn"].clone();
                focus.focus(window, cx);
            })
            .unwrap();
            crate::test_support::press_key(cx, window, "space");
        } else {
            click(cx, window, button);
        }
        cx.update_window(window, |_, window, cx| {
            render_frame(window, cx);
            let check =
                test_support::find(window, &[], &gpui::ElementId::from("updates-check")).unwrap();
            assert_eq!(check.label(), Some(label));
            let view = view.read(cx);
            assert_eq!(
                view.update_view.as_ref().unwrap().read(cx).state(),
                &checked
            );
            assert_eq!(view.queue.selected_job().unwrap().settings, before);
            assert_eq!(
                view.output_dir_input.read(cx).value().to_string(),
                "/draft/%{path}"
            );
            assert_eq!(view.target_size_input.read(cx).value().to_string(), "2.");
            assert_eq!(view.password_input.read(cx).value().to_string(), "secret");
        })
        .unwrap();
    }
    click(cx, window, "settings-toggle");
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(900));
    cx.run_until_parked();
    assert_eq!(
        persistence::load_gui_state_at(&state_path)
            .unwrap()
            .preferences
            .locale,
        LocalePreference::English
    );
}

#[gpui::test]
fn settings_toggle_preserves_an_inflight_quick_save_and_cached_entities(cx: &mut TestAppContext) {
    use crate::test_support::click;
    let dir = tempfile::tempdir().unwrap();
    let paths = QuickProfilePaths {
        profile: dir.path().join("quick-profile.json"),
        presets: dir.path().join("preset-user-config.json"),
    };
    let (window, view) = open_with_window(cx);
    let before = cx.update(|cx| {
        view.update(cx, |view, _| {
            view.quick_profile_paths = Some(paths.clone());
            view.queue
                .add_paths([PathBuf::from("/tmp/current.pdf")], &[]);
            view.queue.selected_job().unwrap().settings.clone()
        })
    });
    click(cx, window, "settings-toggle");
    wait_until(cx, &view, |view| {
        view.settings_open && view.quick_profile.is_some() && view.update_view.is_some()
    });
    cx.run_until_parked();
    let (quick, updates) = cx.update(|cx| {
        let view = view.read(cx);
        (
            view.quick_profile.clone().unwrap(),
            view.update_view.clone().unwrap(),
        )
    });
    click(cx, window, "quick-maximum");
    click(cx, window, "quick-black-white");
    click(cx, window, "quick-save");
    // Returning is allowed, but the cached editor owns the in-flight write.
    click(cx, window, "settings-toggle");
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(!view.settings_open);
        assert_eq!(
            view.quick_profile.as_ref().unwrap().entity_id(),
            quick.entity_id()
        );
        assert_eq!(
            view.update_view.as_ref().unwrap().entity_id(),
            updates.entity_id()
        );
        assert!(quick.read(cx).is_busy());
        assert_eq!(view.queue.selected_job().unwrap().settings, before);
    });
    // Reopening while saving must keep the same editor and not reload it.
    click(cx, window, "settings-toggle");
    cx.update(|cx| {
        assert!(view.read(cx).settings_open);
        assert_eq!(
            view.read(cx).quick_profile.as_ref().unwrap().entity_id(),
            quick.entity_id()
        );
        assert!(quick.read(cx).is_busy());
    });
    click(cx, window, "settings-toggle");
    cx.run_until_parked();
    let saved = pdf_core::quick_profile::read_quick_profile_at(&paths.profile).unwrap();
    assert_eq!(saved.preset.as_deref(), Some("maximum"));
    assert_eq!(saved.grayscale, Some(true));
    assert_eq!(saved.bilevel_codec.as_deref(), Some("ccitt-g4"));
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(!view.settings_open);
        assert_eq!(
            view.quick_profile.as_ref().unwrap().entity_id(),
            quick.entity_id()
        );
        assert_eq!(view.queue.selected_job().unwrap().settings, before);
    });
    click(cx, window, "settings-toggle");
    cx.run_until_parked();
    click(cx, window, "quick-save");
    cx.run_until_parked();
    let reopened = pdf_core::quick_profile::read_quick_profile_at(&paths.profile).unwrap();
    assert_eq!(reopened.preset.as_deref(), Some("maximum"));
    assert_eq!(reopened.bilevel_codec.as_deref(), Some("ccitt-g4"));
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(
            view.quick_profile.as_ref().unwrap().entity_id(),
            quick.entity_id()
        );
        assert_eq!(
            view.update_view.as_ref().unwrap().entity_id(),
            updates.entity_id()
        );
        assert_eq!(view.queue.selected_job().unwrap().settings, before);
        assert!(
            view.toasts
                .items()
                .iter()
                .any(|toast| { toast.notice.code == "quick:saved" })
        );
    });
}

#[gpui::test]
fn color_mode_controls_map_both_engine_fields_without_changing_other_settings(
    cx: &mut TestAppContext,
) {
    let view = open(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.queue.add_paths([PathBuf::from("/tmp/scan.pdf")], &[]);
            let original = Settings {
                preset: Preset::Conservative,
                image_quality: 37,
                max_image_size_percent: 59,
                reference_max_image_edge_px: Some(2400),
                optimize_images: false,
                output_dir: Some("/tmp/output".into()),
                target_file_size_mb: Some(5.25),
                ..Settings::default()
            };
            view.queue.update_selected_settings(original.clone());
            for (mode, grayscale, codec) in [
                (ColorMode::Gray, true, BilevelCodec::Jpeg),
                (ColorMode::BlackWhite, true, BilevelCodec::CcittG4),
                (ColorMode::Color, false, BilevelCodec::CcittG4),
            ] {
                view.set_color_mode(mode, cx);
                let expected = Settings {
                    grayscale,
                    bilevel_codec: codec,
                    ..original.clone()
                };
                assert_eq!(view.queue.selected_job().unwrap().settings, expected);
            }
        });
    });
}

#[gpui::test]
fn number_inputs_validate_drafts_and_sliders_preserve_preset_identity(cx: &mut TestAppContext) {
    let (window, view) = open_with_window(cx);
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            let original = Settings {
                preset: Preset::Conservative,
                image_quality: 72,
                max_image_size_percent: 84,
                output_dir: Some("/tmp/output".into()),
                reference_max_image_edge_px: Some(2400),
                target_file_size_mb: Some(3.5),
                ..Settings::default()
            };
            view.queue.update_selected_settings(original.clone());
            view.sync_selected_inputs(window, cx);
            for raw in ["", "72.5", "0", "101", "NaN", "bad"] {
                view.quality_input
                    .update(cx, |input, cx| input.set_value(raw, window, cx));
                view.apply_number_input("quality", window, cx);
                assert!(view.quality_invalid);
                assert_eq!(view.selected_settings(), original);
                assert_eq!(view.quality_input.read(cx).value().as_ref(), "72");
            }
            view.quality_input
                .update(cx, |input, cx| input.set_value(" 0072 ", window, cx));
            view.apply_number_input("quality", window, cx);
            assert!(!view.quality_invalid);
            assert_eq!(view.selected_settings(), original);
            assert_eq!(view.quality_input.read(cx).value().to_string(), " 0072 ");
            for raw in ["", "4", "101", "57.5", "bad"] {
                view.percent_input
                    .update(cx, |input, cx| input.set_value(raw, window, cx));
                view.apply_number_input("size-percent", window, cx);
                assert!(view.percent_invalid);
                assert_eq!(view.selected_settings(), original);
                assert_eq!(view.percent_input.read(cx).value().as_ref(), "84");
            }
            view.percent_input
                .update(cx, |input, cx| input.set_value("0057", window, cx));
            view.apply_number_input("size-percent", window, cx);
            assert!(!view.percent_invalid);
            assert_eq!(view.selected_settings().preset, Preset::Conservative);
            assert_eq!(view.selected_settings().max_image_size_percent, 57);
            assert_eq!(view.percent_input.read(cx).value().to_string(), "0057");
            assert_eq!(
                view.percent_slider.read(cx).value(),
                SliderValue::Single(57.0)
            );
            view.set_number("quality", 101.6, cx);
            view.set_number("size-percent", -10.0, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view.read(cx);
        let settings = view.selected_settings();
        assert_eq!(settings.preset, Preset::Conservative);
        assert_eq!(settings.image_quality, 100);
        assert_eq!(settings.max_image_size_percent, 5);
        assert_eq!(settings.output_dir.as_deref(), Some("/tmp/output"));
        assert_eq!(settings.reference_max_image_edge_px, Some(2400));
        assert_eq!(settings.target_file_size_mb, Some(3.5));
        assert_eq!(view.quality_input.read(cx).value().to_string(), "100");
        assert_eq!(view.percent_input.read(cx).value().to_string(), "5");
        assert_eq!(
            view.quality_slider.read(cx).value(),
            SliderValue::Single(100.0)
        );
        assert_eq!(
            view.percent_slider.read(cx).value(),
            SliderValue::Single(5.0)
        );
    });
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.set_number("quality", 30.4, cx);
            // Invalid commit restores the current value; deferred slider
            // synchronization must not clear the resulting error.
            view.quality_input
                .update(cx, |input, cx| input.set_value("unfinished", window, cx));
            view.apply_number_input("quality", window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.selected_settings().image_quality, 30);
        assert_eq!(view.selected_settings().preset, Preset::Conservative);
        assert!(view.quality_invalid);
        assert_eq!(view.quality_input.read(cx).value().as_ref(), "30");
        assert_eq!(
            view.quality_slider.read(cx).value(),
            SliderValue::Single(30.0)
        );
    });
}

#[gpui::test]
fn main_target_units_keep_committed_bytes_and_invalid_draft_text(cx: &mut TestAppContext) {
    let (window, view) = open_with_window(cx);
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.choose_target(window, cx);
            assert!(view.target_mode);
            assert!(!view.main_target_invalid(cx));
            assert_eq!(view.selected_settings().target_file_size_mb, Some(5.0));
            assert_eq!(view.target_size_input.read(cx).value().to_string(), "5");
            let bytes = view.selected_settings().target_size_bytes();
            for (unit, raw) in [
                (TargetUnit::Kb, "5120"),
                (TargetUnit::Gb, "0.0048828125"),
                (TargetUnit::Mb, "5"),
            ] {
                view.choose_target_unit(unit, window, cx);
                assert_eq!(view.target_unit, unit);
                assert_eq!(view.target_size_input.read(cx).value().to_string(), raw);
                assert_eq!(view.selected_settings().target_size_bytes(), bytes);
            }
            view.target_size_input.update(cx, |input, cx| {
                input.set_value(" 1.2300e0 ", window, cx);
            });
            view.apply_target_size(cx);
            let accepted = view.selected_settings();
            assert_eq!(accepted.target_size_bytes(), Some(1_289_748));
            view.choose_target_unit(TargetUnit::Mb, window, cx);
            assert_eq!(
                view.target_size_input.read(cx).value().to_string(),
                " 1.2300e0 "
            );
            for raw in [
                "",
                "unfinished",
                "NaN",
                "inf",
                "0",
                "-1",
                "0.05",
                "0.099",
                "2049",
            ] {
                view.target_size_input
                    .update(cx, |input, cx| input.set_value(raw, window, cx));
                view.apply_target_size(cx);
                assert!(view.main_target_invalid(cx), "expected invalid: {raw}");
                view.commit_target_size(window, cx);
                assert!(view.target_invalid);
                assert_eq!(view.target_unit, TargetUnit::Mb);
                assert_eq!(view.target_size_input.read(cx).value().to_string(), "1.23");
                assert_eq!(view.selected_settings(), accepted);
            }
            // Switching unit after an invalid commit converts the restored valid
            // value and clears target_invalid.
            view.choose_target_unit(TargetUnit::Kb, window, cx);
            assert!(!view.target_invalid);
            assert!(!view.main_target_invalid(cx));
            assert_eq!(view.target_unit, TargetUnit::Kb);
            // Minimum target size boundary (0.1 MiB == 102.4 KB) is enforced consistently.
            view.target_size_input
                .update(cx, |input, cx| input.set_value("50", window, cx));
            assert!(view.main_target_invalid(cx));
            view.target_size_input
                .update(cx, |input, cx| input.set_value("102.4", window, cx));
            assert!(!view.main_target_invalid(cx));
            view.choose_target_unit(TargetUnit::Mb, window, cx);
            assert_eq!(view.target_size_input.read(cx).value().to_string(), "0.1");
            assert!(!view.main_target_invalid(cx));
            view.choose_preset(Preset::Balanced, window, cx);
            assert!(!view.target_mode);
            assert!(!view.main_target_invalid(cx));
            assert_eq!(view.selected_settings().target_file_size_mb, None);
        });
    })
    .unwrap();
}

#[gpui::test]
fn password_dismissal_is_scoped_to_the_selected_job_run_token(cx: &mut TestAppContext) {
    let view = open(cx);
    cx.run_until_parked();
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths(
                ["/tmp/first.pdf", "/tmp/second.pdf"].map(PathBuf::from),
                &[],
            );
            let first = view.queue.find_mut(ids[0]).unwrap();
            first.run_token = 7;
            first.status = JobStatus::Error;
            first.error = Some(pdf_core::AppError::WrongPassword.into());
            view.password_for = Some((ids[0], 7));
            assert_eq!(
                view.password_prompt(),
                Some((ids[0], 7, true, "first.pdf".into()))
            );
            view.dismiss_password(cx);
            assert_eq!(view.password_prompt(), None);
            assert_eq!(view.password_for, None);
            assert_eq!(view.dismissed_password, Some((ids[0], 7)));
            assert_eq!(
                view.queue
                    .find(ids[0])
                    .unwrap()
                    .error
                    .as_ref()
                    .unwrap()
                    .code,
                "error.wrongPassword"
            );
            let first = view.queue.find_mut(ids[0]).unwrap();
            first.run_token = 8;
            first.error = Some(pdf_core::AppError::PasswordRequired.into());
            assert_eq!(
                view.password_prompt(),
                Some((ids[0], 8, false, "first.pdf".into()))
            );
            let second = view.queue.find_mut(ids[1]).unwrap();
            second.run_token = 7;
            second.status = JobStatus::Error;
            second.error = Some(pdf_core::AppError::WrongPassword.into());
            view.queue.select(ids[1]);
            assert_eq!(
                view.password_prompt(),
                Some((ids[1], 7, true, "second.pdf".into()))
            );
        });
    });
}

#[gpui::test]
fn context_menu_requires_successful_output_and_restores_row_focus(cx: &mut TestAppContext) {
    let (window, view) = open_with_window(cx);
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths(
                ["/tmp/pending.pdf", "/tmp/finished.pdf"].map(PathBuf::from),
                &[],
            );
            let position = point(px(400.0), px(240.0));
            view.open_context_menu(ids[0], position, window, cx);
            assert_eq!(view.context_menu, None);
            let finished = view.queue.find_mut(ids[1]).unwrap();
            finished.status = JobStatus::Success;
            finished.result = Some(pdf_core::models::CompressionResponse {
                output_path: "/tmp/finished-compressed.pdf".into(),
                original_size_bytes: 1000.0,
                compressed_size_bytes: 500.0,
                saved_bytes: 500.0,
                savings_percent: 50.0,
                elapsed_ms: 1,
                images_recompressed: 0,
                images_skipped: 0,
                images_deduplicated: 0,
                streams_compressed: 0,
                metadata_removed: false,
                output_was_smaller: true,
                notices: Vec::new(),
            });
            let row_focus = cx.focus_handle();
            view.row_focus.insert(ids[1], row_focus.clone());
            view.open_context_menu(ids[1], position, window, cx);
            assert_eq!(view.queue.selected, Some(ids[1]));
            assert_eq!(view.context_menu, Some((ids[1], position)));
            assert!(view.context_focus.is_focused(window));
            view.close_context_menu(window, cx);
            assert_eq!(view.context_menu, None);
            assert!(row_focus.is_focused(window));
            view.queue
                .find_mut(ids[1])
                .unwrap()
                .result
                .as_mut()
                .unwrap()
                .output_was_smaller = false;
            view.open_context_menu(ids[1], position, window, cx);
            assert_eq!(view.context_menu, None);
        });
    })
    .unwrap();
}

#[gpui::test]
fn app_state_serializes_analysis_then_compresses_pending_jobs(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("tempdir");
    let first = fixture(&dir, "first.pdf");
    let second = fixture(&dir, "second.pdf");
    let view = open(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths([first, second], &[]);
            for id in ids {
                view.scheduler.queue_analysis(id);
            }
            view.start_next_analysis(cx);
        });
    });

    wait_until(cx, &view, |view| {
        view.queue
            .jobs
            .iter()
            .all(|job| job.status == JobStatus::Ready)
    });

    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.compression_targets = view.queue.pending_compression_targets().into();
            view.start_pending_compression(cx);
        });
    });
    wait_until(cx, &view, |view| {
        view.queue
            .jobs
            .iter()
            .all(|job| job.status == JobStatus::Success)
            && !view.scheduler.compression_running()
    });

    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.queue.jobs.len(), 2);
        assert!(view.queue.jobs.iter().all(|job| job.result.is_some()));
        assert!(view.queue.jobs.iter().all(|job| {
            job.result
                .as_ref()
                .is_some_and(|result| view.outputs.contains(&result.output_path))
        }));
    });
}

#[gpui::test]
fn cancel_before_analysis_worker_starts_is_honoured(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = fixture(&dir, "cancel.pdf");
    let view = open(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths([path], &[]);
            view.scheduler.queue_analysis(ids[0]);
            view.start_next_analysis(cx);
            view.cancel(cx);
        });
    });

    wait_until(cx, &view, |view| {
        !view.scheduler.cancellation_in_flight() && view.queue.jobs[0].status == JobStatus::Selected
    });
}

#[gpui::test]
fn corrupt_preset_load_sets_protection_and_reports_notice_until_explicit_reset(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let presets_path = dir.path().join("preset-user-config.json");
    std::fs::write(&presets_path, b"{ corrupt json").unwrap();
    let err = pdf_core::preset_config::read_preset_config_at(&presets_path).unwrap_err();
    let opening = cx.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(main_window_options(cx), cx, move |window, cx| {
            AppView::build_with_environment(window, cx, None, Err(err))
        })
    });
    let (window, view) = cx.foreground_executor().block_test(opening).unwrap();
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.quick_profile_paths = Some(QuickProfilePaths {
                profile: dir.path().join("quick-profile.json"),
                presets: presets_path.clone(),
            });
            assert!(view.presets_load_failed);
            assert_eq!(
                view.last_error.as_ref().and_then(|notice| notice.context),
                Some(NoticeContext::PresetLoad)
            );
            assert!(
                view.toasts
                    .items()
                    .iter()
                    .any(|toast| toast.notice.context == Some(NoticeContext::PresetLoad))
            );
            // Save is blocked while corrupt preset file is protected.
            view.save_current_preset(cx);
            assert!(!view.preset_saving);
        });
    });
    assert_eq!(std::fs::read(&presets_path).unwrap(), b"{ corrupt json");

    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.reset_preset_defaults(window, cx));
    })
    .unwrap();
    wait_until(cx, &view, |view| !view.preset_saving);
    cx.update(|cx| assert!(!view.read(cx).presets_load_failed));
    assert!(pdf_core::preset_config::read_preset_config_at(&presets_path).is_ok());
}

#[gpui::test]
fn remove_job_cancels_active_analysis_cleans_focus_and_syncs_selected_inputs(
    cx: &mut TestAppContext,
) {
    let (window, view) = open_with_window(cx);
    let cancel_token = CancelToken::new();
    let token_probe = cancel_token.clone();
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths(
                ["/tmp/first.pdf", "/tmp/second.pdf"].map(PathBuf::from),
                &[],
            );
            let second = view.queue.find_mut(ids[1]).unwrap();
            second.settings.image_quality = 37;
            second.settings.max_image_size_percent = 54;
            second.settings.target_file_size_mb = Some(4.5);

            view.scheduler.queue_analysis(ids[0]);
            assert_eq!(view.scheduler.pop_analysis(), Some(ids[0]));
            view.scheduler.register_token(ids[0], cancel_token);
            view.compression_targets.push_back(ids[0]);
            view.compression_targets.push_back(ids[1]);
            view.row_focus.insert(ids[0], cx.focus_handle());

            view.remove_job(ids[0], window, cx);
            assert!(token_probe.is_cancelled());
            assert_eq!(view.compression_targets, VecDeque::from([ids[1]]));
            assert!(!view.row_focus.contains_key(&ids[0]));
            assert_eq!(view.queue.selected, Some(ids[1]));
            assert_eq!(view.quality_input.read(cx).value().as_ref(), "37");
            assert_eq!(view.percent_input.read(cx).value().as_ref(), "54");
            assert_eq!(view.target_size_input.read(cx).value().as_ref(), "4.5");
            assert!(view.target_mode);
        });
    })
    .unwrap();
}

#[gpui::test]
fn browse_output_dir_targets_original_job_and_ignores_locked_or_deleted_state(
    cx: &mut TestAppContext,
) {
    let (window, view) = open_with_window(cx);
    let ids = cx.update(|cx| {
        view.update(cx, |view, _| {
            view.queue
                .add_paths(["/tmp/a.pdf", "/tmp/b.pdf"].map(PathBuf::from), &[])
                .1
        })
    });

    // 1. Switching selection while the picker is open writes only to the original job.
    cx.update(|cx| view.update(cx, |view, cx| view.browse_output_dir(cx)));
    assert!(cx.did_prompt_for_paths());
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.select_job(ids[1], window, cx));
    })
    .unwrap();
    cx.simulate_path_prompt_response(|_| Some(vec![PathBuf::from("/tmp/out-a")]));
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(
            view.queue
                .find(ids[0])
                .unwrap()
                .settings
                .output_dir
                .as_deref(),
            Some("/tmp/out-a")
        );
        assert_eq!(view.queue.find(ids[1]).unwrap().settings.output_dir, None);
    });

    // 2. Deleting the target job before the picker returns discards the result.
    cx.update(|cx| view.update(cx, |view, cx| view.browse_output_dir(cx)));
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| view.remove_job(ids[1], window, cx));
    })
    .unwrap();
    cx.simulate_path_prompt_response(|_| Some(vec![PathBuf::from("/tmp/out-deleted")]));
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(
            view.queue
                .find(ids[0])
                .unwrap()
                .settings
                .output_dir
                .as_deref(),
            Some("/tmp/out-a")
        );
    });

    // 3. Becoming locked before the picker returns discards the result.
    cx.update(|cx| view.update(cx, |view, cx| view.browse_output_dir(cx)));
    cx.update(|cx| view.update(cx, |view, _| view.queue.compression_running = true));
    cx.simulate_path_prompt_response(|_| Some(vec![PathBuf::from("/tmp/out-locked")]));
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(
            view.queue
                .find(ids[0])
                .unwrap()
                .settings
                .output_dir
                .as_deref(),
            Some("/tmp/out-a")
        );
    });
}

#[gpui::test]
fn analysis_syncs_selected_inputs_and_preserves_edits_made_while_analyzing(
    cx: &mut TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let first = fixture(&dir, "unedited.pdf");
    let second = fixture(&dir, "edited.pdf");
    let (window, view) = open_with_window(cx);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            view.queue.draft_settings.image_quality = 77;
            view.sync_selected_inputs(window, cx);
            let (_, ids) = view.queue.add_paths([first, second], &[]);
            for id in &ids {
                view.scheduler.queue_analysis(*id);
            }
            view.start_next_analysis(cx);
            // Edit the second job while the first is analyzing.
            view.queue.select(ids[1]);
            view.queue.update_selected_settings(Settings {
                image_quality: 33,
                max_image_size_percent: 55,
                ..Settings::default()
            });
            view.queue.select(ids[0]);
        });
    })
    .unwrap();
    wait_until(cx, &view, |view| {
        !view.analysis_running
            && view
                .queue
                .jobs
                .iter()
                .all(|job| job.status == JobStatus::Ready)
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view.read(cx);
        let unedited = &view.queue.jobs[0];
        assert_ne!(unedited.settings.image_quality, 77);
        assert_eq!(
            view.quality_input.read(cx).value().as_ref(),
            unedited.settings.image_quality.to_string()
        );
        assert_eq!(
            view.percent_input.read(cx).value().as_ref(),
            unedited.settings.max_image_size_percent.to_string()
        );
        let edited = &view.queue.jobs[1];
        assert_eq!(edited.settings.image_quality, 33);
        assert_eq!(edited.settings.max_image_size_percent, 55);
    });
}

#[gpui::test]
fn start_pending_compression_syncs_inputs_when_switching_selected_job(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let first = fixture(&dir, "first.pdf");
    let second = fixture(&dir, "second.pdf");
    let (window, view) = open_with_window(cx);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths([first, second], &[]);
            for id in &ids {
                let job = view.queue.find_mut(*id).unwrap();
                job.status = JobStatus::Ready;
                job.analysis = Some(pdf_core::models::AnalysisResponse {
                    file_size_bytes: 1000.0,
                    page_count: 1,
                    image_object_count: 1,
                    document_kind: "mixed".into(),
                    scanned_confidence: 10.0,
                    image_coverage: 40.0,
                    estimated_savings_percent: 30.0,
                    recommended_preset: "balanced".into(),
                    max_image_edge_px: 600,
                    recommended_max_image_size_px: 600,
                    recommended_image_quality: 60,
                    is_likely_scanned: false,
                    notices: Vec::new(),
                });
            }
            view.queue.find_mut(ids[0]).unwrap().status = JobStatus::Success;
            view.queue.find_mut(ids[0]).unwrap().settings.image_quality = 80;
            view.queue.find_mut(ids[1]).unwrap().settings.image_quality = 42;
            view.queue.select(ids[0]);
            view.sync_selected_inputs(window, cx);
            assert_eq!(view.quality_input.read(cx).value().as_ref(), "80");
            view.compress_all(cx);
        });
    })
    .unwrap();
    wait_until(cx, &view, |view| !view.scheduler.compression_running());
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.queue.selected, Some(view.queue.jobs[1].id));
        assert_eq!(view.quality_input.read(cx).value().as_ref(), "42");
    });
}

#[gpui::test]
fn compression_failure_does_not_emit_scan_pipeline_notice(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing-scan.pdf");
    let view = open(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths([missing], &[]);
            let job = view.queue.find_mut(ids[0]).unwrap();
            job.analysis = Some(pdf_core::models::AnalysisResponse {
                file_size_bytes: 1000.0,
                page_count: 1,
                image_object_count: 1,
                document_kind: "scan-heavy".into(),
                scanned_confidence: 95.0,
                image_coverage: 95.0,
                estimated_savings_percent: 60.0,
                recommended_preset: "maximum".into(),
                max_image_edge_px: 1600,
                recommended_max_image_size_px: 1600,
                recommended_image_quality: 46,
                is_likely_scanned: true,
                notices: Vec::new(),
            });
            job.status = JobStatus::Ready;
            view.compress_selected(cx);
        });
    });
    wait_until(cx, &view, |view| {
        !view.scheduler.compression_running() && view.queue.jobs[0].status == JobStatus::Error
    });
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(
            !view
                .toasts
                .items()
                .iter()
                .any(|toast| toast.notice.code == "scan:pipeline")
        );
        assert!(
            view.toasts
                .items()
                .iter()
                .any(|toast| toast.notice.tone == NoticeTone::Danger)
        );
    });
}

#[gpui::test]
fn open_output_runs_opener_in_background_and_surfaces_errors(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let out = fixture(&dir, "result.pdf");
    let canonical = out.canonicalize().unwrap();
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = std::sync::Arc::clone(&calls);
    let view = open(cx);
    let id = cx.update(|cx| {
        view.update(cx, |view, _| {
            view.output_opener = Some(std::sync::Arc::new(move |path, reveal| {
                recorded.lock().unwrap().push((path.to_path_buf(), reveal));
                if reveal {
                    Err(pdf_core::AppError::Opener("mock reveal error".into()))
                } else {
                    Ok(())
                }
            }));
            let (_, ids) = view.queue.add_paths([out.clone()], &[]);
            assert!(view.outputs.register(&out));
            let job = view.queue.find_mut(ids[0]).unwrap();
            job.status = JobStatus::Success;
            job.result = Some(pdf_core::models::CompressionResponse {
                output_path: out.to_string_lossy().into_owned(),
                original_size_bytes: 1000.0,
                compressed_size_bytes: 500.0,
                saved_bytes: 500.0,
                savings_percent: 50.0,
                elapsed_ms: 10,
                images_recompressed: 1,
                images_skipped: 0,
                images_deduplicated: 0,
                streams_compressed: 0,
                metadata_removed: true,
                output_was_smaller: true,
                notices: Vec::new(),
            });
            ids[0]
        })
    });

    cx.update(|cx| view.update(cx, |view, cx| view.open_output(id, false, cx)));
    cx.run_until_parked();
    cx.update(|cx| view.update(cx, |view, cx| view.open_output(id, true, cx)));
    cx.run_until_parked();

    assert_eq!(
        *calls.lock().unwrap(),
        vec![(canonical.clone(), false), (canonical, true)]
    );
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.toasts.items().iter().any(|toast| {
            toast.notice.code == "error.opener"
                && toast.notice.values.get("detail").map(String::as_str)
                    == Some("mock reveal error")
        }));
    });
}

#[gpui::test]
fn event_driven_toast_expiry_fires_on_simulated_clock_without_polling(cx: &mut TestAppContext) {
    let view = open(cx);
    cx.run_until_parked();
    let id = cx.update(|cx| {
        view.update(cx, |view, cx| {
            assert_eq!(view.toasts.next_deadline(), None);
            view.push_toast(Notice::local("preset:saved", NoticeTone::Success), cx)
        })
    });
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).toasts.items().len(), 1));

    // Pause halfway through, advance well past the original deadline, then resume.
    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            assert!(view.pause_toast(id, cx));
            assert_eq!(view.toasts.next_deadline(), None);
        });
    });
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(view.read(cx).toasts.items().len(), 1));

    cx.update(|cx| {
        view.update(cx, |view, cx| {
            assert!(view.resume_toast(id, cx));
            assert!(view.toasts.next_deadline().is_some());
        });
    });
    cx.executor().advance_clock(Duration::from_secs(20));
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.toasts.items().is_empty());
        assert_eq!(view.toasts.next_deadline(), None);
    });
}

#[gpui::test]
fn buffered_external_paths_drain_when_compression_or_cancel_unlocks(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let active_path = fixture(&dir, "active.pdf");
    let incoming_after_compress = fixture(&dir, "after-compress.pdf");
    let incoming_after_cancel = fixture(&dir, "after-cancel.pdf");
    let view = open(cx);

    // 1. Buffer while compressing; unlocking at compression end drains without any timer.
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths([active_path], &[]);
            let job = view.queue.find_mut(ids[0]).unwrap();
            job.status = JobStatus::Ready;
            job.analysis = Some(pdf_core::models::AnalysisResponse {
                file_size_bytes: 1000.0,
                page_count: 1,
                image_object_count: 1,
                document_kind: "mixed".into(),
                scanned_confidence: 10.0,
                image_coverage: 40.0,
                estimated_savings_percent: 30.0,
                recommended_preset: "balanced".into(),
                max_image_edge_px: 600,
                recommended_max_image_size_px: 600,
                recommended_image_quality: 60,
                is_likely_scanned: false,
                notices: Vec::new(),
            });
            view.compress_selected(cx);
            assert!(view.queue.is_locked());
            view.receive_external_paths(vec![incoming_after_compress.clone()], cx);
            assert_eq!(
                view.pending_external_paths.as_slice(),
                std::slice::from_ref(&incoming_after_compress)
            );
        });
    });
    wait_until(cx, &view, |view| {
        !view.scheduler.compression_running()
            && !view.analysis_running
            && view.queue.jobs.len() == 2
    });
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.pending_external_paths.is_empty());
        assert_eq!(view.queue.jobs[1].source_path, incoming_after_compress);
    });

    // 2. Buffer while cancelling; settling cancel drains immediately.
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            view.analysis_running = true;
            view.cancel(cx);
            // Force an in-flight cancellation with one simulated worker, buffer path, then settle.
            view.scheduler.begin_cancel();
            view.queue.cancellation_in_flight = true;
            view.analysis_workers = 1;
            view.receive_external_paths(vec![incoming_after_cancel.clone()], cx);
            assert_eq!(
                view.pending_external_paths.as_slice(),
                std::slice::from_ref(&incoming_after_cancel)
            );
            view.analysis_workers = 0;
            view.finish_cancel_if_idle(cx);
        });
    });
    wait_until(cx, &view, |view| {
        !view.analysis_running && view.queue.jobs.len() == 3
    });
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.pending_external_paths.is_empty());
        assert_eq!(view.queue.jobs[2].source_path, incoming_after_cancel);
    });
}

#[gpui::test]
fn progress_pump_throttles_frequent_updates_while_delivering_warnings_and_completion(
    cx: &mut TestAppContext,
) {
    let view = open(cx);
    let notifications = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let counter = notifications.clone();
    let (tx, rx) = async_channel::unbounded::<ProgressUpdate>();
    let path = PathBuf::from("/tmp/progress.pdf");
    let (id, token) = cx.update(|cx| {
        cx.observe(&view, move |_, _| {
            counter.set(counter.get() + 1);
        })
        .detach();
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths([path.clone()], &[]);
            let (token, _, _, _, _) = view.queue.begin_compression(ids[0]).unwrap();
            view.start_progress_pump(ids[0], token, path, rx, cx);
            (ids[0], token)
        })
    });
    cx.run_until_parked();
    notifications.set(0);

    // First progress update notifies immediately.
    tx.send_blocking(ProgressUpdate::new("compressing", 10.0))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(notifications.get(), 1);
    assert_eq!(
        cx.update(|cx| view.read(cx).queue.find(id).unwrap().progress.percent),
        10.0
    );

    // Rapid sub-33ms updates update state silently without spamming notifications.
    tx.send_blocking(ProgressUpdate::new("compressing", 11.0))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(notifications.get(), 1);
    assert_eq!(
        cx.update(|cx| view.read(cx).queue.find(id).unwrap().progress.percent),
        11.0
    );

    // Warning message bypasses throttle immediately and pushes a toast.
    let warning = ProgressUpdate::new("compressing", 12.0).with_message(
        pdf_core::models::BackendNotice::new("compress.warning.test", "warning", "Test warning."),
    );
    tx.send_blocking(warning).unwrap();
    cx.run_until_parked();
    assert_eq!(notifications.get(), 2);
    cx.update(|cx| {
        assert!(
            view.read(cx)
                .toasts
                .items()
                .iter()
                .any(|toast| toast.notice.code == "compress.warning.test")
        );
    });

    // Sub-33ms update schedules a trailing flush that fires once the interval elapses.
    tx.send_blocking(ProgressUpdate::new("compressing", 25.0))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(notifications.get(), 2);
    cx.executor().advance_clock(Duration::from_millis(35));
    cx.run_until_parked();
    assert_eq!(notifications.get(), 3);

    // Phase change and 100% notify immediately even without waiting 33ms.
    tx.send_blocking(ProgressUpdate::new("writing", 90.0))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(notifications.get(), 4);
    tx.send_blocking(ProgressUpdate::new("writing", 100.0))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(notifications.get(), 5);
    assert_eq!(
        cx.update(|cx| view.read(cx).queue.find(id).unwrap().run_token),
        token
    );
    drop(tx);
    cx.run_until_parked();
}

#[gpui::test]
fn concurrent_analysis_processes_batch_and_cancels_all_active_workers(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let paths = [
        fixture(&dir, "batch-1.pdf"),
        fixture(&dir, "batch-2.pdf"),
        fixture(&dir, "batch-3.pdf"),
    ];
    let view = open(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths(paths, &[]);
            for id in ids {
                view.scheduler.queue_analysis(id);
            }
            view.start_next_analysis(cx);
            let expected = analysis_concurrency(
                3,
                std::thread::available_parallelism().map_or(4, usize::from),
            );
            assert_eq!(view.analysis_workers, expected);
            assert!(view.analysis_running);
            view.cancel(cx);
        });
    });
    wait_until(cx, &view, |view| {
        !view.scheduler.cancellation_in_flight()
            && !view.analysis_running
            && view.analysis_workers == 0
    });
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(
            view.queue
                .jobs
                .iter()
                .all(|job| job.status == JobStatus::Selected)
        );
        assert!(!view.scheduler.has_pending_analysis());
    });
}
