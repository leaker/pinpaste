use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, FontWeight, Hsla, IntoElement, ObjectFit, ParentElement, PathBuilder,
    Pixels, RenderImage, Styled, StyledImage, Window, canvas, div, fill, img, point, px, rgb, rgba,
    size,
};
use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationId, AnnotationItem, AnnotationStyle, ArrowStyle, MosaicEffect,
    STEP_BADGE_FONT_FAMILY, StrokeDash, TextBackground, adjusted_ellipse_for_align,
    adjusted_rect_for_align, compute_arrow_head, compute_tapered_arrow_polygon, dash_polyline,
    ellipse_points, rounded_rect_points, step_badge_font_size,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::geometry::{LogicalRect, MonitorInfo, PhysicalRect, Vec2};
use pinpaste_core::snip::{BgraFrame, TextDraft};
use pinpaste_render::compositor::{OffscreenCompositor, RedactionFilterCache};

use crate::gpui_compat;

/// Cached real-time GPU redaction preview shared by `SnipOverlayView` and `PinWindowView`.
///
/// Uses `OffscreenCompositor::build_redaction_overlay_region` so live frosted Gaussian blur &
/// pixelation are 100% pixel-identical to PNG export, while dropping stale `RenderImage` handles
/// from the GPU atlas on every update to keep VRAM strictly bounded.
#[derive(Default)]
pub struct LiveRedactionPreview {
    source_ptr: usize,
    crop_rect: Option<PhysicalRect>,
    crop_frame: Option<BgraFrame>,
    filter_cache: RedactionFilterCache,
    last_signature: u64,
    overlay_logical: Option<LogicalRect>,
    overlay_image: Option<Arc<RenderImage>>,
}

impl LiveRedactionPreview {
    fn clear_overlay(&mut self, window: &mut Window) {
        if let Some(old) = self.overlay_image.take() {
            let _ = window.drop_image(old);
        }
        self.overlay_logical = None;
        self.last_signature = 0;
    }

    /// Synchronize the live GPU redaction layer for one monitor's `SnipOverlayView`.
    pub fn render_for_snip(
        &mut self,
        source_frame: &Arc<BgraFrame>,
        monitor: &MonitorInfo,
        selection: LogicalRect,
        items: &[AnnotationItem],
        draft: Option<&AnnotationItem>,
        window: &mut Window,
    ) -> Option<AnyElement> {
        let has_redactions = items.iter().any(AnnotationItem::is_redaction)
            || draft.is_some_and(AnnotationItem::is_redaction);
        if !has_redactions {
            self.clear_overlay(window);
            return None;
        }
        let local_sel = selection.intersect(monitor.logical_bounds)?;
        let phys_crop = monitor.logical_rect_to_local_physical(local_sel)?;
        let src_ptr = Arc::as_ptr(source_frame) as usize;
        let shift_x = selection.x - local_sel.x;
        let shift_y = selection.y - local_sel.y;
        let scale = monitor.scale_factor.max(0.25);

        let sig = hash_redactions(src_ptr, phys_crop, shift_x, shift_y, scale, items, draft);
        if self.source_ptr == src_ptr
            && self.crop_rect == Some(phys_crop)
            && self.last_signature == sig
        {
            return self.make_img_element();
        }

        if self.source_ptr != src_ptr || self.crop_rect != Some(phys_crop) {
            let cropped = OffscreenCompositor::crop_frame(source_frame, phys_crop).ok()?;
            self.source_ptr = src_ptr;
            self.crop_rect = Some(phys_crop);
            self.crop_frame = Some(cropped);
            self.filter_cache.clear();
        }

        let crop_ref = self.crop_frame.as_ref()?;
        let phys_items = collect_scaled_redactions(items, draft, shift_x, shift_y, scale);

        if let Some((reg_rect, reg_frame)) = OffscreenCompositor::build_redaction_overlay_region(
            crop_ref,
            &phys_items,
            &mut self.filter_cache,
        ) && let Some(new_img) = gpui_compat::bgra_frame_to_render_image(&reg_frame)
        {
            if let Some(old) = self.overlay_image.replace(new_img) {
                let _ = window.drop_image(old);
            }
            let x = (local_sel.x - monitor.logical_bounds.x) + reg_rect.x as f32 / scale;
            let y = (local_sel.y - monitor.logical_bounds.y) + reg_rect.y as f32 / scale;
            let w = reg_rect.width as f32 / scale;
            let h = reg_rect.height as f32 / scale;
            self.overlay_logical = Some(LogicalRect::new(x, y, w, h));
            self.last_signature = sig;
            return self.make_img_element();
        }

        self.clear_overlay(window);
        None
    }

    /// Synchronize the live GPU redaction layer for an image `PinWindowView`.
    #[allow(clippy::too_many_arguments)]
    pub fn render_for_pin(
        &mut self,
        source_frame: &Arc<BgraFrame>,
        base_w: f32,
        vp_w: f32,
        vp_h: f32,
        items: &[AnnotationItem],
        draft: Option<&AnnotationItem>,
        window: &mut Window,
    ) -> Option<AnyElement> {
        let has_redactions = items.iter().any(AnnotationItem::is_redaction)
            || draft.is_some_and(AnnotationItem::is_redaction);
        if !has_redactions || source_frame.width == 0 || source_frame.height == 0 {
            self.clear_overlay(window);
            return None;
        }
        let src_ptr = Arc::as_ptr(source_frame) as usize;
        let full_rect = PhysicalRect::new(0, 0, source_frame.width, source_frame.height);
        let export_scale = (source_frame.width as f32 / base_w.max(1.0)).max(0.25);

        let sig = hash_redactions(src_ptr, full_rect, 0.0, 0.0, export_scale, items, draft);
        let mut h = DefaultHasher::new();
        sig.hash(&mut h);
        vp_w.to_bits().hash(&mut h);
        vp_h.to_bits().hash(&mut h);
        let vp_sig = h.finish();

        if self.source_ptr == src_ptr
            && self.crop_rect == Some(full_rect)
            && self.last_signature == vp_sig
        {
            return self.make_img_element();
        }

        if self.source_ptr != src_ptr || self.crop_rect != Some(full_rect) {
            self.source_ptr = src_ptr;
            self.crop_rect = Some(full_rect);
            self.crop_frame = None;
            self.filter_cache.clear();
        }

        let phys_items = collect_scaled_redactions(items, draft, 0.0, 0.0, export_scale);
        if let Some((reg_rect, reg_frame)) = OffscreenCompositor::build_redaction_overlay_region(
            source_frame,
            &phys_items,
            &mut self.filter_cache,
        ) && let Some(new_img) = gpui_compat::bgra_frame_to_render_image(&reg_frame)
        {
            if let Some(old) = self.overlay_image.replace(new_img) {
                let _ = window.drop_image(old);
            }
            let sx = vp_w / source_frame.width as f32;
            let sy = vp_h / source_frame.height as f32;
            self.overlay_logical = Some(LogicalRect::new(
                reg_rect.x as f32 * sx,
                reg_rect.y as f32 * sy,
                reg_rect.width as f32 * sx,
                reg_rect.height as f32 * sy,
            ));
            self.last_signature = vp_sig;
            return self.make_img_element();
        }

        self.clear_overlay(window);
        None
    }

    fn make_img_element(&self) -> Option<AnyElement> {
        let image = self.overlay_image.clone()?;
        let rect = self.overlay_logical?;
        Some(
            img(image)
                .object_fit(ObjectFit::Fill)
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.width))
                .h(px(rect.height))
                .into_any_element(),
        )
    }
}

fn collect_scaled_redactions(
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    shift_x: f32,
    shift_y: f32,
    scale: f32,
) -> Vec<AnnotationItem> {
    let mut out = Vec::new();
    for item in items.iter().chain(draft) {
        if !item.is_redaction() {
            continue;
        }
        let mut adjusted = item.clone();
        if shift_x.abs() > 1e-4 || shift_y.abs() > 1e-4 {
            adjusted.translate(shift_x, shift_y);
        }
        out.push(adjusted.scaled(scale));
    }
    out
}

fn hash_redactions(
    src_ptr: usize,
    crop_rect: PhysicalRect,
    shift_x: f32,
    shift_y: f32,
    scale: f32,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
) -> u64 {
    let mut h = DefaultHasher::new();
    src_ptr.hash(&mut h);
    (crop_rect.x, crop_rect.y, crop_rect.width, crop_rect.height).hash(&mut h);
    shift_x.to_bits().hash(&mut h);
    shift_y.to_bits().hash(&mut h);
    scale.to_bits().hash(&mut h);
    for item in items.iter().chain(draft) {
        match &item.geometry {
            AnnotationGeometry::GaussianBlur {
                strokes,
                brush_radius,
                sigma,
            } => {
                1u8.hash(&mut h);
                brush_radius.to_bits().hash(&mut h);
                sigma.to_bits().hash(&mut h);
                strokes.len().hash(&mut h);
                for pt in strokes {
                    pt.x.to_bits().hash(&mut h);
                    pt.y.to_bits().hash(&mut h);
                }
            }
            AnnotationGeometry::Mosaic {
                strokes,
                brush_radius,
                block_size,
            } => {
                2u8.hash(&mut h);
                brush_radius.to_bits().hash(&mut h);
                block_size.hash(&mut h);
                strokes.len().hash(&mut h);
                for pt in strokes {
                    pt.x.to_bits().hash(&mut h);
                    pt.y.to_bits().hash(&mut h);
                }
            }
            AnnotationGeometry::RedactRect {
                min,
                max,
                effect,
                block_size,
                sigma,
            } => {
                3u8.hash(&mut h);
                min.x.to_bits().hash(&mut h);
                min.y.to_bits().hash(&mut h);
                max.x.to_bits().hash(&mut h);
                max.y.to_bits().hash(&mut h);
                (*effect == MosaicEffect::Blur).hash(&mut h);
                block_size.hash(&mut h);
                sigma.to_bits().hash(&mut h);
            }
            _ => {}
        }
    }
    h.finish()
}

fn rgba8_to_hsla(c: Rgba8, opacity: f32) -> Hsla {
    let a = ((c.a as f32 / 255.0) * opacity).clamp(0.0, 1.0);
    let alpha_u8 = (a * 255.0).round() as u8;
    let packed =
        ((c.r as u32) << 24) | ((c.g as u32) << 16) | ((c.b as u32) << 8) | alpha_u8 as u32;
    rgba(packed).into()
}

/// Build the live GPU vector annotation canvas + spotlight cutouts + step-number badges +
/// text overlays + selection highlight box for one monitor during Snip.
#[allow(clippy::too_many_arguments)]
pub fn render_annotation_layers(
    monitor: &MonitorInfo,
    selection: LogicalRect,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<AnnotationId>,
    text_draft: Option<&TextDraft>,
    draft_style: AnnotationStyle,
    text_placeholder: &str,
) -> Vec<AnyElement> {
    let offset_x = selection.x - monitor.logical_bounds.x;
    let offset_y = selection.y - monitor.logical_bounds.y;

    let mut elements = render_items_internal(
        offset_x,
        offset_y,
        selection.width,
        selection.height,
        items,
        draft,
        selected_id,
    );

    // Inline active text editing box with multi-line, bold, italic, background pill, and live IME composition.
    if let Some(td) = text_draft {
        let color = rgba8_to_hsla(draft_style.color, draft_style.opacity);
        let marked = td.marked_text.as_deref().unwrap_or("");
        let is_empty = td.content.is_empty() && marked.is_empty();
        let bg_fill = match draft_style.text_bg {
            TextBackground::Filled => rgba8_to_hsla(draft_style.fill_color, draft_style.opacity),
            TextBackground::Bordered => {
                rgba8_to_hsla(draft_style.fill_color, draft_style.opacity * 0.88)
            }
            TextBackground::None => rgba(0x18181BE6).into(),
        };
        let border_col = match draft_style.text_bg {
            TextBackground::Bordered => color,
            _ => rgba(0xE4E4E7CC).into(),
        };
        let mut box_el = div()
            .absolute()
            .left(px(offset_x + td.origin.x))
            .top(px(offset_y + td.origin.y))
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(border_col)
            .bg(bg_fill)
            .flex()
            .flex_col()
            .text_size(px(draft_style.font_size.max(12.0)));
        if td.bold {
            box_el = box_el.font_weight(FontWeight::BOLD);
        }
        if td.italic {
            box_el = box_el.italic();
        }

        if is_empty {
            box_el = box_el
                .whitespace_nowrap()
                .text_color(rgba(0xE4E4E7B0))
                .child(text_placeholder.to_string());
        } else {
            let lines: Vec<&str> = td.content.split('\n').collect();
            let last_idx = lines.len().saturating_sub(1);
            for (idx, line) in lines.into_iter().enumerate() {
                if idx < last_idx {
                    box_el = box_el.child(
                        div()
                            .whitespace_nowrap()
                            .text_color(color)
                            .child(if line.is_empty() { " " } else { line }.to_string()),
                    );
                } else {
                    let mut last_row = div().flex().items_baseline().whitespace_nowrap();
                    if !line.is_empty() {
                        last_row = last_row.child(div().text_color(color).child(line.to_string()));
                    }
                    if !marked.is_empty() {
                        last_row = last_row.child(
                            div()
                                .text_color(rgb(0xE4E4E7))
                                .border_b_1()
                                .border_color(rgb(0xF4F4F5))
                                .child(marked.to_string()),
                        );
                    }
                    last_row = last_row.child(div().text_color(rgb(0xF4F4F5)).child("|"));
                    box_el = box_el.child(last_row);
                }
            }
        }
        elements.push(box_el.into_any_element());
    }

    elements
}

/// Render non-destructive pin annotations stored in base-image logical coordinates scaled
/// smoothly to the live floating pin viewport `(vp_w, vp_h)`.
#[allow(clippy::too_many_arguments)]
pub fn render_pin_annotation_layers(
    base_w: f32,
    vp_w: f32,
    vp_h: f32,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<AnnotationId>,
) -> Vec<AnyElement> {
    if items.is_empty() && draft.is_none() {
        return Vec::new();
    }
    let display_scale = (vp_w / base_w.max(1.0)).max(0.05);
    let scaled_items: Vec<AnnotationItem> = items.iter().map(|i| i.scaled(display_scale)).collect();
    let scaled_draft = draft.map(|d| d.scaled(display_scale));

    render_items_internal(
        0.0,
        0.0,
        vp_w,
        vp_h,
        &scaled_items,
        scaled_draft.as_ref(),
        selected_id,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_items_internal(
    offset_x: f32,
    offset_y: f32,
    sel_w: f32,
    sel_h: f32,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<AnnotationId>,
) -> Vec<AnyElement> {
    let mut elements: Vec<AnyElement> = Vec::new();
    let mut all_items: Vec<AnnotationItem> = items.to_vec();
    let draft_redact_rect = draft.and_then(|d| match d.geometry {
        AnnotationGeometry::RedactRect { min, max, .. } => Some((min, max)),
        _ => None,
    });
    if let Some(d) = draft {
        all_items.push(d.clone());
    }

    if !all_items.is_empty() {
        let paint_items = all_items.clone();

        let vec_canvas = canvas(
            |bounds, _, _| bounds,
            move |_bounds, _, window, _cx| {
                // Pass 1: Unified spotlight dimming overlay inside selection bounds.
                paint_spotlights(window, offset_x, offset_y, sel_w, sel_h, &paint_items);

                // Pass 2: Foreground vector/step annotations (redactions are rendered via GPU image).
                for item in &paint_items {
                    paint_single_annotation(window, offset_x, offset_y, item);
                }

                // Subtle dashed hairline guide ONLY while actively dragging a RedactRect draft.
                if let Some((min, max)) = draft_redact_rect {
                    let x0 = min.x.min(max.x);
                    let y0 = min.y.min(max.y);
                    let x1 = min.x.max(max.x);
                    let y1 = min.y.max(max.y);
                    if x1 - x0 >= 2.0 && y1 - y0 >= 2.0 {
                        let pts = rounded_rect_points(x0, y0, x1, y1, 0.0, 4);
                        stroke_polyline(
                            window,
                            &pts,
                            true,
                            offset_x,
                            offset_y,
                            1.25,
                            StrokeDash::Dashed,
                            rgba8_to_hsla(Rgba8::rgb(244, 244, 245), 0.72),
                        );
                    }
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full();
        elements.push(vec_canvas.into_any_element());
    }

    // Crisp text & step-number badge overlays matching resvg offscreen export 1:1.
    let mut selection_rendered_inline = false;
    for item in &all_items {
        match &item.geometry {
            AnnotationGeometry::Text {
                origin,
                content,
                bold,
                ..
            } => {
                let color = rgba8_to_hsla(item.style.color, item.style.opacity);
                let fs = item.style.font_size.max(10.0);
                let line_h = fs * 1.35;
                let mut text_box = div()
                    .flex()
                    .flex_col()
                    .text_size(px(fs))
                    .line_height(px(line_h))
                    .text_color(color);

                if *bold || item.style.text_bold {
                    text_box = text_box.font_weight(FontWeight::BOLD);
                }
                if item.style.text_italic {
                    text_box = text_box.italic();
                }

                let pad_x = (fs * 0.45).max(7.0);
                let pad_y = (fs * 0.22).max(4.0);
                let rad = (fs * 0.32).clamp(4.0, 12.0);
                match item.style.text_bg {
                    TextBackground::Filled => {
                        text_box = text_box
                            .px(px(pad_x))
                            .py(px(pad_y))
                            .rounded(px(rad))
                            .bg(rgba8_to_hsla(item.style.fill_color, item.style.opacity));
                    }
                    TextBackground::Bordered => {
                        text_box = text_box
                            .px(px(pad_x))
                            .py(px(pad_y))
                            .rounded(px(rad))
                            .border_2()
                            .border_color(color)
                            .bg(rgba8_to_hsla(
                                item.style.fill_color,
                                item.style.opacity * 0.88,
                            ));
                    }
                    TextBackground::None => {}
                }

                for line in content.split('\n') {
                    text_box = text_box.child(
                        div()
                            .whitespace_nowrap()
                            .child(if line.is_empty() { " " } else { line }.to_string()),
                    );
                }

                let mut wrapper = div()
                    .absolute()
                    .left(px(offset_x + origin.x))
                    .top(px(offset_y + origin.y))
                    .child(text_box);

                // Attach selection frame directly around the real laid-out Text element so
                // CJK / Emoji / Bold / Italic / pill chrome stays aligned to 0.0px!
                if selected_id == Some(item.id) {
                    selection_rendered_inline = true;
                    wrapper = wrapper.child(
                        render_selection_chrome()
                            .top(px(-4.0))
                            .bottom(px(-4.0))
                            .left(px(-4.0))
                            .right(px(-4.0)),
                    );
                }
                elements.push(wrapper.into_any_element());
            }
            AnnotationGeometry::StepNumber {
                center,
                number,
                radius,
            } => {
                let r = radius.max(8.0);
                let text_size = step_badge_font_size(r, *number);
                elements.push(
                    div()
                        .absolute()
                        .left(px(offset_x + center.x - r))
                        .top(px(offset_y + center.y - r))
                        .w(px(r * 2.0))
                        .h(px(r * 2.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(STEP_BADGE_FONT_FAMILY)
                        .font_weight(FontWeight::BOLD)
                        .text_size(px(text_size))
                        .line_height(px(text_size))
                        .text_color(rgb(0xFFFFFF))
                        .child(number.to_string())
                        .into_any_element(),
                );
            }
            _ => {}
        }
    }

    // Selection highlight bounding box for non-Text annotations using exact outer visual bounds.
    if !selection_rendered_inline
        && let Some(sel_id) = selected_id
        && let Some(item) = all_items.iter().find(|i| i.id == sel_id)
        && let Some((bmin, bmax)) = item.bounding_box()
    {
        let halo = 4.0;
        let x = offset_x + bmin.x - halo;
        let y = offset_y + bmin.y - halo;
        let w = (bmax.x - bmin.x + halo * 2.0).max(16.0);
        let h = (bmax.y - bmin.y + halo * 2.0).max(16.0);

        elements.push(
            render_selection_chrome()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .into_any_element(),
        );
    }

    elements
}

/// Borderless selection overlay container with a 2px frame and 4 corner handles whose centers
/// sit strictly on the 4 corner intersections of the border (`-3px` inset for `8×8` dots).
fn render_selection_chrome() -> gpui::Div {
    let dot = || {
        div()
            .absolute()
            .w(px(8.0))
            .h(px(8.0))
            .rounded_full()
            .bg(rgb(0xFFFFFF))
            .border_2()
            .border_color(rgb(0x27272A))
    };
    div()
        .absolute()
        // Subtle 1px dark outer halo keeps the white selection box crisp on pure-white screens
        .child(
            div()
                .absolute()
                .top(px(-1.0))
                .bottom(px(-1.0))
                .left(px(-1.0))
                .right(px(-1.0))
                .rounded_sm()
                .border_1()
                .border_color(rgba(0x18181B88)),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded_sm()
                .border_2()
                .border_color(rgb(0xF4F4F5))
                .bg(rgba(0xFFFFFF12)),
        )
        .child(dot().top(px(-3.0)).left(px(-3.0)))
        .child(dot().top(px(-3.0)).right(px(-3.0)))
        .child(dot().bottom(px(-3.0)).left(px(-3.0)))
        .child(dot().bottom(px(-3.0)).right(px(-3.0)))
}

/// Paint unified spotlight dimming across `[0..sel_w, 0..sel_h]` outside the union of all
/// rounded-rect spotlight cutouts using exact y-slab interval complement decomposition.
fn paint_spotlights(
    window: &mut gpui::Window,
    ox: f32,
    oy: f32,
    sel_w: f32,
    sel_h: f32,
    items: &[AnnotationItem],
) {
    if sel_w < 1.0 || sel_h < 1.0 {
        return;
    }
    let mut cutouts: Vec<(f32, f32, f32, f32, f32)> = Vec::new();
    let mut mask_color = Rgba8::rgb(24, 24, 27);
    let mut mask_opacity = 0.58_f32;

    for item in items {
        if let AnnotationGeometry::Spotlight {
            min,
            max,
            corner_radius,
        } = item.geometry
        {
            let x0 = min.x.min(max.x).clamp(0.0, sel_w);
            let y0 = min.y.min(max.y).clamp(0.0, sel_h);
            let x1 = min.x.max(max.x).clamp(0.0, sel_w);
            let y1 = min.y.max(max.y).clamp(0.0, sel_h);
            if x1 - x0 >= 2.0 && y1 - y0 >= 2.0 {
                let r = corner_radius.clamp(0.0, ((x1 - x0) * 0.5).min((y1 - y0) * 0.5));
                cutouts.push((x0, y0, x1, y1, r));
                mask_color = item.style.color;
                mask_opacity = item.style.opacity.clamp(0.05, 0.95);
            }
        }
    }
    if cutouts.is_empty() {
        return;
    }

    // Collect y split points (subdividing rounded corner arcs into smooth 2px horizontal bands).
    let mut ys: Vec<f32> = Vec::with_capacity(cutouts.len() * 14 + 2);
    ys.push(0.0);
    ys.push(sel_h);
    for &(x0, y0, x1, y1, r) in &cutouts {
        let _ = (x0, x1);
        ys.push(y0);
        ys.push(y1);
        if r >= 1.5 {
            let steps = (r / 2.0).ceil().clamp(2.0, 10.0) as usize;
            for i in 1..=steps {
                let dy = r * (i as f32 / steps as f32);
                ys.push((y0 + dy).min(y1));
                ys.push((y1 - dy).max(y0));
            }
        }
    }
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup_by(|a, b| (*a - *b).abs() < 0.25);

    let dim_hsla = rgba8_to_hsla(mask_color, mask_opacity);
    let mut covered: Vec<(f32, f32)> = Vec::with_capacity(cutouts.len());

    for slab in ys.windows(2) {
        let ya = slab[0];
        let yb = slab[1];
        let sh = yb - ya;
        if sh < 0.2 {
            continue;
        }
        let ym = (ya + yb) * 0.5;
        covered.clear();

        for &(x0, y0, x1, y1, r) in &cutouts {
            if ym < y0 || ym > y1 {
                continue;
            }
            let inset = if r >= 1.0 && ym < y0 + r {
                let dy = (y0 + r) - ym;
                r - (r * r - dy * dy).max(0.0).sqrt()
            } else if r >= 1.0 && ym > y1 - r {
                let dy = ym - (y1 - r);
                r - (r * r - dy * dy).max(0.0).sqrt()
            } else {
                0.0
            };
            let cx0 = (x0 + inset).clamp(0.0, sel_w);
            let cx1 = (x1 - inset).clamp(0.0, sel_w);
            if cx1 > cx0 + 0.1 {
                covered.push((cx0, cx1));
            }
        }

        if covered.is_empty() {
            window.paint_quad(fill(
                Bounds::new(point(px(ox), px(oy + ya)), size(px(sel_w), px(sh))),
                dim_hsla,
            ));
            continue;
        }

        covered.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut cursor_x = 0.0_f32;
        for (cx0, cx1) in &covered {
            if *cx0 > cursor_x + 0.1 {
                window.paint_quad(fill(
                    Bounds::new(
                        point(px(ox + cursor_x), px(oy + ya)),
                        size(px(*cx0 - cursor_x), px(sh)),
                    ),
                    dim_hsla,
                ));
            }
            cursor_x = cursor_x.max(*cx1);
        }
        if cursor_x < sel_w - 0.1 {
            window.paint_quad(fill(
                Bounds::new(
                    point(px(ox + cursor_x), px(oy + ya)),
                    size(px(sel_w - cursor_x), px(sh)),
                ),
                dim_hsla,
            ));
        }
    }

    // Subtle highlight rim matching OffscreenCompositor 1:1.
    let rim_color = rgba8_to_hsla(Rgba8::rgb(244, 244, 245), 0.35);
    for (x0, y0, x1, y1, r) in cutouts {
        let pts: Vec<gpui::Point<Pixels>> = rounded_rect_points(x0, y0, x1, y1, r, 8)
            .into_iter()
            .map(|v| point(px(ox + v.x), px(oy + v.y)))
            .collect();
        let mut pb = PathBuilder::stroke(px(1.5));
        pb.add_polygon(&pts, true);
        if let Ok(path) = pb.build() {
            window.paint_path(path, rim_color);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_polyline(
    window: &mut gpui::Window,
    points: &[Vec2],
    closed: bool,
    ox: f32,
    oy: f32,
    stroke_w: f32,
    dash: StrokeDash,
    color: Hsla,
) {
    if points.len() < 2 {
        return;
    }
    let sw = px(stroke_w.max(1.0));
    let to_pt = |v: Vec2| point(px(ox + v.x), px(oy + v.y));

    match dash {
        StrokeDash::Solid => {
            let mut pb = PathBuilder::stroke(sw);
            if closed {
                let gp_pts: Vec<_> = points.iter().copied().map(to_pt).collect();
                pb.add_polygon(&gp_pts, true);
            } else {
                pb.move_to(to_pt(points[0]));
                for pt in &points[1..] {
                    pb.line_to(to_pt(*pt));
                }
            }
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        }
        StrokeDash::Dashed => {
            let dash_len = (stroke_w * 3.0).max(6.0);
            let gap_len = (stroke_w * 2.0).max(4.0);
            for seg in dash_polyline(points, closed, dash_len, gap_len) {
                if seg.len() < 2 {
                    continue;
                }
                let mut pb = PathBuilder::stroke(sw);
                pb.move_to(to_pt(seg[0]));
                for pt in &seg[1..] {
                    pb.line_to(to_pt(*pt));
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
        }
    }
}

fn paint_single_annotation(window: &mut gpui::Window, ox: f32, oy: f32, item: &AnnotationItem) {
    let color = rgba8_to_hsla(item.style.color, item.style.opacity);
    let fill_color = rgba8_to_hsla(item.style.effective_fill_color(), item.style.opacity);
    let sw_f = item.style.stroke_width.max(1.0);
    let to_pt = |v: Vec2| point(px(ox + v.x), px(oy + v.y));

    match &item.geometry {
        AnnotationGeometry::Rect {
            min,
            max,
            corner_radius,
        } => {
            let x0 = min.x.min(max.x);
            let y0 = min.y.min(max.y);
            let x1 = min.x.max(max.x);
            let y1 = min.y.max(max.y);
            let w = x1 - x0;
            let h = y1 - y0;
            if w < 1.0 || h < 1.0 {
                return;
            }
            let r = corner_radius.max(0.0);

            if item.style.has_fill() {
                if r < 0.5 {
                    window.paint_quad(fill(
                        Bounds::new(point(px(ox + x0), px(oy + y0)), size(px(w), px(h))),
                        fill_color,
                    ));
                } else {
                    let pts: Vec<_> = rounded_rect_points(x0, y0, x1, y1, r, 8)
                        .into_iter()
                        .map(to_pt)
                        .collect();
                    let mut pb = PathBuilder::fill();
                    pb.add_polygon(&pts, true);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, fill_color);
                    }
                }
            }

            if item.style.has_stroke()
                && let Some((ax0, ay0, ax1, ay1, ar)) =
                    adjusted_rect_for_align(x0, y0, x1, y1, r, sw_f, item.style.stroke_align)
            {
                let pts = rounded_rect_points(ax0, ay0, ax1, ay1, ar, 8);
                stroke_polyline(
                    window,
                    &pts,
                    true,
                    ox,
                    oy,
                    sw_f,
                    item.style.stroke_dash,
                    color,
                );
            }
        }
        AnnotationGeometry::Ellipse { center, radii } => {
            if radii.x.abs() < 1.0 || radii.y.abs() < 1.0 {
                return;
            }
            if item.style.has_fill() {
                let pts: Vec<_> = ellipse_points(*center, *radii, 48)
                    .into_iter()
                    .map(to_pt)
                    .collect();
                let mut pb = PathBuilder::fill();
                pb.add_polygon(&pts, true);
                if let Ok(path) = pb.build() {
                    window.paint_path(path, fill_color);
                }
            }
            if item.style.has_stroke()
                && let Some(adj) = adjusted_ellipse_for_align(*radii, sw_f, item.style.stroke_align)
            {
                let pts = ellipse_points(*center, adj, 48);
                stroke_polyline(
                    window,
                    &pts,
                    true,
                    ox,
                    oy,
                    sw_f,
                    item.style.stroke_dash,
                    color,
                );
            }
        }
        AnnotationGeometry::Polyline { points } => {
            stroke_polyline(
                window,
                points,
                false,
                ox,
                oy,
                sw_f,
                item.style.stroke_dash,
                color,
            );
        }
        AnnotationGeometry::Arrow {
            start,
            end,
            head_size,
        } => match item.style.arrow_style {
            ArrowStyle::Tapered => {
                if let Some(poly) = compute_tapered_arrow_polygon(*start, *end, sw_f, *head_size) {
                    let gp_pts: Vec<_> = poly.into_iter().map(to_pt).collect();
                    let mut pb = PathBuilder::fill();
                    pb.add_polygon(&gp_pts, true);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
            }
            ArrowStyle::Single | ArrowStyle::Double => {
                let dx = end.x - start.x;
                let dy = end.y - start.y;
                let len = dx.hypot(dy);
                if len >= 1.0 {
                    let ux = dx / len;
                    let uy = dy / len;
                    let trim = (*head_size * 0.48).min(len * 0.35);
                    let shaft_start = if item.style.arrow_style == ArrowStyle::Double {
                        Vec2::new(start.x + ux * trim, start.y + uy * trim)
                    } else {
                        *start
                    };
                    let shaft_end = Vec2::new(end.x - ux * trim, end.y - uy * trim);
                    stroke_polyline(
                        window,
                        &[shaft_start, shaft_end],
                        false,
                        ox,
                        oy,
                        sw_f,
                        item.style.stroke_dash,
                        color,
                    );
                }
                if let Some([tip, left, right]) = compute_arrow_head(*start, *end, *head_size) {
                    let mut head = PathBuilder::fill();
                    head.add_polygon(&[to_pt(tip), to_pt(left), to_pt(right)], true);
                    if let Ok(path) = head.build() {
                        window.paint_path(path, color);
                    }
                }
                if item.style.arrow_style == ArrowStyle::Double
                    && let Some([tip, left, right]) = compute_arrow_head(*end, *start, *head_size)
                {
                    let mut head = PathBuilder::fill();
                    head.add_polygon(&[to_pt(tip), to_pt(left), to_pt(right)], true);
                    if let Ok(path) = head.build() {
                        window.paint_path(path, color);
                    }
                }
            }
        },
        AnnotationGeometry::Freehand {
            points,
            is_highlighter,
        } => {
            if points.len() >= 2 {
                let draw_w = if *is_highlighter {
                    px(sw_f.max(4.0))
                } else {
                    px(sw_f)
                };
                let mut pb = PathBuilder::stroke(draw_w);
                pb.move_to(to_pt(points[0].pos));
                for pt in &points[1..] {
                    pb.line_to(to_pt(pt.pos));
                }
                if let Ok(path) = pb.build() {
                    window.paint_path(path, color);
                }
            }
        }
        AnnotationGeometry::Spotlight { .. } => {
            // Painted in unified Pass 1 (`paint_spotlights`).
        }
        AnnotationGeometry::StepNumber { center, radius, .. } => {
            let r = radius.max(8.0);
            let pts: Vec<gpui::Point<Pixels>> = ellipse_points(*center, Vec2::new(r, r), 40)
                .into_iter()
                .map(to_pt)
                .collect();
            let mut fill_pb = PathBuilder::fill();
            fill_pb.add_polygon(&pts, true);
            if let Ok(path) = fill_pb.build() {
                window.paint_path(path, color);
            }
            let ring_w = px((r * 0.14).max(1.8));
            let mut ring_pb = PathBuilder::stroke(ring_w);
            ring_pb.add_polygon(&pts, true);
            if let Ok(path) = ring_pb.build() {
                let ring_alpha = (item.style.opacity * 255.0).round() as u8;
                window.paint_path(path, rgba(0xFFFFFF00 | u32::from(ring_alpha)));
            }
        }
        AnnotationGeometry::Mosaic { .. }
        | AnnotationGeometry::GaussianBlur { .. }
        | AnnotationGeometry::RedactRect { .. }
        | AnnotationGeometry::Text { .. }
        | AnnotationGeometry::AnnotationEraser { .. } => {}
    }
}
