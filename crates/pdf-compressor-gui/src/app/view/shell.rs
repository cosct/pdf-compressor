//! Native shell chrome and the two original desktop pages.

use gpui::prelude::*;
use gpui::{AnyElement, Context, Global, KeyBinding, MouseButton, Window, div, px, rgb};
use gpui_component::{ActiveTheme, h_flex};
use gpui_kit::base::TestSupportExt;

use super::{
    AppView, copy, design,
    primitives::{self, ButtonKind, Glyph},
};

gpui::actions!(pdf_shell, [NextControl, PreviousControl]);
struct ShellBindings;
impl Global for ShellBindings {}

impl AppView {
    pub(super) fn render_shell(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        if !cx.has_global::<ShellBindings>() {
            cx.bind_keys([
                KeyBinding::new("tab", NextControl, Some("PdfCompressor")),
                KeyBinding::new("shift-tab", PreviousControl, Some("PdfCompressor")),
            ]);
            cx.set_global(ShellBindings);
        }
        let c = design::colors(cx);
        let chrome = self.render_chrome(window, cx);
        let content = if self.settings_open {
            self.render_settings(window, cx)
        } else {
            self.render_main(window, cx)
        };
        let overlays = self.render_overlays(window, cx);
        div()
            .id("app-shell")
            .test_support()
            .key_context("PdfCompressor")
            .on_action(cx.listener(|_, _: &NextControl, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &PreviousControl, window, cx| window.focus_prev(cx)))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(c.background)
            .text_color(c.body_text)
            .font(design::font(gpui::FontWeight::NORMAL))
            .text_size(px(14.))
            .line_height(px(20.))
            .child(chrome)
            .child(content)
            .children(overlays)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.context_menu.is_some() {
                        this.close_context_menu(window, cx);
                    }
                    if !window.default_prevented() {
                        window.blur(cx);
                    }
                }),
            )
            .into_any_element()
    }

    fn render_chrome(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let c = design::colors(cx);
        let label = copy::text(if self.settings_open {
            "header.back"
        } else {
            "header.settings"
        });
        let glyph = if self.settings_open {
            Glyph::Back
        } else {
            Glyph::Settings
        };
        let mut controls = h_flex().gap(px(8.)).items_center().child(
            primitives::small_button("settings-toggle", "", ButtonKind::Default, false, cx)
                .accessibility_label(label.clone())
                .text_color(c.secondary)
                .hover(move |style| style.bg(c.control_hover).text_color(c.primary))
                .active(move |style| style.bg(c.control_hover).text_color(c.primary))
                .child(
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .child(primitives::inherited_icon(
                            glyph,
                            if self.settings_open { 13. } else { 14. },
                        ))
                        .child(design::caption().child(label)),
                )
                .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(window, cx))),
        );
        if self.native_available {
            let mut buttons = h_flex().ml(px(8.)).border_l_1().border_color(c.stroke_soft);
            for (id, icon, text) in [
                ("window-minimize", Glyph::Minimize, "header.minimize"),
                (
                    "window-maximize",
                    if window.is_maximized() {
                        Glyph::Restore
                    } else {
                        Glyph::Maximize
                    },
                    if window.is_maximized() {
                        "header.restore"
                    } else {
                        "header.maximize"
                    },
                ),
                ("window-close", Glyph::Close, "header.close"),
            ] {
                buttons = buttons.child(
                    primitives::small_button(id, "", ButtonKind::Subtle, false, cx)
                        .accessibility_label(copy::text(text))
                        .w(px(32.))
                        .h(px(32.))
                        .p_0()
                        .rounded(px(0.))
                        .border_0()
                        .bg(gpui::transparent_black())
                        .text_color(c.secondary)
                        .child(primitives::inherited_icon(icon, 12.))
                        .hover(move |style| style.bg(c.subtle_hover).text_color(c.primary))
                        .active(move |style| style.bg(c.subtle_hover).text_color(c.primary))
                        .when(id == "window-close", |button| {
                            button
                                .hover(|style| style.bg(rgb(0xc42b1c)).text_color(gpui::white()))
                                .active(|style| style.bg(rgb(0xc42b1c)).text_color(gpui::white()))
                        })
                        .on_click(cx.listener(move |_, _, window, _| match id {
                            "window-minimize" => window.minimize_window(),
                            "window-maximize" => window.zoom_window(),
                            _ => window.remove_window(),
                        })),
                );
            }
            controls = controls.child(buttons);
        }
        h_flex()
            .id("app-header")
            .test_support()
            .w_full()
            .h(px(41.))
            .flex_shrink_0()
            .px(px(20.))
            .border_b_1()
            .border_color(c.stroke_card)
            .bg(if cx.theme().is_dark() {
                gpui::Hsla::from(rgb(0x1a1d23)).opacity(0.78)
            } else {
                gpui::Hsla::from(rgb(0xffffff)).opacity(0.78)
            })
            .gap(px(10.))
            .items_center()
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(40.))
                    .items_center()
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .items_center()
                            .child(
                                div()
                                    .size(px(24.))
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(c.control_border)
                                    .bg(c.control)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(primitives::brand_icon(20., c.primary, c.accent)),
                            )
                            .child(
                                design::body()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c.secondary)
                                    .child(copy::text("header.title")),
                            ),
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &gpui::MouseDownEvent, window, _| {
                            if this.native_available {
                                if event.click_count == 2 {
                                    window.zoom_window();
                                } else {
                                    window.start_window_move();
                                }
                            }
                        }),
                    ),
            )
            .child(controls)
            .into_any_element()
    }
}
