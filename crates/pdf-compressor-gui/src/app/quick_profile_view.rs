//! Independent editor for the profile consumed by file-manager actions and CLI quick mode.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, Subscription, Window,
    px,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::popover::Popover;
use gpui_component::{FocusableExt, h_flex, v_flex};
use gpui_kit::base::Button;
use gpui_kit::base::TestSupportExt as _;
use pdf_core::{AppError, models::QuickProfilePayload, preset_config, quick_profile};

use super::{
    locale::{self, Text},
    messages,
    notices::{Notice, NoticeContext, NoticeTone},
    presets::Presets,
    quick_profile::{ColorMode, QuickProfileSettings, TargetUnit},
    settings::Preset,
    toasts::Toasts,
    view::{
        copy, design,
        primitives::{self, ButtonKind, Glyph},
    },
};

#[derive(Clone)]
pub struct QuickProfilePaths {
    pub profile: PathBuf,
    pub presets: PathBuf,
}

impl QuickProfilePaths {
    fn resolve() -> Result<Self, AppError> {
        Ok(Self {
            profile: quick_profile::default_quick_profile_path()?,
            presets: preset_config::resolve_preset_config_path()?,
        })
    }
}

#[derive(Debug, Clone)]
pub enum QuickProfileEvent {
    Notice(Notice),
}

pub struct QuickProfileView {
    settings: QuickProfileSettings,
    presets: Presets,
    paths: Option<QuickProfilePaths>,
    target_input: Entity<InputState>,
    committed_target_size: String,
    target_invalid: bool,
    unit_menu_open: bool,
    unit_menu_index: usize,
    unit_menu_focus: FocusHandle,
    unit_trigger_focus: FocusHandle,
    loading: bool,
    saving: bool,
    load_failed: bool,
    toasts: Toasts,
    _subscriptions: Vec<Subscription>,
}

impl QuickProfileView {
    pub fn build(
        window: &mut Window,
        cx: &mut App,
        paths: Option<QuickProfilePaths>,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let presets = Presets::default();
            let settings =
                QuickProfileSettings::from_payload(&QuickProfilePayload::default(), &presets);
            let target_input = cx
                .new(|cx| InputState::new(window, cx).default_value(settings.target_size.clone()));
            let subscription = cx.subscribe_in(
                &target_input,
                window,
                |this: &mut Self, input, event, window, cx| {
                    match event {
                        InputEvent::Change => {
                            this.settings.target_size = input.read(cx).value().to_string();
                            this.target_invalid = false;
                        }
                        InputEvent::Blur | InputEvent::PressEnter { .. } => {
                            this.commit_target_input(window, cx);
                        }
                        InputEvent::Focus => {}
                    }
                    cx.notify();
                },
            );
            let mut view = Self {
                committed_target_size: settings.target_size.clone(),
                target_invalid: false,
                settings,
                presets,
                paths,
                target_input,
                unit_menu_open: false,
                unit_menu_index: 1,
                unit_menu_focus: cx.focus_handle(),
                unit_trigger_focus: cx.focus_handle(),
                loading: false,
                saving: false,
                load_failed: false,
                toasts: Toasts::default(),
                _subscriptions: vec![subscription],
            };
            view.load(window, cx);
            view
        })
    }

    pub fn is_busy(&self) -> bool {
        self.loading || self.saving
    }

    #[cfg(test)]
    pub(super) fn set_saving_for_visual(&mut self, saving: bool, cx: &mut Context<'_, Self>) {
        self.saving = saving;
        if saving {
            self.unit_menu_open = false;
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn is_saving_for_visual(&self) -> bool {
        self.saving
    }

    #[cfg(test)]
    pub(super) fn is_unit_menu_open_for_visual(&self) -> bool {
        self.unit_menu_open
    }

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.load(window, cx);
    }

    pub fn sync_presets(
        &mut self,
        presets: Presets,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.load_failed && !self.is_busy() {
            self.load(window, cx);
            return;
        }
        self.presets = presets;
        cx.notify();
    }

    fn sync_input(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.target_input.update(cx, |input, cx| {
            input.set_value(self.settings.target_size.clone(), window, cx);
        });
    }

    fn commit_target_input(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.is_busy() || self.load_failed || !self.settings.target_mode {
            return;
        }
        let raw = self.target_input.read(cx).value().to_string();
        // A restored display must keep the error through Enter followed by Blur.
        // Programmatic updates emit no Change, so different text still needs validation.
        if self.target_invalid && raw == self.committed_target_size {
            return;
        }
        self.settings.target_size = raw;
        if self.settings.to_payload(&self.presets).is_ok() {
            // Keep the exact valid spelling and precision, not a rounded label.
            self.committed_target_size = self.settings.target_size.clone();
        } else {
            // set_value emits no Change: the restored valid display must not
            // clear the error or enable saving on a subsequent Enter/Blur.
            self.target_invalid = true;
            self.settings.target_size = self.committed_target_size.clone();
            self.sync_input(window, cx);
        }
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.is_busy() {
            return;
        }
        self.loading = true;
        self.unit_menu_open = false;
        self.toasts = Toasts::default();
        let paths = self.paths.clone();
        let window = window.window_handle();
        cx.spawn(async move |this, cx| {
            let (paths, result) = cx
                .background_executor()
                .spawn(async move {
                    let paths = match paths.map(Ok).unwrap_or_else(QuickProfilePaths::resolve) {
                        Ok(paths) => paths,
                        Err(error) => return (None, Err(error)),
                    };
                    let result = (|| {
                        let presets = Presets::from_payload(preset_config::read_preset_config_at(
                            &paths.presets,
                        )?);
                        let payload = quick_profile::read_quick_profile_at(&paths.profile)?;
                        Ok((presets, payload))
                    })();
                    (Some(paths), result)
                })
                .await;
            let _ = cx.update_window(window, |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.paths = paths;
                    this.loading = false;
                    this.load_failed = result.is_err();
                    match result {
                        Ok((presets, payload)) => {
                            this.settings = QuickProfileSettings::from_payload(&payload, &presets);
                            this.presets = presets;
                            this.committed_target_size = this.settings.target_size.clone();
                            this.target_invalid = this.settings.to_payload(&this.presets).is_err();
                            this.sync_input(window, cx);
                        }
                        Err(error) => this.push_error(error, NoticeContext::QuickLoad, cx),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    fn choose_preset(&mut self, preset: Preset, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.is_busy() || self.load_failed {
            return;
        }
        self.unit_menu_open = false;
        self.commit_target_input(window, cx);
        self.settings.select_preset(preset, &self.presets);
        self.settings.target_size = self.committed_target_size.clone();
        self.target_invalid = false;
        self.sync_input(window, cx);
        cx.notify();
    }

    fn choose_unit(&mut self, unit: TargetUnit, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.is_busy() || self.load_failed {
            return;
        }
        self.unit_menu_open = false;
        // InputState::set_value does not emit Change; convert the current raw
        // control value exactly once, and keep it untouched on validation failure.
        self.settings.target_size = self.target_input.read(cx).value().to_string();
        if self.settings.set_target_unit(unit).is_ok() {
            self.committed_target_size = self.settings.target_size.clone();
            self.target_invalid = false;
            self.sync_input(window, cx);
        }
        cx.notify();
    }

    fn push_notice(&mut self, notice: Notice, cx: &mut Context<'_, Self>) {
        self.toasts.push(notice.clone());
        cx.emit(QuickProfileEvent::Notice(notice));
    }

    fn push_error(&mut self, error: AppError, context: NoticeContext, cx: &mut Context<'_, Self>) {
        self.push_notice(Notice::from(error).with_context(context), cx);
    }

    fn set_unit_menu_open(&mut self, open: bool, cx: &mut Context<'_, Self>) {
        if open && (self.is_busy() || self.load_failed) {
            return;
        }
        self.unit_menu_open = open;
        if open {
            self.unit_menu_index = [TargetUnit::Kb, TargetUnit::Mb, TargetUnit::Gb]
                .iter()
                .position(|unit| *unit == self.settings.target_unit)
                .unwrap_or(1);
        }
        cx.notify();
    }

    fn unit_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.unit_menu_open || self.is_busy() || self.load_failed {
            return;
        }
        match event.keystroke.key.as_str() {
            "down" => self.unit_menu_index = (self.unit_menu_index + 1).min(2),
            "up" => self.unit_menu_index = self.unit_menu_index.saturating_sub(1),
            "enter" | "space" => {
                let unit = [TargetUnit::Kb, TargetUnit::Mb, TargetUnit::Gb][self.unit_menu_index];
                self.choose_unit(unit, window, cx);
            }
            "escape" => self.unit_menu_open = false,
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn save(&mut self, reset: bool, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.is_busy() || (!reset && (self.load_failed || self.target_invalid)) {
            return;
        }
        let Some(paths) = self.paths.clone() else {
            return;
        };
        let payload = if reset {
            QuickProfilePayload::default()
        } else {
            // Read the actual control too: programmatic InputState::set_value
            // intentionally does not emit a Change event.
            self.settings.target_size = self.target_input.read(cx).value().to_string();
            let Ok(payload) = self.settings.to_payload(&self.presets) else {
                cx.notify();
                return;
            };
            payload
        };
        self.saving = true;
        self.unit_menu_open = false;
        let window = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { quick_profile::write_quick_profile_at(&paths.profile, &payload) },
                )
                .await;
            let _ = cx.update_window(window, |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.saving = false;
                    match result {
                        Ok(()) => {
                            if reset {
                                // Re-read the presets as well: a corrupt preset
                                // file must not become a successful default load.
                                this.load(window, cx);
                            }
                            this.push_notice(
                                Notice::local(
                                    if reset { "quick:reset" } else { "quick:saved" },
                                    NoticeTone::Success,
                                ),
                                cx,
                            );
                        }
                        Err(error) => this.push_error(error, NoticeContext::QuickSave, cx),
                    }
                    cx.notify();
                })
            });
        })
        .detach();
        cx.notify();
    }

    fn render_unit_select(
        &self,
        height: f32,
        locked: bool,
        cx: &mut Context<'_, Self>,
    ) -> gpui::AnyElement {
        let colors = design::colors(cx);
        let trigger = Button::new("quick-unit-menu")
            .disabled(locked)
            .accessibility_label(copy::text("settings.targetSizeUnit"))
            .aria_expanded(self.unit_menu_open)
            .font(design::font(FontWeight::NORMAL))
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(colors.primary)
            .flex_shrink_0()
            .when(locked, |button| button.opacity(0.5).cursor_not_allowed())
            .when(!locked, |button| button.cursor_pointer())
            .focus_visible(|style| {
                style.shadow(vec![
                    gpui::BoxShadow::new(px(0.), px(0.), colors.accent_border)
                        .spread_radius(px(2.))
                        .inset(),
                ])
            })
            .track_focus(&self.unit_trigger_focus)
            .h(px(height))
            .px(px(10.))
            .rounded(px(0.))
            .rounded_r(px(7.))
            .border_0()
            .border_l_1()
            .border_color(colors.control_border)
            .bg(colors.subtle)
            .justify_between()
            .gap(px(6.))
            .child(design::body().child(self.settings.target_unit.label()))
            .child(
                primitives::icon(Glyph::UnitChevron, 8., colors.tertiary)
                    .h(px(6.))
                    .when(self.unit_menu_open, |icon| {
                        icon.rotate(gpui::Radians(std::f32::consts::PI))
                    }),
            )
            .when(!locked, |trigger| {
                trigger
                    .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                        // Pointer opening belongs to Popover's mouse-down
                        // lifecycle; handle only the button's native keys.
                        if event.is_keyboard() {
                            this.set_unit_menu_open(!this.unit_menu_open, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "up" | "down") {
                            this.set_unit_menu_open(true, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                    }))
            });
        if locked {
            return trigger.into_any_element();
        }

        let view = cx.entity().downgrade();
        let focus = self.unit_menu_focus.clone();
        let selected = self.settings.target_unit;
        let active_index = self.unit_menu_index;
        Popover::new("quick-unit-popover")
            .anchor(gpui::Anchor::TopRight)
            .appearance(false)
            .overlay_closable(true)
            .offset(px(4.))
            .open(self.unit_menu_open)
            .track_focus(&self.unit_menu_focus)
            .trigger(trigger)
            .on_open_change(cx.listener(|this, open, _, cx| this.set_unit_menu_open(*open, cx)))
            .min_w(px(56.))
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(colors.stroke_card)
            .bg(colors.flyout)
            .shadow(design::flyout_shadow(cx))
            .content(move |_, _, cx| {
                let keyboard_view = view.clone();
                v_flex()
                    .id("quick-unit-options")
                    .role(gpui::Role::ListBox)
                    .track_focus(&focus)
                    .on_key_down(move |event, window, cx| {
                        _ = keyboard_view
                            .update(cx, |this, cx| this.unit_menu_key(event, window, cx));
                    })
                    .children(
                        [
                            ("quick-unit-kb", TargetUnit::Kb),
                            ("quick-unit-mb", TargetUnit::Mb),
                            ("quick-unit-gb", TargetUnit::Gb),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(index, (id, unit))| {
                            let click_view = view.clone();
                            let hover_view = view.clone();
                            let foreground = if selected == unit {
                                colors.accent
                            } else if active_index == index {
                                colors.primary
                            } else {
                                colors.secondary
                            };
                            primitives::small_button(id, "", ButtonKind::Subtle, false, cx)
                                .accessibility_label(unit.label())
                                .role(gpui::Role::ListBoxOption)
                                .selected(selected == unit)
                                .w_full()
                                .h(px(30.))
                                .px(px(8.))
                                .rounded(px(6.))
                                .border_0()
                                .justify_start()
                                .bg(if active_index == index {
                                    colors.subtle_hover
                                } else {
                                    colors.subtle
                                })
                                .child(
                                    design::caption()
                                        .text_color(foreground)
                                        .font_weight(if selected == unit {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .child(unit.label()),
                                )
                                .on_hover(move |hovered, _, cx| {
                                    if *hovered {
                                        _ = hover_view.update(cx, |this, cx| {
                                            this.unit_menu_index = index;
                                            cx.notify();
                                        });
                                    }
                                })
                                .on_click(move |_, window, cx| {
                                    _ = click_view
                                        .update(cx, |this, cx| this.choose_unit(unit, window, cx));
                                })
                        }),
                    )
            })
            .into_any_element()
    }
}

impl gpui::EventEmitter<QuickProfileEvent> for QuickProfileView {}

fn field_label(key: &str, cx: &App) -> gpui::Div {
    design::body()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(design::colors(cx).secondary)
        .child(copy::text(key))
}

fn segments(cx: &App) -> gpui::Div {
    let colors = design::colors(cx);
    h_flex()
        .w_full()
        .gap(px(4.))
        .p(px(4.))
        .rounded(px(8.))
        .border_1()
        .border_color(colors.stroke_card)
        .bg(colors.layer1)
}

fn segment_button(
    id: &'static str,
    key: &str,
    active: bool,
    locked: bool,
    tall: bool,
    cx: &App,
) -> Button {
    let colors = design::colors(cx);
    let label = if tall {
        design::body()
    } else {
        design::caption()
    }
    .whitespace_nowrap()
    .text_color(if active {
        colors.primary
    } else {
        colors.secondary
    })
    .child(copy::text(key));
    primitives::small_button(id, "", ButtonKind::Subtle, locked, cx)
        .accessibility_label(copy::text(key))
        .role(gpui::Role::RadioButton)
        .aria_toggled(if active {
            gpui::accesskit::Toggled::True
        } else {
            gpui::accesskit::Toggled::False
        })
        .flex_1()
        .flex_shrink_1()
        .min_w(px(0.))
        .h(px(if tall { 40. } else { 32. }))
        .px(px(6.))
        .py(px(4.))
        .rounded(px(4.))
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
        .when(active, |button| button.shadow(design::card_shadow(cx)))
        .when(locked, |button| button.opacity(0.6))
        .child(label)
}

fn parameter_box(key: &str, value: String, tall: bool, cx: &App) -> gpui::Div {
    let colors = design::colors(cx);
    let mut background = colors.layer1;
    background.a *= 0.7;
    h_flex()
        .flex_1()
        .min_w(px(0.))
        .h(px(if tall { 48. } else { 36. }))
        .px(px(12.))
        .gap(px(8.))
        .justify_between()
        .rounded(px(8.))
        .border_1()
        .border_color(colors.stroke_card)
        .bg(background)
        .child(
            design::caption()
                .text_color(colors.secondary)
                .child(copy::text(key)),
        )
        .child(
            design::body()
                .text_size(px(if tall { 16. } else { 15. }))
                .font_weight(FontWeight::SEMIBOLD)
                .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
                    "tnum".into(),
                    1,
                )])))
                .text_color(colors.primary)
                .child(value),
        )
}

impl Render for QuickProfileView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let colors = design::colors(cx);
        let tall = window.viewport_size().height >= px(900.);
        let busy = self.is_busy();
        let locked = busy || self.load_failed;
        let invalid = self.target_invalid || self.settings.to_payload(&self.presets).is_err();
        let settings = self.presets.settings_for(self.settings.preset);
        let target_focused = self
            .target_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let control_height = if tall { 40. } else { 32. };
        let mut body = v_flex().min_w(px(0.)).gap(px(16.)).child(
            v_flex()
                .gap(px(8.))
                .child(field_label("settings.compressionMode", cx))
                .child(
                    segments(cx)
                        .id("quick-mode-options")
                        .test_support()
                        .role(gpui::Role::RadioGroup)
                        .children(
                            [
                                (
                                    "quick-conservative",
                                    Preset::Conservative,
                                    "app.preset.conservative",
                                ),
                                ("quick-balanced", Preset::Balanced, "app.preset.balanced"),
                                ("quick-maximum", Preset::Maximum, "app.preset.maximum"),
                                ("quick-custom", Preset::Custom, "app.preset.custom"),
                            ]
                            .into_iter()
                            .map(|(id, preset, key)| {
                                segment_button(
                                    id,
                                    key,
                                    !self.settings.target_mode && self.settings.preset == preset,
                                    locked,
                                    tall,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.choose_preset(preset, window, cx)
                                    },
                                ))
                            }),
                        )
                        .child(
                            segment_button(
                                "quick-target",
                                "settings.targetMode",
                                self.settings.target_mode,
                                locked,
                                tall,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.is_busy() && !this.load_failed {
                                    this.settings.target_mode = true;
                                    cx.notify();
                                }
                            })),
                        ),
                ),
        );
        if self.settings.target_mode {
            body = body.child(
                v_flex()
                    .gap(px(8.))
                    .child(field_label("settings.targetMode", cx))
                    .child(
                        h_flex()
                            .id("quick-target-entry")
                            .test_support()
                            .w_full()
                            .rounded(px(8.))
                            .border_1()
                            .border_color(if invalid {
                                colors.danger_border
                            } else {
                                colors.control_border
                            })
                            .bg(if locked {
                                colors.control_disabled
                            } else {
                                colors.control
                            })
                            .when(!locked && target_focused, |entry| {
                                entry
                                    .border_color(colors.accent_border)
                                    .shadow(design::focus_shadow(cx))
                            })
                            .child(
                                Styled::h(
                                    primitives::input(
                                        &self.target_input,
                                        "quick-target-value",
                                        control_height,
                                        locked,
                                        cx,
                                    ),
                                    px(control_height),
                                )
                                .aria_label(copy::text("settings.targetMode"))
                                .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
                                    "tnum".into(),
                                    1,
                                )])))
                                .focus_ring(false)
                                .focus_bordered(false)
                                .flex_1()
                                .min_w(px(0.))
                                .px(px(8.))
                                .py(px(0.))
                                .border_0()
                                .bg(colors.subtle),
                            )
                            .child(self.render_unit_select(control_height, locked, cx)),
                    )
                    .when(invalid, |field| {
                        field.child(
                            design::caption()
                                .text_color(colors.danger)
                                .child(copy::text("settings.targetSizeInvalid")),
                        )
                    }),
            );
        } else {
            body = body.child(
                v_flex()
                    .gap(px(8.))
                    .child(field_label("quick.params", cx))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .child(parameter_box(
                                "settings.quality",
                                settings.image_quality.to_string(),
                                tall,
                                cx,
                            ))
                            .child(parameter_box(
                                "settings.maxEdge",
                                format!("{}%", settings.max_image_size_percent),
                                tall,
                                cx,
                            )),
                    ),
            );
        }
        body = body
            .child(
                v_flex()
                    .gap(px(8.))
                    .child(field_label("settings.colorMode", cx))
                    .child(
                        segments(cx)
                            .id("quick-color-options")
                            .test_support()
                            .role(gpui::Role::RadioGroup)
                            .children(
                                [
                                    ("quick-color", ColorMode::Color, "settings.colorModeColor"),
                                    ("quick-gray", ColorMode::Gray, "settings.colorModeGray"),
                                    (
                                        "quick-black-white",
                                        ColorMode::BlackWhite,
                                        "settings.colorModeBw",
                                    ),
                                ]
                                .into_iter()
                                .map(|(id, mode, key)| {
                                    segment_button(
                                        id,
                                        key,
                                        self.settings.color_mode == mode,
                                        locked,
                                        tall,
                                        cx,
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            if !this.is_busy() && !this.load_failed {
                                                this.settings.color_mode = mode;
                                                cx.notify();
                                            }
                                        },
                                    ))
                                }),
                            ),
                    ),
            )
            .child(
                design::caption()
                    .line_height(px(18.))
                    .text_color(colors.tertiary)
                    .child(copy::text("quick.followsPresets")),
            );

        design::card(cx)
            .id("quick-profile-panel")
            .test_support()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w_full()
            .min_w(px(0.))
            .gap(px(if tall { 20. } else { 16. }))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(primitives::icon(Glyph::Lightning, 18., colors.accent))
                    .child(design::section().child(copy::text("quick.title"))),
            )
            .when(self.load_failed, |panel| {
                panel.child(
                    v_flex()
                        .gap(px(8.))
                        .children(
                            self.toasts
                                .items()
                                .iter()
                                .find(|toast| {
                                    toast.notice.context == Some(NoticeContext::QuickLoad)
                                })
                                .map(|toast| {
                                    design::caption()
                                        .text_color(colors.danger)
                                        .child(messages::notice_text(&toast.notice))
                                }),
                        )
                        .child(
                            primitives::small_button(
                                "quick-reload",
                                locale::text(Text::QuickReload),
                                ButtonKind::Default,
                                busy,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
                        ),
                )
            })
            .child(body)
            .child(
                h_flex()
                    .id("quick-profile-footer")
                    .test_support()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        design::caption()
                            .flex_1()
                            .min_w(px(220.))
                            .text_color(colors.tertiary)
                            .child(copy::text("quick.note")),
                    )
                    .child(
                        h_flex()
                            .gap(px(10.))
                            .child(
                                primitives::button(
                                    "quick-reset",
                                    copy::text("settings.resetPresets"),
                                    ButtonKind::Subtle,
                                    busy || self.paths.is_none(),
                                    cx,
                                )
                                .h(px(if tall { 40. } else { 36. }))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.save(true, window, cx)),
                                ),
                            )
                            .child(
                                primitives::button(
                                    "quick-save",
                                    copy::text(if self.saving {
                                        "quick.saving"
                                    } else {
                                        "quick.save"
                                    }),
                                    ButtonKind::Accent,
                                    locked || invalid,
                                    cx,
                                )
                                .h(px(if tall { 40. } else { 36. }))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.save(false, window, cx)),
                                ),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::*;
    use crate::test_support::{click, render_frame};
    use gpui::{AnyWindowHandle, Bounds, TestAppContext, WindowBounds, WindowOptions, point, size};
    use gpui_component::{TitleBar, input::SelectAll};

    fn paths(dir: &tempfile::TempDir) -> QuickProfilePaths {
        QuickProfilePaths {
            profile: dir.path().join(quick_profile::QUICK_PROFILE_FILE_NAME),
            presets: dir.path().join(preset_config::PRESET_CONFIG_FILE_NAME),
        }
    }

    fn open(
        cx: &mut TestAppContext,
        paths: QuickProfilePaths,
    ) -> (AnyWindowHandle, Entity<QuickProfileView>) {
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
                move |window, cx| QuickProfileView::build(window, cx, Some(paths)),
            )
        });
        cx.foreground_executor().block_test(task).unwrap()
    }

    fn settle(cx: &mut TestAppContext, view: &Entity<QuickProfileView>) {
        for _ in 0..1_000 {
            cx.run_until_parked();
            if cx.update(|cx| !view.read(cx).is_busy()) {
                return;
            }
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(10));
        }
        panic!("quick profile IO did not finish");
    }

    fn type_target(cx: &mut TestAppContext, window: AnyWindowHandle, value: &str) {
        click(cx, window, "quick-target-value");
        cx.dispatch_action(window, SelectAll);
        cx.simulate_input(window, value);
    }

    fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &str) {
        for key in keys.split(' ') {
            cx.simulate_keystrokes(window, key);
            cx.update_window(window, |_, window, cx| render_frame(window, cx))
                .unwrap();
        }
    }

    #[gpui::test]
    fn clicks_save_target_units_and_color_then_reload(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let (window, view) = open(cx, paths.clone());
        settle(cx, &view);
        assert!(!paths.profile.exists(), "opening must not write a profile");
        click(cx, window, "quick-maximum");
        click(cx, window, "quick-target");
        type_target(cx, window, "2.5");
        click(cx, window, "quick-unit-menu");
        click(cx, window, "quick-unit-kb");
        cx.update(|cx| assert_eq!(view.read(cx).settings.target_size, "2560"));
        click(cx, window, "quick-gray");
        click(cx, window, "quick-save");
        settle(cx, &view);
        let profile = quick_profile::read_quick_profile_at(&paths.profile).unwrap();
        assert_eq!(profile.preset.as_deref(), Some("maximum"));
        assert_eq!(profile.target_size_bytes, Some(2_621_440));
        assert_eq!(profile.bilevel_codec.as_deref(), Some("jpeg"));
        assert_eq!(profile.grayscale, Some(true));
        click(cx, window, "quick-color");
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.reload(window, cx));
        })
        .unwrap();
        settle(cx, &view);
        cx.update(|cx| {
            let view = view.read(cx);
            assert!(view.settings.target_mode);
            assert_eq!(view.settings.color_mode, ColorMode::Gray);
            assert_eq!(view.settings.preset, Preset::Maximum);
            assert_eq!(view.settings.target_size, "2.5");
            assert_eq!(view.target_input.read(cx).value().as_ref(), "2.5");
        });
    }

    #[gpui::test]
    fn unit_popup_clicks_keys_and_outside_clicks_preserve_the_budget(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let (window, view) = open(cx, paths.clone());
        settle(cx, &view);
        click(cx, window, "quick-target");
        for (id, unit, raw) in [
            ("quick-unit-gb", TargetUnit::Gb, "0.0048828125"),
            ("quick-unit-kb", TargetUnit::Kb, "5120"),
            ("quick-unit-mb", TargetUnit::Mb, "5"),
        ] {
            click(cx, window, "quick-unit-menu");
            cx.update(|cx| assert!(view.read(cx).unit_menu_open));
            click(cx, window, id);
            cx.update(|cx| {
                let view = view.read(cx);
                assert!(!view.unit_menu_open);
                assert_eq!(view.settings.target_unit, unit);
                assert_eq!(view.settings.target_size, raw);
                assert_eq!(view.target_input.read(cx).value().as_ref(), raw);
                assert_eq!(
                    view.settings
                        .to_payload(&view.presets)
                        .unwrap()
                        .target_size_bytes,
                    Some(5 * 1024 * 1024)
                );
            });
        }

        cx.update_window(window, |_, window, cx| {
            let focus = view.read(cx).unit_trigger_focus.clone();
            focus.focus(window, cx);
            render_frame(window, cx);
        })
        .unwrap();
        press(cx, window, "enter");
        cx.update(|cx| assert!(view.read(cx).unit_menu_open));
        press(cx, window, "down enter");
        cx.update(|cx| {
            assert_eq!(view.read(cx).settings.target_unit, TargetUnit::Gb);
            assert_eq!(view.read(cx).settings.target_size, "0.0048828125");
            assert!(!view.read(cx).unit_menu_open);
        });
        press(cx, window, "space up space");
        cx.update(|cx| {
            assert_eq!(view.read(cx).settings.target_unit, TargetUnit::Mb);
            assert_eq!(view.read(cx).settings.target_size, "5");
        });
        press(cx, window, "space up escape");
        cx.update(|cx| {
            assert!(!view.read(cx).unit_menu_open);
            assert_eq!(view.read(cx).settings.target_unit, TargetUnit::Mb);
        });
        click(cx, window, "quick-unit-menu");
        click(cx, window, "quick-color");
        cx.update(|cx| {
            assert!(!view.read(cx).unit_menu_open);
            assert_eq!(view.read(cx).settings.target_unit, TargetUnit::Mb);
            assert_eq!(view.read(cx).settings.target_size, "5");
        });
        assert!(
            !paths.profile.exists(),
            "unit interaction must not save implicitly"
        );
    }

    #[gpui::test]
    fn unit_selection_and_save_validate_the_actual_uncommitted_control(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let (window, view) = open(cx, paths.clone());
        settle(cx, &view);
        click(cx, window, "quick-target");
        cx.update_window(window, |_, window, cx| {
            view.read(cx).target_input.clone().update(cx, |input, cx| {
                input.set_value("unfinished", window, cx);
            });
        })
        .unwrap();
        cx.update(|cx| assert_eq!(view.read(cx).settings.target_size, "5"));
        click(cx, window, "quick-save");
        settle(cx, &view);
        assert!(!paths.profile.exists());
        click(cx, window, "quick-unit-menu");
        click(cx, window, "quick-unit-gb");
        cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.settings.target_unit, TargetUnit::Mb);
            assert_eq!(view.settings.target_size, "unfinished");
            assert_eq!(view.target_input.read(cx).value().as_ref(), "unfinished");
            assert!(view.settings.to_payload(&view.presets).is_err());
        });
        type_target(cx, window, " 1.2300e0 ");
        click(cx, window, "quick-unit-menu");
        click(cx, window, "quick-unit-mb");
        cx.update(|cx| {
            assert_eq!(view.read(cx).settings.target_size, " 1.2300e0 ");
            assert_eq!(
                view.read(cx).target_input.read(cx).value().as_ref(),
                " 1.2300e0 "
            );
        });
        click(cx, window, "quick-save");
        settle(cx, &view);
        assert_eq!(
            quick_profile::read_quick_profile_at(&paths.profile)
                .unwrap()
                .target_size_bytes,
            Some(1_289_748)
        );
    }

    #[gpui::test]
    fn invalid_target_commit_restores_display_and_keeps_save_blocked_until_edit(
        cx: &mut TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let paths = paths(&directory);
        let (window, view) = open(cx, paths.clone());
        cx.update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        settle(cx, &view);
        click(cx, window, "quick-target");
        type_target(cx, window, "2.5");
        crate::test_support::press_key(cx, window, "enter");
        cx.run_until_parked();
        click(cx, window, "quick-save");
        settle(cx, &view);
        let saved = std::fs::read(&paths.profile).unwrap();
        type_target(cx, window, "0");
        crate::test_support::press_key(cx, window, "enter");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            render_frame(window, cx);
            let view = view.read(cx);
            assert!(view.target_invalid);
            assert_eq!(view.target_input.read(cx).value().as_ref(), "2.5");
            assert_eq!(view.committed_target_size, "2.5");
            assert_eq!(
                gpui_kit::base::test_support::find(window, &[], &"quick-save".into())
                    .unwrap()
                    .disabled(),
                Some(true)
            );
        })
        .unwrap();
        // A second Enter and the following Blur must not silently clear the error.
        crate::test_support::press_key(cx, window, "enter");
        click(cx, window, "quick-color");
        cx.run_until_parked();
        click(cx, window, "quick-save");
        settle(cx, &view);
        assert_eq!(std::fs::read(&paths.profile).unwrap(), saved);
        cx.update(|cx| assert!(view.read(cx).target_invalid));
        type_target(cx, window, "3.5");
        cx.update(|cx| assert!(!view.read(cx).target_invalid));
        click(cx, window, "quick-gray");
        cx.run_until_parked();
        cx.update(|cx| assert_eq!(view.read(cx).committed_target_size, "3.5"));
        click(cx, window, "quick-save");
        settle(cx, &view);
        assert_eq!(
            quick_profile::read_quick_profile_at(&paths.profile)
                .unwrap()
                .target_size_bytes,
            Some(3_670_016)
        );
    }

    #[gpui::test]
    fn invalid_target_cannot_replace_saved_profile_but_reset_can(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let (window, view) = open(cx, paths.clone());
        settle(cx, &view);
        click(cx, window, "quick-custom");
        click(cx, window, "quick-save");
        settle(cx, &view);
        let saved = std::fs::read(&paths.profile).unwrap();
        click(cx, window, "quick-target");
        type_target(cx, window, "NaN");
        click(cx, window, "quick-save");
        settle(cx, &view);
        assert_eq!(std::fs::read(&paths.profile).unwrap(), saved);
        click(cx, window, "quick-reset");
        settle(cx, &view);
        let profile = quick_profile::read_quick_profile_at(&paths.profile).unwrap();
        assert!(profile.preset.is_none() && profile.target_size_bytes.is_none());
        assert!(profile.grayscale.is_none() && profile.bilevel_codec.is_none());
        cx.update(|cx| {
            assert!(!view.read(cx).settings.target_mode);
            assert_eq!(view.read(cx).target_input.read(cx).value().as_ref(), "5");
        });
    }

    #[gpui::test]
    fn corrupt_profile_requires_explicit_reset_and_keeps_saved_presets(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let mut presets = Presets::default();
        let mut balanced = presets.settings_for(Preset::Balanced);
        balanced.image_quality = 37;
        presets.replace_profile(Preset::Balanced, balanced);
        preset_config::write_preset_config_at(&paths.presets, &presets.to_payload()).unwrap();
        std::fs::write(&paths.profile, b"not json").unwrap();
        let (window, view) = open(cx, paths.clone());
        settle(cx, &view);
        cx.update(|cx| assert!(view.read(cx).load_failed));
        click(cx, window, "quick-save");
        assert_eq!(std::fs::read(&paths.profile).unwrap(), b"not json");
        click(cx, window, "quick-reset");
        settle(cx, &view);
        cx.update(|cx| {
            let view = view.read(cx);
            assert!(!view.load_failed);
            assert_eq!(
                view.presets.settings_for(Preset::Balanced).image_quality,
                37
            );
        });
        click(cx, window, "quick-save");
        settle(cx, &view);
        assert_eq!(
            quick_profile::read_quick_profile_at(&paths.profile)
                .unwrap()
                .image_quality,
            Some(37)
        );
    }

    #[gpui::test]
    fn failed_load_has_a_visible_retry_without_rewriting_the_repaired_profile(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        std::fs::write(&paths.profile, b"not json").unwrap();
        let (window, view) = open(cx, paths.clone());
        settle(cx, &view);
        cx.update(|cx| assert!(view.read(cx).load_failed));
        assert_eq!(std::fs::read(&paths.profile).unwrap(), b"not json");
        quick_profile::write_quick_profile_at(
            &paths.profile,
            &QuickProfilePayload {
                preset: Some("custom".into()),
                target_size_bytes: Some(1),
                grayscale: Some(true),
                bilevel_codec: Some("jpeg".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let repaired = std::fs::read(&paths.profile).unwrap();
        click(cx, window, "quick-reload");
        settle(cx, &view);
        cx.update(|cx| {
            let view = view.read(cx);
            assert!(!view.load_failed);
            assert_eq!(view.settings.preset, Preset::Custom);
            assert_eq!(view.settings.color_mode, ColorMode::Gray);
            assert!(view.settings.target_mode);
            assert_eq!(
                view.settings
                    .to_payload(&view.presets)
                    .unwrap()
                    .target_size_bytes,
                Some(1)
            );
        });
        assert_eq!(std::fs::read(&paths.profile).unwrap(), repaired);
    }

    #[gpui::test]
    fn failed_save_is_reported_and_draft_survives_for_retry(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let (window, view) = open(cx, paths.clone());
        settle(cx, &view);
        let emitted = Rc::new(RefCell::new(Vec::new()));
        let recorded = emitted.clone();
        let _subscription = cx.update(|cx| {
            cx.subscribe(&view, move |_, event: &QuickProfileEvent, _| {
                let QuickProfileEvent::Notice(notice) = event;
                recorded.borrow_mut().push(notice.clone());
            })
        });
        // Replacing a directory is a deterministic atomic-write failure on
        // every platform, including tests running with elevated privileges.
        std::fs::create_dir(&paths.profile).unwrap();
        click(cx, window, "quick-black-white");
        click(cx, window, "quick-save");
        settle(cx, &view);
        cx.update(|cx| {
            let view = view.read(cx);
            assert_eq!(view.settings.color_mode, ColorMode::BlackWhite);
            assert!(
                view.toasts
                    .items()
                    .iter()
                    .any(|toast| toast.notice.tone == NoticeTone::Danger)
            );
        });
        assert_eq!(emitted.borrow().len(), 1);
        let failed_notice = emitted.borrow()[0].clone();
        assert_eq!(failed_notice.tone, NoticeTone::Danger);
        assert_eq!(failed_notice.context, Some(NoticeContext::QuickSave));
        cx.update(|cx| {
            assert_eq!(
                view.read(cx).toasts.items().last().unwrap().notice,
                failed_notice
            );
        });
        assert!(paths.profile.is_dir());
        std::fs::remove_dir(&paths.profile).unwrap();
        click(cx, window, "quick-save");
        settle(cx, &view);
        assert_eq!(
            quick_profile::read_quick_profile_at(&paths.profile)
                .unwrap()
                .grayscale,
            Some(true)
        );
        assert_eq!(emitted.borrow().len(), 2);
        assert_eq!(emitted.borrow()[1].code, "quick:saved");
        assert_eq!(emitted.borrow()[1].tone, NoticeTone::Success);
    }

    #[gpui::test]
    fn reset_does_not_hide_a_corrupt_preset_file(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        std::fs::write(&paths.presets, b"not json").unwrap();
        let (window, view) = open(cx, paths.clone());
        settle(cx, &view);
        click(cx, window, "quick-reset");
        settle(cx, &view);
        cx.update(|cx| assert!(view.read(cx).load_failed));
        assert_eq!(std::fs::read(&paths.presets).unwrap(), b"not json");
        assert!(
            quick_profile::read_quick_profile_at(&paths.profile)
                .unwrap()
                .preset
                .is_none()
        );
    }

    #[gpui::test]
    fn switching_unit_after_invalid_commit_clears_error_and_reenables_save(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let (window, view) = open(cx, paths.clone());
        cx.update_window(window, |_, window, _| window.activate_window())
            .unwrap();
        settle(cx, &view);
        click(cx, window, "quick-target");
        type_target(cx, window, "2.5");
        crate::test_support::press_key(cx, window, "enter");
        cx.run_until_parked();
        type_target(cx, window, "0");
        crate::test_support::press_key(cx, window, "enter");
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx| {
            render_frame(window, cx);
            assert!(view.read(cx).target_invalid);
            assert_eq!(
                gpui_kit::base::test_support::find(window, &[], &"quick-save".into())
                    .unwrap()
                    .disabled(),
                Some(true)
            );
        })
        .unwrap();
        click(cx, window, "quick-unit-menu");
        click(cx, window, "quick-unit-kb");
        cx.update_window(window, |_, window, cx| {
            render_frame(window, cx);
            let view = view.read(cx);
            assert!(!view.target_invalid);
            assert_eq!(view.settings.target_unit, TargetUnit::Kb);
            assert_eq!(view.settings.target_size, "2560");
            assert_eq!(view.committed_target_size, "2560");
            assert_ne!(
                gpui_kit::base::test_support::find(window, &[], &"quick-save".into())
                    .unwrap()
                    .disabled(),
                Some(true)
            );
        })
        .unwrap();
        click(cx, window, "quick-save");
        settle(cx, &view);
        assert_eq!(
            quick_profile::read_quick_profile_at(&paths.profile)
                .unwrap()
                .target_size_bytes,
            Some(2_621_440)
        );
    }

    #[gpui::test]
    fn sync_presets_updates_cached_parameters_for_display_and_save(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let paths = paths(&dir);
        let (window, view) = open(cx, paths.clone());
        settle(cx, &view);
        let mut updated = Presets::default();
        let mut balanced = updated.settings_for(Preset::Balanced);
        balanced.image_quality = 41;
        balanced.max_image_size_percent = 55;
        updated.replace_profile(Preset::Balanced, balanced);
        cx.update_window(window, |_, window, cx| {
            view.update(cx, |view, cx| view.sync_presets(updated, window, cx));
        })
        .unwrap();
        click(cx, window, "quick-save");
        settle(cx, &view);
        let saved = quick_profile::read_quick_profile_at(&paths.profile).unwrap();
        assert_eq!(saved.image_quality, Some(41));
        assert_eq!(saved.max_image_size_percent, Some(55));
    }
}
