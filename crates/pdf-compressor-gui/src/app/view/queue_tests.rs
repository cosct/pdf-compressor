use std::{path::PathBuf, time::Duration};

use gpui::{
    AnyWindowHandle, Bounds, ElementId, Entity, ExternalPaths, FileDropEvent, Modifiers,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, ScrollDelta,
    ScrollEvent, TestAppContext, WindowBounds, WindowOptions, point, size,
};
use gpui_component::TitleBar;
use gpui_kit::base::test_support::{self, ElementSnapshot};

use super::*;
use crate::{
    app::job::JobId,
    test_support::{click, press_key, render_frame},
};

fn open(cx: &mut TestAppContext, width: f32, height: f32) -> (AnyWindowHandle, Entity<AppView>) {
    let task = cx.update(|cx| {
        gpui_kit::init(cx);
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(0.), px(0.)),
                    size: size(px(width), px(height)),
                })),
                ..TitleBar::window_options()
            },
            cx,
            |window, cx| AppView::build_with_state_path(window, cx, None),
        )
    });
    let result = cx
        .foreground_executor()
        .block_test(task)
        .expect("open isolated production queue");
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
        test_support::find(window, &[], &id)
            .unwrap_or_else(|| panic!("missing {id:?}: {}", test_support::registered_paths(window)))
    })
    .unwrap()
}

fn click_id(cx: &mut TestAppContext, window: AnyWindowHandle, id: impl Into<ElementId>) {
    let position = snapshot(cx, window, id).bounds().center();
    cx.update_window(window, |_, window, cx| {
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
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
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

fn seed(cx: &mut TestAppContext, view: &Entity<AppView>, count: usize) -> Vec<JobId> {
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let (_, ids) = view.queue.add_paths(
                (0..count).map(|index| PathBuf::from(format!("/queue-tests/document-{index}.pdf"))),
                &[],
            );
            cx.notify();
            ids
        })
    })
}

#[gpui::test]
fn production_queue_rows_use_five_slots_at_each_supported_size(cx: &mut TestAppContext) {
    for (width, height) in [(1200., 800.), (1200., 860.), (1440., 900.)] {
        let (window, view) = open(cx, width, height);
        let ids = seed(cx, &view, 2);
        for _ in 0..3 {
            cx.update_window(window, |_, window, cx| render_frame(window, cx))
                .unwrap();
        }
        let list = snapshot(cx, window, "queue").bounds();
        let first = snapshot(cx, window, ("job", ids[0].0)).bounds();
        let second = snapshot(cx, window, ("job", ids[1].0)).bounds();
        assert!(
            (f32::from(first.size.height) - queue_row_height(f32::from(list.size.height))).abs()
                < 0.1
        );
        assert_eq!(first.size.height, second.size.height);
        assert!(
            (f32::from(second.origin.y - first.origin.y - first.size.height) - 12.).abs() < 0.1
        );
        assert!(
            second.bottom() < list.bottom() - px(96.),
            "two files must leave unused slots"
        );
        let rail = snapshot(cx, window, "rail-panel").bounds();
        assert_eq!(rail.size.width, px(420.));
        assert_eq!(rail.origin.x, px(width - 440.));
        assert_eq!(rail.origin.y, px(57.));
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
    }
}

#[gpui::test]
fn production_queue_scrolls_and_mouse_selection_keeps_keyboard_focus(cx: &mut TestAppContext) {
    let (window, view) = open(cx, 1200., 860.);
    let ids = seed(cx, &view, 8);
    let before = snapshot(cx, window, ("job", ids[0].0)).bounds();
    let list = snapshot(cx, window, "queue").bounds();
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: list.center(),
                delta: ScrollDelta::Pixels(point(px(0.), px(-220.))),
                ..ScrollEvent::default()
            }),
            cx,
        );
        render_frame(window, cx);
    })
    .unwrap();
    let after = snapshot(cx, window, ("job", ids[0].0)).bounds();
    assert!(
        after.origin.y < before.origin.y,
        "real wheel input must move queue rows"
    );
    click_id(cx, window, ("job", ids[3].0));
    cx.update_window(window, |_, window, cx| {
        let view = view.read(cx);
        assert_eq!(view.queue.selected, Some(ids[3]));
        assert!(view.row_focus[&ids[3]].is_focused(window));
    })
    .unwrap();
    press_key(cx, window, "enter");
    cx.update(|cx| assert_eq!(view.read(cx).queue.selected, Some(ids[3])));
}

#[gpui::test]
fn production_picker_and_invalid_drop_keep_original_bindings(cx: &mut TestAppContext) {
    let (window, view) = open(cx, 1200., 860.);
    // Hold the existing analysis scheduler, so no missing-path engine work runs.
    cx.update(|cx| view.update(cx, |view, _| view.analysis_running = true));
    click(cx, window, "browse");
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && options.multiple && !options.directories);
        Some(vec![
            PathBuf::from("/queue-tests/first.pdf"),
            PathBuf::from("/queue-tests/ignore.png"),
        ])
    });
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.queue.jobs.len(), 1);
        assert_eq!(
            view.queue.jobs[0].source_path,
            PathBuf::from("/queue-tests/first.pdf")
        );
    });
    let position = snapshot(cx, window, "upload-panel").bounds().center();
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::FileDrop(FileDropEvent::Entered {
                position,
                paths: ExternalPaths(vec![PathBuf::from("/queue-tests/ignore.txt")].into()),
            }),
            cx,
        );
        render_frame(window, cx);
        window.dispatch_event(
            PlatformInput::FileDrop(FileDropEvent::Submit { position }),
            cx,
        );
        render_frame(window, cx);
    })
    .unwrap();
    assert!(snapshot(cx, window, "drop-feedback").visible());
    cx.update(|cx| assert_eq!(view.read(cx).queue.jobs.len(), 1));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(6));
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| {
        render_frame(window, cx);
        assert!(test_support::find(window, &[], &"drop-feedback".into()).is_none());
    })
    .unwrap();
}

#[gpui::test]
fn production_color_target_and_delete_controls_use_real_input(cx: &mut TestAppContext) {
    let (window, view) = open(cx, 1200., 860.);
    let ids = seed(cx, &view, 2);
    click(cx, window, "main-black-white");
    cx.update(|cx| {
        let settings = view.read(cx).selected_settings();
        assert!(settings.grayscale && settings.bilevel_codec.uses_ccitt());
    });
    click(cx, window, "preset-target");
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.target_mode);
        assert_eq!(view.selected_settings().target_file_size_mb, Some(5.));
    });
    let select_all = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };
    click(cx, window, "target-size-mb");
    press_key(cx, window, select_all);
    cx.simulate_input(window, "2.5");
    press_key(cx, window, "enter");
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).selected_settings().target_file_size_mb,
            Some(2.5)
        )
    });
    click(cx, window, "target-size-mb");
    press_key(cx, window, select_all);
    cx.simulate_input(window, "0");
    press_key(cx, window, "enter");
    cx.run_until_parked();
    cx.update(|cx| {
        let view = view.read(cx);
        assert!(view.main_target_invalid(cx));
        assert_eq!(view.target_size_input.read(cx).value().as_ref(), "2.5");
        assert_eq!(view.selected_settings().target_file_size_mb, Some(2.5));
    });
    click(cx, window, "main-color");
    cx.run_until_parked();
    cx.update(|cx| assert!(view.read(cx).main_target_invalid(cx)));
    click(cx, window, "target-size-mb");
    press_key(cx, window, select_all);
    cx.simulate_input(window, "3");
    cx.update(|cx| assert!(!view.read(cx).main_target_invalid(cx)));
    press_key(cx, window, "enter");
    cx.update(|cx| {
        assert_eq!(
            view.read(cx).selected_settings().target_file_size_mb,
            Some(3.)
        )
    });
    click_id(cx, window, ("remove", ids[1].0));
    cx.update(|cx| {
        let view = view.read(cx);
        assert_eq!(view.queue.jobs.len(), 1);
        assert_eq!(view.queue.selected, Some(ids[0]));
    });
}

#[test]
fn row_height_has_a_96_pixel_floor_and_never_depends_on_file_count() {
    assert_eq!(queue_row_height(400.), 96.);
    assert_eq!(queue_row_height(528.), 96.);
    assert_eq!(queue_row_height(655.), 121.4);
}

#[gpui::test]
fn large_queue_virtualizes_rows_and_supports_selection_and_scrolling(cx: &mut TestAppContext) {
    let (window, view) = open(cx, 1200., 860.);
    let ids = seed(cx, &view, 100);
    for _ in 0..3 {
        cx.update_window(window, |_, window, cx| render_frame(window, cx))
            .unwrap();
    }
    let list = snapshot(cx, window, "queue").bounds();
    assert!(list.size.height > px(0.));

    // Only the visible window of rows should be mounted, not all 100 jobs.
    let mounted_initial = cx
        .update_window(window, |_, window, _| {
            ids.iter()
                .filter(|id| test_support::find(window, &[], &("job", id.0).into()).is_some())
                .count()
        })
        .unwrap();
    assert!(mounted_initial > 0);
    assert!(
        mounted_initial < 20,
        "expected virtualized subset of 100 rows, got {mounted_initial}"
    );
    assert!(
        cx.update_window(window, |_, window, _| {
            test_support::find(window, &[], &("job", ids[99].0).into()).is_none()
        })
        .unwrap()
    );

    // Clicking a visible row in the virtualized list selects and focuses it.
    click_id(cx, window, ("job", ids[2].0));
    cx.update_window(window, |_, window, cx| {
        let view = view.read(cx);
        assert_eq!(view.queue.selected, Some(ids[2]));
        assert!(view.row_focus[&ids[2]].is_focused(window));
    })
    .unwrap();

    // Scrolling moves past the first row and mounts rows further down the list.
    cx.update_window(window, |_, window, cx| {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: list.center(),
                delta: ScrollDelta::Pixels(point(px(0.), px(-2_400.))),
                ..ScrollEvent::default()
            }),
            cx,
        );
        render_frame(window, cx);
        render_frame(window, cx);
    })
    .unwrap();
    let (first_present, later_present) = cx
        .update_window(window, |_, window, _| {
            let first = test_support::find(window, &[], &("job", ids[0].0).into()).is_some();
            let later = ids[10..40]
                .iter()
                .any(|id| test_support::find(window, &[], &("job", id.0).into()).is_some());
            (first, later)
        })
        .unwrap();
    assert!(!first_present, "first row should scroll out of viewport");
    assert!(later_present, "rows further down should mount on scroll");
}

#[gpui::test]
fn dropzone_rapid_resize_debounces_and_replaces_cached_texture(cx: &mut TestAppContext) {
    let (window, _view) = open(cx, 1200., 860.);
    for _ in 0..3 {
        cx.update_window(window, |_, window, cx| render_frame(window, cx))
            .unwrap();
    }
    let initial = snapshot(cx, window, "dropzone").bounds();
    assert!(initial.size.width > px(0.) && initial.size.height > px(0.));

    // Resize twice rapidly within the burst window; the second size debounces
    // and settles after the 80 ms debounce timer expires.
    cx.update_window(window, |_, window, cx| {
        window.resize(size(px(1260.), px(880.)));
        window.bounds_changed(cx);
        render_frame(window, cx);
        render_frame(window, cx);
        window.resize(size(px(1320.), px(900.)));
        window.bounds_changed(cx);
        render_frame(window, cx);
        render_frame(window, cx);
    })
    .unwrap();
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    cx.update_window(window, |_, window, cx| render_frame(window, cx))
        .unwrap();
    let resized = snapshot(cx, window, "dropzone").bounds();
    assert!(resized.size.width > initial.size.width);
    assert!(resized.size.height > initial.size.height);
}
