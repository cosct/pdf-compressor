use gpui::prelude::*;
use gpui::{
    App, Div, ElementId, Entity, Hsla, Role, SharedString, div, linear_color_stop, linear_gradient,
    px, relative,
};
use gpui_component::input::{Input, InputState};
use gpui_component::{FocusableExt, Icon};
use gpui_kit::base::Button;

use super::design;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ButtonKind {
    Default,
    Accent,
    Subtle,
    Danger,
}

pub fn button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    disabled: bool,
    cx: &App,
) -> Button {
    styled_button(id.into(), label.into(), kind, disabled, false, cx)
}

pub fn small_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: ButtonKind,
    disabled: bool,
    cx: &App,
) -> Button {
    styled_button(id.into(), label.into(), kind, disabled, true, cx)
}

fn styled_button(
    id: ElementId,
    label: SharedString,
    kind: ButtonKind,
    disabled: bool,
    small: bool,
    cx: &App,
) -> Button {
    let colors = design::colors(cx);
    let (background, foreground, border, hover, active) = if disabled {
        (
            colors.control_disabled,
            colors.disabled,
            colors.control_border,
            colors.control_disabled,
            colors.control_disabled,
        )
    } else {
        match kind {
            ButtonKind::Default => (
                colors.control,
                colors.primary,
                colors.control_border,
                colors.control_hover,
                colors.control_active,
            ),
            ButtonKind::Accent => (
                colors.accent,
                colors.accent_text,
                colors.subtle,
                colors.accent_hover,
                colors.accent_active,
            ),
            ButtonKind::Subtle => (
                colors.subtle,
                colors.primary,
                colors.subtle,
                colors.subtle_hover,
                colors.subtle_active,
            ),
            ButtonKind::Danger => (
                colors.danger_subtle,
                colors.danger,
                colors.danger_border,
                colors.control_hover,
                colors.control_active,
            ),
        }
    };
    // Variant borders survive :disabled in the original cascade; only the
    // compress action adds back an outlined border at its call site.
    let border = match kind {
        ButtonKind::Accent | ButtonKind::Subtle => colors.subtle,
        _ => border,
    };
    // The unstyled base owns native focus/activation, not a second skin or a
    // size-derived content wrapper. All typography and interaction colors are ours.
    let has_label = !label.is_empty();
    let label_element = if small {
        design::caption()
    } else {
        design::body()
    }
    .min_w(px(0.))
    .whitespace_nowrap()
    .text_ellipsis()
    .child(label.clone());
    Button::new(id)
        .accessibility_label(label)
        .disabled(disabled)
        .flex_shrink_0()
        .font(design::font(gpui::FontWeight::NORMAL))
        .text_size(px(if small { 12. } else { 14. }))
        .line_height(px(if small { 16. } else { 20. }))
        .h(px(if small { 32. } else { 36. }))
        .px(px(if small { 12. } else { 14. }))
        .py(px(0.))
        .rounded(px(8.))
        .border_1()
        .border_color(border)
        .bg(background)
        .text_color(foreground)
        .shadow_none()
        .when(disabled, |button| button.cursor_not_allowed())
        .when(!disabled, |button| {
            button
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .active(move |style| style.bg(active))
                .focus_visible(|style| style.shadow(design::focus_shadow(cx)))
        })
        .when(has_label, |button| button.child(label_element))
}

/// A keyboard-operable switch, with only the legacy 38×22 track visible.
pub fn toggle(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    checked: bool,
    disabled: bool,
    cx: &App,
) -> Button {
    let colors = design::colors(cx);
    // The original checkbox has no hover/disabled palette. The surrounding
    // settings chip owns hover, while disabled only blocks input.
    let background = if checked {
        colors.accent
    } else {
        colors.control
    };
    let border = if checked {
        colors.subtle
    } else {
        colors.control_border
    };
    let thumb = if checked {
        colors.accent_text
    } else {
        colors.primary
    };
    Button::new(id)
        .accessibility_label(label)
        .role(Role::Switch)
        .aria_toggled(if checked {
            gpui::accesskit::Toggled::True
        } else {
            gpui::accesskit::Toggled::False
        })
        .disabled(disabled)
        .relative()
        .flex_shrink_0()
        .w(px(38.))
        .h(px(22.))
        .p(px(0.))
        .rounded(px(999.))
        .border_1()
        .border_color(border)
        .bg(background)
        .shadow_none()
        .when(!disabled, |button| {
            button
                .cursor_pointer()
                .focus_visible(|style| style.shadow(design::focus_shadow(cx)))
        })
        .child(
            div()
                .absolute()
                .left(px(if checked { 20. } else { 4. }))
                .top(px(4.))
                .size(px(12.))
                .rounded(px(999.))
                .bg(thumb),
        )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tone {
    Neutral,
    Accent,
    Success,
    Danger,
}

pub fn badge(text: impl Into<SharedString>, tone: Tone, cx: &App) -> Div {
    let colors = design::colors(cx);
    let (background, border, foreground) = match tone {
        Tone::Neutral => (colors.control, colors.stroke_soft, colors.secondary),
        Tone::Accent => (colors.accent_subtle, colors.accent_border, colors.accent),
        Tone::Success => (colors.success_subtle, colors.success_border, colors.success),
        Tone::Danger => (colors.danger_subtle, colors.danger_border, colors.danger),
    };
    design::caption()
        .flex()
        .items_center()
        .flex_shrink_0()
        .h(px(24.))
        .px(px(10.))
        .gap(px(4.))
        .rounded(px(999.))
        .border_1()
        .border_color(border)
        .bg(background)
        .text_color(foreground)
        .whitespace_nowrap()
        .child(text.into())
}

pub fn progress(id: impl Into<ElementId>, percent: f32, height: f32, cx: &App) -> Div {
    let colors = design::colors(cx);
    let mut track = div()
        .flex()
        .w_full()
        .h(px(height.max(0.)))
        .overflow_hidden()
        .rounded(px(999.))
        .bg(colors.layer1)
        .child(
            div()
                .flex_shrink_0()
                .w(relative(progress_fraction(percent)))
                .h_full()
                .rounded(px(999.))
                .bg(linear_gradient(
                    90.,
                    linear_color_stop(colors.accent, 0.),
                    linear_color_stop(colors.accent_hover, 1.),
                )),
        );
    // Assign the same public GPUI identity without changing the shared return
    // type into Stateful<Div>, which InteractiveElement::id would otherwise do.
    track.interactivity().element_id = Some(id.into());
    track
}

fn progress_fraction(percent: f32) -> f32 {
    if percent.is_finite() {
        percent.clamp(2., 100.) / 100.
    } else {
        0.02
    }
}

pub fn input(
    state: &Entity<InputState>,
    id: impl Into<ElementId>,
    height: f32,
    disabled: bool,
    cx: &App,
) -> Input {
    let colors = design::colors(cx);
    Input::new(state)
        .id(id)
        .disabled(disabled)
        .focus_ring(true)
        .relative()
        // Input::with_height only affects multiline inputs in component 0.10.
        .h(px(height))
        .rounded(px(8.))
        .p(px(8.))
        .gap(px(0.))
        .border_1()
        .border_color(colors.control_border)
        .bg(if disabled {
            colors.control_disabled
        } else {
            colors.control
        })
        .font_family(design::FONT_FAMILY)
        .text_size(px(14.))
        .line_height(px(20.))
        .text_color(if disabled {
            colors.disabled
        } else {
            colors.primary
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Glyph {
    #[cfg(test)]
    App,
    Folder,
    #[cfg(test)]
    Upload,
    Plus,
    Compress,
    Settings,
    Back,
    Minimize,
    Maximize,
    Restore,
    Close,
    Activity,
    Trash,
    #[cfg(test)]
    Sliders,
    Sun,
    Lightning,
    Chevron,
    UnitChevron,
}

pub fn icon(glyph: Glyph, size: f32, color: Hsla) -> Icon {
    svg_icon(glyph_svg(glyph), size, color)
}

pub fn inherited_icon(glyph: Glyph, size: f32) -> Icon {
    Icon::default()
        .data(glyph_svg(glyph))
        .size(px(size))
        .flex_shrink_0()
}

/// The upload panel heading uses the old filled rounded-square plus mark;
/// Glyph::Plus is the separate stroked plus used by the add-more button.
pub fn upload_header_icon(size: f32, color: Hsla) -> Icon {
    svg_icon(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none"><path d="M6 3a3 3 0 0 0-3 3v8a3 3 0 0 0 3 3h8a3 3 0 0 0 3-3V6a3 3 0 0 0-3-3H6Zm4 3.5a.5.5 0 0 1 .5.5v2.5H13a.5.5 0 0 1 0 1h-2.5V13a.5.5 0 0 1-1 0v-2.5H7a.5.5 0 0 1 0-1h2.5V7a.5.5 0 0 1 .5-.5Z" fill="currentColor"/></svg>"#,
        size,
        color,
    )
}

fn svg_icon(data: &[u8], size: f32, color: Hsla) -> Icon {
    Icon::default()
        .data(data)
        .size(px(size))
        .text_color(color)
        .flex_shrink_0()
}

/// GPUI SVG icons are alpha masks. Layer the original brand strokes to retain
/// the neutral document and accent arrow instead of tinting the whole mark.
pub fn brand_icon(size: f32, foreground: Hsla, accent: Hsla) -> Div {
    two_tone_icon(APP_DOCUMENT, APP_ARROW, size, foreground, accent)
}

pub fn upload_icon(size: f32, foreground: Hsla, accent: Hsla) -> Div {
    two_tone_icon(UPLOAD_DOCUMENT, UPLOAD_ARROW, size, foreground, accent)
}

pub fn sliders_icon(size: f32, foreground: Hsla, accent: Hsla) -> Div {
    two_tone_icon(SLIDERS_LINES, SLIDERS_KNOBS, size, foreground, accent)
}

fn two_tone_icon(
    foreground_svg: &[u8],
    accent_svg: &[u8],
    size: f32,
    foreground: Hsla,
    accent: Hsla,
) -> Div {
    div()
        .relative()
        .size(px(size))
        .flex_shrink_0()
        .child(
            svg_icon(foreground_svg, size, foreground)
                .absolute()
                .inset_0(),
        )
        .child(svg_icon(accent_svg, size, accent).absolute().inset_0())
}

// All geometry and stroke widths below are copied from the legacy inline SVGs
// in AppHeader, PdfUploadPanel, ActivityPanel, CompressionSettingsPanel,
// AppearanceSettingsPanel and QuickCompressPanel. Only CSS colors are replaced
// by currentColor; the original viewBoxes and opacity remain unchanged.
const APP_DOCUMENT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" fill="none"><rect x="5" y="4" width="22" height="24" rx="6" stroke="currentColor" stroke-width="1.6"/><path d="M10 11.5h12M10 16h12M10 20.5h7" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/></svg>"#;
const APP_ARROW: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" fill="none"><path d="M21 18.5l3 3-3 3" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M24 21.5h-8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>"#;
const UPLOAD_DOCUMENT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" fill="none"><rect x="8" y="6" width="32" height="36" rx="4" stroke="currentColor" stroke-width="1.5" fill="none" opacity="0.45"/></svg>"#;
const UPLOAD_ARROW: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" fill="none"><path d="M24 32V18m0 0l-5 5m5-5l5 5" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"#;
const SLIDERS_LINES: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none"><path d="M3 6.5h5.5M12.5 6.5H17M3 13.5h2.5M9.5 13.5H17" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>"#;
const SLIDERS_KNOBS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none"><circle cx="10" cy="6.5" r="2.3" stroke="currentColor" stroke-width="1.4"/><circle cx="7" cy="13.5" r="2.3" stroke="currentColor" stroke-width="1.4"/></svg>"#;

fn glyph_svg(glyph: Glyph) -> &'static [u8] {
    match glyph {
        #[cfg(test)]
        Glyph::App => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" fill="none"><rect x="5" y="4" width="22" height="24" rx="6" stroke="currentColor" stroke-width="1.6"/><path d="M10 11.5h12M10 16h12M10 20.5h7" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"/><path d="M21 18.5l3 3-3 3" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><path d="M24 21.5h-8" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"/></svg>"#,
        Glyph::Folder => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="M2 4.5A1.5 1.5 0 0 1 3.5 3h2.879a1.5 1.5 0 0 1 1.06.44L8.56 4.56A1.5 1.5 0 0 0 9.621 5H12.5A1.5 1.5 0 0 1 14 6.5v5a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 11.5v-7Z" stroke="currentColor" stroke-width="1.2" fill="none"/></svg>"#,
        #[cfg(test)]
        Glyph::Upload => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 48 48" fill="none"><rect x="8" y="6" width="32" height="36" rx="4" stroke="currentColor" stroke-width="1.5" fill="none" opacity="0.45"/><path d="M24 32V18m0 0l-5 5m5-5l5 5" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"#,
        Glyph::Plus => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" fill="none"><path d="M6 2.5v7M2.5 6h7" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>"#,
        Glyph::Compress => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none"><path d="M4 8h8M8 4v8" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>"#,
        Glyph::Settings => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none"><path d="M10 12.5a2.5 2.5 0 1 0 0-5 2.5 2.5 0 0 0 0 5Z" stroke="currentColor" stroke-width="1.3"/><path d="M16.16 12.42a1.27 1.27 0 0 0 .25 1.4l.05.05a1.54 1.54 0 1 1-2.18 2.18l-.05-.05a1.27 1.27 0 0 0-1.4-.25 1.27 1.27 0 0 0-.77 1.16v.14a1.54 1.54 0 0 1-3.08 0v-.07a1.27 1.27 0 0 0-.83-1.16 1.27 1.27 0 0 0-1.4.25l-.05.05A1.54 1.54 0 1 1 4.52 14l.05-.05a1.27 1.27 0 0 0 .25-1.4 1.27 1.27 0 0 0-.25-1.4h-.14a1.54 1.54 0 0 1 0-3.08h.07a1.27 1.27 0 0 0 1.16-.83 1.27 1.27 0 0 0-.25-1.4L4.45 6.42A1.54 1.54 0 1 1 6.63 4.24l.05.05a1.27 1.27 0 0 0 1.4.25h.06a1.27 1.27 0 0 0 .77-1.16v-.14a1.54 1.54 0 0 1 3.08 0v.07a1.27 1.27 0 0 0 .77 1.16 1.27 1.27 0 0 0 1.4-.25l.05-.05a1.54 1.54 0 1 1 2.18 2.18l-.05.05a1.27 1.27 0 0 0-.25 1.4v.06a1.27 1.27 0 0 0 1.16.77h.14a1.54 1.54 0 0 1 0 3.08h-.07a1.27 1.27 0 0 0-1.16.77Z" stroke="currentColor" stroke-width="1.1"/></svg>"#,
        Glyph::Back => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" fill="none"><path d="M7.5 2.5 4 6l3.5 3.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/></svg>"#,
        Glyph::Minimize => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" fill="none"><path d="M2 6h8" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>"#,
        Glyph::Maximize => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" fill="none"><rect x="2.5" y="2.5" width="7" height="7" rx="1" stroke="currentColor" stroke-width="1.2"/></svg>"#,
        Glyph::Restore => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" fill="none"><path d="M3.5 2.5h5a1 1 0 0 1 1 1v5" stroke="currentColor" stroke-width="1.2" stroke-linecap="round"/><rect x="2.5" y="4.5" width="5" height="5" rx="1" stroke="currentColor" stroke-width="1.2"/></svg>"#,
        Glyph::Close => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" fill="none"><path d="M3 3l6 6M9 3 3 9" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>"#,
        Glyph::Activity => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none"><path d="M3 10h2l2-5 3 10 2-5h5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"#,
        // The old queue's delete affordance is an X, not a substituted trashcan.
        Glyph::Trash => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" fill="none"><path d="M3 3l6 6M9 3l-6 6" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"/></svg>"#,
        #[cfg(test)]
        Glyph::Sliders => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none"><path d="M3 6.5h5.5M12.5 6.5H17M3 13.5h2.5M9.5 13.5H17" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/><circle cx="10" cy="6.5" r="2.3" stroke="currentColor" stroke-width="1.4"/><circle cx="7" cy="13.5" r="2.3" stroke="currentColor" stroke-width="1.4"/></svg>"#,
        Glyph::Sun => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 18" fill="none"><circle cx="9" cy="9" r="3.2" stroke="currentColor" stroke-width="1.4"/><path d="M9 1.8v1.6M9 14.6v1.6M1.8 9h1.6M14.6 9h1.6M3.9 3.9l1.1 1.1M13 13l1.1 1.1M14.1 3.9 13 5M5 13l-1.1 1.1" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>"#,
        Glyph::Lightning => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 18 18" fill="none"><path d="M10.5 2 4.8 9.2h3.4L8 16l5.7-7.2h-3.4L10.5 2Z" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round"/></svg>"#,
        Glyph::UnitChevron => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 6" fill="none"><path d="M1 1.5 4 4.5 7 1.5" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/></svg>"#,
        Glyph::Chevron => br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 12" fill="none"><path d="M3 4.5l3 3 3-3" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"#,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_keeps_the_original_two_percent_minimum() {
        assert_eq!(progress_fraction(-10.), 0.02);
        assert_eq!(progress_fraction(0.), 0.02);
        assert_eq!(progress_fraction(2.), 0.02);
        assert_eq!(progress_fraction(37.5), 0.375);
        assert_eq!(progress_fraction(100.), 1.);
        assert_eq!(progress_fraction(150.), 1.);
        assert_eq!(progress_fraction(f32::NAN), 0.02);
        assert_eq!(progress_fraction(f32::INFINITY), 0.02);
    }

    #[test]
    fn every_glyph_reuses_a_self_contained_legacy_svg() {
        for glyph in [
            Glyph::App,
            Glyph::Folder,
            Glyph::Upload,
            Glyph::Plus,
            Glyph::Compress,
            Glyph::Settings,
            Glyph::Back,
            Glyph::Minimize,
            Glyph::Maximize,
            Glyph::Restore,
            Glyph::Close,
            Glyph::Activity,
            Glyph::Trash,
            Glyph::Sliders,
            Glyph::Sun,
            Glyph::Lightning,
            Glyph::Chevron,
            Glyph::UnitChevron,
        ] {
            let svg = std::str::from_utf8(glyph_svg(glyph)).unwrap();
            assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
            assert!(svg.contains("viewBox=\"0 0 "));
            assert!(svg.contains("currentColor"));
            assert!(svg.ends_with("</svg>"));
            assert!(!svg.contains("var("));
            assert!(!svg.contains("href="));
        }
        let upload = std::str::from_utf8(glyph_svg(Glyph::Upload)).unwrap();
        assert!(upload.contains("opacity=\"0.45\""));
        let trash = std::str::from_utf8(glyph_svg(Glyph::Trash)).unwrap();
        assert!(trash.contains("M3 3l6 6M9 3l-6 6"));
        assert!(
            !std::str::from_utf8(APP_DOCUMENT)
                .unwrap()
                .contains("M21 18.5")
        );
        assert!(std::str::from_utf8(APP_ARROW).unwrap().contains("M21 18.5"));
    }

    #[gpui::test]
    fn controls_keep_the_shared_dimensions_and_progress_identity(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            let mut standard = button("standard", "Start", ButtonKind::Accent, false, cx);
            assert_eq!(standard.style().size.height, Some(px(36.).into()));
            assert_eq!(standard.style().padding.left, Some(px(14.).into()));
            assert_eq!(standard.style().padding.right, Some(px(14.).into()));
            let mut small = small_button("small", "Settings", ButtonKind::Default, false, cx);
            assert_eq!(small.style().size.height, Some(px(32.).into()));
            assert_eq!(small.style().padding.left, Some(px(12.).into()));
            let mut switch = toggle("switch", "Optimize images", true, false, cx);
            assert_eq!(switch.style().size.width, Some(px(38.).into()));
            assert_eq!(switch.style().size.height, Some(px(22.).into()));
            let mut track = progress("progress", 40., 4., cx);
            assert_eq!(track.style().size.height, Some(px(4.).into()));
            assert_eq!(track.interactivity().element_id, Some("progress".into()));
            let mut tag = badge("Ready", Tone::Success, cx);
            assert_eq!(tag.style().size.height, Some(px(24.).into()));
            assert_eq!(tag.style().text.font_size, Some(px(12.).into()));
            assert_eq!(tag.style().text.line_height, Some(px(16.).into()));
        });
    }
}
