use gpui::prelude::*;
use gpui::{
    AnyElement, App, BorderStyle, BoxShadow, Context, DispatchPhase, FocusHandle, Focusable,
    FontWeight, Global, HoverListenerMode, Hsla, KeyBinding, KeyDownEvent, MouseButton, Pixels,
    Point, Rgba, Role, ScrollEvent, Size, Subscription, Window, canvas, deferred, div, outline, px,
    rgb, size, transparent_black,
};
use gpui_component::input::{Input, InputContentType, InputEvent};
use gpui_component::{FocusableExt, Icon};
use gpui_kit::base::{Button, ElementExt, TestSupportExt};

use super::super::{
    job::{JobId, JobStatus},
    messages,
    notices::NoticeTone,
    toasts,
};
use super::{copy, design};

gpui::actions!(pdf_result_menu, [NextControl, PreviousControl]);
struct OverlayBindings;
impl Global for OverlayBindings {}

struct ToastUi {
    focus: FocusHandle,
    close: FocusHandle,
    hovered: bool,
    subscriptions: Vec<Subscription>,
}

struct PasswordUi {
    focus: FocusHandle,
    cancel: FocusHandle,
    submit: FocusHandle,
    subscription: Option<Subscription>,
    placeholder: String,
}

struct ContextUi {
    first: FocusHandle,
    second: FocusHandle,
    measured: Size<Pixels>,
    subscriptions: Vec<Subscription>,
}

impl super::AppView {
    pub(super) fn render_overlays(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Vec<AnyElement> {
        if !cx.has_global::<OverlayBindings>() {
            // GPUI dispatches a bound Tab action before raw key listeners.
            // Scope these bindings to the result menu, not the whole window.
            cx.bind_keys([
                KeyBinding::new("tab", NextControl, Some("PdfResultMenu")),
                KeyBinding::new("shift-tab", PreviousControl, Some("PdfResultMenu")),
            ]);
            cx.set_global(OverlayBindings);
        }
        let mut overlays = Vec::new();
        if let Some(menu) = self.render_result_menu(window, cx) {
            overlays.push(deferred(menu).with_priority(30).into_any_element());
        }
        if let Some(toasts) = self.render_toast_viewport(window, cx) {
            overlays.push(deferred(toasts).with_priority(80).into_any_element());
        }
        if let Some((id, token, wrong, file_name)) = self.password_prompt() {
            let dialog = self.render_password_dialog(id, token, wrong, file_name, window, cx);
            overlays.push(deferred(dialog).with_priority(90).into_any_element());
        } else {
            self.password_for = None;
        }
        overlays
    }

    fn render_toast_viewport(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let notices = self.toasts.items().to_vec();
        if notices.is_empty() {
            return None;
        }
        let c = design::colors(cx);
        let (top, right, width) = toast_viewport_geometry(f32::from(window.viewport_size().width));
        // The container has no hitbox: gaps remain pointer-transparent, while
        // each article below occludes the underlying application controls.
        let mut viewport = div()
            .id("toast-viewport")
            .test_support()
            .absolute()
            .top(px(top))
            .right(px(right))
            .w(px(width))
            .flex()
            .flex_col()
            .gap(px(10.));
        for toast in notices {
            let id = toast.id;
            let ui = window.use_keyed_state(("toast-ui", id), cx, |_, cx| ToastUi {
                focus: cx.focus_handle(),
                close: cx.focus_handle(),
                hovered: false,
                subscriptions: Vec::new(),
            });
            let focus = ui.read(cx).focus.clone();
            let close_focus = ui.read(cx).close.clone();
            if ui.read(cx).subscriptions.is_empty() {
                let app = cx.entity().downgrade();
                let focus_in = window.on_focus_in(&focus, cx, move |_, cx| {
                    let _ = app.update(cx, |this, cx| {
                        if this.pause_toast(id, cx) {
                            cx.notify();
                        }
                    });
                });
                let app = cx.entity().downgrade();
                let weak_ui = ui.downgrade();
                let focus_out = window.on_focus_out(&focus, cx, move |_, _, cx| {
                    if weak_ui.upgrade().is_some_and(|ui| ui.read(cx).hovered) {
                        return;
                    }
                    let _ = app.update(cx, |this, cx| {
                        if this.resume_toast(id, cx) {
                            cx.notify();
                        }
                    });
                });
                ui.update(cx, |ui, _| ui.subscriptions = vec![focus_in, focus_out]);
            }
            let (background, border) = toast_colors(toast.notice.tone, c);
            let title = toast.title.unwrap_or_else(|| {
                let values = toast
                    .notice
                    .values
                    .iter()
                    .map(|(key, value)| (key.as_str(), value.as_str()))
                    .collect::<Vec<_>>();
                copy::with(&toasts::notice_title_key(&toast.notice), &values)
            });
            let body = messages::notice_text(&toast.notice);
            let role = if toast.notice.tone == NoticeTone::Danger {
                Role::Alert
            } else {
                Role::Status
            };
            let hover_focus = focus.clone();
            let pointer_focus = focus.clone();
            let close = Button::new(("dismiss-toast", id))
                .accessibility_label(copy::text("header.close"))
                .track_focus(&close_focus)
                .relative()
                .flex_shrink_0()
                .w(px(28.))
                .h(px(28.))
                .p(px(0.))
                .rounded(px(999.))
                .border_1()
                .border_color(transparent_black())
                .bg(transparent_black())
                .text_color(c.secondary)
                .cursor_pointer()
                .hover(move |style| {
                    // --fd-layer-0 is undefined. Its hover background is invalid
                    // at computed-value time and therefore stays transparent.
                    style.border_color(c.stroke_soft).text_color(c.primary)
                })
                .child(focus_outline(&close_focus, c.accent, 2., 2., 1., 999.))
                .child(Icon::default().data(TOAST_CLOSE).size(px(12.)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.dismiss_toast(id, cx);
                }));
            let card = div()
                .id(("toast", id))
                .test_support()
                .role(role)
                .track_focus(&focus)
                .tab_stop(false)
                .w_full()
                .flex()
                .items_start()
                .gap(px(12.))
                .p(px(14.))
                .pl(px(16.))
                .rounded(px(18.))
                .border_1()
                .border_color(border)
                .bg(background)
                .shadow(vec![
                    BoxShadow::new(px(0.), px(18.), alpha(0x0f172a, 0.18)).blur_radius(px(24.)),
                ])
                // GPUI has no public backdrop-filter; retain the actual alpha
                // mix without substituting a tinted mask or a painted blur.
                .occlude()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    // The article is a focus scope, not a focusable control.
                    // Descendant buttons have already focused themselves and
                    // prevented default; a body press must not focus the scope.
                    if !window.default_prevented() && pointer_focus.contains_focused(window, cx) {
                        window.blur(cx);
                    }
                    window.prevent_default();
                })
                .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    ui.update(cx, |ui, _| ui.hovered = *hovered);
                    let changed = if *hovered || hover_focus.contains_focused(window, cx) {
                        this.pause_toast(id, cx)
                    } else {
                        this.resume_toast(id, cx)
                    };
                    if changed {
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.))
                        .gap(px(4.))
                        .child(
                            design::body()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(c.primary)
                                .child(title),
                        )
                        .child(
                            design::caption()
                                .line_height(px(17.4))
                                .text_color(c.secondary)
                                .whitespace_normal()
                                .child(body),
                        ),
                )
                .child(close);
            viewport = viewport.child(card);
        }
        Some(viewport.into_any_element())
    }

    fn render_password_dialog(
        &mut self,
        id: JobId,
        token: u64,
        wrong: bool,
        file_name: String,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let c = design::colors(cx);
        let ui = window.use_keyed_state("password-ui", cx, |_, cx| PasswordUi {
            focus: cx.focus_handle(),
            cancel: cx.focus_handle(),
            submit: cx.focus_handle(),
            subscription: None,
            placeholder: String::new(),
        });
        if ui.read(cx).subscription.is_none() {
            let subscription = cx.subscribe_in(
                &self.password_input,
                window,
                |this, _, event: &InputEvent, window, cx| match event {
                    InputEvent::PressEnter { .. } => {
                        if let Some((id, token, _, _)) = this.password_prompt()
                            && this.password_for == Some((id, token))
                            && !this.password_input.read(cx).value().trim().is_empty()
                        {
                            this.submit_password(window, cx);
                        }
                    }
                    InputEvent::Change | InputEvent::Focus | InputEvent::Blur => cx.notify(),
                },
            );
            ui.update(cx, |ui, _| ui.subscription = Some(subscription));
        }
        let placeholder = copy::text("password.placeholder");
        if ui.read(cx).placeholder != placeholder {
            self.password_input.update(cx, |input, cx| {
                input.set_placeholder(placeholder.clone(), window, cx);
            });
            ui.update(cx, |ui, _| ui.placeholder = placeholder);
        }
        if self.password_for != Some((id, token)) {
            self.password_for = Some((id, token));
            self.password_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
                input.focus(window, cx);
            });
        }
        let locked = self.queue.is_locked();
        let enabled = !locked && !self.password_input.read(cx).value().trim().is_empty();
        let input_focus = self.password_input.read(cx).focus_handle(cx);
        let modal_focus = ui.read(cx).focus.clone();
        let cancel_focus = ui.read(cx).cancel.clone();
        let submit_focus = ui.read(cx).submit.clone();
        let ua = password_ua_colors(cx);
        // --fd-border is undefined: the invalid border shorthand computes to
        // border-style:none, not the app's default input stroke or focus ring.
        let input = Input::new(&self.password_input)
            .id("password")
            .content_type(InputContentType::Password)
            .aria_label(copy::text("password.placeholder"))
            .appearance(false)
            .bordered(false)
            .focus_ring(false)
            .w_full()
            .h(px(40.))
            .py(px(10.))
            .px(px(12.))
            .gap(px(0.))
            .rounded(px(12.))
            .border_0()
            .bg(c.surface)
            .font(design::font(FontWeight::NORMAL))
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(c.body_text);
        let input = div().relative().w_full().child(input).child(focus_outline(
            &input_focus,
            ua.focus,
            0.,
            1.,
            0.,
            12.,
        ));
        // There are no .btn/.btn-primary/.btn-ghost rules in the original CSS.
        // These controls use the inherited 14/20 font and UA control geometry,
        // not the application's 36px accent/subtle button recipe.
        let cancel = password_button("password-cancel", copy::text("password.cancel"), false, cx)
            .track_focus(&cancel_focus)
            .child(focus_outline(&cancel_focus, ua.focus, 0., 1., 1.6, 0.))
            .on_click(cx.listener(|this, _, _, cx| this.dismiss_password(cx)));
        let submit = password_button(
            "submit-password",
            copy::text("password.submit"),
            !enabled,
            cx,
        )
        .track_focus(&submit_focus)
        .child(focus_outline(&submit_focus, ua.focus, 0., 1., 1.6, 0.))
        .on_click(cx.listener(move |this, _, window, cx| {
            if this.password_for == Some((id, token))
                && !this.password_input.read(cx).value().trim().is_empty()
            {
                this.submit_password(window, cx);
            }
        }));
        let card = design::card(cx)
            .border(px(0.8))
            .id("password-card")
            .test_support()
            .w(px(380_f32.min(
                (f32::from(window.viewport_size().width) - 48.).max(0.),
            )))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                design::body()
                    .text_size(px(20.))
                    .line_height(px(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(copy::text("password.title")),
            )
            .child(
                design::body()
                    .w_full()
                    .min_w(px(0.))
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(file_name),
            )
            .child(
                design::caption()
                    .text_color(c.secondary)
                    .child(copy::text(if wrong {
                        "password.wrongPasswordHint"
                    } else {
                        "password.requiredHint"
                    })),
            )
            .child(
                div().flex().flex_col().gap(px(12.)).child(input).child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(cancel)
                        .child(submit),
                ),
            );
        div()
            .id("password-overlay")
            .test_support()
            .role(Role::Dialog)
            .aria_label(copy::text("password.title"))
            .track_focus(&modal_focus)
            .tab_stop(false)
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            // --fd-bg is undefined, so the overlay background is transparent.
            // The unsupported 2px backdrop-filter is not replaced with a mask.
            .bg(transparent_black())
            .occlude()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    this.dismiss_password(cx);
                }
            }))
            // The source has no focus trap, close-X, eye button, or backdrop
            // click dismissal. Native input, Tab, and button activation remain.
            .child(card)
            .into_any_element()
    }

    fn render_result_menu(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let (id, position) = self.context_menu?;
        let has_output = self.queue.find(id).is_some_and(|job| {
            job.status == JobStatus::Success
                && job.result.as_ref().is_some_and(|result| {
                    result.output_was_smaller && !result.output_path.is_empty()
                })
        });
        if !has_output {
            self.close_result_menu(window, cx);
            return None;
        }
        let c = design::colors(cx);
        let ui = window.use_keyed_state("queue-context-ui", cx, |_, cx| ContextUi {
            first: cx.focus_handle(),
            second: cx.focus_handle(),
            measured: size(px(200.), px(82.)),
            subscriptions: Vec::new(),
        });
        if ui.read(cx).subscriptions.is_empty() {
            let bounds = cx.observe_window_bounds(window, |this, window, cx| {
                this.close_result_menu(window, cx);
            });
            let activation = cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.close_result_menu(window, cx);
                }
            });
            ui.update(cx, |ui, _| ui.subscriptions = vec![bounds, activation]);
        }
        let first = ui.read(cx).first.clone();
        let second = ui.read(cx).second.clone();
        if self.context_focus.is_focused(window) {
            first.focus(window, cx);
        }
        let point = clamp_menu(position, ui.read(cx).measured, window.viewport_size());
        let first_item = result_menu_item(
            "context-open-pdf",
            copy::text("queue.openCompressedFile"),
            &first,
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_output(id, false, cx);
            this.close_result_menu(window, cx);
            cx.stop_propagation();
        }));
        let second_item = result_menu_item(
            "context-reveal-pdf",
            copy::text("queue.openCompressedFolder"),
            &second,
            cx,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_output(id, true, cx);
            this.close_result_menu(window, cx);
            cx.stop_propagation();
        }));
        let scroll_view = cx.weak_entity();
        let menu = div()
            .id("queue-context-menu")
            .test_support()
            .role(Role::Menu)
            .key_context("PdfResultMenu")
            .aria_label(copy::text("queue.contextMenuLabel"))
            .track_focus(&self.context_focus)
            .tab_stop(false)
            .absolute()
            .left(point.x)
            .top(point.y)
            .min_w(px(200.))
            .h(px(82.))
            .p(px(6.))
            .flex()
            .flex_col()
            .rounded(px(14.))
            .border_1()
            .border_color(c.stroke_card)
            .bg(c.flyout)
            .shadow(flyout_shadow(cx))
            // As with the toast and password, backdrop-filter is unsupported.
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    if matches!(event.button, MouseButton::Left | MouseButton::Right) {
                        this.close_result_menu(window, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &NextControl, window, cx| {
                this.close_result_menu(window, cx);
                window.focus_next(cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousControl, window, cx| {
                this.close_result_menu(window, cx);
                window.focus_prev(cx);
            }))
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let current = if second.is_focused(window) { 1 } else { 0 };
                let next = match event.keystroke.key.as_str() {
                    "up" | "down" => Some(1 - current),
                    "home" => Some(0),
                    "end" => Some(1),
                    "escape" => {
                        window.prevent_default();
                        cx.stop_propagation();
                        this.close_result_menu(window, cx);
                        return;
                    }
                    "tab" => {
                        this.close_result_menu(window, cx);
                        return;
                    }
                    _ => None,
                };
                if let Some(next) = next {
                    window.prevent_default();
                    cx.stop_propagation();
                    if next == 0 {
                        first.focus(window, cx);
                    } else {
                        second.focus(window, cx);
                    }
                    cx.notify();
                }
            }))
            .child(first_item)
            .child(second_item)
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        // Capture native scrolling before a nested queue/list
                        // can consume it, matching the source's global close.
                        window.on_mouse_event(move |_: &ScrollEvent, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                let _ = scroll_view.update(cx, |this, cx| {
                                    this.close_result_menu(window, cx);
                                });
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .on_prepaint(move |bounds, _, cx| {
                // on_prepaint observes the padding box; edge clamping needs
                // the complete border box, including both 1px strokes.
                let measured = bounds.size + size(px(2.), px(2.));
                if ui.read(cx).measured != measured {
                    ui.update(cx, |ui, cx| {
                        ui.measured = measured;
                        cx.notify();
                    });
                }
            });
        Some(menu.into_any_element())
    }

    fn close_result_menu(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        // Restore the trigger only while focus belongs to the menu. An outside
        // control that already took focus must not have it stolen back.
        if self.context_focus.contains_focused(window, cx) {
            self.close_context_menu(window, cx);
        } else if self.context_menu.take().is_some() {
            cx.notify();
        }
    }
}

fn result_menu_item(id: &'static str, label: String, focus: &FocusHandle, cx: &App) -> Button {
    let c = design::colors(cx);
    Button::new(id)
        .accessibility_label(label.clone())
        .role(Role::MenuItem)
        .track_focus(focus)
        .relative()
        .w_full()
        .h(px(34.))
        .flex_shrink_0()
        .px(px(10.))
        .py(px(0.))
        .rounded(px(10.))
        .border_0()
        .bg(transparent_black())
        .text_color(c.primary)
        .font(design::font(FontWeight::NORMAL))
        .text_size(px(14.))
        .line_height(px(20.))
        .justify_start()
        .cursor_pointer()
        .hover(move |style| style.bg(c.surface_hover))
        .child(focus_outline(
            focus,
            password_ua_colors(cx).focus,
            0.,
            1.,
            0.,
            10.,
        ))
        .child(design::body().w_full().child(label))
}

fn toast_viewport_geometry(width: f32) -> (f32, f32, f32) {
    if width <= 768. {
        (52., 12., (width - 24.).max(0.))
    } else {
        (56., 16., 360_f32.min((width - 24.).max(0.)))
    }
}

fn clamp_menu(point: Point<Pixels>, menu: Size<Pixels>, viewport: Size<Pixels>) -> Point<Pixels> {
    Point {
        x: point
            .x
            .min(viewport.width - menu.width - px(8.))
            .max(px(8.)),
        y: point
            .y
            .min(viewport.height - menu.height - px(8.))
            .max(px(8.)),
    }
}

fn toast_colors(tone: NoticeTone, c: design::Colors) -> (Hsla, Hsla) {
    match tone {
        NoticeTone::Neutral => (mix(c.layer2, transparent_black(), 0.94), c.stroke_card),
        NoticeTone::Danger => (mix(c.danger_subtle, c.layer2, 0.82), c.danger_border),
        NoticeTone::Warning => (mix(c.warning_subtle, c.layer2, 0.84), c.warning_border),
        NoticeTone::Success => (mix(c.success_subtle, c.layer2, 0.84), c.success_border),
    }
}

// CSS color-mix(in srgb, ...) interpolates premultiplied sRGB and alpha.
fn mix(first: Hsla, second: Hsla, weight: f32) -> Hsla {
    let first: Rgba = first.into();
    let second: Rgba = second.into();
    let a = first.a * weight + second.a * (1. - weight);
    if a == 0. {
        return Hsla::default();
    }
    Rgba {
        r: (first.r * first.a * weight + second.r * second.a * (1. - weight)) / a,
        g: (first.g * first.a * weight + second.g * second.a * (1. - weight)) / a,
        b: (first.b * first.a * weight + second.b * second.a * (1. - weight)) / a,
        a,
    }
    .into()
}

fn alpha(hex: u32, opacity: f32) -> Hsla {
    let mut color: Hsla = rgb(hex).into();
    color.a = opacity;
    color
}

fn flyout_shadow(cx: &App) -> Vec<BoxShadow> {
    use gpui_component::ActiveTheme;
    if cx.theme().is_dark() {
        vec![BoxShadow::new(px(0.), px(16.), alpha(0x000000, 0.3)).blur_radius(px(20.))]
    } else {
        vec![BoxShadow::new(px(0.), px(14.), alpha(0x101828, 0.11)).blur_radius(px(18.))]
    }
}

struct PasswordUaColors {
    background: Hsla,
    border: Hsla,
    disabled_background: Hsla,
    disabled_border: Hsla,
    focus: Hsla,
}

fn password_ua_colors(cx: &App) -> PasswordUaColors {
    use gpui_component::ActiveTheme;
    if cx.theme().is_dark() {
        PasswordUaColors {
            background: rgb(0x6b6b6b).into(),
            border: rgb(0x616161).into(),
            disabled_background: alpha(0x130101, 0.3),
            disabled_border: alpha(0xc3c3c3, 0.3),
            focus: rgb(0xeeeeee).into(),
        }
    } else {
        PasswordUaColors {
            background: rgb(0xefefef).into(),
            border: rgb(0x767676).into(),
            disabled_background: alpha(0xefefef, 0.3),
            disabled_border: alpha(0x767676, 0.3),
            focus: rgb(0x101010).into(),
        }
    }
}

fn password_button(id: &'static str, label: String, disabled: bool, cx: &App) -> Button {
    let ua = password_ua_colors(cx);
    Button::new(id)
        .accessibility_label(label.clone())
        .disabled(disabled)
        .relative()
        .flex_shrink_0()
        .font(design::font(FontWeight::NORMAL))
        .text_size(px(14.))
        .line_height(px(20.))
        .h(px(25.2))
        .py(px(1.))
        .px(px(6.))
        .border(px(1.6))
        .border_color(if disabled {
            ua.disabled_border
        } else {
            ua.border
        })
        .rounded(px(0.))
        .bg(if disabled {
            ua.disabled_background
        } else {
            ua.background
        })
        .text_color(design::colors(cx).body_text)
        .child(label)
}

/// Border-only focus decoration: the transparent gap remains transparent,
/// unlike a spread shadow behind an unfilled button. The canvas uses the
/// padding box, so include the element's border in its outward expansion.
fn focus_outline(
    focus: &FocusHandle,
    color: Hsla,
    offset: f32,
    width: f32,
    border: f32,
    radius: f32,
) -> impl IntoElement {
    let focus = focus.clone();
    canvas(
        |bounds, _, _| bounds,
        move |_, bounds, window, _| {
            if focus.is_focused(window) && window.last_input_was_keyboard() {
                window.paint_quad(
                    outline(
                        bounds.dilate(px(offset + width + border)),
                        color,
                        BorderStyle::default(),
                    )
                    .border_widths(px(width))
                    .corner_radii(px(radius + offset + width)),
                );
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

const TOAST_CLOSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" fill="none"><path d="M3 3l6 6M9 3 3 9" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>"#;

#[cfg(test)]
#[path = "overlays_tests.rs"]
mod tests;
