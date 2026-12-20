use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    AnyWindowHandle, Bounds, ElementId, Entity, Modifiers, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, ScrollDelta, TestAppContext, WindowBounds, WindowOptions, point,
};
use gpui_component::TitleBar;
use gpui_kit::base::test_support::{self, ElementSnapshot};
use pdf_core::{AppError, models::CompressionResponse};

use super::super::AppView;
use super::*;
use crate::{
    app::notices::Notice,
    test_support::{press_key, render_frame},
};

fn open(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<AppView>) {
    let task = cx.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(0.), px(0.)),
                    size: size(px(1200.), px(860.)),
                })),
                ..TitleBar::window_options()
            },
            cx,
            |window, cx| {
                // None disables user queue/preset reads and all persistence.
                let view = AppView::build_with_state_path(window, cx, None);
                view.update(cx, |view, _| view.native_available = false);
                view
            },
        )
    });
    let result = cx
        .foreground_executor()
        .block_test(task)
        .expect("open isolated overlay window");
    cx.update_window(result.0, |_, window, _| window.activate_window())
        .unwrap();
    cx.run_until_parked();
    cx.update_window(result.0, |_, window, _| assert!(window.is_window_active()))
        .unwrap();
    result
}

fn snapshot(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    id: impl Into<ElementId>,
) -> ElementSnapshot {
    let id = id.into();
    cx.update_window(window, |_, window, cx| {
        render_frame(window, cx);
        let element = test_support::find(window, &[], &id).unwrap_or_else(|| {
            panic!(
                "missing {id:?}; registered: {}",
                test_support::registered_paths(window)
            )
        });
        assert!(element.visible(), "{id:?} is not visible");
        element
    })
    .unwrap()
}

fn exists(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) -> bool {
    cx.update_window(window, |_, window, cx| {
        render_frame(window, cx);
        test_support::find(window, &[], &id.into()).is_some()
    })
    .unwrap()
}

fn move_to(cx: &mut TestAppContext, window: AnyWindowHandle, position: Point<Pixels>) {
    cx.update_window(window, |_, window, cx| {
        render_frame(window, cx);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }),
            cx,
        );
        render_frame(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn click_at(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    position: Point<Pixels>,
    button: MouseButton,
) {
    cx.update_window(window, |_, window, cx| {
        render_frame(window, cx);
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
                button,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
        render_frame(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn click_id(cx: &mut TestAppContext, window: AnyWindowHandle, id: impl Into<ElementId>) {
    let position = snapshot(cx, window, id).bounds().center();
    click_at(cx, window, position, MouseButton::Left);
}

fn focus_by_canceled_press(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    id: impl Into<ElementId>,
) {
    let position = snapshot(cx, window, id).bounds().center();
    let outside = point(px(24.), px(830.));
    cx.update_window(window, |_, window, cx| {
        render_frame(window, cx);
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                ..MouseMoveEvent::default()
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: outside,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: outside,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
        render_frame(window, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn tab_to(cx: &mut TestAppContext, window: AnyWindowHandle, id: impl Into<ElementId>) {
    let id = id.into();
    let mut visited = Vec::new();
    for _ in 0..60 {
        if snapshot(cx, window, id.clone()).focused() == Some(true) {
            return;
        }
        visited.push(
            cx.update_window(window, |_, window, _| {
                test_support::snapshots(window)
                    .iter()
                    .filter(|element| element.focused() == Some(true))
                    .map(|element| format!("{:?}", element.path().last()))
                    .collect::<Vec<_>>()
            })
            .unwrap(),
        );
        press_key(cx, window, "tab");
        cx.run_until_parked();
    }
    panic!("native Tab traversal never focused {id:?}; visited {visited:?}");
}

fn seed_password(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    view: &Entity<AppView>,
) -> JobId {
    let id = cx.update(|cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view
                .queue
                .add_paths([PathBuf::from("/overlay-tests/protected.pdf")], &[]);
            let id = ids[0];
            let job = view.queue.find_mut(id).unwrap();
            job.status = JobStatus::Error;
            job.run_token = 41;
            job.error = Some(AppError::PasswordRequired.into());
            // Hold the next analysis in the existing scheduler. Submitting still
            // exercises the real retry controller, but never invokes the engine.
            view.analysis_running = true;
            cx.notify();
            id
        })
    });
    assert!(exists(cx, window, "password-overlay"));
    id
}

fn raise_wrong_password(
    cx: &mut TestAppContext,
    window: AnyWindowHandle,
    view: &Entity<AppView>,
    id: JobId,
) {
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let job = view.queue.find_mut(id).unwrap();
            job.run_token += 1;
            job.status = JobStatus::Error;
            job.error = Some(AppError::WrongPassword.into());
            cx.notify();
        })
    });
    assert!(exists(cx, window, "password-overlay"));
    cx.update_window(window, |_, window, cx| {
        let view = view.read(cx);
        assert!(view.password_input.read(cx).value().is_empty());
        assert!(
            view.password_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    })
    .unwrap();
}

#[gpui::test]
fn password_real_click_and_escape_dismiss_without_backdrop_dismissal(cx: &mut TestAppContext) {
    let (window, view) = open(cx);
    let id = seed_password(cx, window, &view);
    cx.update_window(window, |_, window, cx| {
        assert!(
            view.read(cx)
                .password_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        );
    })
    .unwrap();

    click_at(cx, window, point(px(24.), px(830.)), MouseButton::Left);
    assert!(exists(cx, window, "password-overlay"));
    click_id(cx, window, "password");
    cx.simulate_input(window, " never store this ");
    press_key(cx, window, "escape");
    assert!(!exists(cx, window, "password-overlay"));
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.dismissed_password, Some((id, 41)));
        assert!(view.password_for.is_none());
        assert_eq!(view.queue.find(id).unwrap().status, JobStatus::Error);
        assert!(view.queue.find(id).unwrap().password.is_none());
        assert!(!view.scheduler.has_pending_analysis());
    });

    raise_wrong_password(cx, window, &view, id);
    click_id(cx, window, "password-cancel");
    assert!(!exists(cx, window, "password-overlay"));
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.dismissed_password, Some((id, 42)));
        assert_eq!(
            view.queue.find(id).unwrap().error.as_ref().unwrap().code,
            "error.wrongPassword"
        );
        assert!(view.queue.find(id).unwrap().password.is_none());
    });
}

#[gpui::test]
fn password_real_text_enter_and_submit_click_preserve_legal_spaces(cx: &mut TestAppContext) {
    let (window, view) = open(cx);
    let id = seed_password(cx, window, &view);
    assert_eq!(
        snapshot(cx, window, "submit-password").disabled(),
        Some(true)
    );
    click_id(cx, window, "submit-password");
    assert!(exists(cx, window, "password-overlay"));
    click_id(cx, window, "password");
    cx.simulate_input(window, "   ");
    press_key(cx, window, "enter");
    assert!(exists(cx, window, "password-overlay"));
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.password_input.read(cx).value().as_ref(), "   ");
        assert!(view.queue.find(id).unwrap().password.is_none());
        assert!(!view.scheduler.has_pending_analysis());
    });

    press_key(
        cx,
        window,
        if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        },
    );
    press_key(cx, window, "backspace");
    cx.simulate_input(window, " secret ");
    assert_ne!(
        snapshot(cx, window, "submit-password").disabled(),
        Some(true)
    );
    press_key(cx, window, "enter");
    assert!(!exists(cx, window, "password-overlay"));
    cx.update(|cx| {
        let view = view.read(cx);
        let job = view.queue.find(id).unwrap();
        assert_eq!(job.password.as_deref(), Some(" secret "));
        assert_eq!(job.status, JobStatus::Selected);
        assert!(job.error.is_none());
        assert!(view.password_input.read(cx).value().is_empty());
        assert!(view.scheduler.has_pending_analysis());
        assert!(view.dismissed_password.is_none());
    });

    raise_wrong_password(cx, window, &view, id);
    click_id(cx, window, "password");
    cx.simulate_input(window, " different secret ");
    click_id(cx, window, "submit-password");
    assert!(!exists(cx, window, "password-overlay"));
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(
            view.queue.find(id).unwrap().password.as_deref(),
            Some(" different secret ")
        );
        assert!(view.scheduler.has_pending_analysis());
        assert!(view.password_input.read(cx).value().is_empty());
    });
}

#[gpui::test]
fn password_submit_is_disabled_and_warns_while_locked_or_cancelling(cx: &mut TestAppContext) {
    let (window, view) = open(cx);
    let id = seed_password(cx, window, &view);
    click_id(cx, window, "password");
    cx.simulate_input(window, "secret");

    for (compressing, cancelling) in [(true, false), (false, true)] {
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.queue.compression_running = compressing;
                view.queue.cancellation_in_flight = cancelling;
                view.toasts = crate::app::toasts::Toasts::default();
                cx.notify();
            })
        });
        assert_eq!(
            snapshot(cx, window, "submit-password").disabled(),
            Some(true)
        );
        click_id(cx, window, "password");
        press_key(cx, window, "enter");
        assert!(exists(cx, window, "password-overlay"));
        cx.update(|cx| {
            let view = view.read(cx);
            assert!(view.queue.find(id).unwrap().password.is_none());
            assert!(
                view.toasts
                    .items()
                    .iter()
                    .any(|toast| toast.notice.code == "queue:locked")
            );
        });
    }
}

fn seed_results(cx: &mut TestAppContext, view: &Entity<AppView>, count: usize) -> Vec<JobId> {
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths(
                (0..count).map(|index| PathBuf::from(format!("/overlay-tests/result-{index}.pdf"))),
                &[],
            );
            for &id in &ids {
                let job = view.queue.find_mut(id).unwrap();
                job.status = JobStatus::Success;
                job.result = Some(CompressionResponse {
                    output_path: format!("/overlay-tests/unregistered-{id:?}.compressed.pdf"),
                    original_size_bytes: 1000.,
                    compressed_size_bytes: 500.,
                    saved_bytes: 500.,
                    savings_percent: 50.,
                    elapsed_ms: 123,
                    images_recompressed: 0,
                    images_skipped: 0,
                    images_deduplicated: 0,
                    streams_compressed: 0,
                    metadata_removed: false,
                    output_was_smaller: true,
                    notices: Vec::new(),
                });
            }
            cx.notify();
            ids
        })
    })
}

fn right_click_row(cx: &mut TestAppContext, window: AnyWindowHandle, id: JobId) {
    let position = snapshot(cx, window, ("job", id.0)).bounds().center();
    click_at(cx, window, position, MouseButton::Right);
    assert!(exists(cx, window, "queue-context-menu"));
}

#[gpui::test]
fn result_menu_real_right_click_keyboard_navigation_and_close_restore_focus(
    cx: &mut TestAppContext,
) {
    let (window, view) = open(cx);
    let id = seed_results(cx, &view, 1)[0];
    right_click_row(cx, window, id);
    cx.update_window(window, |_, window, _| {
        assert_eq!(
            test_support::snapshots(window)
                .iter()
                .filter(|element| { element.role() == Some(Role::MenuItem) })
                .count(),
            2
        );
    })
    .unwrap();
    assert_eq!(
        snapshot(cx, window, "context-open-pdf").focused(),
        Some(true)
    );
    for (key, expected) in [
        ("down", "context-reveal-pdf"),
        ("down", "context-open-pdf"),
        ("up", "context-reveal-pdf"),
        ("home", "context-open-pdf"),
        ("end", "context-reveal-pdf"),
    ] {
        press_key(cx, window, key);
        assert_eq!(
            snapshot(cx, window, expected).focused(),
            Some(true),
            "after {key}"
        );
    }
    press_key(cx, window, "escape");
    assert!(!exists(cx, window, "queue-context-menu"));
    assert_eq!(snapshot(cx, window, ("job", id.0)).focused(), Some(true));

    // Both supported keyboard triggers travel through the actual focused row.
    press_key(cx, window, "shift-f10");
    assert!(exists(cx, window, "queue-context-menu"));
    assert_eq!(
        snapshot(cx, window, "context-open-pdf").focused(),
        Some(true)
    );
    press_key(cx, window, "escape");
    press_key(cx, window, "menu");
    assert!(exists(cx, window, "queue-context-menu"));
    press_key(cx, window, "tab");
    assert!(!exists(cx, window, "queue-context-menu"));
    cx.update(|cx| assert!(view.read(cx).context_menu.is_none()));
}

#[gpui::test]
fn result_menu_real_activation_routes_open_and_reveal_without_running_opener(
    cx: &mut TestAppContext,
) {
    let (window, view) = open(cx);
    let id = seed_results(cx, &view, 1)[0];
    cx.update(|cx| {
        let view = view.read(cx);
        let path = &view
            .queue
            .find(id)
            .unwrap()
            .result
            .as_ref()
            .unwrap()
            .output_path;
        assert!(
            !view.outputs.contains(path),
            "the session guard must reject before OS opening"
        );
    });
    right_click_row(cx, window, id);
    click_id(cx, window, "context-open-pdf");
    assert!(!exists(cx, window, "queue-context-menu"));
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.toasts.items().len(), 1);
        assert!(
            view.toasts.items()[0]
                .notice
                .fallback
                .contains("can be opened")
        );
    });
    assert_eq!(snapshot(cx, window, ("job", id.0)).focused(), Some(true));

    press_key(cx, window, "menu");
    assert!(exists(cx, window, "queue-context-menu"));
    press_key(cx, window, "down");
    press_key(cx, window, "enter");
    assert!(!exists(cx, window, "queue-context-menu"));
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.toasts.items().len(), 2);
        assert!(
            view.toasts.items()[1]
                .notice
                .fallback
                .contains("can be revealed")
        );
        assert_eq!(view.queue.find(id).unwrap().status, JobStatus::Success);
    });
    assert_eq!(snapshot(cx, window, ("job", id.0)).focused(), Some(true));
}

#[gpui::test]
fn result_menu_real_edge_click_clamps_and_scroll_or_outside_click_closes(cx: &mut TestAppContext) {
    let (window, view) = open(cx);
    let ids = seed_results(cx, &view, 5);
    let id = ids[4];
    let row = snapshot(cx, window, ("job", id.0)).bounds();
    click_at(
        cx,
        window,
        point(row.center().x, row.bottom() - px(4.)),
        MouseButton::Right,
    );
    let menu = snapshot(cx, window, "queue-context-menu").bounds();
    assert!(menu.left() >= px(8.));
    assert!(menu.top() >= px(8.));
    assert!(menu.right() <= px(1192.), "{menu:?}");
    assert!(menu.bottom() <= px(852.), "{menu:?}");
    assert_eq!(menu.size.height, px(82.));

    // Clicking the menu's own padding is not an outside click and must not be
    // allowed to bubble into the shell's global close handler.
    click_at(
        cx,
        window,
        menu.origin + point(px(8.), px(3.)),
        MouseButton::Left,
    );
    assert!(exists(cx, window, "queue-context-menu"));
    click_at(cx, window, point(px(24.), px(830.)), MouseButton::Left);
    assert!(!exists(cx, window, "queue-context-menu"));

    right_click_row(cx, window, id);
    cx.update_window(window, |_, window, cx| {
        render_frame(window, cx);
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: row.center(),
                delta: ScrollDelta::Pixels(point(px(0.), px(-30.))),
                ..ScrollEvent::default()
            }),
            cx,
        );
        render_frame(window, cx);
    })
    .unwrap();
    assert!(!exists(cx, window, "queue-context-menu"));
    assert_eq!(snapshot(cx, window, ("job", id.0)).focused(), Some(true));
}

#[gpui::test]
fn result_menu_real_row_trigger_rejects_a_missing_output(cx: &mut TestAppContext) {
    let (window, view) = open(cx);
    let id = seed_results(cx, &view, 1)[0];
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let job = view.queue.find_mut(id).unwrap();
            job.status = JobStatus::Ready;
            job.result = None;
            cx.notify();
        })
    });
    let row = snapshot(cx, window, ("job", id.0)).bounds();
    click_at(cx, window, row.center(), MouseButton::Right);
    assert!(!exists(cx, window, "queue-context-menu"));
    click_id(cx, window, ("job", id.0));
    press_key(cx, window, "menu");
    assert!(!exists(cx, window, "queue-context-menu"));
}

fn seed_toasts(cx: &mut TestAppContext, view: &Entity<AppView>) -> [u64; 2] {
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let mut notice = Notice::local("overlay:test", NoticeTone::Neutral);
            notice.fallback = "Short body.".into();
            let first = view.push_toast_with_title(notice.clone(), "First notice", cx);
            notice.fallback = "Second body.".into();
            let second = view.push_toast_with_title(notice, "Second notice", cx);
            cx.notify();
            [first, second]
        })
    })
}

fn paused(cx: &mut TestAppContext, view: &Entity<AppView>, id: u64) -> bool {
    cx.update(|cx| {
        view.read(cx)
            .toasts
            .items()
            .iter()
            .find(|toast| toast.id == id)
            .unwrap()
            .paused
    })
}

#[gpui::test]
fn toast_real_hover_and_keyboard_focus_pause_until_both_leave(cx: &mut TestAppContext) {
    let (window, view) = open(cx);
    let [first, second] = seed_toasts(cx, &view);
    let card = snapshot(cx, window, ("toast", first)).bounds();
    assert_eq!(card.origin, point(px(824.), px(56.)));
    assert_eq!(card.size.width, px(360.));
    assert!((f32::from(card.size.height) - 71.4).abs() < 0.1, "{card:?}");
    let next = snapshot(cx, window, ("toast", second)).bounds();
    assert!((f32::from(next.top() - card.bottom()) - 10.).abs() < 0.1);
    assert_eq!(
        snapshot(cx, window, ("dismiss-toast", first)).bounds().size,
        size(px(28.), px(28.))
    );

    move_to(cx, window, card.center());
    assert!(paused(cx, &view, first));
    assert!(!paused(cx, &view, second));
    // Press and release outside cancels activation while exercising the real
    // button's pointer focus, rather than injecting a focus handle into state.
    focus_by_canceled_press(cx, window, ("dismiss-toast", first));
    assert_eq!(
        snapshot(cx, window, ("dismiss-toast", first)).focused(),
        Some(true)
    );
    move_to(cx, window, point(px(24.), px(830.)));
    assert!(
        paused(cx, &view, first),
        "keyboard focus keeps a hovered timer paused after leave"
    );
    press_key(cx, window, "tab");
    cx.run_until_parked();
    let diagnostic = cx
        .update_window(window, |_, window, _| {
            format!(
                "focus {:?}; contexts {:?}; tab bindings {:?}",
                test_support::snapshots(window)
                    .iter()
                    .filter(|element| element.focused() == Some(true))
                    .map(|element| format!("{:?}", element.path().last()))
                    .collect::<Vec<_>>(),
                window.context_stack(),
                window.possible_bindings_for_input(&[gpui::Keystroke::parse("tab").unwrap()])
            )
        })
        .unwrap();
    assert!(!paused(cx, &view, first), "{diagnostic}");

    tab_to(cx, window, ("dismiss-toast", first));
    move_to(cx, window, card.center());
    press_key(cx, window, "tab");
    cx.run_until_parked();
    assert!(
        paused(cx, &view, first),
        "hover keeps a focused timer paused after focus leaves"
    );
    cx.update(|cx| {
        view.update(cx, |view, _| {
            view.toasts
                .expire(Instant::now() + Duration::from_secs(100));
            assert!(view.toasts.items().iter().any(|toast| toast.id == first));
        })
    });
    move_to(cx, window, point(px(24.), px(830.)));
    assert!(!paused(cx, &view, first));
    cx.update(|cx| {
        view.update(cx, |view, _| {
            assert!(
                view.toasts
                    .expire(Instant::now() + Duration::from_secs(100))
            );
            assert!(view.toasts.items().iter().all(|toast| toast.id != first));
        })
    });
}

#[gpui::test]
fn toast_real_close_click_and_keyboard_space_dismiss_only_the_target(cx: &mut TestAppContext) {
    let (window, view) = open(cx);
    let [first, second] = seed_toasts(cx, &view);
    click_id(cx, window, ("dismiss-toast", first));
    cx.update(|cx| {
        let items = view.read(cx).toasts.items();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, second);
    });
    focus_by_canceled_press(cx, window, ("dismiss-toast", second));
    assert_eq!(
        snapshot(cx, window, ("dismiss-toast", second)).focused(),
        Some(true)
    );
    assert!(paused(cx, &view, second));
    press_key(cx, window, "space");
    cx.run_until_parked();
    assert!(!exists(cx, window, "toast-viewport"));
    cx.update(|cx| assert!(view.read(cx).toasts.items().is_empty()));
}

#[gpui::test]
fn toast_event_driven_timer_expires_and_respects_hover_pause_on_simulated_clock(
    cx: &mut TestAppContext,
) {
    let (window, view) = open(cx);
    let [first, second] = seed_toasts(cx, &view);
    let card = snapshot(cx, window, ("toast", first)).bounds();
    // Hover pauses the first toast while the second keeps ticking.
    move_to(cx, window, card.center());
    assert!(paused(cx, &view, first));
    assert!(!paused(cx, &view, second));

    // Advance far enough for the unpaused second toast to expire automatically.
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    cx.update(|cx| {
        let items = view.read(cx).toasts.items();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, first);
    });

    // Leaving hover resumes the first toast and arms a single expiry timer.
    move_to(cx, window, point(px(24.), px(830.)));
    assert!(!paused(cx, &view, first));
    cx.executor().advance_clock(Duration::from_secs(10));
    cx.run_until_parked();
    assert!(!exists(cx, window, "toast-viewport"));
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.toasts.items().is_empty());
        assert_eq!(view.toasts.next_deadline(), None);
    });
}

#[test]
fn result_menu_keeps_eight_pixels_of_viewport_margin() {
    let menu = size(px(200.), px(82.));
    let viewport = size(px(1_000.), px(800.));
    assert_eq!(
        clamp_menu(point(px(-50.), px(-10.)), menu, viewport),
        point(px(8.), px(8.))
    );
    assert_eq!(
        clamp_menu(point(px(999.), px(799.)), menu, viewport),
        point(px(792.), px(710.))
    );
    assert_eq!(
        clamp_menu(point(px(100.), px(150.)), menu, viewport),
        point(px(100.), px(150.))
    );
    assert_eq!(
        clamp_menu(point(px(80.), px(80.)), menu, size(px(100.), px(100.))),
        point(px(8.), px(10.))
    );
}

#[test]
fn toast_responsive_viewport_matches_the_actual_media_rule() {
    assert_eq!(toast_viewport_geometry(1200.), (56., 16., 360.));
    assert_eq!(toast_viewport_geometry(769.), (56., 16., 360.));
    assert_eq!(toast_viewport_geometry(768.), (52., 12., 744.));
    assert_eq!(toast_viewport_geometry(375.), (52., 12., 351.));
    assert_eq!(toast_viewport_geometry(20.), (52., 12., 0.));
}

#[test]
fn toast_color_mix_preserves_premultiplied_srgb_and_transparency() {
    let mixed: Rgba = mix(alpha(0xff0000, 0.25), alpha(0x0000ff, 0.75), 0.5).into();
    assert!((mixed.a - 0.5).abs() < 0.000_001);
    assert!((mixed.r - 0.25).abs() < 0.000_001);
    assert!((mixed.b - 0.75).abs() < 0.000_001);
    let neutral = mix(alpha(0xffffff, 0.065), Hsla::default(), 0.94);
    assert!((neutral.a - 0.0611).abs() < 0.000_001);
    assert_eq!(mix(Hsla::default(), Hsla::default(), 0.84).a, 0.);
}
