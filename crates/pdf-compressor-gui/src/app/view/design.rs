use gpui::{App, BoxShadow, Div, Font, FontFallbacks, FontWeight, Hsla, Styled, div, px, rgb};
use gpui_component::ActiveTheme;

#[cfg(target_os = "macos")]
pub const FONT_FAMILY: &str = "PingFang SC";
#[cfg(not(target_os = "macos"))]
pub const FONT_FAMILY: &str = "Segoe UI";

#[derive(Clone, Copy, Debug)]
pub struct Colors {
    pub background: Hsla,
    pub card: Hsla,
    pub body_text: Hsla,
    pub primary: Hsla,
    pub secondary: Hsla,
    pub tertiary: Hsla,
    pub disabled: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_active: Hsla,
    pub accent_text: Hsla,
    pub accent_subtle: Hsla,
    pub accent_border: Hsla,
    pub success: Hsla,
    pub success_subtle: Hsla,
    pub success_border: Hsla,
    pub warning: Hsla,
    pub warning_subtle: Hsla,
    pub warning_border: Hsla,
    pub danger: Hsla,
    pub danger_subtle: Hsla,
    pub danger_border: Hsla,
    pub stroke_card: Hsla,
    pub divider: Hsla,
    pub stroke_soft: Hsla,
    pub control: Hsla,
    pub control_hover: Hsla,
    pub control_active: Hsla,
    pub control_disabled: Hsla,
    pub control_border: Hsla,
    pub layer1: Hsla,
    pub layer2: Hsla,
    pub surface: Hsla,
    pub surface_raised: Hsla,
    pub surface_hover: Hsla,
    pub flyout: Hsla,
    pub subtle: Hsla,
    pub subtle_hover: Hsla,
    pub subtle_active: Hsla,
}

fn color(hex: u32) -> Hsla {
    rgb(hex).into()
}

fn alpha(hex: u32, opacity: f32) -> Hsla {
    let mut color = color(hex);
    color.a = opacity;
    color
}

/// The legacy style.css tokens, selected from GPUI's actual active theme mode.
/// The window base is the earlyboot color; decorative overlays belong to the shell.
pub fn colors(cx: &App) -> Colors {
    palette(cx.theme().is_dark())
}

fn palette(dark: bool) -> Colors {
    if dark {
        Colors {
            background: color(0x0f1319),
            card: color(0x21252d),
            body_text: color(0xeef1f8),
            primary: color(0xf2f4f8),
            secondary: color(0xc3c9d2),
            tertiary: color(0x8f97a3),
            disabled: color(0x646c78),
            accent: color(0x5aa9e6),
            accent_hover: color(0x78bdf0),
            accent_active: color(0x3f8fd4),
            accent_text: color(0x0a1e30),
            accent_subtle: alpha(0x5aa9e6, 0.14),
            accent_border: alpha(0x5aa9e6, 0.32),
            success: color(0x6ccb5f),
            success_subtle: alpha(0x6ccb5f, 0.16),
            success_border: alpha(0x6ccb5f, 0.34),
            warning: color(0xf7b548),
            warning_subtle: alpha(0xf7b548, 0.18),
            warning_border: alpha(0xf7b548, 0.36),
            danger: color(0xff99a4),
            danger_subtle: alpha(0xff99a4, 0.16),
            danger_border: alpha(0xff99a4, 0.34),
            stroke_card: alpha(0xffffff, 0.07),
            divider: alpha(0xffffff, 0.11),
            stroke_soft: alpha(0xffffff, 0.05),
            control: alpha(0xffffff, 0.055),
            control_hover: alpha(0xffffff, 0.09),
            control_active: alpha(0xffffff, 0.13),
            control_disabled: alpha(0xffffff, 0.035),
            control_border: alpha(0xffffff, 0.09),
            layer1: alpha(0xffffff, 0.04),
            layer2: alpha(0xffffff, 0.065),
            surface: alpha(0xffffff, 0.045),
            surface_raised: alpha(0xffffff, 0.07),
            surface_hover: alpha(0xffffff, 0.10),
            flyout: alpha(0x252931, 0.97),
            subtle: alpha(0x000000, 0.),
            subtle_hover: alpha(0xffffff, 0.055),
            subtle_active: alpha(0xffffff, 0.09),
        }
    } else {
        Colors {
            background: color(0xeef1f6),
            card: color(0xffffff),
            body_text: color(0x0f1720),
            primary: color(0x1c2128),
            secondary: color(0x57606a),
            tertiary: color(0x7d8590),
            disabled: color(0xa8b0ba),
            accent: color(0x1a6fc4),
            accent_hover: color(0x155fa9),
            accent_active: color(0x0d4a86),
            accent_text: color(0xffffff),
            accent_subtle: alpha(0x1a6fc4, 0.10),
            accent_border: alpha(0x1a6fc4, 0.28),
            success: color(0x107c10),
            success_subtle: alpha(0x107c10, 0.12),
            success_border: alpha(0x107c10, 0.24),
            warning: color(0x986f0b),
            warning_subtle: alpha(0x986f0b, 0.14),
            warning_border: alpha(0x986f0b, 0.24),
            danger: color(0xd13438),
            danger_subtle: alpha(0xd13438, 0.12),
            danger_border: alpha(0xd13438, 0.24),
            stroke_card: alpha(0x101828, 0.08),
            divider: alpha(0x101828, 0.13),
            stroke_soft: alpha(0x101828, 0.05),
            control: alpha(0xffffff, 0.85),
            control_hover: color(0xffffff),
            control_active: color(0xf2f4f7),
            control_disabled: alpha(0xffffff, 0.5),
            control_border: alpha(0x101828, 0.10),
            layer1: alpha(0x101828, 0.035),
            layer2: alpha(0x101828, 0.05),
            surface: alpha(0xffffff, 0.92),
            surface_raised: alpha(0xffffff, 0.98),
            surface_hover: alpha(0xf6f7f9, 0.98),
            flyout: alpha(0xffffff, 0.98),
            subtle: alpha(0x000000, 0.),
            subtle_hover: alpha(0x101828, 0.045),
            subtle_active: alpha(0x101828, 0.08),
        }
    }
}

pub fn scrollbar_colors(cx: &App) -> (Hsla, Hsla) {
    if cx.theme().is_dark() {
        (alpha(0xffffff, 0.18), alpha(0xffffff, 0.30))
    } else {
        (alpha(0x101828, 0.16), alpha(0x101828, 0.26))
    }
}

pub fn card(cx: &App) -> Div {
    let colors = colors(cx);
    body()
        .relative()
        .rounded(px(16.))
        .p(px(20.))
        .border_1()
        .border_color(colors.stroke_card)
        .bg(colors.card)
        .text_color(colors.body_text)
        .shadow(card_shadow(cx))
}

pub fn card_shadow(cx: &App) -> Vec<BoxShadow> {
    if cx.theme().is_dark() {
        // CSS blur lengths are twice GPUI's Gaussian blur radius.
        vec![BoxShadow::new(px(0.), px(8.), alpha(0x000000, 0.24)).blur_radius(px(12.))]
    } else {
        vec![BoxShadow::new(px(0.), px(6.), alpha(0x101828, 0.07)).blur_radius(px(10.))]
    }
}

pub fn flyout_shadow(cx: &App) -> Vec<BoxShadow> {
    if cx.theme().is_dark() {
        vec![BoxShadow::new(px(0.), px(16.), alpha(0x000000, 0.30)).blur_radius(px(20.))]
    } else {
        vec![BoxShadow::new(px(0.), px(14.), alpha(0x101828, 0.11)).blur_radius(px(18.))]
    }
}

pub fn focus_shadow(cx: &App) -> Vec<BoxShadow> {
    let (inner, outer) = if cx.theme().is_dark() {
        (alpha(0x111111, 0.9), alpha(0x5aa9e6, 0.35))
    } else {
        (alpha(0xffffff, 0.96), alpha(0x1a6fc4, 0.22))
    };
    // CSS paints the first shadow on top; GPUI paints in vector order.
    vec![
        BoxShadow::new(px(0.), px(0.), outer).spread_radius(px(4.)),
        BoxShadow::new(px(0.), px(0.), inner).spread_radius(px(1.)),
    ]
}

pub fn font(weight: FontWeight) -> Font {
    Font {
        family: FONT_FAMILY.into(),
        weight,
        // Match the original sans-serif stack instead of the platform's
        // arbitrary CJK fallback, which may be a serif face.
        fallbacks: Some(FontFallbacks::from_fonts(vec![
            "PingFang SC".into(),
            "Microsoft YaHei".into(),
            "Noto Sans CJK KR".into(),
            "Noto Sans CJK SC".into(),
            "Noto Sans".into(),
        ])),
        ..Font::default()
    }
}

pub fn body() -> Div {
    div()
        .font(font(FontWeight::NORMAL))
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(FontWeight::NORMAL)
}

pub fn caption() -> Div {
    div()
        .font(font(FontWeight::NORMAL))
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight::NORMAL)
}

pub fn section() -> Div {
    div()
        .font(font(FontWeight::NORMAL))
        .text_size(px(16.))
        .line_height(px(22.))
        .font_weight(FontWeight::SEMIBOLD)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_palette_keeps_earlyboot_base_and_solid_cards() {
        let dark = palette(true);
        let light = palette(false);
        assert_eq!(dark.background, color(0x0f1319));
        assert_eq!(light.background, color(0xeef1f6));
        assert_eq!(dark.card, color(0x21252d));
        assert_eq!(light.card, color(0xffffff));
        assert_eq!(dark.accent, color(0x5aa9e6));
        assert_eq!(light.accent, color(0x1a6fc4));
        assert_eq!(dark.card.a, 1.);
        assert_eq!(light.card.a, 1.);
    }

    #[test]
    fn legacy_alpha_tokens_are_not_flattened_or_byte_rounded() {
        let dark = palette(true);
        let light = palette(false);
        assert_eq!(dark.surface.a, 0.045);
        assert_eq!(dark.control.a, 0.055);
        assert_eq!(dark.layer2.a, 0.065);
        assert_eq!(dark.accent_subtle.a, 0.14);
        assert_eq!(light.layer1.a, 0.035);
        assert_eq!(light.control.a, 0.85);
        assert_eq!(light.accent_border.a, 0.28);
        assert_eq!(dark.subtle.a, 0.);
        assert_eq!(light.subtle.a, 0.);
    }

    #[test]
    fn typography_uses_exact_css_font_size_line_height_and_weight() {
        for (mut element, font_size, line_height, weight) in [
            (body(), 14., 20., FontWeight::NORMAL),
            (caption(), 12., 16., FontWeight::NORMAL),
            (section(), 16., 22., FontWeight::SEMIBOLD),
        ] {
            let text = &element.style().text;
            assert_eq!(text.font_family.as_deref(), Some(FONT_FAMILY));
            assert_eq!(text.font_size, Some(px(font_size).into()));
            assert_eq!(text.line_height, Some(px(line_height).into()));
            assert_eq!(text.font_weight, Some(weight));
        }
    }

    #[gpui::test]
    fn palette_and_shadows_follow_actual_gpui_theme_mode(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            gpui_component::theme::Theme::change(gpui_component::theme::ThemeMode::Dark, None, cx);
            assert_eq!(colors(cx).background, palette(true).background);
            let shadow = card_shadow(cx);
            assert_eq!(shadow[0].offset.y, px(8.));
            assert_eq!(shadow[0].blur_radius, px(12.));
            assert_eq!(shadow[0].color.a, 0.24);
            assert_eq!(focus_shadow(cx)[0].spread_radius, px(4.));
            assert_eq!(focus_shadow(cx)[1].spread_radius, px(1.));

            gpui_component::theme::Theme::change(gpui_component::theme::ThemeMode::Light, None, cx);
            assert_eq!(colors(cx).background, palette(false).background);
            let shadow = card_shadow(cx);
            assert_eq!(shadow[0].offset.y, px(6.));
            assert_eq!(shadow[0].blur_radius, px(10.));
            assert_eq!(shadow[0].color.a, 0.07);
        });
    }
}
