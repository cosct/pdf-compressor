//! Original upload surface and the docked compression/activity rail.

use std::{
    cell::Cell,
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Focusable, Hsla, KeyDownEvent, MouseButton, Pixels, RenderImage,
    Rgba, ScrollHandle, UniformListScrollHandle, Window, div, img, point, px, uniform_list,
};
use gpui_component::popover::Popover;
use gpui_component::{FocusableExt, h_flex, v_flex};
use gpui_kit::base::{ElementExt, Scrollbar, ScrollbarHandle, ScrollbarMode, TestSupportExt};

use super::{
    AppView, copy, design,
    primitives::{self, ButtonKind, Glyph, Tone},
};
use crate::app::{
    job::{Job, JobStatus},
    messages,
    notices::{Notice, NoticeTone},
    quick_profile::{ColorMode, TargetUnit},
    settings::Preset,
};

const UNITS: [TargetUnit; 3] = [TargetUnit::Kb, TargetUnit::Mb, TargetUnit::Gb];
const VIRTUAL_QUEUE_THRESHOLD: usize = 16;
const QUEUE_ROW_GAP: f32 = 12.;
const DROP_RESIZE_BURST_WINDOW: Duration = Duration::from_millis(150);
const DROP_RESIZE_DEBOUNCE: Duration = Duration::from_millis(80);

#[derive(Clone, Copy, PartialEq, Eq)]
struct DropImageKey {
    width_bits: u32,
    height_bits: u32,
    scale_bits: u32,
    dark: bool,
    feedback_visible: bool,
}

struct CachedDropImage {
    key: DropImageKey,
    image: Arc<RenderImage>,
}

struct DropImageSpec {
    width: f32,
    height: f32,
    measured: bool,
    feedback_visible: bool,
}

#[derive(Default)]
struct UploadUi {
    feedback: Option<&'static str>,
    feedback_generation: u64,
    list_height: Pixels,
    stage_size: gpui::Size<Pixels>,
    drop_size: gpui::Size<Pixels>,
    drop_image: Option<CachedDropImage>,
    drop_image_rendered_at: Option<Instant>,
    drop_image_pending_key: Option<DropImageKey>,
    drop_image_generation: u64,
    scroll: ScrollHandle,
    virtual_scroll: UniformListScrollHandle,
}

impl AppView {
    fn show_upload_feedback(
        &mut self,
        ui: &gpui::Entity<UploadUi>,
        key: &'static str,
        cx: &mut Context<'_, Self>,
    ) {
        let generation = ui.update(cx, |ui, cx| {
            ui.feedback = Some(key);
            ui.feedback_generation = ui.feedback_generation.wrapping_add(1);
            cx.notify();
            ui.feedback_generation
        });
        let ui = ui.downgrade();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(6)).await;
            let _ = this.update(cx, |_, cx| {
                let _ = ui.update(cx, |ui, cx| {
                    if ui.feedback_generation == generation {
                        ui.feedback = None;
                        cx.notify();
                    }
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_upload_stage(
        &self,
        content: AnyElement,
        ui: &gpui::Entity<UploadUi>,
        feedback: Option<&'static str>,
        empty: bool,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let c = design::colors(cx);
        let observed_ui = ui.clone();
        let view = cx.entity().downgrade();
        let stage = v_flex()
            .id("upload-stage")
            .test_support()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .gap(px(12.))
            .on_prepaint(move |bounds, _, cx| {
                if observed_ui.read(cx).stage_size != bounds.size {
                    observed_ui.update(cx, |ui, _| ui.stage_size = bounds.size);
                    let _ = view.update(cx, |_, cx| cx.notify());
                }
            });
        let Some(key) = feedback else {
            return stage.child(content).into_any_element();
        };
        let warning = design::body()
            .id("drop-feedback")
            .test_support()
            .role(gpui::Role::Alert)
            .flex()
            .items_start()
            .px(px(16.))
            .py(px(14.))
            .rounded(px(12.))
            .border_1()
            .border_color(c.warning_border)
            .bg(c.warning_subtle)
            .font_weight(gpui::FontWeight::BOLD)
            .child(copy::text(key));
        if empty {
            stage
                .child(content)
                .child(warning.flex_shrink_0())
                .into_any_element()
        } else {
            let height = ui.read(cx).stage_size.height;
            let height = if height > px(0.) {
                f32::from(height)
            } else {
                (f32::from(window.viewport_size().height) - 159.).max(0.)
            };
            // CSS has `grid-template-rows:1fr` plus an implicit auto queue row.
            // Percentage-height files contribute their *auto* content height to
            // that row before their five-slot height resolves. Taffy does not
            // retain this cyclic intrinsic contribution, so reproduce it here.
            let row_intrinsic = 2. + 28. + 22. + 22. + 16. + 12. + 8. + 5.;
            let count = self.queue.jobs.len() as f32;
            let intrinsic = 38. + 34. + 14. + count * row_intrinsic + (count - 1.).max(0.) * 12.;
            let queue_height = intrinsic.min((height - 50. - 12.).max(0.));
            stage
                .child(warning.flex_1().min_h(px(50.)))
                .child(
                    v_flex()
                        .h(px(queue_height))
                        .min_h(px(0.))
                        .flex_shrink_0()
                        .child(content),
                )
                .into_any_element()
        }
    }

    pub(super) fn render_main(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let height = f32::from(window.viewport_size().height);
        let queue = self.render_upload(window, cx);
        let rail = self.render_rail(window, cx);
        h_flex()
            .id("shell-frame")
            .test_support()
            .flex_1()
            .min_h(px(0.))
            .w_full()
            .px(px(20.))
            .pt(px(16.))
            .pb(px(20.))
            .gap(px(16.))
            .child(queue)
            .child(rail)
            .when(height < 800., |frame| frame.overflow_y_scroll())
            .into_any_element()
    }

    fn render_upload(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> AnyElement {
        let c = design::colors(cx);
        let locked = self.queue.is_locked();
        let ui = window.use_keyed_state("upload-ui", cx, |_, _| UploadUi::default());
        let drop_ui = ui.clone();
        let feedback = ui.read(cx).feedback;
        let mut right = h_flex().gap(px(8.)).items_center();
        if !self.queue.jobs.is_empty() {
            right = right.child(primitives::badge(
                plural("queue.count", self.queue.jobs.len()),
                Tone::Neutral,
                cx,
            ));
        }
        if locked {
            right = right.child(primitives::badge(
                copy::text("upload.lockedTag"),
                Tone::Accent,
                cx,
            ));
        }
        let header = h_flex()
            .min_h(px(22.))
            .flex_shrink_0()
            .w_full()
            .justify_between()
            .items_center()
            .gap(px(12.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(primitives::upload_header_icon(20., c.accent))
                    .child(design::section().child(copy::text("upload.eyebrow"))),
            )
            .child(right);
        let mut panel = design::card(cx)
            .id("upload-panel")
            .test_support()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .overflow_hidden()
            .drag_over::<gpui::ExternalPaths>(|style, _, _, cx| {
                style
                    .border_color(design::colors(cx).accent_border)
                    .shadow(design::focus_shadow(cx))
            })
            .on_drop(
                cx.listener(move |this, paths: &gpui::ExternalPaths, _, cx| {
                    if this.queue.is_locked() {
                        this.show_upload_feedback(&drop_ui, "upload.lockedHint", cx);
                        return;
                    }
                    let paths = paths
                        .paths()
                        .iter()
                        .filter(|path| crate::app::format::is_pdf(path))
                        .cloned()
                        .collect::<Vec<_>>();
                    if paths.is_empty() {
                        this.show_upload_feedback(&drop_ui, "intake.invalidDrop", cx);
                        return;
                    }
                    drop_ui.update(cx, |ui, _| ui.feedback = None);
                    this.add_paths(paths, cx);
                }),
            )
            .child(header);
        if self.queue.jobs.is_empty() {
            let observed_size = ui.read(cx).drop_size;
            let measured = observed_size.width > px(0.) && observed_size.height > px(0.);
            let stage_width = ui.read(cx).stage_size.width;
            let width = if observed_size.width > px(0.) {
                f32::from(observed_size.width)
            } else if stage_width > px(0.) {
                f32::from(stage_width)
            } else {
                (f32::from(window.viewport_size().width) - 518.).max(1.)
            };
            let height = if observed_size.height > px(0.) {
                f32::from(observed_size.height)
            } else {
                (f32::from(window.viewport_size().height)
                    - 157.
                    - if feedback.is_some() { 62. } else { 0. })
                .max(1.)
            };
            let observed_ui = ui.clone();
            let view = cx.entity().downgrade();
            let mut zone = div()
                .id("dropzone")
                .test_support()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .rounded(px(22.))
                .p(px(24.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .on_prepaint(move |bounds, _, cx| {
                    if observed_ui.read(cx).drop_size != bounds.size {
                        observed_ui.update(cx, |ui, _| ui.drop_size = bounds.size);
                        let _ = view.update(cx, |_, cx| cx.notify());
                    }
                });
            if let Some(image) = self.ensure_drop_image(
                &ui,
                DropImageSpec {
                    width,
                    height,
                    measured,
                    feedback_visible: feedback.is_some(),
                },
                c,
                window,
                cx,
            ) {
                zone = zone.child(
                    img(image)
                        .absolute()
                        .inset_0()
                        .size_full()
                        .object_fit(gpui::ObjectFit::Fill)
                        .rounded(px(22.)),
                );
            } else {
                zone = zone.bg(c.layer2).border_1().border_color(c.divider);
            }
            let label = copy::text(if self.native_available {
                "intake.browse"
            } else {
                "intake.browseDisabledPreview"
            });
            let content = zone.child(
                v_flex()
                    .relative()
                    .w_full()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .w(px(48.))
                            .h(px(52.))
                            .child(primitives::upload_icon(48., c.tertiary, c.accent)),
                    )
                    .child(
                        v_flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                design::section()
                                    .text_color(c.primary)
                                    .child(copy::text("upload.dropTitle")),
                            )
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .line_height(px(22.))
                                    .text_color(c.secondary)
                                    .child(copy::text("upload.dropHint")),
                            ),
                    )
                    .child(
                        primitives::button(
                            "browse",
                            "",
                            ButtonKind::Accent,
                            !self.native_available,
                            cx,
                        )
                        .accessibility_label(label.clone())
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .items_center()
                                .child(primitives::icon(
                                    Glyph::Folder,
                                    16.,
                                    if self.native_available {
                                        c.accent_text
                                    } else {
                                        c.disabled
                                    },
                                ))
                                .child(design::body().child(label)),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.browse(cx))),
                    ),
            );
            panel = panel.child(self.render_upload_stage(
                content.into_any_element(),
                &ui,
                feedback,
                true,
                window,
                cx,
            ));
        } else {
            let measured_height = f32::from(ui.read(cx).list_height);
            let list_height = if measured_height > 0. {
                measured_height
            } else {
                (f32::from(window.viewport_size().height) - 245.).max(0.)
            };
            let row_height = queue_row_height(list_height);
            let job_count = self.queue.jobs.len();
            let overflow =
                job_count as f32 * (row_height + QUEUE_ROW_GAP) - QUEUE_ROW_GAP > list_height;
            let view = cx.entity().downgrade();
            let observed_ui = ui.clone();
            let heading = h_flex()
                .h(px(34.))
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.))
                        .gap(px(12.))
                        .items_baseline()
                        .child(design::section().child(copy::text("upload.queueTitle")))
                        .child(
                            design::caption()
                                .min_w(px(0.))
                                .text_color(c.tertiary)
                                .text_ellipsis()
                                .child(copy::text("upload.queueHint")),
                        ),
                )
                .child(
                    primitives::small_button("browse", "", ButtonKind::Subtle, locked, cx)
                        .accessibility_label(copy::text("upload.addMore"))
                        .rounded(px(12.))
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .items_center()
                                .child(primitives::icon(Glyph::Plus, 12., c.primary))
                                .child(design::caption().child(copy::text("upload.addMore"))),
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.browse(cx))),
                );
            let (queue_body, scrollbar) = if job_count <= VIRTUAL_QUEUE_THRESHOLD {
                let scroll = ui.read(cx).scroll.clone();
                let rows = (0..job_count)
                    .map(|index| self.render_queue_row(index, row_height, window, cx))
                    .collect::<Vec<_>>();
                let list = v_flex()
                    .id("queue")
                    .test_support()
                    .flex_1()
                    .min_h(px(0.))
                    .gap(px(QUEUE_ROW_GAP))
                    .pr(px(if overflow { 10. } else { 4. }))
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .on_scroll(cx.listener(|this, _, window, cx| {
                        this.close_context_menu(window, cx);
                    }))
                    .on_prepaint(move |bounds, _, cx| {
                        if observed_ui.read(cx).list_height != bounds.size.height {
                            observed_ui.update(cx, |ui, _| ui.list_height = bounds.size.height);
                            let _ = view.update(cx, |_, cx| cx.notify());
                        }
                    })
                    .children(rows)
                    .into_any_element();
                (list, queue_scrollbar(&scroll, cx))
            } else {
                let virtual_scroll = ui.read(cx).virtual_scroll.clone();
                let list = uniform_list(
                    "queue",
                    job_count,
                    cx.processor(move |this, range: Range<usize>, window, cx| {
                        let total = this.queue.jobs.len();
                        range
                            .filter(|&index| index < total)
                            .map(|index| {
                                let row = this.render_queue_row(index, row_height, window, cx);
                                v_flex()
                                    .w_full()
                                    .h(px(row_height + QUEUE_ROW_GAP))
                                    .child(row)
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&virtual_scroll)
                .size_full()
                .pr(px(if overflow { 10. } else { 4. }))
                .on_scroll(cx.listener(|this, _, window, cx| {
                    this.close_context_menu(window, cx);
                }))
                .test_support();
                let wrapped = v_flex()
                    .flex_1()
                    .min_h(px(0.))
                    .w_full()
                    .on_prepaint(move |bounds, _, cx| {
                        if observed_ui.read(cx).list_height != bounds.size.height {
                            observed_ui.update(cx, |ui, _| ui.list_height = bounds.size.height);
                            let _ = view.update(cx, |_, cx| cx.notify());
                        }
                    })
                    .child(list)
                    .into_any_element();
                (wrapped, queue_scrollbar(&virtual_scroll, cx))
            };
            let content = v_flex()
                .id("queue-shell")
                .test_support()
                .relative()
                .flex_1()
                .min_h(px(0.))
                .p(px(18.))
                .rounded(px(22.))
                .border_1()
                .border_color(c.stroke_card)
                .bg(alpha(c.layer2, 0.92))
                .gap(px(14.))
                .child(heading)
                .child(queue_body)
                .child(scrollbar);
            panel = panel.child(self.render_upload_stage(
                content.into_any_element(),
                &ui,
                feedback,
                false,
                window,
                cx,
            ));
        }
        panel.into_any_element()
    }

    fn render_queue_row(
        &mut self,
        index: usize,
        height: f32,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let Some(job) = self.queue.jobs.get(index) else {
            return div().into_any_element();
        };
        let id = job.id;
        let c = design::colors(cx);
        let selected = self.queue.selected == Some(id);
        let locked = self.queue.is_locked();
        let focus = self
            .row_focus
            .entry(id)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let bounds = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let painted_bounds = bounds.clone();
        let key_bounds = bounds;
        let clicked_focus = focus.clone();
        let mut meta = h_flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(8.))
            .gap_y(px(5.))
            .child(
                primitives::badge(
                    if job.settings.target_file_size_mb.is_some() {
                        copy::text("settings.targetMode")
                    } else {
                        preset_label(job.settings.preset)
                    },
                    Tone::Neutral,
                    cx,
                )
                .h(px(22.))
                .px(px(6.))
                .text_size(px(11.)),
            );
        if job.analysis.is_some() && !job.use_recommended_settings {
            meta = meta.child(
                primitives::badge(copy::text("queue.overrideTag"), Tone::Accent, cx)
                    .h(px(22.))
                    .px(px(6.))
                    .text_size(px(11.)),
            );
        }
        for text in job_meta(job) {
            meta = meta.child(design::caption().text_color(c.tertiary).child(text));
        }
        let info = v_flex()
            .flex_1()
            .min_w(px(0.))
            .gap(px(6.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w(px(0.))
                    .child(
                        primitives::badge(status_label(job.status), status_tone(job.status), cx)
                            .h(px(22.))
                            .px(px(6.))
                            .text_size(px(11.)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(15.))
                            .line_height(px(22.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.primary)
                            .text_ellipsis()
                            .child(job.file_name.clone()),
                    ),
            )
            .child(meta)
            .child(
                design::caption()
                    .text_color(c.tertiary)
                    .text_ellipsis()
                    .child(job.source_path.to_string_lossy().into_owned()),
            );
        let value = if job.status == JobStatus::Success {
            100.
        } else {
            job.progress.percent.max(2.)
        };
        div()
            .id(("job", id.0))
            .test_support()
            .track_focus(&focus)
            .relative()
            .w_full()
            .h(px(height))
            .min_h(px(96.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(8.))
            .py(px(14.))
            .px(px(16.))
            .rounded(px(8.))
            .border_1()
            .border_color(if selected {
                c.accent_border
            } else {
                c.stroke_card
            })
            .bg(if selected {
                c.accent_subtle
            } else {
                alpha(c.layer1, 0.88)
            })
            .cursor(gpui::CursorStyle::PointingHand)
            .hover(move |style| {
                style.bg(c.surface_hover).border_color(if selected {
                    c.accent_border
                } else {
                    c.control_border
                })
            })
            .focus_visible(|style| style.shadow(design::focus_shadow(cx)))
            .on_prepaint(move |mut bounds, _, _| {
                bounds.origin -= point(px(1.), px(1.));
                bounds.size.width += px(2.);
                bounds.size.height += px(2.);
                painted_bounds.set(bounds);
            })
            .child(
                h_flex().items_center().gap(px(12.)).child(info).child(
                    gpui_kit::base::Button::new(("remove", id.0))
                        .disabled(locked)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .accessibility_label(copy::text("queue.delete"))
                        .w(px(20.))
                        .h(px(20.))
                        .p_0()
                        .border_0()
                        .rounded(px(8.))
                        .bg(gpui::transparent_black())
                        .text_color(c.tertiary)
                        .child(primitives::inherited_icon(Glyph::Trash, 12.))
                        .when(!locked, |button| {
                            button
                                .hover(move |style| style.bg(c.danger_subtle).text_color(c.danger))
                        })
                        .when(locked, |button| button.opacity(0.4))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.remove_job(id, window, cx);
                        })),
                ),
            )
            .child(primitives::progress(("job-progress", id.0), value, 5., cx))
            .on_click(cx.listener(move |this, _, window, cx| {
                clicked_focus.focus(window, cx);
                this.select_job(id, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    this.open_context_menu(id, event.position, window, cx);
                    cx.stop_propagation();
                }),
            )
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" | "space" => this.select_job(id, window, cx),
                    "menu" | "contextmenu" => {
                        let bounds = key_bounds.get();
                        this.open_context_menu(
                            id,
                            bounds.origin + point(px(0.), bounds.size.height + px(4.)),
                            window,
                            cx,
                        );
                    }
                    "f10" if event.keystroke.modifiers.shift => {
                        let bounds = key_bounds.get();
                        this.open_context_menu(
                            id,
                            bounds.origin + point(px(0.), bounds.size.height + px(4.)),
                            window,
                            cx,
                        );
                    }
                    _ => return,
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .into_any_element()
    }

    fn render_rail(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> AnyElement {
        let c = design::colors(cx);
        let settings = self.selected_settings();
        let locked = self.queue.is_locked();
        let output = v_flex()
            .pb(px(12.))
            .border_b_1()
            .border_color(c.stroke_soft)
            .gap(px(6.))
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        design::caption()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(c.secondary)
                            .child(copy::text("settings.outputDir")),
                    )
                    .child(
                        primitives::small_button(
                            "browse-output-dir",
                            copy::text("settings.outputDirBrowse"),
                            ButtonKind::Subtle,
                            locked || !self.native_available,
                            cx,
                        )
                        .h(px(22.))
                        .px(px(10.))
                        .on_click(cx.listener(|this, _, _, cx| this.browse_output_dir(cx))),
                    ),
            )
            .child(
                design::caption()
                    .id("output-directory-value")
                    .text_color(c.tertiary)
                    .text_ellipsis()
                    .child(
                        settings
                            .output_dir
                            .clone()
                            .filter(|path| !path.is_empty())
                            .unwrap_or_else(|| copy::text("settings.outputDirDefault")),
                    ),
            );
        let mut modes = h_flex()
            .id("main-mode-options")
            .role(gpui::Role::RadioGroup)
            .aria_label(copy::text("settings.compressionMode"))
            .p(px(4.))
            .gap(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(c.stroke_card)
            .bg(c.layer1);
        let recommended = self
            .queue
            .selected_job()
            .and_then(|job| job.analysis.as_ref())
            .map(|analysis| Preset::parse(&analysis.recommended_preset));
        for (id, preset) in [
            ("preset-conservative", Preset::Conservative),
            ("preset-balanced", Preset::Balanced),
            ("preset-maximum", Preset::Maximum),
            ("preset-custom", Preset::Custom),
        ] {
            let mut button = segment(
                id,
                preset_label(preset),
                !self.target_mode && settings.preset == preset,
                locked,
                cx,
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.choose_preset(preset, window, cx)),
            );
            if recommended == Some(preset) {
                button = button.child(
                    div()
                        .absolute()
                        .top(px(-7.))
                        .right(px(2.))
                        .px(px(4.))
                        .h(px(13.))
                        .rounded_full()
                        .bg(c.accent)
                        .text_color(c.accent_text)
                        .text_size(px(9.))
                        .line_height(px(9.))
                        .font_weight(gpui::FontWeight::BOLD)
                        .child(copy::text("settings.recommendedShort")),
                );
            }
            modes = modes.child(button);
        }
        modes = modes.child(
            segment(
                "preset-target",
                copy::text("settings.targetMode"),
                self.target_mode,
                locked,
                cx,
            )
            .on_click(cx.listener(|this, _, window, cx| this.choose_target(window, cx))),
        );
        let mut mode_group = v_flex()
            .gap(px(6.))
            .child(
                design::caption()
                    .line_height(px(14.4))
                    .text_color(c.tertiary)
                    .child(copy::text("settings.compressionMode")),
            )
            .child(modes);
        if !self.target_mode {
            mode_group = mode_group.child(
                h_flex()
                    .gap(px(6.))
                    .mt(px(3.))
                    .child(parameter_chip(
                        copy::text("settings.quality"),
                        settings.image_quality.to_string(),
                        cx,
                    ))
                    .child(parameter_chip(
                        copy::text("settings.maxEdge"),
                        format!("{}%", settings.max_image_size_percent),
                        cx,
                    )),
            );
        }
        let selected_color = if !settings.grayscale {
            ColorMode::Color
        } else if settings.bilevel_codec.uses_ccitt() {
            ColorMode::BlackWhite
        } else {
            ColorMode::Gray
        };
        let mut colors = h_flex()
            .id("main-color-options")
            .role(gpui::Role::RadioGroup)
            .aria_label(copy::text("settings.colorMode"))
            .p(px(4.))
            .gap(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(c.stroke_card)
            .bg(c.layer1);
        for (id, label, color) in [
            ("main-color", "settings.colorModeColor", ColorMode::Color),
            ("main-gray", "settings.colorModeGray", ColorMode::Gray),
            (
                "main-black-white",
                "settings.colorModeBw",
                ColorMode::BlackWhite,
            ),
        ] {
            colors = colors.child(
                segment(id, copy::text(label), selected_color == color, locked, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_color_mode(color, cx))),
            );
        }
        let mut presets = v_flex()
            .gap(px(12.))
            .pb(px(12.))
            .border_b_1()
            .border_color(c.stroke_soft)
            .child(mode_group);
        if self.target_mode {
            let invalid = self.main_target_invalid(cx);
            let focus = self
                .target_size_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            let units = self.render_main_units(locked, cx);
            let target = h_flex()
                .rounded(px(8.))
                .border_1()
                .border_color(if focus {
                    c.accent_border
                } else if invalid {
                    c.danger_border
                } else {
                    c.control_border
                })
                .bg(c.control)
                .when(focus, |entry| entry.shadow(design::focus_shadow(cx)))
                .child(
                    primitives::input(&self.target_size_input, "target-size-mb", 32., locked, cx)
                        .flex_1()
                        .min_w(px(0.))
                        .border_0()
                        .bg(gpui::transparent_black())
                        .focus_ring(false)
                        .text_size(px(12.)),
                )
                .child(units);
            let mut target_controls = v_flex().gap(px(4.)).child(target);
            if invalid {
                target_controls = target_controls.child(
                    design::caption()
                        .text_color(c.danger)
                        .child(copy::text("settings.targetSizeInvalid")),
                );
            }
            presets = presets.child(target_controls);
        }
        presets = presets
            .child(
                v_flex()
                    .gap(px(6.))
                    .child(
                        design::caption()
                            .line_height(px(14.4))
                            .text_color(c.tertiary)
                            .child(copy::text("settings.colorMode")),
                    )
                    .child(colors),
            )
            .child(
                primitives::button(
                    "apply-all-settings",
                    copy::text("settings.applyToAll"),
                    ButtonKind::Default,
                    locked || self.queue.jobs.len() < 2,
                    cx,
                )
                .w_full()
                .on_click(cx.listener(|this, _, _, cx| this.apply_settings_to_all(cx))),
            );
        let activity = self.render_activity(window, cx);
        design::card(cx)
            .id("rail-panel")
            .test_support()
            .w(px(420.))
            .flex_shrink_0()
            .h_full()
            .min_h(px(0.))
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .overflow_hidden()
            .child(output)
            .child(presets)
            .child(activity)
            .into_any_element()
    }

    fn render_activity(&self, window: &Window, cx: &Context<'_, Self>) -> AnyElement {
        let c = design::colors(cx);
        let selected = self.queue.selected_job();
        let status = selected.map(|job| job.status);
        let tone = status.map(status_tone).unwrap_or(Tone::Neutral);
        let title = copy::text(match status {
            None => "activity.states.idleTitle",
            Some(JobStatus::Selected) => "activity.states.selectedTitle",
            Some(JobStatus::Analyzing) => "activity.states.analyzingTitle",
            Some(JobStatus::Ready) => "activity.states.readyTitle",
            Some(JobStatus::Compressing) => "activity.states.compressingTitle",
            Some(JobStatus::Success) => "activity.states.successTitle",
            Some(JobStatus::Error) => "activity.states.errorTitle",
        });
        let settings = self.selected_settings();
        let mode = if self.target_mode {
            copy::text("settings.targetMode")
        } else {
            preset_label(settings.preset)
        };
        let mut head_side =
            h_flex()
                .gap(px(6.))
                .items_center()
                .child(primitives::badge(mode, Tone::Accent, cx));
        if self.queue.is_locked() {
            head_side = head_side.child(primitives::badge(
                copy::text("upload.lockedTag"),
                Tone::Accent,
                cx,
            ));
        }
        let head = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(primitives::icon(Glyph::Activity, 20., c.accent))
                    .child(design::section().child(copy::text("activity.eyebrow"))),
            )
            .child(head_side);
        let (background, border) = match tone {
            Tone::Accent => (c.accent_subtle, c.accent_border),
            Tone::Success => (c.success_subtle, c.success_border),
            Tone::Danger => (c.danger_subtle, c.danger_border),
            _ => (alpha(c.layer2, 0.90), c.stroke_card),
        };
        let value = selected.map_or(0., |job| job.progress.percent);
        let mut card = v_flex()
            .id("activity-status")
            .test_support()
            .flex_1()
            .min_h(px(0.))
            .p(px(16.))
            .gap(px(10.))
            .rounded(px(12.))
            .border_1()
            .border_color(border)
            .bg(background)
            .justify_center()
            .overflow_hidden()
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(primitives::badge(
                        copy::text("activity.liveLabel"),
                        tone,
                        cx,
                    ))
                    .child(
                        design::section()
                            .text_size(px(if window.viewport_size().height >= px(900.) {
                                17.
                            } else {
                                16.
                            }))
                            .child(title),
                    ),
            );
        if let Some(job) = selected {
            card = card.child(
                h_flex().flex_wrap().gap(px(6.)).child(
                    primitives::badge(job.file_name.clone(), Tone::Neutral, cx)
                        .min_h(px(26.))
                        .text_size(px(14.))
                        .line_height(px(17.5))
                        .font_weight(gpui::FontWeight::SEMIBOLD),
                ),
            );
        } else {
            // The original empty chips container still contributes its two gaps.
            card = card.child(v_flex().h(px(0.)).min_h(px(0.)));
        }
        card = card.child(primitives::progress(
            "progress",
            if status == Some(JobStatus::Success) {
                100.
            } else {
                value.max(2.)
            },
            8.,
            cx,
        ));
        if let Some(job) = selected {
            let notices = job
                .analysis
                .as_ref()
                .into_iter()
                .flat_map(|analysis| &analysis.notices)
                .chain(
                    job.result
                        .as_ref()
                        .into_iter()
                        .flat_map(|result| &result.notices),
                )
                .cloned()
                .collect::<Vec<_>>();
            if !notices.is_empty() {
                card = card.child(
                    v_flex()
                        .id("activity-notes")
                        .max_h(px(88.))
                        .gap(px(4.))
                        .overflow_y_scroll()
                        .children(notices.iter().cloned().map(|notice| {
                            let notice: Notice = notice.into();
                            let (line, color) = match notice.tone {
                                NoticeTone::Warning => (c.warning_border, c.warning),
                                NoticeTone::Danger => (c.danger_border, c.danger),
                                NoticeTone::Success => (c.success_border, c.secondary),
                                _ => (c.stroke_card, c.secondary),
                            };
                            design::caption()
                                .pl(px(14.))
                                .border_l_2()
                                .border_color(line)
                                .line_height(px(16.8))
                                .text_color(color)
                                .child(messages::notice_text(&notice))
                        })),
                );
            }
            if let Some(result) = &job.result {
                let mut report = Vec::new();
                if result.saved_bytes > 0. {
                    report.push(copy::with(
                        "activity.report.savedValue",
                        &[("size", &bytes(Some(result.saved_bytes)))],
                    ));
                }
                report.push(copy::with(
                    "activity.report.elapsedValue",
                    &[("time", &duration(result.elapsed_ms as f64))],
                ));
                if result.images_recompressed > 0 || result.images_skipped > 0 {
                    report.push(copy::with(
                        "activity.report.imagesValue",
                        &[
                            ("recompressed", &result.images_recompressed.to_string()),
                            ("skipped", &result.images_skipped.to_string()),
                        ],
                    ));
                }
                if result.images_deduplicated > 0 {
                    report.push(copy::with(
                        "activity.report.dedupValue",
                        &[("count", &result.images_deduplicated.to_string())],
                    ));
                }
                if result.streams_compressed > 0 {
                    report.push(copy::with(
                        "activity.report.streamsValue",
                        &[("count", &result.streams_compressed.to_string())],
                    ));
                }
                card = card.child(h_flex().flex_wrap().gap(px(4.)).children(
                    report.into_iter().map(|text| {
                        design::caption()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_full()
                            .border_1()
                            .border_color(c.stroke_card)
                            .bg(alpha(c.layer1, 0.82))
                            .line_height(px(16.8))
                            .text_color(c.secondary)
                            .child(text)
                    }),
                ));
            }
        }
        let pending = self.queue.pending_compression_targets().len();
        let completed = self
            .queue
            .jobs
            .iter()
            .filter(|job| job.status == JobStatus::Success)
            .count();
        let running = self.analysis_running || self.scheduler.compression_running();
        let can_compress = !self.queue.is_locked()
            && (pending > 0 || !self.queue.selected_compression_target().is_empty());
        let selected_pending = status
            .is_some_and(|status| !matches!(status, JobStatus::Compressing | JobStatus::Success));
        let show_secondary =
            selected.is_some() && pending > 0 && !(pending == 1 && selected_pending);
        let mut actions = h_flex().gap(px(8.)).w_full();
        if running {
            actions = actions.child(
                primitives::button(
                    "cancel",
                    copy::text("activity.cancel"),
                    ButtonKind::Danger,
                    false,
                    cx,
                )
                .flex_1()
                .h(px(34.))
                .rounded(px(12.))
                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
            );
        } else {
            let label = if pending > 1 {
                copy::with(
                    "activity.startCompressionAll",
                    &[("count", &pending.to_string())],
                )
            } else if pending == 0 && status == Some(JobStatus::Success) {
                copy::text("activity.recompress")
            } else {
                copy::text("activity.startCompression")
            };
            actions = actions.child(
                primitives::button("compress-all", "", ButtonKind::Accent, !can_compress, cx)
                    .accessibility_label(label.clone())
                    .flex_1()
                    .h(px(34.))
                    .rounded(px(12.))
                    .when(!can_compress, |button| {
                        button.border_color(c.control_border)
                    })
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(6.))
                            .when(can_compress, |row| {
                                row.child(primitives::inherited_icon(Glyph::Compress, 16.))
                            })
                            .child(
                                design::body()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(label),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if pending > 0 {
                            this.compress_all(cx);
                        } else {
                            this.compress_selected(cx);
                        }
                    })),
            );
            if show_secondary {
                actions = actions.child(
                    primitives::button(
                        "compress-selected",
                        copy::text("activity.compressSelected"),
                        ButtonKind::Default,
                        !can_compress,
                        cx,
                    )
                    .flex_1()
                    .h(px(34.))
                    .px(px(10.))
                    .rounded(px(12.))
                    .on_click(cx.listener(|this, _, _, cx| this.compress_selected(cx))),
                );
            }
        }
        let savings = selected.map_or_else(
            || "--".into(),
            |job| {
                if let Some(result) = &job.result {
                    format!(
                        "{} · {}",
                        percent(Some(f64::from(result.savings_percent))),
                        bytes(Some(result.saved_bytes))
                    )
                } else if let Some(analysis) = &job.analysis {
                    let estimate = f64::from(analysis.estimated_savings_percent);
                    let saved = (analysis.file_size_bytes * estimate / 100.).round();
                    if estimate > 0. && saved > 0. {
                        format!("{} · {}", percent(Some(estimate)), bytes(Some(saved)))
                    } else {
                        percent(Some(estimate))
                    }
                } else {
                    "--".into()
                }
            },
        );
        let mut metrics = v_flex().gap(px(8.)).flex_1().min_h(px(120.));
        for row in [
            [
                ("activity.metricSavings", savings),
                ("activity.metricProgress", format!("{:.0}%", value)),
            ],
            [
                ("activity.metricQueued", pending.to_string()),
                ("activity.metricCompleted", completed.to_string()),
            ],
        ] {
            metrics = metrics.child(
                h_flex()
                    .gap(px(8.))
                    .items_stretch()
                    .flex_1()
                    .min_h(px(0.))
                    .children(row.into_iter().map(|(label, value)| {
                        v_flex()
                            .flex_1()
                            .min_w(px(0.))
                            .min_h(px(0.))
                            .justify_center()
                            .gap(px(2.))
                            .px(px(12.))
                            .py(px(6.))
                            .border_1()
                            .border_color(c.stroke_card)
                            .rounded(px(12.))
                            .bg(alpha(c.layer2, 0.88))
                            .overflow_hidden()
                            .child(
                                design::caption()
                                    .text_color(c.tertiary)
                                    .child(copy::text(label)),
                            )
                            .child(
                                div()
                                    .text_size(px(if window.viewport_size().height >= px(900.) {
                                        17.
                                    } else {
                                        15.
                                    }))
                                    .line_height(px(20.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(c.primary)
                                    .text_ellipsis()
                                    .child(value),
                            )
                    })),
            );
        }
        v_flex()
            .id("activity-panel")
            .test_support()
            .flex_1()
            .min_h(px(0.))
            .gap(px(8.))
            .child(head)
            .child(
                v_flex()
                    .flex_1()
                    .min_h(px(0.))
                    .gap(px(12.))
                    .child(v_flex().flex_1().min_h(px(0.)).child(card))
                    .child(actions)
                    .child(metrics.flex_grow(0.55)),
            )
            .into_any_element()
    }

    fn set_main_unit_open(&mut self, open: bool, cx: &mut Context<'_, Self>) {
        self.main_unit_open = open;
        if open {
            self.main_unit_index = UNITS
                .iter()
                .position(|unit| *unit == self.target_unit)
                .unwrap_or(1);
        }
        cx.notify();
    }

    fn main_unit_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match event.keystroke.key.as_str() {
            "up" => self.main_unit_index = self.main_unit_index.saturating_sub(1),
            "down" => self.main_unit_index = (self.main_unit_index + 1).min(2),
            "enter" | "space" => {
                self.choose_target_unit(UNITS[self.main_unit_index], window, cx);
                self.main_unit_open = false;
                self.main_unit_trigger.focus(window, cx);
            }
            "escape" => {
                self.main_unit_open = false;
                self.main_unit_trigger.focus(window, cx);
            }
            _ => return,
        }
        window.prevent_default();
        cx.stop_propagation();
        cx.notify();
    }

    fn render_main_units(&self, locked: bool, cx: &mut Context<'_, Self>) -> AnyElement {
        let c = design::colors(cx);
        let trigger = gpui_kit::base::Button::new("main-unit-menu")
            .disabled(locked)
            .accessibility_label(copy::text("settings.targetSizeUnit"))
            .aria_expanded(self.main_unit_open)
            .font(design::font(gpui::FontWeight::NORMAL))
            .text_size(px(14.))
            .line_height(px(20.))
            .justify_between()
            .gap(px(6.))
            .flex_shrink_0()
            .text_color(c.primary)
            .when(locked, |button| button.opacity(0.5).cursor_not_allowed())
            .when(!locked, |button| button.cursor_pointer())
            .focus_visible(|style| {
                style.shadow(vec![
                    gpui::BoxShadow::new(px(0.), px(0.), c.accent_border)
                        .spread_radius(px(2.))
                        .inset(),
                ])
            })
            .track_focus(&self.main_unit_trigger)
            .h(px(32.))
            .px(px(10.))
            .rounded(px(0.))
            .rounded_r(px(7.))
            .border_0()
            .border_l_1()
            .border_color(c.control_border)
            .bg(gpui::transparent_black())
            .child(design::body().child(self.target_unit.label()))
            .child(
                primitives::icon(Glyph::UnitChevron, 8., c.tertiary)
                    .h(px(6.))
                    .when(self.main_unit_open, |icon| {
                        icon.rotate(gpui::Radians(std::f32::consts::PI))
                    }),
            )
            .on_click(cx.listener(|this, event: &gpui::ClickEvent, _, cx| {
                if event.is_keyboard() {
                    this.set_main_unit_open(!this.main_unit_open, cx);
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "up" | "down") {
                    this.set_main_unit_open(true, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }));
        if locked {
            return trigger.into_any_element();
        }
        let weak = cx.entity().downgrade();
        let selected = self.target_unit;
        let active = self.main_unit_index;
        let focus = self.main_unit_focus.clone();
        Popover::new("main-unit-popover")
            .anchor(gpui::Anchor::TopRight)
            .appearance(false)
            .offset(px(4.))
            .open(self.main_unit_open)
            .track_focus(&focus)
            .trigger(trigger)
            .on_open_change(cx.listener(|this, open, _, cx| this.set_main_unit_open(*open, cx)))
            .min_w(px(56.))
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(c.stroke_card)
            .bg(c.flyout)
            .shadow(design::flyout_shadow(cx))
            .content(move |_, _, cx| {
                let key_view = weak.clone();
                v_flex()
                    .id("main-unit-options")
                    .role(gpui::Role::ListBox)
                    .aria_label(copy::text("settings.targetSizeUnit"))
                    .track_focus(&focus)
                    .on_key_down(move |event, window, cx| {
                        let _ =
                            key_view.update(cx, |this, cx| this.main_unit_key(event, window, cx));
                    })
                    .children(UNITS.into_iter().enumerate().map(|(index, unit)| {
                        let view = weak.clone();
                        let hover_view = weak.clone();
                        primitives::small_button(
                            match unit {
                                TargetUnit::Kb => "main-unit-kb",
                                TargetUnit::Mb => "main-unit-mb",
                                TargetUnit::Gb => "main-unit-gb",
                            },
                            "",
                            ButtonKind::Subtle,
                            false,
                            cx,
                        )
                        .role(gpui::Role::ListBoxOption)
                        .accessibility_label(unit.label())
                        .w_full()
                        .h(px(30.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .border_0()
                        .justify_start()
                        .bg(if index == active {
                            c.subtle_hover
                        } else {
                            gpui::transparent_black()
                        })
                        .text_color(if unit == selected {
                            c.accent
                        } else if index == active {
                            c.primary
                        } else {
                            c.secondary
                        })
                        .child(
                            design::caption()
                                .font_weight(if unit == selected {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .child(unit.label()),
                        )
                        .on_hover(move |hovered, _, cx| {
                            if *hovered {
                                let _ = hover_view.update(cx, |this, cx| {
                                    if this.main_unit_index != index {
                                        this.main_unit_index = index;
                                        cx.notify();
                                    }
                                });
                            }
                        })
                        .on_click(move |_, window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.choose_target_unit(unit, window, cx);
                                this.main_unit_open = false;
                                this.main_unit_trigger.focus(window, cx);
                                cx.notify();
                            });
                        })
                    }))
            })
            .into_any_element()
    }

    fn ensure_drop_image(
        &self,
        ui: &gpui::Entity<UploadUi>,
        spec: DropImageSpec,
        c: design::Colors,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<Arc<RenderImage>> {
        let scale = window.scale_factor();
        let dark = c.background.l < 0.5;
        let key = DropImageKey {
            width_bits: spec.width.to_bits(),
            height_bits: spec.height.to_bits(),
            scale_bits: scale.to_bits(),
            dark,
            feedback_visible: spec.feedback_visible,
        };
        let now = cx.background_executor().now();
        let (cached_hit, fallback_image, should_debounce, already_pending, feedback_changed) = {
            let state = ui.read(cx);
            if let Some(cached) = &state.drop_image {
                if cached.key == key {
                    (Some(cached.image.clone()), None, false, false, false)
                } else {
                    let feedback_changed = cached.key.feedback_visible != key.feedback_visible;
                    let same_visual_mode = cached.key.dark == key.dark
                        && cached.key.scale_bits == key.scale_bits
                        && !feedback_changed;
                    let rapid_resize = spec.measured
                        && state.drop_image_rendered_at.is_some_and(|rendered_at| {
                            now.saturating_duration_since(rendered_at) < DROP_RESIZE_BURST_WINDOW
                        });
                    (
                        None,
                        Some(cached.image.clone()),
                        same_visual_mode && rapid_resize,
                        state.drop_image_pending_key == Some(key),
                        feedback_changed,
                    )
                }
            } else {
                (None, None, false, false, false)
            }
        };
        if let Some(image) = cached_hit {
            if ui.read(cx).drop_image_pending_key.is_some() {
                ui.update(cx, |state, _| {
                    state.drop_image_pending_key = None;
                    state.drop_image_generation = state.drop_image_generation.wrapping_add(1);
                });
            }
            return Some(image);
        }
        if should_debounce {
            if !already_pending {
                let generation = ui.update(cx, |state, _| {
                    state.drop_image_generation = state.drop_image_generation.wrapping_add(1);
                    state.drop_image_pending_key = Some(key);
                    state.drop_image_generation
                });
                let svg = drop_svg(spec.width, spec.height, c);
                let renderer = cx.svg_renderer();
                let ui_weak = ui.downgrade();
                let window_handle = window.window_handle();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(DROP_RESIZE_DEBOUNCE).await;
                    let still_current = ui_weak
                        .read_with(cx, |state, _| state.drop_image_generation == generation)
                        .unwrap_or(false);
                    if !still_current {
                        return;
                    }
                    let rendered = cx
                        .background_executor()
                        .spawn(
                            async move { renderer.render_single_frame(svg.as_bytes(), scale).ok() },
                        )
                        .await;
                    let Some(image) = rendered else {
                        return;
                    };
                    let _ = cx.update_window(window_handle, |_, window, cx| {
                        let rendered_at = cx.background_executor().now();
                        let replaced = ui_weak
                            .update(cx, |state, _| {
                                if state.drop_image_generation != generation {
                                    return None;
                                }
                                state.drop_image_pending_key = None;
                                state.drop_image_rendered_at = Some(rendered_at);
                                let old = state.drop_image.replace(CachedDropImage { key, image });
                                Some(old.map(|cached| cached.image))
                            })
                            .ok()
                            .flatten();
                        if let Some(old_image) = replaced {
                            if let Some(old) = old_image {
                                let _ = window.drop_image(old);
                            }
                            let _ = this.update(cx, |_, cx| cx.notify());
                        }
                    });
                })
                .detach();
            }
            return fallback_image;
        }

        let svg = drop_svg(spec.width, spec.height, c);
        let image = cx
            .svg_renderer()
            .render_single_frame(svg.as_bytes(), scale)
            .ok()?;
        let old = ui.update(cx, |state, _| {
            state.drop_image_generation = state.drop_image_generation.wrapping_add(1);
            state.drop_image_pending_key = None;
            state.drop_image_rendered_at = (spec.measured && !feedback_changed).then_some(now);
            state.drop_image.replace(CachedDropImage {
                key,
                image: image.clone(),
            })
        });
        if let Some(old) = old {
            let _ = window.drop_image(old.image);
        }
        Some(image)
    }
}

fn queue_row_height(list_height: f32) -> f32 {
    ((list_height - 4. * 12.) / 5.).max(96.)
}

fn queue_scrollbar<H: ScrollbarHandle + Clone>(scroll: &H, cx: &gpui::App) -> Scrollbar {
    let (thumb, hover) = design::scrollbar_colors(cx);
    let clear = gpui::transparent_black();
    Scrollbar::vertical(scroll)
        .id("queue-scrollbar")
        .mode(ScrollbarMode::Always)
        .styles(|style| {
            style
                .track(|track| track.width(px(6.)).bg(clear).border_color(clear))
                .track_hover(|track| track.width(px(6.)).bg(clear).border_color(clear))
                .track_active(|track| track.width(px(6.)).bg(clear).border_color(clear))
                .thumb(|style| {
                    style
                        .width(px(6.))
                        .inset(px(0.))
                        .radius(px(999.))
                        .min_length(px(20.))
                        .bg(thumb)
                })
                .thumb_hover(|style| style.width(px(6.)).inset(px(0.)).radius(px(999.)).bg(hover))
                .thumb_active(|style| style.width(px(6.)).inset(px(0.)).radius(px(999.)).bg(hover))
        })
}

fn alpha(mut color: Hsla, multiplier: f32) -> Hsla {
    color.a *= multiplier;
    color
}

fn segment(
    id: &'static str,
    label: String,
    selected: bool,
    disabled: bool,
    cx: &gpui::App,
) -> gpui_kit::base::Button {
    let c = design::colors(cx);
    primitives::small_button(id, "", ButtonKind::Subtle, disabled, cx)
        .role(gpui::Role::RadioButton)
        .aria_toggled(if selected {
            gpui::accesskit::Toggled::True
        } else {
            gpui::accesskit::Toggled::False
        })
        .when(disabled, |button| button.opacity(0.6))
        .active(move |style| style.bg(c.subtle_hover))
        .flex_1()
        .h(px(32.))
        .px(px(6.))
        .py(px(4.))
        .rounded(px(4.))
        .border_1()
        .border_color(if selected {
            c.stroke_card
        } else {
            gpui::transparent_black()
        })
        .bg(if selected {
            c.surface_raised
        } else {
            gpui::transparent_black()
        })
        .when(selected, |button| button.shadow(design::card_shadow(cx)))
        .accessibility_label(label.clone())
        .child(
            design::caption()
                .whitespace_nowrap()
                .text_color(if selected { c.primary } else { c.secondary })
                .child(label),
        )
}

fn parameter_chip(label: String, value: String, cx: &gpui::App) -> AnyElement {
    let c = design::colors(cx);
    h_flex()
        .flex_1()
        .min_w(px(0.))
        .h(px(26.))
        .px(px(10.))
        .gap(px(6.))
        .items_center()
        .justify_between()
        .rounded(px(8.))
        .border_1()
        .border_color(c.stroke_card)
        .bg(alpha(c.layer1, 0.7))
        .child(design::caption().text_color(c.tertiary).child(label))
        .child(
            div()
                .text_size(px(13.))
                .line_height(px(18.))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(value),
        )
        .into_any_element()
}

fn preset_label(preset: Preset) -> String {
    copy::text(&format!("app.preset.{}", preset.as_str()))
}
fn status_label(status: JobStatus) -> String {
    copy::text(&format!("queue.status.{}", status_key(status)))
}
fn status_key(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Selected => "selected",
        JobStatus::Analyzing => "analyzing",
        JobStatus::Ready => "ready",
        JobStatus::Compressing => "compressing",
        JobStatus::Success => "success",
        JobStatus::Error => "error",
    }
}
fn status_tone(status: JobStatus) -> Tone {
    match status {
        JobStatus::Analyzing | JobStatus::Compressing => Tone::Accent,
        JobStatus::Ready | JobStatus::Success => Tone::Success,
        JobStatus::Error => Tone::Danger,
        JobStatus::Selected => Tone::Neutral,
    }
}
fn plural(key: &str, count: usize) -> String {
    let text = copy::with(key, &[("count", &count.to_string())]);
    let choices = text.split('|').map(str::trim).collect::<Vec<_>>();
    choices
        .get(usize::from(count != 1))
        .or_else(|| choices.first())
        .unwrap_or(&text.as_str())
        .to_string()
}
fn job_meta(job: &Job) -> Vec<String> {
    let mut meta = Vec::new();
    if let Some(result) = &job.result {
        meta.push(format!(
            "{} → {}",
            bytes(Some(result.original_size_bytes)),
            bytes(Some(result.compressed_size_bytes))
        ));
        meta.push(percent(Some(f64::from(result.savings_percent))));
    } else if let Some(analysis) = &job.analysis {
        meta.push(bytes(Some(analysis.file_size_bytes)));
    }
    if let Some(analysis) = &job.analysis {
        meta.push(plural("queue.pageCount", analysis.page_count as usize));
    }
    meta
}
fn bytes(value: Option<f64>) -> String {
    let Some(mut value) = value.filter(|value| value.is_finite()) else {
        return "--".into();
    };
    if value < 1024. {
        return format!("{value} B");
    }
    let mut unit = 0;
    let units = ["KB", "MB", "GB", "TB"];
    value /= 1024.;
    while value >= 1024. && unit < 3 {
        value /= 1024.;
        unit += 1;
    }
    let precision = if value >= 100. {
        0
    } else if value >= 10. {
        1
    } else {
        2
    };
    format!("{value:.precision$} {}", units[unit])
}
fn percent(value: Option<f64>) -> String {
    let Some(value) = value.filter(|value| value.is_finite()) else {
        return "--".into();
    };
    if value >= 10. {
        format!("{value:.0}%")
    } else {
        format!("{value:.1}%")
    }
}
fn duration(ms: f64) -> String {
    if !ms.is_finite() || ms < 0. {
        return "--".into();
    }
    if ms < 1000. {
        format!("{ms:.0} ms")
    } else if ms < 60000. {
        format!("{:.1} s", ms / 1000.)
    } else {
        format!(
            "{:.0} min {:02.0} s",
            (ms / 60000.).floor(),
            (ms / 1000.) % 60.
        )
    }
}
fn svg_color(color: Hsla) -> String {
    let rgba: Rgba = color.into();
    format!(
        "#{:02x}{:02x}{:02x}",
        (rgba.r * 255.).round() as u8,
        (rgba.g * 255.).round() as u8,
        (rgba.b * 255.).round() as u8
    )
}
fn drop_svg(width: f32, height: f32, c: design::Colors) -> String {
    let radius = width.hypot(height) * 0.48;
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}"><defs><radialGradient id="glow" gradientUnits="userSpaceOnUse" cx="{width}" cy="0" r="{radius}"><stop stop-color="{}" stop-opacity="{}"/><stop offset="1" stop-color="{}" stop-opacity="0"/></radialGradient></defs><rect x="0.75" y="0.75" width="{}" height="{}" rx="21.25" fill="{}" fill-opacity="{}"/><rect x="0.75" y="0.75" width="{}" height="{}" rx="21.25" fill="url(#glow)" stroke="{}" stroke-opacity="{}" stroke-width="1.5" stroke-dasharray="4.5 4.5"/></svg>"#,
        svg_color(c.accent_subtle),
        c.accent_subtle.a,
        svg_color(c.accent_subtle),
        width - 1.5,
        height - 1.5,
        svg_color(c.layer2),
        c.layer2.a,
        width - 1.5,
        height - 1.5,
        svg_color(c.divider),
        c.divider.a
    )
}

#[cfg(test)]
#[path = "queue_tests.rs"]
mod interaction_tests;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_display_formats_keep_original_precision() {
        assert_eq!(bytes(None), "--");
        assert_eq!(bytes(Some(512.)), "512 B");
        assert_eq!(bytes(Some(1024.)), "1.00 KB");
        assert_eq!(bytes(Some(20. * 1024.)), "20.0 KB");
        assert_eq!(bytes(Some(1000. * 1024.)), "1000 KB");
        assert_eq!(percent(Some(9.25)), "9.2%");
        assert_eq!(percent(Some(58.2)), "58%");
        assert_eq!(duration(123.), "123 ms");
        assert_eq!(duration(1500.), "1.5 s");
    }
}
