//! Manual project-release checks. No artifact download, installation or relaunch.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{App, Context, Entity, FontWeight, Window, px};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::base::{Button as BaseButton, TestSupportExt as _};
use semver::Version;

use super::{
    locale::{self, Text},
    update_client::{CheckError, HttpMetadataFetcher, MetadataFetcher},
    updater::{self, UpdateDecision, UpdateManifest},
    view::{copy, design},
};

const MAX_NOTES_BYTES: usize = 32 * 1024;
type ReleaseOpener = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

#[derive(Clone)]
pub struct UpdateServices {
    pub fetcher: Arc<dyn MetadataFetcher>,
    pub open_releases: ReleaseOpener,
}

impl Default for UpdateServices {
    fn default() -> Self {
        Self {
            fetcher: Arc::new(HttpMetadataFetcher),
            open_releases: Arc::new(|url| opener::open(url).map_err(|error| error.to_string())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckState {
    Idle,
    Checking,
    Checked {
        version: Version,
        notes: Option<String>,
        notes_truncated: bool,
        decision: UpdateDecision,
    },
    Failed(CheckError),
}

pub struct UpdateView {
    services: UpdateServices,
    current: Version,
    os: String,
    arch: String,
    state: CheckState,
    generation: u64,
    open_error: Option<String>,
}

impl UpdateView {
    pub fn build(cx: &mut App, services: Option<UpdateServices>) -> Entity<Self> {
        cx.new(|_| Self {
            services: services.unwrap_or_default(),
            current: Version::parse(env!("CARGO_PKG_VERSION"))
                .expect("valid Cargo package version"),
            os: updater::platform_os(std::env::consts::OS).to_owned(),
            arch: updater::platform_arch(std::env::consts::ARCH).to_owned(),
            state: CheckState::Idle,
            generation: 0,
            open_error: None,
        })
    }

    pub fn state(&self) -> &CheckState {
        &self.state
    }

    fn check(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if matches!(self.state, CheckState::Checking) {
            return;
        }
        self.open_error = None;
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.state = CheckState::Checking;
        let fetcher = self.services.fetcher.clone();
        let window = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { fetcher.fetch() })
                .await;
            let _ = cx.update_window(window, |_, _, cx| {
                this.update(cx, |this, cx| {
                    this.complete(generation, result);
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    fn complete(&mut self, generation: u64, result: Result<UpdateManifest, CheckError>) {
        if self.generation != generation || !matches!(self.state, CheckState::Checking) {
            return;
        }
        self.state = match result.and_then(|manifest| {
            let version =
                updater::release_version(&manifest.version).map_err(CheckError::InvalidManifest)?;
            let decision =
                updater::select_target(&manifest, &self.current, &self.os, &self.arch, None);
            if let UpdateDecision::InvalidManifest(error) = decision {
                return Err(CheckError::InvalidManifest(error));
            }
            let (notes, notes_truncated) = bounded_notes(manifest.notes);
            Ok(CheckState::Checked {
                version,
                notes,
                notes_truncated,
                decision,
            })
        }) {
            Ok(state) => state,
            Err(error) => CheckState::Failed(error),
        };
    }

    fn open_releases(&mut self, cx: &mut Context<'_, Self>) {
        // Never use the untrusted manifest's artifact URL as an opening target.
        let opener = self.services.open_releases.clone();
        let generation = self.generation;
        self.open_error = None;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { opener(updater::RELEASES_PAGE) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation
                    && !matches!(this.state, CheckState::Idle | CheckState::Checking)
                {
                    this.open_error = result.err();
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn later(&mut self, cx: &mut Context<'_, Self>) {
        if matches!(
            self.state,
            CheckState::Checked {
                decision: UpdateDecision::Available(_) | UpdateDecision::UnsupportedPlatform { .. },
                ..
            }
        ) {
            self.state = CheckState::Idle;
            self.open_error = None;
            cx.notify();
        }
    }
}

fn bounded_notes(notes: Option<String>) -> (Option<String>, bool) {
    let Some(mut notes) = notes.filter(|notes| !notes.trim().is_empty()) else {
        return (None, false);
    };
    let truncated = notes.len() > MAX_NOTES_BYTES;
    if truncated {
        let mut end = MAX_NOTES_BYTES;
        while !notes.is_char_boundary(end) {
            end -= 1;
        }
        notes.truncate(end);
    }
    (Some(notes), truncated)
}

fn error_text_in(error: &CheckError, language: &str) -> String {
    let text = |id| locale::text_in(id, language);
    let with = |id, values: &[(&str, &str)]| locale::text_with_in(id, language, values);
    match error {
        CheckError::Network(detail) => with(Text::UpdateNetworkError, &[("error", detail)]),
        CheckError::Timeout => text(Text::UpdateTimeout),
        CheckError::HttpStatus(status) => {
            with(Text::UpdateHttpError, &[("status", &status.to_string())])
        }
        CheckError::TooLarge => text(Text::UpdateTooLarge),
        CheckError::InvalidManifest(detail) => {
            with(Text::UpdateInvalidManifest, &[("error", detail)])
        }
        CheckError::UnsafeUrl => text(Text::UpdateUnsafeUrl),
        CheckError::RedirectLimit => text(Text::UpdateRedirectLimit),
    }
}

fn state_text_in(state: &CheckState, current: &Version, language: &str) -> String {
    let with = |id, values: &[(&str, &str)]| locale::text_with_in(id, language, values);
    match state {
        CheckState::Idle => locale::text_in(Text::UpdateIdle, language),
        CheckState::Checking => copy::text_in("updater.checking", language),
        CheckState::Failed(error) => copy::with_in(
            "updater.failedBody",
            language,
            &[("detail", &error_text_in(error, language))],
        ),
        CheckState::Checked {
            version, decision, ..
        } => match decision {
            UpdateDecision::Available(_) => copy::with_in(
                "updater.availableBody",
                language,
                &[("version", &version.to_string())],
            ),
            UpdateDecision::Current => copy::with_in(
                "updater.upToDateBody",
                language,
                &[("version", &current.to_string())],
            ),
            UpdateDecision::UnsupportedPlatform { tried } => with(
                Text::UpdateUnsupported,
                &[
                    ("version", &version.to_string()),
                    ("target", &tried.join(", ")),
                ],
            ),
            UpdateDecision::InvalidManifest(detail) => {
                error_text_in(&CheckError::InvalidManifest(detail.clone()), language)
            }
        },
    }
}

fn ua_button(
    id: &'static str,
    label: impl Into<gpui::SharedString>,
    disabled: bool,
    cx: &App,
) -> BaseButton {
    let colors = design::colors(cx);
    let (background, border) = match (cx.theme().is_dark(), disabled) {
        (true, false) => (
            gpui::Hsla::from(gpui::rgb(0x6b6b6b)),
            gpui::Hsla::from(gpui::rgb(0x616161)),
        ),
        (false, false) => (
            gpui::Hsla::from(gpui::rgb(0xefefef)),
            gpui::Hsla::from(gpui::rgb(0x767676)),
        ),
        (true, true) => (
            gpui::Hsla::from(gpui::rgb(0x130101)).opacity(0.3),
            gpui::Hsla::from(gpui::rgb(0xc3c3c3)).opacity(0.3),
        ),
        (false, true) => (
            gpui::Hsla::from(gpui::rgb(0xefefef)).opacity(0.3),
            gpui::Hsla::from(gpui::rgb(0x767676)).opacity(0.3),
        ),
    };
    let label = label.into();
    // UpdaterPanel's .btn classes have no stylesheet rules. These are its UA
    // 14/20 font, 1px/6px padding and measured 1.6px stroke, not the fd-button skin.
    // The native appearance's bevel/antialiasing is approximated by its paint colors.
    BaseButton::new(id)
        .accessibility_label(label.clone())
        .disabled(disabled)
        .flex_shrink_0()
        .h(px(25.2))
        .px(px(6.))
        .py(px(1.))
        .border(px(1.6))
        .border_color(border)
        .rounded(px(0.))
        .bg(background)
        .text_color(colors.body_text)
        .font(design::font(FontWeight::NORMAL))
        .text_size(px(14.))
        .line_height(px(20.))
        .whitespace_nowrap()
        .cursor_default()
        .child(label)
}

impl Render for UpdateView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let colors = design::colors(cx);
        let language = locale::current();
        let checking = matches!(self.state, CheckState::Checking);
        let available = matches!(
            self.state,
            CheckState::Checked {
                decision: UpdateDecision::Available(_),
                ..
            }
        );
        let mut panel = design::card(cx)
            .id("updates-panel")
            .test_support()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(70.))
            .gap(px(10.))
            .child(
                h_flex()
                    .id("updates-header")
                    .test_support()
                    .w_full()
                    .flex_shrink_0()
                    .gap(px(10.))
                    .justify_between()
                    .child(
                        design::body()
                            .id("updates-title")
                            .test_support()
                            .role(gpui::Role::Heading)
                            .aria_level(2)
                            .text_size(px(20.))
                            .line_height(px(28.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(copy::text("updater.title")),
                    )
                    .child(
                        ua_button(
                            "updates-check",
                            copy::text(if checking {
                                "updater.checking"
                            } else {
                                "updater.checkForUpdates"
                            }),
                            checking || available,
                            cx,
                        )
                        .aria_description(locale::text(Text::UpdateBoundary))
                        .on_click(cx.listener(|this, _, window, cx| this.check(window, cx))),
                    ),
            );
        // The original empty card consists only of its header. A check's real
        // result (and the explicit no-install boundary) is shown only afterwards.
        if !matches!(self.state, CheckState::Idle | CheckState::Checking) {
            panel = panel.child(
                design::body()
                    .id("updates-status")
                    .test_support()
                    .text_color(if matches!(self.state, CheckState::Failed(_)) {
                        colors.danger
                    } else {
                        colors.secondary
                    })
                    .child(state_text_in(&self.state, &self.current, &language)),
            );
        }
        let show_release_actions = available
            || matches!(
                self.state,
                CheckState::Checked {
                    decision: UpdateDecision::UnsupportedPlatform { .. },
                    ..
                }
            );
        if show_release_actions {
            panel = panel
                .child(
                    design::caption()
                        .line_height(px(18.))
                        .text_color(colors.tertiary)
                        .child(locale::text(Text::UpdateBoundary)),
                )
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            ua_button(
                                "updates-releases",
                                locale::text(Text::UpdateReleases),
                                false,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.open_releases(cx))),
                        )
                        .child(
                            ua_button("updates-later", copy::text("updater.later"), false, cx)
                                .on_click(cx.listener(|this, _, _, cx| this.later(cx))),
                        ),
                );
        }
        if show_release_actions
            && let CheckState::Checked {
                notes: Some(notes),
                notes_truncated,
                ..
            } = &self.state
        {
            panel = panel.child(
                v_flex()
                    .id("updates-details")
                    .test_support()
                    .min_w(px(0.))
                    .gap(px(8.))
                    .child(
                        design::caption()
                            .text_color(colors.secondary)
                            .child(locale::text(Text::UpdateNotes)),
                    )
                    .child(
                        design::body()
                            .id("updates-notes")
                            .test_support()
                            .min_w(px(0.))
                            .max_h(px(160.))
                            .overflow_y_scroll()
                            .whitespace_normal()
                            .text_color(colors.secondary)
                            .child(notes.clone()),
                    )
                    .when(*notes_truncated, |details| {
                        details.child(
                            design::caption()
                                .text_color(colors.tertiary)
                                .child(locale::text(Text::UpdateNotesTruncated)),
                        )
                    }),
            );
        }
        if let Some(error) = &self.open_error {
            panel = panel.child(
                design::body()
                    .text_color(colors.danger)
                    .child(locale::text_with(
                        Text::UpdateOpenFailed,
                        &[("error", error)],
                    )),
            );
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use gpui::{Bounds, ElementId, TestAppContext, WindowBounds, WindowOptions, point, size};
    use gpui_component::TitleBar;
    use gpui_kit::base::test_support;

    use crate::test_support::{click, render_frame};

    use super::*;

    pub struct FakeFetcher {
        pub calls: AtomicUsize,
        responses: Mutex<VecDeque<Result<UpdateManifest, CheckError>>>,
    }

    impl FakeFetcher {
        fn new(
            responses: impl IntoIterator<Item = Result<UpdateManifest, CheckError>>,
        ) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                responses: Mutex::new(responses.into_iter().collect()),
            })
        }
    }

    impl MetadataFetcher for FakeFetcher {
        fn fetch(&self) -> Result<UpdateManifest, CheckError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("a fixture for every request")
        }
    }

    fn manifest(version: &str, platforms: &str) -> UpdateManifest {
        updater::parse_manifest(&format!(r#"{{"version":"{version}","notes":"<script>remote text</script> %{{error}}","platforms":{platforms}}}"#)).unwrap()
    }

    fn supported(version: &str) -> UpdateManifest {
        manifest(
            version,
            r#"{"linux-x86_64":{"url":"https://example.test/not-a-gpui-installer","signature":"not-verified"}}"#,
        )
    }

    fn open(
        cx: &mut TestAppContext,
        services: UpdateServices,
    ) -> (gpui::AnyWindowHandle, Entity<UpdateView>) {
        let task = cx.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: point(px(0.), px(0.)),
                        size: size(px(1000.), px(800.)),
                    })),
                    ..TitleBar::window_options()
                },
                cx,
                move |_, cx| {
                    let view = UpdateView::build(cx, Some(services));
                    view.update(cx, |view, _| {
                        view.os = "linux".into();
                        view.arch = "x86_64".into();
                    });
                    view
                },
            )
        });
        cx.foreground_executor().block_test(task).unwrap()
    }

    fn services(fetcher: Arc<FakeFetcher>) -> UpdateServices {
        UpdateServices {
            fetcher,
            open_releases: Arc::new(|_| panic!("unexpected release-page opening")),
        }
    }

    #[gpui::test]
    fn checks_are_manual_single_flight_and_retriable(cx: &mut TestAppContext) {
        let fetcher = FakeFetcher::new([Err(CheckError::Timeout), Ok(supported("9.0.0"))]);
        let (window, view) = open(cx, services(fetcher.clone()));
        cx.run_until_parked();
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 0);
        cx.update_window(window, |_, window, cx| {
            render_frame(window, cx);
            for id in ["updates-status", "updates-releases", "updates-details"] {
                assert!(
                    test_support::find(window, &[], &ElementId::from(id)).is_none(),
                    "idle must not display {id}"
                );
            }
        })
        .unwrap();
        click(cx, window, "updates-check");
        click(cx, window, "updates-check");
        cx.update(|cx| assert!(matches!(view.read(cx).state(), CheckState::Checking)));
        cx.run_until_parked();
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
        cx.update(|cx| {
            assert_eq!(
                view.read(cx).state(),
                &CheckState::Failed(CheckError::Timeout)
            )
        });
        click(cx, window, "updates-check");
        cx.run_until_parked();
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 2);
        cx.update(|cx| {
            assert!(matches!(
                view.read(cx).state(),
                CheckState::Checked {
                    decision: UpdateDecision::Available(_),
                    ..
                }
            ));
        });
        click(cx, window, "updates-check");
        cx.run_until_parked();
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 2);
    }

    #[gpui::test]
    fn current_unsupported_and_invalid_manifests_have_distinct_states(cx: &mut TestAppContext) {
        let fetcher = FakeFetcher::new([
            Ok(supported(env!("CARGO_PKG_VERSION"))),
            Ok(manifest("9.0.0", "{}")),
            Ok(manifest("not-a-version", "{}")),
        ]);
        let (window, view) = open(cx, services(fetcher));
        click(cx, window, "updates-check");
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(matches!(
                view.read(cx).state(),
                CheckState::Checked {
                    decision: UpdateDecision::Current,
                    ..
                }
            ))
        });
        click(cx, window, "updates-check");
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(matches!(
                view.read(cx).state(),
                CheckState::Checked {
                    decision: UpdateDecision::UnsupportedPlatform { .. },
                    ..
                }
            ))
        });
        click(cx, window, "updates-check");
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(matches!(
                view.read(cx).state(),
                CheckState::Failed(CheckError::InvalidManifest(_))
            ))
        });
    }

    #[gpui::test]
    fn only_the_fixed_release_page_is_opened_and_failures_can_retry(cx: &mut TestAppContext) {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let recorded = opened.clone();
        let fetcher = FakeFetcher::new([Ok(supported("9.0.0"))]);
        let (window, view) = open(
            cx,
            UpdateServices {
                fetcher: fetcher.clone(),
                open_releases: Arc::new(move |url| {
                    let mut urls = recorded.lock().unwrap();
                    urls.push(url.to_owned());
                    if urls.len() == 1 {
                        Err("raw %{error}".into())
                    } else {
                        Ok(())
                    }
                }),
            },
        );
        click(cx, window, "updates-check");
        cx.run_until_parked();
        assert!(opened.lock().unwrap().is_empty());
        click(cx, window, "updates-releases");
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(view.read(cx).open_error.as_deref(), Some("raw %{error}")));
        click(cx, window, "updates-releases");
        cx.run_until_parked();
        cx.update(|cx| assert!(view.read(cx).open_error.is_none()));
        assert_eq!(
            *opened.lock().unwrap(),
            [updater::RELEASES_PAGE, updater::RELEASES_PAGE]
        );
        click(cx, window, "updates-later");
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(view.read(cx).state(), &CheckState::Idle);
            assert!(view.read(cx).open_error.is_none());
        });
        assert_eq!(fetcher.calls.load(Ordering::SeqCst), 1);
        assert_eq!(opened.lock().unwrap().len(), 2);
        cx.update_window(window, |_, window, cx| {
            render_frame(window, cx);
            assert!(test_support::find(window, &[], &ElementId::from("updates-status")).is_none());
            assert!(
                test_support::find(window, &[], &ElementId::from("updates-releases")).is_none()
            );
        })
        .unwrap();
    }

    #[gpui::test]
    fn stale_completions_do_not_replace_the_latest_state(cx: &mut TestAppContext) {
        let (_, view) = open(cx, services(FakeFetcher::new([])));
        cx.update(|cx| {
            view.update(cx, |view, _| {
                view.generation = 2;
                view.state = CheckState::Checking;
                view.complete(1, Err(CheckError::Timeout));
                assert_eq!(view.state, CheckState::Checking);
                view.complete(2, Ok(supported("9.0.0")));
                let accepted = view.state.clone();
                view.complete(2, Err(CheckError::Timeout));
                view.complete(1, Err(CheckError::HttpStatus(500)));
                assert_eq!(view.state, accepted);
            })
        });
    }

    #[test]
    fn errors_and_states_translate_at_display_time_and_keep_details_literal() {
        let current = Version::parse("1.0.0").unwrap();
        for error in [
            CheckError::Network("raw %{error}".into()),
            CheckError::Timeout,
            CheckError::HttpStatus(503),
            CheckError::TooLarge,
            CheckError::InvalidManifest("raw %{error}".into()),
            CheckError::UnsafeUrl,
            CheckError::RedirectLimit,
        ] {
            let state = CheckState::Failed(error.clone());
            let en = state_text_in(&state, &current, "en");
            let zh = state_text_in(&state, &current, "zh-CN");
            assert_ne!(en, zh);
            if matches!(
                error,
                CheckError::Network(_) | CheckError::InvalidManifest(_)
            ) {
                assert!(en.contains("raw %{error}") && zh.contains("raw %{error}"));
                assert!(error_text_in(&error, "en").ends_with("raw %{error}"));
                assert!(error_text_in(&error, "zh-CN").ends_with("raw %{error}"));
            }
            assert_eq!(state, CheckState::Failed(error));
        }
        for state in [
            CheckState::Idle,
            CheckState::Checking,
            CheckState::Checked {
                version: current.clone(),
                notes: None,
                notes_truncated: false,
                decision: UpdateDecision::Current,
            },
            CheckState::Checked {
                version: Version::parse("9.0.0").unwrap(),
                notes: None,
                notes_truncated: false,
                decision: UpdateDecision::UnsupportedPlatform {
                    tried: vec!["darwin-aarch64".into()],
                },
            },
        ] {
            assert_ne!(
                state_text_in(&state, &current, "en"),
                state_text_in(&state, &current, "zh-CN")
            );
        }
    }

    #[test]
    fn remote_notes_remain_literal_with_a_unicode_safe_display_limit() {
        assert_eq!(bounded_notes(Some(" \n ".into())), (None, false));
        let source = "<script>%{error}</script>";
        assert_eq!(
            bounded_notes(Some(source.into())),
            (Some(source.into()), false)
        );
        let long = "界".repeat(MAX_NOTES_BYTES);
        let (notes, truncated) = bounded_notes(Some(long.clone()));
        let notes = notes.unwrap();
        assert!(truncated && notes.len() <= MAX_NOTES_BYTES);
        assert!(long.starts_with(&notes));
        assert_eq!(notes.len() % "界".len(), 0);
        assert!(!bounded_notes(Some("a".repeat(MAX_NOTES_BYTES))).1);
    }

    #[gpui::test]
    fn current_state_omits_release_notes_and_recheck_clears_open_error(cx: &mut TestAppContext) {
        let fetcher = FakeFetcher::new([
            Ok(manifest("9.0.0", "{}")),
            Ok(supported(env!("CARGO_PKG_VERSION"))),
        ]);
        let (window, view) = open(
            cx,
            UpdateServices {
                fetcher,
                open_releases: Arc::new(|_| Err("browser failed".into())),
            },
        );
        click(cx, window, "updates-check");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            render_frame(window, cx);
            assert!(test_support::find(window, &[], &ElementId::from("updates-details")).is_some());
            assert!(test_support::find(window, &[], &ElementId::from("updates-notes")).is_some());
        })
        .unwrap();

        click(cx, window, "updates-releases");
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(view.read(cx).open_error.as_deref(), Some("browser failed"));
        });

        click(cx, window, "updates-check");
        cx.update(|cx| {
            assert!(matches!(view.read(cx).state(), CheckState::Checking));
            assert!(view.read(cx).open_error.is_none());
        });
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            render_frame(window, cx);
            assert!(matches!(
                view.read(cx).state(),
                CheckState::Checked {
                    decision: UpdateDecision::Current,
                    notes: Some(_),
                    ..
                }
            ));
            assert!(view.read(cx).open_error.is_none());
            assert!(test_support::find(window, &[], &ElementId::from("updates-details")).is_none());
            assert!(test_support::find(window, &[], &ElementId::from("updates-notes")).is_none());
        })
        .unwrap();
    }
}
