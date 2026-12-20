use std::{io, rc::Rc, sync::Arc};

use gpui::{
    AnyWindowHandle, App, AppContext, ElementId, HeadlessAppContext, Modifiers, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Platform, PlatformInput,
    PlatformTextSystem, Point, Result, TestAppContext, Window,
};
use gpui_kit::base::test_support;

/// Real text shaping and native offscreen rendering, not TestAppContext's fake text.
///
/// The native platform factory supplies a real renderer where supported.
/// A missing renderer is an error, never a screenshot without rendered pixels.
/// Native platform/font requirements make screenshot tests opt-in.
pub struct HeadlessRenderContext {
    pub cx: HeadlessAppContext,
    pub platform_text_system: Arc<dyn PlatformTextSystem>,
    // Drop the headless app/windows before their native text backend's owner.
    pub(crate) _platform: Rc<dyn Platform>,
}

impl HeadlessRenderContext {
    pub fn new() -> Result<Self> {
        let platform = gpui_platform::current_platform(true);
        let platform_text_system = platform.text_system();
        // Linux without the compiled x11/wayland features returns NoopTextSystem.
        // It can produce layout but no glyph pixels, so it is not a valid backend.
        if platform_text_system.all_font_names().is_empty() {
            return Err(io::Error::other(
                "no real platform fonts; install system fonts and enable the native text backend",
            )
            .into());
        }
        let mut cx = HeadlessAppContext::with_platform(
            Arc::clone(&platform_text_system),
            Arc::new(gpui_kit::assets::AllAssets),
            || {
                let renderer = gpui_platform::current_headless_renderer()?.ok_or_else(|| {
                    io::Error::other("the selected GPUI platform has no native headless renderer")
                })?;
                Ok(Some(renderer))
            },
        );
        cx.update(gpui_kit::init);
        cx.allow_parking();
        Ok(Self {
            cx,
            platform_text_system,
            _platform: platform,
        })
    }

    /// Draw and drain asynchronous asset loads before capturing the last scene.
    /// This neither sleeps nor advances the simulated clock.
    pub fn render_window(&mut self, window: AnyWindowHandle) -> Result<()> {
        for _ in 0..3 {
            self.cx.run_until_parked();
            self.cx
                .update_window(window, |_, window, cx| render_frame(window, cx))?;
        }
        self.cx.run_until_parked();
        self.cx
            .update_window(window, |_, window, cx| render_frame(window, cx))?;
        Ok(())
    }
}

pub fn render_frame(window: &mut Window, cx: &mut App) {
    window.refresh();
    window.draw(cx).clear(cx);
}

pub fn center_of(window: &Window, id: &'static str) -> Point<Pixels> {
    let element = test_support::find(window, &[], &ElementId::from(id)).unwrap_or_else(|| {
        panic!(
            "missing {id:?}; registered: {}",
            test_support::registered_paths(window)
        )
    });
    assert!(element.visible(), "{id:?} is not visible");
    element.bounds().center()
}

/// Real hit testing without polling async work, so tests can assert the
/// loading/saving state before their background task finishes.
pub fn click_window(window: &mut Window, id: &'static str, cx: &mut App) {
    render_frame(window, cx);
    let position = center_of(window, id);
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
}

pub fn click(cx: &mut TestAppContext, window: AnyWindowHandle, id: &'static str) {
    cx.update_window(window, |_, window, cx| click_window(window, id, cx))
        .unwrap();
}

/// Base buttons activate on key release; dispatch_keystroke alone only sends down.
pub fn press_key(cx: &mut TestAppContext, window: AnyWindowHandle, key: &str) {
    cx.update_window(window, |_, window, cx| {
        render_frame(window, cx);
        let keystroke = gpui::Keystroke::parse_with_os(key, cx.platform_info().os).unwrap();
        window.dispatch_event(
            PlatformInput::KeyDown(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(PlatformInput::KeyUp(gpui::KeyUpEvent { keystroke }), cx);
        render_frame(window, cx);
    })
    .unwrap();
}

#[cfg(test)]
mod tests {
    use gpui::{
        AssetSource, Context, FontId, FontRun, Render, RenderGlyphParams, div, font, prelude::*,
        px, rgb, size, svg,
    };

    use super::*;

    const SMOKE_ICON: &str = "icons/monitor-cog.svg";

    #[test]
    fn headless_assets_include_the_complete_icon_catalog() -> Result<()> {
        let assets = gpui_kit::assets::AllAssets;
        let catalog = assets.list("icons/")?;
        for path in [SMOKE_ICON, "icons/scan-text.svg"] {
            assert!(catalog.iter().any(|entry| entry.as_ref() == path));
            let bytes = assets.load(path)?.expect("complete catalog has SVG bytes");
            assert!(std::str::from_utf8(&bytes)?.contains("<svg"));
        }
        Ok(())
    }

    struct ScreenshotSmoke {
        font_family: &'static str,
    }

    impl Render for ScreenshotSmoke {
        fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_col()
                .gap(px(12.))
                .p(px(24.))
                .bg(rgb(0x102030))
                .font_family(self.font_family)
                .text_size(px(20.))
                .line_height(px(28.))
                .text_color(rgb(0xffffff))
                .child("GPUI native headless rendering")
                .child("Wim 压缩")
                .child(
                    svg()
                        .path(SMOKE_ICON)
                        .size(px(48.))
                        .text_color(rgb(0x00ff00)),
                )
                .child(div().w(px(80.)).h(px(24.)).bg(rgb(0xff0000)))
        }
    }

    fn verify_real_glyphs(text_system: &dyn PlatformTextSystem, font_id: FontId) -> Result<()> {
        for sample in ["Wim", "压缩"] {
            let layout = text_system.layout_line(
                sample,
                px(20.),
                &[FontRun {
                    len: sample.len(),
                    font_id,
                }],
            );
            assert!(layout.width > px(0.), "no real layout for {sample:?}");
            let mut glyph_count = 0;
            for run in &layout.runs {
                for glyph in &run.glyphs {
                    glyph_count += 1;
                    assert_ne!(
                        glyph.id.0, 0,
                        "missing glyph in {sample:?}; install CJK fonts"
                    );
                    let params = RenderGlyphParams {
                        font_id: run.font_id,
                        glyph_id: glyph.id,
                        font_size: px(20.),
                        subpixel_variant: gpui::point(0, 0),
                        scale_factor: 2.,
                        is_emoji: glyph.is_emoji,
                        subpixel_rendering: false,
                        dilation: 0,
                    };
                    let bounds = text_system.glyph_raster_bounds(&params)?;
                    let (bitmap_size, bitmap) = text_system.rasterize_glyph(&params, bounds)?;
                    assert!(bitmap_size.width.0 > 0 && bitmap_size.height.0 > 0);
                    assert!(
                        bitmap.iter().any(|byte| *byte != 0),
                        "no real glyph pixels for {sample:?}"
                    );
                }
            }
            assert!(glyph_count > 0, "no shaped glyphs for {sample:?}");
        }
        Ok(())
    }

    #[test]
    fn title_bar_control_icons_are_in_the_registered_asset_set() {
        use gpui::AssetSource;
        for name in ["minimize", "maximize", "restore", "close"] {
            let path = format!("icons/window-{name}.svg");
            let bytes = gpui_kit::assets::AllAssets
                .load(&path)
                .expect("asset lookup")
                .unwrap_or_else(|| panic!("{path} missing from the bundled assets"));
            assert!(!bytes.is_empty(), "{path} is empty");
        }
    }

    #[test]
    fn native_repository_workflows_are_valid_yaml() {
        let documents = [
            ("CI", include_str!("../../../.github/workflows/ci.yml")),
            (
                "Release",
                include_str!("../../../.github/workflows/release.yml"),
            ),
            (
                "Audit",
                include_str!("../../../.github/workflows/audit.yml"),
            ),
            (
                "Android",
                include_str!("../../../.github/workflows/android.yml"),
            ),
            (
                "AUR Publish",
                include_str!("../../../.github/workflows/aur-publish.yml"),
            ),
            (
                "Dependabot",
                include_str!("../../../.github/dependabot.yml"),
            ),
        ];
        for (name, source) in documents {
            let value: serde_json::Value = serde_saphyr::from_str(source)
                .unwrap_or_else(|error| panic!("{name} YAML is invalid: {error}"));
            assert!(value.is_object(), "{name} must be a mapping");
            if name == "Release" {
                assert_eq!(
                    value["on"]["workflow_dispatch"]["inputs"]["upload_to_draft"]["default"],
                    false
                );
                assert_eq!(
                    value["jobs"]["finalize-draft"]["concurrency"]["cancel-in-progress"],
                    false
                );
                assert!(!source.contains("tauri-apps/tauri-action"));
            }
        }
    }

    #[test]
    #[ignore = "Requires real Latin/CJK system fonts and a native GPUI headless renderer; run explicitly with --ignored"]
    fn native_headless_screenshot_smoke() -> Result<()> {
        // No production AppView, network services, or configuration paths are used.
        let mut headless = HeadlessRenderContext::new()?;
        let font_names = headless.platform_text_system.all_font_names();
        let family = [
            "Arial",
            "Noto Sans",
            "Liberation Sans",
            "DejaVu Sans",
            "Segoe UI",
            "Helvetica",
        ]
        .into_iter()
        .find(|family| font_names.iter().any(|name| name.as_str() == *family))
        .ok_or_else(|| {
            io::Error::other("install a real Latin sans-serif font for the smoke test")
        })?;
        let font_id = headless.platform_text_system.font_id(&font(family))?;
        verify_real_glyphs(headless.platform_text_system.as_ref(), font_id)?;

        let logical_size = size(px(480.), px(240.));
        let window = headless.cx.open_window(logical_size, |_, cx| {
            cx.new(|_| ScreenshotSmoke {
                font_family: family,
            })
        })?;
        let window = window.into();
        headless.render_window(window)?;
        let (device_size, dpr) = headless.cx.update_window(window, |_, window, _| {
            assert_eq!(window.viewport_size(), logical_size);
            let dpr = window.scale_factor();
            (window.viewport_size().to_device_pixels(dpr), dpr)
        })?;
        let image = headless.cx.capture_screenshot(window)?;
        let dimensions = image.dimensions();
        assert_eq!(
            dimensions,
            (device_size.width.0 as u32, device_size.height.0 as u32)
        );
        assert!(image.pixels().any(|pixel| pixel[3] != 0));
        assert!(image.pixels().any(|pixel| pixel != image.get_pixel(0, 0)));
        assert!(
            image
                .pixels()
                .any(|pixel| pixel[0] > 200 && pixel[1] > 200 && pixel[2] > 200),
            "screenshot has no white text pixels"
        );
        assert!(
            image
                .pixels()
                .any(|pixel| pixel[0] < 80 && pixel[1] > 200 && pixel[2] < 80),
            "screenshot has no green SVG pixels; asynchronous assets were not rendered"
        );
        assert!(
            image
                .pixels()
                .any(|pixel| pixel[0] > 200 && pixel[1] < 80 && pixel[2] < 80),
            "screenshot has no red quad pixels"
        );

        let output = std::env::var_os("PDF_COMPRESSOR_SMOKE_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/gui-headless")
            });
        std::fs::create_dir_all(&output)?;
        let path = output.canonicalize()?.join("native-smoke.png");
        if path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "smoke evidence already exists; choose a fresh PDF_COMPRESSOR_SMOKE_DIR",
            )
            .into());
        }
        image.save(&path)?;
        let png = std::fs::read(&path)?;
        assert!(png.len() >= 24);
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes(png[16..20].try_into()?), dimensions.0);
        assert_eq!(u32::from_be_bytes(png[20..24].try_into()?), dimensions.1);
        println!(
            "HEADLESS_SCREENSHOT_COMPLETE {} {}x{} DPR={dpr} font={family}",
            path.display(),
            dimensions.0,
            dimensions.1
        );
        Ok(())
    }
}
