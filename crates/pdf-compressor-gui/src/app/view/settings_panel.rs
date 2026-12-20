use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, FontWeight, Length, MouseButton,
    Role, Window, accesskit::Toggled, div, px, relative,
};
use gpui_component::input::{Input, InputState};
use gpui_kit::base::slider::SliderState;
use gpui_kit::base::{
    Button as BaseButton, Slider, SliderIndicator, SliderThumb, SliderTrack, TestSupportExt as _,
};

use super::super::{
    locale,
    prefs::{LocalePreference, ThemePreference},
    settings::{Preset, Settings},
};
use super::{AppView, copy, design, primitives};
use primitives::{ButtonKind, Glyph};

const PRESET_OPTIONS: [(Preset, &str, &str); 4] = [
    (
        Preset::Conservative,
        "preset-conservative",
        "app.preset.conservative",
    ),
    (Preset::Balanced, "preset-balanced", "app.preset.balanced"),
    (Preset::Maximum, "preset-maximum", "app.preset.maximum"),
    (Preset::Custom, "preset-custom", "app.preset.custom"),
];
const THEME_OPTIONS: [(ThemePreference, &str, &str); 3] = [
    (ThemePreference::System, "theme-system", "theme.system"),
    (ThemePreference::Light, "theme-light", "theme.light"),
    (ThemePreference::Dark, "theme-dark", "theme.dark"),
];
const LOCALE_OPTIONS: [(LocalePreference, &str, &str); 2] = [
    (LocalePreference::English, "locale-en", "locale.en"),
    (
        LocalePreference::ChineseSimplified,
        "locale-zh-cn",
        "locale.zh-CN",
    ),
];
const SLIDER_TRACK_HEIGHT: f32 = 8.;
const SLIDER_THUMB_SIZE: f32 = 16.;

#[derive(Clone, Copy)]
struct SettingsGeometry {
    stacked: bool,
    appearance_stacked: bool,
    compact_header: bool,
    preset_columns: u16,
    toggle_columns: u16,
    dock_gap: f32,
    preset_height: f32,
    slider_padding_x: f32,
    slider_padding_y: f32,
    advanced_gap: f32,
}

impl SettingsGeometry {
    fn for_viewport(width: f32, height: f32) -> Self {
        let tall = height >= 900.;
        Self {
            stacked: width <= 980.,
            appearance_stacked: width <= 720.,
            compact_header: width <= 1080.,
            preset_columns: if width <= 768. {
                1
            } else if width <= 1080. {
                2
            } else {
                4
            },
            toggle_columns: if width <= 1080. { 1 } else { 2 },
            dock_gap: if tall { 12. } else { 8. },
            preset_height: if tall { 54. } else { 46. },
            slider_padding_x: if tall { 16. } else { 14. },
            slider_padding_y: if tall { 14. } else { 12. },
            advanced_gap: if tall { 16. } else { 12. },
        }
    }

    fn slider_row_height(self) -> f32 {
        // 28px number field, 8px gap, 20px range hit area and the two borders.
        self.slider_padding_y * 2. + 28. + 8. + 20. + 2.
    }

    fn natural_compression_height(self) -> f32 {
        let preset_rows = 4_u16.div_ceil(self.preset_columns);
        let toggle_rows = 5_u16.div_ceil(self.toggle_columns);
        let header = if self.compact_header { 56. } else { 26. };
        let presets = f32::from(preset_rows) * self.preset_height + f32::from(preset_rows - 1) * 6.;
        let parameters = self.slider_row_height() * 2. + 8.;
        let advanced =
            2. + 36. + 10. + 14. + f32::from(toggle_rows) * 52. + f32::from(toggle_rows - 1) * 10.;
        42. + header + presets + parameters + advanced + self.dock_gap * 3.
    }
}

impl AppView {
    pub(super) fn render_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let viewport = window.viewport_size();
        let geometry =
            SettingsGeometry::for_viewport(f32::from(viewport.width), f32::from(viewport.height));
        let colors = design::colors(cx);
        let appearance = self.render_appearance_settings(geometry, window, cx);
        let compression = self.render_compression_settings(geometry, window, cx);
        let right = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .gap(px(16.))
            .when(geometry.stacked, |column| column.flex_none())
            .when_some(self.quick_profile.clone(), |column, panel| {
                // The entity renders its own card. This wrapper only keeps its
                // toolbar/content at natural height, without another padding layer.
                column.child(div().flex().flex_col().flex_shrink_0().child(panel))
            })
            .when_some(self.update_view.clone(), |column, panel| {
                column.child(div().flex().flex_col().flex_1().min_h(px(0.)).child(panel))
            });

        design::body()
            .id("settings-view")
            .test_support()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .px(px(20.))
            .pt(px(16.))
            .pb(px(20.))
            .when(viewport.width <= px(768.), |content| content.p(px(12.)))
            .text_color(colors.body_text)
            .overflow_y_scroll()
            .child(
                div()
                    .id("settings-page")
                    .test_support()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .gap(px(16.))
                    .pb(px(20.))
                    .child(
                        design::section()
                            .id("settings-heading")
                            .test_support()
                            .role(Role::Heading)
                            .aria_level(1)
                            .flex_shrink_0()
                            .text_size(px(20.))
                            .line_height(px(28.))
                            .child(copy::text("settingsView.title")),
                    )
                    .child(appearance)
                    .child(
                        div()
                            .id("settings-columns")
                            .test_support()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .items_stretch()
                            .gap(px(16.))
                            .when(geometry.stacked, |columns| columns.flex_col().flex_none())
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .min_h(px(0.))
                                    .when(geometry.stacked, |column| column.flex_none())
                                    .child(compression),
                            )
                            .child(right),
                    ),
            )
            .into_any_element()
    }

    fn settings_control_focus(
        &mut self,
        id: &'static str,
        cx: &mut Context<'_, Self>,
    ) -> FocusHandle {
        self.control_focus
            .entry(id)
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    fn render_appearance_settings(
        &mut self,
        geometry: SettingsGeometry,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let colors = design::colors(cx);
        let selected_theme = self.preferences.theme;
        let selected_locale = match self.preferences.locale {
            LocalePreference::System if locale::current().starts_with("zh") => {
                LocalePreference::ChineseSimplified
            }
            LocalePreference::System => LocalePreference::English,
            value => value,
        };
        let theme_focus = THEME_OPTIONS.map(|(_, id, _)| self.settings_control_focus(id, cx));
        let locale_focus = LOCALE_OPTIONS.map(|(_, id, _)| self.settings_control_focus(id, cx));
        let mut theme_group = div()
            .id("theme-options")
            .test_support()
            .role(Role::RadioGroup)
            .aria_label(copy::text("theme.label"))
            .flex()
            .w_full()
            .min_w(px(0.))
            .gap(px(4.))
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(colors.stroke_card)
            .bg(colors.layer1);
        for (index, (preference, id, key)) in THEME_OPTIONS.into_iter().enumerate() {
            let focus = theme_focus[index].clone();
            theme_group = theme_group.child(
                appearance_option(id, key, selected_theme == preference, &focus, cx).on_click(
                    cx.listener(move |view, _, window, cx| {
                        focus.focus(window, cx);
                        view.set_theme(preference, cx);
                    }),
                ),
            );
        }
        let mut locale_group = div()
            .id("locale-options")
            .test_support()
            .role(Role::RadioGroup)
            .aria_label(copy::text("locale.label"))
            .flex()
            .w_full()
            .min_w(px(0.))
            .gap(px(4.))
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(colors.stroke_card)
            .bg(colors.layer1);
        for (index, (preference, id, key)) in LOCALE_OPTIONS.into_iter().enumerate() {
            let focus = locale_focus[index].clone();
            locale_group = locale_group.child(
                appearance_option(id, key, selected_locale == preference, &focus, cx).on_click(
                    cx.listener(move |view, _, window, cx| {
                        focus.focus(window, cx);
                        view.set_locale(preference, window, cx);
                    }),
                ),
            );
        }

        design::card(cx)
            .id("appearance-card")
            .test_support()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(primitives::icon(Glyph::Sun, 18., colors.body_text))
                    .child(design::section().child(copy::text("appearance.title"))),
            )
            .child(
                div()
                    .grid()
                    .grid_cols(if geometry.appearance_stacked { 1 } else { 2 })
                    .w_full()
                    .min_w(px(0.))
                    .gap(px(16.))
                    .child(appearance_field("theme.label", theme_group, cx))
                    .child(appearance_field("locale.label", locale_group, cx)),
            )
            .into_any_element()
    }

    fn render_compression_settings(
        &mut self,
        geometry: SettingsGeometry,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let colors = design::colors(cx);
        let settings = self.selected_settings();
        let disabled = self.queue.is_locked();
        let can_reset = self.presets_load_failed
            || !preset_parameters_match(&settings, &Settings::for_preset(settings.preset))
            || PRESET_OPTIONS.iter().any(|(preset, _, _)| {
                !preset_parameters_match(
                    &self.queue.presets.settings_for(*preset),
                    &Settings::for_preset(*preset),
                )
            });
        let preset_focus = PRESET_OPTIONS.map(|(_, id, _)| self.settings_control_focus(id, cx));
        let mut ribbon = div()
            .id("compression-presets")
            .test_support()
            .role(Role::RadioGroup)
            .aria_label(copy::text("settings.presetGroupLabel"))
            .grid()
            .grid_cols(geometry.preset_columns)
            .w_full()
            .min_w(px(0.))
            .flex_shrink_0()
            .gap(px(6.));
        for (index, (preset, id, key)) in PRESET_OPTIONS.into_iter().enumerate() {
            let active = settings.preset == preset;
            let snapshot = self.queue.presets.settings_for(preset);
            let title = copy::text(key);
            let focus = preset_focus[index].clone();
            let next_focus = preset_focus.clone();
            ribbon = ribbon.child(
                BaseButton::new(id)
                    .role(Role::RadioButton)
                    .aria_toggled(if active {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .accessibility_label(title.clone())
                    .disabled(disabled)
                    .track_focus(&focus)
                    .tab_stop(active)
                    .relative()
                    .flex()
                    .flex_col()
                    .items_start()
                    .justify_start()
                    .w_full()
                    .min_w(px(0.))
                    .h(px(geometry.preset_height))
                    .p(px(8.))
                    .gap(px(6.))
                    .rounded(px(14.))
                    .border_1()
                    .border_color(if active {
                        colors.accent_border
                    } else {
                        colors.control_border
                    })
                    .bg(if active {
                        colors.accent_subtle
                    } else {
                        colors.layer2
                    })
                    .text_color(colors.primary)
                    .when(disabled, |pill| pill.opacity(0.55).cursor_not_allowed())
                    .when(!disabled, |pill| {
                        pill.cursor_pointer()
                            .hover(|style| style.bg(colors.control_hover))
                            .focus_visible(|style| style.shadow(design::focus_shadow(cx)))
                    })
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .min_w(px(0.))
                            .items_start()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                design::caption()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .line_height(px(14.4))
                                    .whitespace_nowrap()
                                    .child(title),
                            )
                            .child(
                                design::caption()
                                    .flex_shrink_0()
                                    .text_size(px(10.))
                                    .line_height(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colors.secondary)
                                    .whitespace_nowrap()
                                    .child(format!(
                                        "{}/{}%",
                                        snapshot.image_quality, snapshot.max_image_size_percent,
                                    )),
                            ),
                    )
                    .when(active, |pill| {
                        // The legacy active pill has a one-pixel inset accent
                        // shadow, separate from its outer accent border.
                        pill.child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(px(13.))
                                .border_1()
                                .border_color(colors.accent.opacity(0.18)),
                        )
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        focus.focus(window, cx);
                        view.choose_preset(preset, window, cx);
                    }))
                    .when(!disabled, |pill| {
                        pill.on_key_down(cx.listener(
                            move |view, event: &gpui::KeyDownEvent, window, cx| {
                                if let Some(next) = radio_index_for_key(
                                    event.keystroke.key.as_str(),
                                    index,
                                    PRESET_OPTIONS.len(),
                                ) {
                                    window.prevent_default();
                                    cx.stop_propagation();
                                    view.choose_preset(PRESET_OPTIONS[next].0, window, cx);
                                    next_focus[next].focus(window, cx);
                                }
                            },
                        ))
                    }),
            );
        }
        let quality = self.render_compression_parameter("quality", geometry, window, cx);
        let percent = self.render_compression_parameter("size-percent", geometry, window, cx);
        let advanced = self.render_advanced_settings(&settings, geometry, cx);

        design::card(cx)
            .id("compression-settings-card")
            .test_support()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .gap(px(geometry.dock_gap))
            .when(geometry.stacked, |card| {
                card.flex_none()
                    .min_h(px(geometry.natural_compression_height()))
            })
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .when(geometry.compact_header, |header| header.flex_col())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(primitives::sliders_icon(
                                20.,
                                colors.tertiary,
                                colors.accent,
                            ))
                            .child(design::section().child(copy::text("settings.eyebrow"))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(6.))
                            .when(geometry.compact_header, |actions| actions.justify_start())
                            .child(
                                primitives::small_button(
                                    "save-preset-defaults",
                                    copy::text("settings.savePreset"),
                                    ButtonKind::Subtle,
                                    disabled || self.preset_saving || self.presets_load_failed,
                                    cx,
                                )
                                .h(px(26.))
                                .px(px(8.))
                                .rounded(px(12.))
                                .on_click(
                                    cx.listener(|view, _, _, cx| view.save_current_preset(cx)),
                                ),
                            )
                            .child(
                                primitives::small_button(
                                    "reset-preset-defaults",
                                    copy::text("settings.resetPresets"),
                                    ButtonKind::Subtle,
                                    disabled || self.preset_saving || !can_reset,
                                    cx,
                                )
                                .h(px(26.))
                                .px(px(8.))
                                .rounded(px(12.))
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.reset_preset_defaults(window, cx);
                                    },
                                )),
                            ),
                    ),
            )
            .child(ribbon)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(geometry.slider_row_height() * 2. + 8.))
                    .justify_evenly()
                    .gap(px(8.))
                    .child(quality)
                    .child(percent),
            )
            .child(advanced)
            .into_any_element()
    }

    fn render_compression_parameter(
        &mut self,
        field: &'static str,
        geometry: SettingsGeometry,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let colors = design::colors(cx);
        let disabled = self.queue.is_locked();
        let (input, slider, invalid, label_key, hint_key, input_id, slider_id, unit) = match field {
            "quality" => (
                self.quality_input.clone(),
                self.quality_slider.clone(),
                self.quality_invalid,
                "settings.quality",
                "settings.qualityHint",
                "quality-input",
                "quality-slider",
                false,
            ),
            "size-percent" => (
                self.percent_input.clone(),
                self.percent_slider.clone(),
                self.percent_invalid,
                "settings.maxEdge",
                "settings.maxEdgeHint",
                "percent-input",
                "percent-slider",
                true,
            ),
            _ => unreachable!("unknown compression parameter"),
        };
        let label = copy::text(label_key);
        let focus = self.settings_control_focus(slider_id, cx);
        let number = numeric_field(
            &input, input_id, &label, unit, invalid, disabled, window, cx,
        );
        let range = compression_slider(&slider, slider_id, &label, &focus, disabled, window, cx);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(geometry.slider_row_height()))
            .justify_center()
            .gap(px(8.))
            .px(px(geometry.slider_padding_x))
            .py(px(geometry.slider_padding_y))
            .rounded(px(14.))
            .border_1()
            .border_color(colors.stroke_card)
            .bg(colors.layer1.opacity(0.88))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(4.))
                    .child(
                        design::caption()
                            .flex_1()
                            .min_w(px(0.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colors.primary)
                            .child(label),
                    )
                    .child(number),
            )
            .child(
                div()
                    .id(format!("{slider_id}-hint"))
                    .aria_description(copy::text(hint_key))
                    .child(range),
            )
            .into_any_element()
    }

    fn render_advanced_settings(
        &mut self,
        settings: &Settings,
        geometry: SettingsGeometry,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let colors = design::colors(cx);
        let disabled = self.queue.is_locked();
        let open = self.advanced_open;
        let focus = self.settings_control_focus("advanced-toggle", cx);
        let mut panel = div()
            .id("advanced-settings")
            .test_support()
            .flex()
            .flex_col()
            .min_h(px(0.))
            .flex_shrink_0()
            .rounded(px(18.))
            .border_1()
            .border_color(colors.stroke_card)
            .bg(colors.layer2.opacity(0.92))
            .overflow_hidden()
            .when(open, |panel| {
                panel.flex_grow(1.).flex_shrink(1.).flex_basis(Length::Auto)
            })
            .child(
                BaseButton::new("advanced-toggle")
                    .accessibility_label(copy::text("settings.advancedToggle"))
                    .aria_expanded(open)
                    .disabled(disabled)
                    .track_focus(&focus)
                    .w_full()
                    .h(px(36.))
                    .flex_shrink_0()
                    .px(px(12.))
                    .py(px(6.))
                    .text_color(colors.body_text)
                    .when(disabled, |summary| summary.cursor_not_allowed())
                    .when(!disabled, |summary| {
                        summary
                            .cursor_pointer()
                            .hover(|style| style.bg(colors.subtle_hover))
                            .focus_visible(|style| style.shadow(design::focus_shadow(cx)))
                    })
                    .child(
                        div()
                            .flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                design::body()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(copy::text("settings.advancedToggle")),
                            )
                            .child(
                                primitives::icon(Glyph::Chevron, 12., colors.tertiary)
                                    .when(open, |icon| {
                                        icon.rotate(gpui::Radians(std::f32::consts::PI))
                                    }),
                            ),
                    )
                    .on_click(cx.listener(|view, _, _, cx| {
                        if !view.queue.is_locked() {
                            view.advanced_open = !view.advanced_open;
                            cx.notify();
                        }
                    })),
            );
        if open {
            let cmyk_missing = !cfg!(feature = "cmyk-cms");
            let mut toggles = div()
                .grid()
                .grid_cols(geometry.toggle_columns)
                .w_full()
                .min_w(px(0.))
                .flex_shrink_0()
                .gap(px(10.));
            for (name, key, hint, checked) in [
                (
                    "optimize-images",
                    "settings.optimizeImages",
                    "settings.optimizeImagesHint",
                    settings.optimize_images,
                ),
                (
                    "compress-streams",
                    "settings.compressStreams",
                    "settings.compressStreamsHint",
                    settings.compress_streams,
                ),
                (
                    "strip-metadata",
                    "settings.stripMetadata",
                    "settings.stripMetadataHint",
                    settings.strip_metadata,
                ),
                (
                    "subset-fonts",
                    "settings.subsetFonts",
                    "settings.subsetFontsHint",
                    settings.subset_fonts,
                ),
                (
                    "cmyk-conversion",
                    "settings.cmykConversion",
                    if cmyk_missing {
                        "settings.cmykConversionBuildMissing"
                    } else {
                        "settings.cmykConversionHint"
                    },
                    settings.cmyk_conversion,
                ),
            ] {
                let focus = self.settings_control_focus(name, cx);
                let chip_focus = focus.clone();
                toggles = toggles.child(
                    div()
                        .id(format!("{name}-chip"))
                        .test_support()
                        .flex()
                        .items_center()
                        .min_w(px(0.))
                        .min_h(px(52.))
                        .px(px(12.))
                        .gap(px(8.))
                        .rounded(px(14.))
                        .border_1()
                        .border_color(colors.stroke_card)
                        .bg(colors.layer1.opacity(0.88))
                        .cursor_pointer()
                        .hover(|style| style.bg(colors.subtle_hover))
                        .child(
                            primitives::toggle(name, copy::text(key), checked, disabled, cx)
                                .track_focus(&focus)
                                .tooltip(move |window, cx| {
                                    gpui_component::tooltip::Tooltip::new(copy::text(hint))
                                        .build(window, cx)
                                })
                                .on_click(cx.listener(move |view, _, window, cx| {
                                    cx.stop_propagation();
                                    if !view.queue.is_locked() {
                                        focus.focus(window, cx);
                                        view.toggle_bool_setting(name, cx);
                                    }
                                })),
                        )
                        .child(
                            design::body()
                                .min_w(px(0.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colors.primary)
                                .child(copy::text(key)),
                        )
                        .on_click(cx.listener(move |view, _, window, cx| {
                            if !view.queue.is_locked() {
                                chip_focus.focus(window, cx);
                                view.toggle_bool_setting(name, cx);
                            }
                        })),
                );
            }
            panel = panel.child(
                div()
                    .id("advanced-settings-content")
                    .test_support()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .justify_evenly()
                    .gap(px(geometry.advanced_gap))
                    .px(px(12.))
                    .pt(px(10.))
                    .pb(px(14.))
                    .overflow_y_scroll()
                    .child(toggles)
                    .when(cmyk_missing, |content| {
                        content.child(
                            design::caption()
                                .id("cmyk-build-capability-note")
                                .test_support()
                                .role(Role::Note)
                                .flex_shrink_0()
                                .line_height(px(18.))
                                .text_color(colors.secondary)
                                .child(copy::text("settings.cmykConversionBuildMissing")),
                        )
                    }),
            );
        }
        panel.into_any_element()
    }
}

fn appearance_option(
    id: &'static str,
    key: &'static str,
    active: bool,
    focus: &FocusHandle,
    cx: &App,
) -> BaseButton {
    let colors = design::colors(cx);
    BaseButton::new(id)
        .role(Role::RadioButton)
        .aria_toggled(if active {
            Toggled::True
        } else {
            Toggled::False
        })
        .accessibility_label(copy::text(key))
        .track_focus(focus)
        .tab_stop(true)
        .flex_1()
        .min_w(px(0.))
        .h(px(32.))
        .px(px(12.))
        .py(px(0.))
        .rounded(px(4.))
        .border_1()
        .border_color(if active {
            colors.stroke_card
        } else {
            colors.subtle
        })
        .bg(if active {
            colors.surface_raised
        } else {
            colors.subtle
        })
        .text_color(if active {
            colors.primary
        } else {
            colors.secondary
        })
        .font_family(design::FONT_FAMILY)
        .text_size(px(14.))
        .line_height(px(20.))
        .whitespace_nowrap()
        .cursor_pointer()
        .when(active, |option| option.shadow(design::card_shadow(cx)))
        .hover(|style| style.bg(colors.subtle_hover))
        .focus_visible(|style| style.shadow(design::focus_shadow(cx)))
        .child(copy::text(key))
}

fn appearance_field(key: &str, group: impl IntoElement, cx: &App) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .gap(px(6.))
        .child(
            design::body()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(design::colors(cx).secondary)
                .whitespace_nowrap()
                .child(copy::text(key)),
        )
        .child(group)
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn numeric_field(
    input: &Entity<InputState>,
    id: &'static str,
    label: &str,
    unit: bool,
    invalid: bool,
    disabled: bool,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let colors = design::colors(cx);
    let focused = !disabled && input.read(cx).focus_handle(cx).is_focused(window);
    let field = gpui::Styled::h(
        Input::new(input)
            .id(id)
            .accessibility_id(id)
            .aria_label(label.to_owned())
            .disabled(disabled)
            .appearance(false)
            .bordered(false)
            .focus_bordered(false)
            .w(px(52.))
            .p(px(0.))
            .px(px(6.))
            .gap(px(0.))
            .font(design::font(FontWeight::SEMIBOLD))
            .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
                "tnum".into(),
                1,
            )])))
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(colors.primary)
            .text_right()
            .when(disabled, |field| field.opacity(0.4).cursor_not_allowed()),
        px(20.),
    );
    div()
        .id(format!("{id}-frame"))
        .test_support()
        .flex()
        .items_center()
        .flex_shrink_0()
        .h(px(28.))
        .px(px(2.))
        .gap(px(4.))
        .rounded(px(8.))
        .border_1()
        .border_color(if invalid {
            colors.danger_border
        } else {
            colors.control_border
        })
        .bg(colors.layer2)
        .when(focused, |frame| {
            frame
                .border_color(colors.accent_border)
                .shadow(design::focus_shadow(cx))
        })
        .child(field)
        .when(unit, |frame| {
            frame.child(
                design::caption()
                    .pr(px(6.))
                    .text_color(colors.tertiary)
                    .child("%"),
            )
        })
        .into_any_element()
}

fn compression_slider(
    state: &Entity<SliderState>,
    id: &'static str,
    label: &str,
    focus: &FocusHandle,
    disabled: bool,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let colors = design::colors(cx);
    let dark = colors.background.l < 0.5;
    let track_color = gpui::rgb(if dark { 0x3b3b3b } else { 0xefefef });
    let track_border = gpui::rgb(if dark { 0x555555 } else { 0xd6d6d6 });
    let percentage = state.read(cx).percentage().end;
    let outline_focus = focus.clone();
    let outline_color: gpui::Hsla = gpui::rgb(if dark { 0xeeeeee } else { 0xe59700 }).into();
    let track_focus = focus.clone();
    let thumb_focus = focus.clone();
    let thumb = SliderThumb::new(state)
        .disabled(disabled)
        .absolute()
        .left(relative(percentage))
        .ml(px(-SLIDER_THUMB_SIZE / 2.))
        .top(px((SLIDER_TRACK_HEIGHT - SLIDER_THUMB_SIZE) / 2.))
        .size(px(SLIDER_THUMB_SIZE))
        .rounded(px(999.))
        .bg(colors.accent)
        .when(!disabled, |thumb| {
            thumb
                .cursor_pointer()
                .hover(|style| style.bg(colors.accent_hover))
                .capture_any_mouse_down(move |event, window, cx| {
                    if event.button == MouseButton::Left {
                        thumb_focus.focus(window, cx);
                    }
                })
        });
    div()
        .id(id)
        .test_support()
        .relative()
        .w_full()
        .h(px(20.))
        .when(disabled, |range| range.opacity(0.4).cursor_not_allowed())
        .child(
            gpui::canvas(
                |bounds, _, _| bounds,
                move |_, bounds, window, _| {
                    if !disabled
                        && outline_focus.is_focused(window)
                        && window.last_input_was_keyboard()
                    {
                        // The UA focus outline surrounds the 16px range, not its thumb.
                        window.paint_quad(
                            gpui::outline(
                                bounds.dilate(px(0.8)),
                                outline_color,
                                gpui::BorderStyle::default(),
                            )
                            .border_widths(px(0.8))
                            .corner_radii(px(2.)),
                        );
                    }
                },
            )
            .absolute()
            .left(px(2.))
            .top(px(2.))
            .w_full()
            .h(px(16.)),
        )
        .child(
            Slider::new(state)
                .horizontal()
                .disabled(disabled)
                .accessibility_label(label.to_owned())
                .when(!disabled || focus.is_focused(window), |slider| {
                    slider.track_focus(&focus.clone().tab_stop(!disabled))
                })
                .flex()
                .items_center()
                .w_full()
                .h(px(16.))
                .m(px(2.))
                .child(
                    SliderTrack::new(state)
                        .disabled(disabled)
                        .relative()
                        .flex()
                        .items_center()
                        .w_full()
                        .h(px(16.))
                        .px(px(SLIDER_THUMB_SIZE / 2.))
                        .when(!disabled, |track| {
                            track.cursor_pointer().capture_any_mouse_down(
                                move |event, window, cx| {
                                    if event.button == MouseButton::Left {
                                        track_focus.focus(window, cx);
                                    }
                                },
                            )
                        })
                        .child(
                            // Indicator records the entire thumb-center travel.
                            // Shrinking it to the fill would corrupt pointer mapping.
                            SliderIndicator::new(state)
                                .relative()
                                .w_full()
                                .h(px(SLIDER_TRACK_HEIGHT))
                                .rounded(px(999.))
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(-SLIDER_THUMB_SIZE / 2.))
                                        .right(px(-SLIDER_THUMB_SIZE / 2.))
                                        .top(px(0.))
                                        .h_full()
                                        .rounded(px(999.))
                                        .bg(track_color),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(-SLIDER_THUMB_SIZE / 2.))
                                        .right(relative(1. - percentage))
                                        .top(px(0.))
                                        .h_full()
                                        .rounded(px(999.))
                                        .bg(colors.accent),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(-SLIDER_THUMB_SIZE / 2.))
                                        .right(px(-SLIDER_THUMB_SIZE / 2.))
                                        .top(px(0.))
                                        .h_full()
                                        .rounded(px(999.))
                                        .border_1()
                                        .border_color(track_border),
                                )
                                .child(thumb),
                        ),
                ),
        )
        .into_any_element()
}

fn radio_index_for_key(key: &str, index: usize, count: usize) -> Option<usize> {
    match key {
        "right" | "down" => Some((index + 1) % count),
        "left" | "up" => Some((index + count - 1) % count),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}

fn preset_parameters_match(left: &Settings, right: &Settings) -> bool {
    left.image_quality == right.image_quality
        && left.max_image_size_percent == right.max_image_size_percent
        && left.optimize_images == right.optimize_images
        && left.compress_streams == right.compress_streams
        && left.strip_metadata == right.strip_metadata
        && left.grayscale == right.grayscale
        && left.bilevel_codec == right.bilevel_codec
        && left.subset_fonts == right.subset_fonts
        && left.cmyk_conversion == right.cmyk_conversion
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::quick_profile_view::QuickProfilePaths, test_support};
    use gpui::{
        AnyWindowHandle, Bounds, ElementId, Modifiers, MouseDownEvent, MouseMoveEvent,
        MouseUpEvent, Pixels, PlatformInput, Point, TestAppContext, WindowBounds, WindowOptions,
        point, size,
    };
    use gpui_component::{TitleBar, input::SelectAll};
    use gpui_kit::base::{slider::SliderValue, test_support as elements};

    fn open_settings(
        cx: &mut TestAppContext,
        width: f32,
        height: f32,
    ) -> (AnyWindowHandle, Entity<AppView>, tempfile::TempDir) {
        let directory = tempfile::tempdir().unwrap();
        let paths = QuickProfilePaths {
            profile: directory.path().join("quick-profile.json"),
            presets: directory.path().join("preset-user-config.json"),
        };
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
        let (window, view) = cx.foreground_executor().block_test(task).unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            view.update(cx, |view, _| view.quick_profile_paths = Some(paths));
        });
        test_support::click(cx, window, "settings-toggle");
        for _ in 0..1_000 {
            cx.run_until_parked();
            if cx.update(|cx| {
                view.read(cx)
                    .quick_profile
                    .as_ref()
                    .is_some_and(|panel| !panel.read(cx).is_busy())
            }) {
                return (window, view, directory);
            }
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(10));
        }
        panic!("settings fixture did not finish loading");
    }

    fn bounds(
        cx: &mut TestAppContext,
        window: AnyWindowHandle,
        id: &'static str,
    ) -> Bounds<Pixels> {
        cx.update_window(window, |_, window, cx| {
            test_support::render_frame(window, cx);
            elements::find(window, &[], &ElementId::from(id))
                .unwrap_or_else(|| panic!("missing {id}: {}", elements::registered_paths(window)))
                .bounds()
        })
        .unwrap()
    }

    fn type_number(
        cx: &mut TestAppContext,
        window: AnyWindowHandle,
        id: &'static str,
        value: &str,
    ) {
        test_support::click(cx, window, id);
        cx.dispatch_action(window, SelectAll);
        cx.simulate_input(window, value);
    }

    fn pointer(window: &mut Window, position: Point<Pixels>, down: bool, cx: &mut App) {
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers: Modifiers::default(),
            }),
            cx,
        );
        if down {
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
        } else {
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position,
                    modifiers: Modifiers::default(),
                    click_count: 1,
                }),
                cx,
            );
        }
    }

    fn point_on_range(state: &SliderState, fraction: f32) -> Point<Pixels> {
        let bounds = state.bounds();
        point(
            bounds.origin.x + bounds.size.width * fraction,
            bounds.center().y,
        )
    }

    fn click_range(
        cx: &mut TestAppContext,
        window: AnyWindowHandle,
        slider: &Entity<SliderState>,
        fraction: f32,
    ) {
        cx.update_window(window, |_, window, cx| {
            test_support::render_frame(window, cx);
            let position = point_on_range(slider.read(cx), fraction);
            pointer(window, position, true, cx);
            pointer(window, position, false, cx);
            test_support::render_frame(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }

    #[test]
    fn tall_window_geometry_matches_the_legacy_media_query() {
        let regular = SettingsGeometry::for_viewport(1200., 899.);
        assert_eq!(regular.dock_gap, 8.);
        assert_eq!(regular.preset_height, 46.);
        assert_eq!(regular.slider_padding_x, 14.);
        assert_eq!(regular.slider_padding_y, 12.);
        assert_eq!(regular.slider_row_height(), 82.);
        assert_eq!(regular.advanced_gap, 12.);
        assert_eq!(regular.natural_compression_height(), 548.);

        let tall = SettingsGeometry::for_viewport(1200., 900.);
        assert_eq!(tall.dock_gap, 12.);
        assert_eq!(tall.preset_height, 54.);
        assert_eq!(tall.slider_padding_x, 16.);
        assert_eq!(tall.slider_padding_y, 14.);
        assert_eq!(tall.slider_row_height(), 86.);
        assert_eq!(tall.advanced_gap, 16.);
        assert_eq!(tall.natural_compression_height(), 576.);
    }

    #[test]
    fn width_breakpoints_preserve_the_original_column_counts() {
        let wide = SettingsGeometry::for_viewport(1081., 820.);
        assert!(!wide.stacked && !wide.compact_header);
        assert_eq!((wide.preset_columns, wide.toggle_columns), (4, 2));

        let compact = SettingsGeometry::for_viewport(1080., 820.);
        assert!(compact.compact_header && !compact.stacked);
        assert_eq!((compact.preset_columns, compact.toggle_columns), (2, 1));
        assert!(!SettingsGeometry::for_viewport(981., 820.).stacked);
        assert!(SettingsGeometry::for_viewport(980., 820.).stacked);
        assert_eq!(
            SettingsGeometry::for_viewport(980., 820.).natural_compression_height(),
            754.
        );
        assert_eq!(SettingsGeometry::for_viewport(768., 820.).preset_columns, 1);
        assert!(!SettingsGeometry::for_viewport(721., 820.).appearance_stacked);
        assert!(SettingsGeometry::for_viewport(720., 820.).appearance_stacked);
    }

    #[test]
    fn radio_keys_wrap_and_leave_button_activation_to_the_primitive() {
        for count in [
            PRESET_OPTIONS.len(),
            THEME_OPTIONS.len(),
            LOCALE_OPTIONS.len(),
        ] {
            assert_eq!(radio_index_for_key("right", count - 1, count), Some(0));
            assert_eq!(radio_index_for_key("down", count - 1, count), Some(0));
            assert_eq!(radio_index_for_key("left", 0, count), Some(count - 1));
            assert_eq!(radio_index_for_key("up", 0, count), Some(count - 1));
            assert_eq!(radio_index_for_key("home", count - 1, count), Some(0));
            assert_eq!(radio_index_for_key("end", 0, count), Some(count - 1));
            for key in ["enter", "space", "tab", "a"] {
                assert_eq!(radio_index_for_key(key, 0, count), None);
            }
        }
    }

    #[test]
    fn slider_fill_uses_the_state_range_not_value_divided_by_one_hundred() {
        let quality = SliderState::new()
            .min(1.)
            .max(100.)
            .step(1.)
            .default_value(60.);
        let percent = SliderState::new()
            .min(5.)
            .max(100.)
            .step(1.)
            .default_value(68.);
        assert!((quality.percentage().end - 59. / 99.).abs() < f32::EPSILON);
        assert!((percent.percentage().end - 63. / 95.).abs() < f32::EPSILON);
        assert_eq!(SLIDER_TRACK_HEIGHT, 8.);
        assert_eq!(SLIDER_THUMB_SIZE, 16.);
        assert_eq!((SLIDER_TRACK_HEIGHT - SLIDER_THUMB_SIZE) / 2., -4.);
    }

    #[test]
    fn reset_comparison_covers_the_entire_saved_recipe() {
        let defaults = Settings::default();
        let changes: [fn(&mut Settings); 9] = [
            |settings| settings.image_quality += 1,
            |settings| settings.max_image_size_percent += 1,
            |settings| settings.optimize_images = !settings.optimize_images,
            |settings| settings.compress_streams = !settings.compress_streams,
            |settings| settings.strip_metadata = !settings.strip_metadata,
            |settings| settings.grayscale = !settings.grayscale,
            |settings| settings.bilevel_codec = pdf_core::BilevelCodec::Jpeg,
            |settings| settings.subset_fonts = !settings.subset_fonts,
            |settings| settings.cmyk_conversion = !settings.cmyk_conversion,
        ];
        for change in changes {
            let mut changed = defaults.clone();
            change(&mut changed);
            assert!(!preset_parameters_match(&defaults, &changed));
        }
    }

    #[test]
    fn reset_comparison_ignores_fields_outside_the_preset_recipe() {
        let defaults = Settings::default();
        let changed = Settings {
            preset: Preset::Custom,
            reference_max_image_edge_px: Some(2400),
            output_dir: Some("/tmp/compressed-pdfs".to_owned()),
            target_file_size_mb: Some(2.),
            ..defaults
        };
        assert!(preset_parameters_match(&defaults, &changed));
    }

    #[gpui::test]
    fn real_layout_keeps_the_first_quick_card_natural_and_last_cards_stretched(
        cx: &mut TestAppContext,
    ) {
        let (short, _, _short_directory) = open_settings(cx, 1280., 1000.);
        let (tall, _, _tall_directory) = open_settings(cx, 1280., 1100.);
        for window in [short, tall] {
            let heading = bounds(cx, window, "settings-heading");
            let appearance = bounds(cx, window, "appearance-card");
            let compression = bounds(cx, window, "compression-settings-card");
            let quick = bounds(cx, window, "quick-profile-panel");
            let updates = bounds(cx, window, "updates-panel");
            let theme = bounds(cx, window, "theme-options");
            let language = bounds(cx, window, "locale-options");
            assert_eq!(heading.size.height, px(28.));
            assert_eq!(appearance.origin.x, heading.origin.x);
            assert_eq!(appearance.size.width, heading.size.width);
            assert_eq!(theme.size.width, language.size.width);
            assert_eq!(language.origin.x - theme.right(), px(16.));
            assert_eq!(compression.origin.y, quick.origin.y);
            assert_eq!(compression.size.width, quick.size.width);
            assert_eq!(quick.origin.x - compression.right(), px(16.));
            assert_eq!(updates.origin.y - quick.bottom(), px(16.));
            assert_eq!(compression.bottom(), updates.bottom());
            assert_eq!(
                bounds(cx, window, "quality-input-frame").size.height,
                px(28.)
            );
            assert_eq!(bounds(cx, window, "quality-input").size.height, px(20.));
            assert_eq!(
                bounds(cx, window, "optimize-images").size,
                size(px(38.), px(22.))
            );
        }
        assert_eq!(
            bounds(cx, short, "quick-profile-panel").size.height,
            bounds(cx, tall, "quick-profile-panel").size.height,
            "only the last card in each column may grow with the viewport",
        );
        for id in ["compression-settings-card", "updates-panel"] {
            assert_eq!(
                bounds(cx, tall, id).size.height - bounds(cx, short, id).size.height,
                px(100.),
            );
        }
    }

    #[gpui::test]
    fn actual_preset_buttons_click_and_keyboard_wrap_with_radio_focus(cx: &mut TestAppContext) {
        let (window, view, _directory) = open_settings(cx, 1280., 1000.);
        for (id, preset, quality, percent) in [
            ("preset-maximum", Preset::Maximum, 46, 52),
            ("preset-conservative", Preset::Conservative, 72, 84),
            ("preset-balanced", Preset::Balanced, 60, 68),
            ("preset-custom", Preset::Custom, 46, 52),
        ] {
            test_support::click(cx, window, id);
            cx.update(|cx| {
                let view = view.read(cx);
                let settings = view.selected_settings();
                assert_eq!(settings.preset, preset);
                assert_eq!(settings.image_quality, quality);
                assert_eq!(settings.max_image_size_percent, percent);
                assert_eq!(
                    view.quality_input.read(cx).value().as_ref(),
                    quality.to_string()
                );
                assert_eq!(
                    view.percent_input.read(cx).value().as_ref(),
                    percent.to_string()
                );
            });
        }
        for (key, preset, id) in [
            ("right", Preset::Conservative, "preset-conservative"),
            ("left", Preset::Custom, "preset-custom"),
            ("home", Preset::Conservative, "preset-conservative"),
            ("down", Preset::Balanced, "preset-balanced"),
            ("up", Preset::Conservative, "preset-conservative"),
            ("end", Preset::Custom, "preset-custom"),
        ] {
            test_support::press_key(cx, window, key);
            cx.update_window(window, |_, window, cx| {
                test_support::render_frame(window, cx);
                assert_eq!(view.read(cx).selected_settings().preset, preset);
                let selected = elements::find(window, &[], &ElementId::from(id)).unwrap();
                assert_eq!(selected.checked(), Some(true));
                assert_eq!(selected.focused(), Some(true));
            })
            .unwrap();
        }
        cx.update_window(window, |_, window, cx| {
            let focus = view.read(cx).control_focus["preset-balanced"].clone();
            focus.focus(window, cx);
        })
        .unwrap();
        test_support::press_key(cx, window, "enter");
        cx.update(|cx| assert_eq!(view.read(cx).selected_settings().preset, Preset::Balanced));
        cx.update_window(window, |_, window, cx| {
            let focus = view.read(cx).control_focus["preset-maximum"].clone();
            focus.focus(window, cx);
        })
        .unwrap();
        test_support::press_key(cx, window, "space");
        cx.update(|cx| assert_eq!(view.read(cx).selected_settings().preset, Preset::Maximum));
    }

    #[gpui::test]
    fn advanced_button_and_five_switches_use_real_clicks_and_native_keys(cx: &mut TestAppContext) {
        let (window, view, _directory) = open_settings(cx, 1280., 1000.);
        test_support::click(cx, window, "advanced-toggle");
        cx.update(|cx| assert!(!view.read(cx).advanced_open));
        test_support::press_key(cx, window, "space");
        cx.update(|cx| assert!(view.read(cx).advanced_open));
        test_support::press_key(cx, window, "enter");
        cx.update(|cx| assert!(!view.read(cx).advanced_open));
        test_support::press_key(cx, window, "enter");
        for (id, chip, value) in [
            (
                "optimize-images",
                "optimize-images-chip",
                (|s: &Settings| s.optimize_images) as fn(&Settings) -> bool,
            ),
            (
                "compress-streams",
                "compress-streams-chip",
                (|s: &Settings| s.compress_streams) as fn(&Settings) -> bool,
            ),
            (
                "strip-metadata",
                "strip-metadata-chip",
                (|s: &Settings| s.strip_metadata) as fn(&Settings) -> bool,
            ),
            (
                "subset-fonts",
                "subset-fonts-chip",
                (|s: &Settings| s.subset_fonts) as fn(&Settings) -> bool,
            ),
            (
                "cmyk-conversion",
                "cmyk-conversion-chip",
                (|s: &Settings| s.cmyk_conversion) as fn(&Settings) -> bool,
            ),
        ] {
            let initial = cx.update(|cx| value(&view.read(cx).selected_settings()));
            test_support::click(cx, window, id);
            cx.update(|cx| assert_eq!(value(&view.read(cx).selected_settings()), !initial));
            test_support::click(cx, window, chip);
            cx.update(|cx| assert_eq!(value(&view.read(cx).selected_settings()), initial));
            test_support::click(cx, window, id);
            test_support::press_key(cx, window, "space");
            cx.update(|cx| assert_eq!(value(&view.read(cx).selected_settings()), initial));
            test_support::press_key(cx, window, "enter");
            cx.update(|cx| assert_eq!(value(&view.read(cx).selected_settings()), !initial));
        }
        cx.update_window(window, |_, window, cx| {
            test_support::render_frame(window, cx);
            assert_eq!(
                elements::find(window, &[], &ElementId::from("cmyk-build-capability-note"))
                    .is_some(),
                !cfg!(feature = "cmyk-cms"),
            );
            assert!(elements::find(window, &[], &ElementId::from("grayscale")).is_none());
        })
        .unwrap();
    }

    #[gpui::test]
    fn number_controls_commit_on_enter_or_blur_without_clobbering_drafts(cx: &mut TestAppContext) {
        let (window, view, _directory) = open_settings(cx, 1280., 1000.);
        // TestWindow starts inactive; GPUI suppresses both native focus events
        // and InputEvent::Blur until the platform reports window activation.
        cx.update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        cx.run_until_parked();
        cx.update_window(window, |_, window, _| {
            assert!(
                window.is_window_active(),
                "numeric blur needs an active window"
            );
        })
        .unwrap();
        type_number(cx, window, "quality-input", "7");
        cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.selected_settings().image_quality, 60);
            assert_eq!(view.quality_input.read(cx).value().as_ref(), "7");
        });
        cx.simulate_input(window, "2");
        test_support::press_key(cx, window, "enter");
        cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.selected_settings().image_quality, 72);
            assert_eq!(
                view.quality_slider.read(cx).value(),
                SliderValue::Single(72.)
            );
            assert!(!view.quality_invalid);
        });
        type_number(cx, window, "quality-input", " 0073 ");
        test_support::press_key(cx, window, "enter");
        cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.selected_settings().image_quality, 73);
            assert_eq!(view.quality_input.read(cx).value().as_ref(), " 0073 ");
        });
        for invalid in ["0", "101", "72.5", "unfinished"] {
            type_number(cx, window, "quality-input", invalid);
            test_support::press_key(cx, window, "enter");
            cx.update(|cx| {
                let view = view.read(cx);
                assert!(view.quality_invalid);
                assert_eq!(view.selected_settings().image_quality, 73);
                assert_eq!(view.quality_input.read(cx).value().as_ref(), "73");
            });
        }
        type_number(cx, window, "quality-input", "74");
        cx.update(|cx| assert!(!view.read(cx).quality_invalid));
        type_number(cx, window, "percent-input", "4");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            let view = view.read(cx);
            assert!(
                view.percent_input
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window),
                "percent editor not focused; quality={:?}, percent={:?}",
                view.quality_input.read(cx).value(),
                view.percent_input.read(cx).value()
            );
        })
        .unwrap();
        cx.update(|cx| assert_eq!(view.read(cx).selected_settings().image_quality, 74));
        test_support::press_key(cx, window, "enter");
        cx.update(|cx| {
            let view = view.read(cx);
            assert!(view.percent_invalid);
            assert_eq!(view.selected_settings().max_image_size_percent, 68);
            assert_eq!(view.percent_input.read(cx).value().as_ref(), "68");
        });
        type_number(cx, window, "percent-input", "0057");
        cx.update(|cx| assert!(!view.read(cx).percent_invalid));
        test_support::click(cx, window, "quality-input");
        cx.run_until_parked();
        cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.selected_settings().max_image_size_percent, 57);
            assert_eq!(view.percent_input.read(cx).value().as_ref(), "0057");
            assert_eq!(
                view.percent_slider.read(cx).value(),
                SliderValue::Single(57.)
            );
        });
    }

    #[gpui::test]
    fn sliders_use_real_track_clicks_drag_and_keyboard_to_sync_both_numbers(
        cx: &mut TestAppContext,
    ) {
        let (window, view, _directory) = open_settings(cx, 1280., 1000.);
        let (quality, percent) = cx.update(|cx| {
            let view = view.read(cx);
            (view.quality_slider.clone(), view.percent_slider.clone())
        });
        for (slider, field, values) in [
            (&quality, "quality", [(1., 100), (0., 1), (0.5, 51)]),
            (&percent, "size-percent", [(1., 100), (0., 5), (0.5, 53)]),
        ] {
            for (fraction, expected) in values {
                click_range(cx, window, slider, fraction);
                cx.update(|cx| {
                    let view = view.read(cx);
                    let (value, input) = if field == "quality" {
                        (
                            u16::from(view.selected_settings().image_quality),
                            &view.quality_input,
                        )
                    } else {
                        (
                            view.selected_settings().max_image_size_percent,
                            &view.percent_input,
                        )
                    };
                    assert_eq!(value, expected);
                    assert_eq!(input.read(cx).value().as_ref(), expected.to_string());
                });
            }
        }
        click_range(cx, window, &quality, 0.5);
        cx.update_window(window, |_, window, cx| {
            test_support::render_frame(window, cx);
            let start = point_on_range(quality.read(cx), quality.read(cx).percentage().end);
            let end = point_on_range(quality.read(cx), 0.75);
            pointer(window, start, true, cx);
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: end,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
            test_support::render_frame(window, cx);
            pointer(window, end, false, cx);
            test_support::render_frame(window, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(view.read(cx).selected_settings().image_quality, 75));
        for (key, expected) in [
            ("right", 76),
            ("left", 75),
            ("home", 1),
            ("pageup", 11),
            ("end", 100),
            ("down", 99),
            ("up", 100),
            ("pagedown", 90),
        ] {
            test_support::press_key(cx, window, key);
            cx.run_until_parked();
            cx.update(|cx| {
                let view = view.read(cx);
                assert_eq!(view.selected_settings().image_quality, expected);
                assert_eq!(
                    view.quality_input.read(cx).value().as_ref(),
                    expected.to_string()
                );
            });
        }
        click_range(cx, window, &percent, 0.5);
        test_support::press_key(cx, window, "home");
        test_support::press_key(cx, window, "right");
        cx.run_until_parked();
        cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.selected_settings().max_image_size_percent, 6);
            assert_eq!(view.percent_input.read(cx).value().as_ref(), "6");
        });
    }

    #[gpui::test]
    fn disabled_controls_cannot_mutate_or_persist_during_compression(cx: &mut TestAppContext) {
        let (window, view, directory) = open_settings(cx, 1280., 1000.);
        type_number(cx, window, "quality-input", "73");
        test_support::press_key(cx, window, "enter");
        let quality = cx.update(|cx| view.read(cx).quality_slider.clone());
        click_range(cx, window, &quality, 0.5);
        let before = cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.queue.compression_running = true;
                cx.notify();
                view.selected_settings()
            })
        });
        test_support::press_key(cx, window, "home");
        click_range(cx, window, &quality, 1.);
        for id in [
            "preset-maximum",
            "advanced-toggle",
            "optimize-images",
            "optimize-images-chip",
            "save-preset-defaults",
            "reset-preset-defaults",
        ] {
            test_support::click(cx, window, id);
        }
        type_number(cx, window, "quality-input", "99");
        test_support::press_key(cx, window, "enter");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            test_support::render_frame(window, cx);
            assert_eq!(
                elements::find(window, &[], &ElementId::from("reset-preset-defaults"))
                    .unwrap()
                    .disabled(),
                Some(true)
            );
            assert_eq!(
                elements::find(window, &[], &ElementId::from("save-preset-defaults"))
                    .unwrap()
                    .disabled(),
                Some(true)
            );
        })
        .unwrap();
        cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.selected_settings(), before);
            assert_eq!(
                view.quality_input.read(cx).value().as_ref(),
                before.image_quality.to_string()
            );
            assert!(view.advanced_open);
            assert!(!view.preset_saving);
        });
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[gpui::test]
    fn preset_save_refreshes_quick_profile_and_corrupt_load_disables_save_until_reset(
        cx: &mut TestAppContext,
    ) {
        let (window, view, directory) = open_settings(cx, 1280., 1000.);
        let presets_path = directory.path().join("preset-user-config.json");
        let quick_path = directory.path().join("quick-profile.json");
        // Saving a preset in the left card refreshes the cached right QuickProfileView.
        type_number(cx, window, "quality-input", "41");
        test_support::press_key(cx, window, "enter");
        test_support::click(cx, window, "save-preset-defaults");
        cx.run_until_parked();
        test_support::click(cx, window, "quick-save");
        cx.run_until_parked();
        assert_eq!(
            pdf_core::quick_profile::read_quick_profile_at(&quick_path)
                .unwrap()
                .image_quality,
            Some(41)
        );

        // When preset load failed, Save preset is disabled while Reset defaults stays enabled.
        std::fs::write(&presets_path, b"{ corrupt json").unwrap();
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.presets_load_failed = true;
                view.queue.presets = crate::app::presets::Presets::default();
                view.queue.draft_settings = Settings::default();
                cx.notify();
            })
        });
        cx.update_window(window, |_, window, cx| {
            test_support::render_frame(window, cx);
            assert_eq!(
                elements::find(window, &[], &ElementId::from("save-preset-defaults"))
                    .unwrap()
                    .disabled(),
                Some(true)
            );
            assert_ne!(
                elements::find(window, &[], &ElementId::from("reset-preset-defaults"))
                    .unwrap()
                    .disabled(),
                Some(true)
            );
        })
        .unwrap();
        test_support::click(cx, window, "save-preset-defaults");
        cx.run_until_parked();
        assert_eq!(std::fs::read(&presets_path).unwrap(), b"{ corrupt json");

        test_support::click(cx, window, "reset-preset-defaults");
        cx.run_until_parked();
        cx.update(|cx| assert!(!view.read(cx).presets_load_failed));
        assert!(pdf_core::preset_config::read_preset_config_at(&presets_path).is_ok());
    }
}
