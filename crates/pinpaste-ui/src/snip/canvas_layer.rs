use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, FontWeight, Hsla, IntoElement, ObjectFit, ParentElement, PathBuilder,
    Pixels, RenderImage, Styled, StyledImage, Window, canvas, div, fill, img, point, px, rgb, rgba,
    size,
};
use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationHandle, AnnotationId, AnnotationItem, AnnotationStyle,
    ArrowStyle, MosaicEffect, ResizeHandle, STEP_BADGE_FONT_FAMILY, StrokeDash, TextBackground,
    compute_arrow_head, compute_tapered_arrow_polygon, dash_polyline, decorative_ellipse_borders,
    decorative_rect_borders, ellipse_points, rotate_vec2, rounded_rect_points,
    step_badge_digit_color, step_badge_font_size,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::geometry::{LogicalRect, MonitorInfo, PhysicalRect, Vec2};
use pinpaste_core::snip::{BgraFrame, TextDraft};
use pinpaste_render::compositor::{
    CaretLayout, IncrementalRedactionCanvas, OffscreenCompositor, RedactionFilterCache,
};

use crate::gpui_compat;
use crate::icons::Icon;

/// Cached real-time O(1)-incremental GPU redaction preview shared by `SnipOverlayView` and `PinWindowView`.
///
/// Splits rendering into a persistent **committed layer** (rebuilt only on mouse-up / undo / edit)
/// and a tiny **active draft layer** (only covering the current stroke's bounding box), eliminating
/// lag even after dozens of strokes on 4K displays while staying 100% pixel-identical to PNG export.
#[derive(Default)]
pub struct LiveRedactionPreview {
    source_ptr: usize,
    crop_rect: Option<PhysicalRect>,
    crop_frame: Option<BgraFrame>,
    filter_cache: RedactionFilterCache,
    incremental: IncrementalRedactionCanvas,
    committed_logical: Option<LogicalRect>,
    committed_image: Option<Arc<RenderImage>>,
    draft_sig: u64,
    draft_logical: Option<LogicalRect>,
    draft_image: Option<Arc<RenderImage>>,
    last_vp_dims: (u32, u32),
}

impl LiveRedactionPreview {
    fn clear_committed(&mut self, window: &mut Window) {
        if let Some(old) = self.committed_image.take() {
            let _ = window.drop_image(old);
        }
        self.committed_logical = None;
        self.incremental.clear();
    }

    fn clear_draft(&mut self, window: &mut Window) {
        if let Some(old) = self.draft_image.take() {
            let _ = window.drop_image(old);
        }
        self.draft_logical = None;
        self.draft_sig = 0;
    }

    fn clear_all(&mut self, window: &mut Window) {
        self.clear_committed(window);
        self.clear_draft(window);
    }

    /// Synchronize committed + active draft GPU redaction layers for one monitor's `SnipOverlayView`.
    pub fn render_for_snip(
        &mut self,
        source_frame: &Arc<BgraFrame>,
        monitor: &MonitorInfo,
        selection: LogicalRect,
        items: &[AnnotationItem],
        draft: Option<&AnnotationItem>,
        window: &mut Window,
    ) -> Vec<AnyElement> {
        let has_committed = items.iter().any(AnnotationItem::is_redaction);
        let active_draft = draft.filter(|d| d.is_redaction());
        if !has_committed && active_draft.is_none() {
            self.clear_all(window);
            return Vec::new();
        }
        let Some(local_sel) = selection.intersect(monitor.logical_bounds) else {
            self.clear_all(window);
            return Vec::new();
        };
        let Some(phys_crop) = monitor.logical_rect_to_local_physical(local_sel) else {
            self.clear_all(window);
            return Vec::new();
        };
        let src_ptr = Arc::as_ptr(source_frame) as usize;
        let shift_x = selection.x - local_sel.x;
        let shift_y = selection.y - local_sel.y;
        let scale = monitor.scale_factor.max(0.25);

        if self.source_ptr != src_ptr || self.crop_rect != Some(phys_crop) {
            let Some(cropped) = OffscreenCompositor::crop_frame(source_frame, phys_crop).ok()
            else {
                self.clear_all(window);
                return Vec::new();
            };
            self.clear_all(window);
            self.source_ptr = src_ptr;
            self.crop_rect = Some(phys_crop);
            self.crop_frame = Some(cropped);
            self.filter_cache.clear();
        }

        let Some(crop_ref) = self.crop_frame.as_ref() else {
            return Vec::new();
        };

        // 1. Committed redactions layer (O(1) append on mouse-up, 0ms no-op while dragging!)
        let phys_committed = collect_scaled_redactions(items, None, shift_x, shift_y, scale);
        if self
            .incremental
            .sync_committed(crop_ref, &phys_committed, &mut self.filter_cache)
        {
            if let Some((reg_rect, reg_frame)) = self.incremental.extract_committed_region()
                && let Some(new_img) = gpui_compat::bgra_frame_to_render_image(&reg_frame)
            {
                if let Some(old) = self.committed_image.replace(new_img) {
                    let _ = window.drop_image(old);
                }
                let x = (local_sel.x - monitor.logical_bounds.x) + reg_rect.x as f32 / scale;
                let y = (local_sel.y - monitor.logical_bounds.y) + reg_rect.y as f32 / scale;
                let w = reg_rect.width as f32 / scale;
                let h = reg_rect.height as f32 / scale;
                self.committed_logical = Some(LogicalRect::new(x, y, w, h));
            } else {
                if let Some(old) = self.committed_image.take() {
                    let _ = window.drop_image(old);
                }
                self.committed_logical = None;
            }
        }

        // 2. Active draft stroke layer (isolated tiny dirty box — < 0.15ms per pointer move!)
        if let Some(draft_item) = active_draft {
            let d_sig =
                hash_single_redaction(src_ptr, phys_crop, shift_x, shift_y, scale, draft_item);
            if self.draft_sig != d_sig {
                let mut scaled_draft = draft_item.clone();
                if shift_x.abs() > 1e-4 || shift_y.abs() > 1e-4 {
                    scaled_draft.translate(shift_x, shift_y);
                }
                let scaled_draft = scaled_draft.scaled(scale);
                if let Some((d_rect, d_frame)) = self.incremental.render_draft_region(
                    crop_ref,
                    &scaled_draft,
                    &mut self.filter_cache,
                ) && let Some(new_img) = gpui_compat::bgra_frame_to_render_image(&d_frame)
                {
                    if let Some(old) = self.draft_image.replace(new_img) {
                        let _ = window.drop_image(old);
                    }
                    let x = (local_sel.x - monitor.logical_bounds.x) + d_rect.x as f32 / scale;
                    let y = (local_sel.y - monitor.logical_bounds.y) + d_rect.y as f32 / scale;
                    let w = d_rect.width as f32 / scale;
                    let h = d_rect.height as f32 / scale;
                    self.draft_logical = Some(LogicalRect::new(x, y, w, h));
                    self.draft_sig = d_sig;
                } else {
                    self.clear_draft(window);
                }
            }
        } else if self.draft_image.is_some() {
            self.clear_draft(window);
        }

        self.collect_img_elements()
    }

    /// Synchronize committed + active draft GPU redaction layers for an image `PinWindowView`.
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
    ) -> Vec<AnyElement> {
        let has_committed = items.iter().any(AnnotationItem::is_redaction);
        let active_draft = draft.filter(|d| d.is_redaction());
        if (!has_committed && active_draft.is_none())
            || source_frame.width == 0
            || source_frame.height == 0
        {
            self.clear_all(window);
            return Vec::new();
        }
        let src_ptr = Arc::as_ptr(source_frame) as usize;
        let full_rect = PhysicalRect::new(0, 0, source_frame.width, source_frame.height);
        let export_scale = (source_frame.width as f32 / base_w.max(1.0)).max(0.25);
        let vp_key = (vp_w.round() as u32, vp_h.round() as u32);
        let sx = vp_w / source_frame.width as f32;
        let sy = vp_h / source_frame.height as f32;

        if self.source_ptr != src_ptr || self.crop_rect != Some(full_rect) {
            self.clear_all(window);
            self.source_ptr = src_ptr;
            self.crop_rect = Some(full_rect);
            self.crop_frame = None;
            self.filter_cache.clear();
        }

        let phys_committed = collect_scaled_redactions(items, None, 0.0, 0.0, export_scale);
        let committed_changed =
            self.incremental
                .sync_committed(source_frame, &phys_committed, &mut self.filter_cache);
        if committed_changed || self.last_vp_dims != vp_key {
            if let Some((reg_rect, reg_frame)) = self.incremental.extract_committed_region() {
                if committed_changed
                    && let Some(new_img) = gpui_compat::bgra_frame_to_render_image(&reg_frame)
                    && let Some(old) = self.committed_image.replace(new_img)
                {
                    let _ = window.drop_image(old);
                }
                self.committed_logical = Some(LogicalRect::new(
                    reg_rect.x as f32 * sx,
                    reg_rect.y as f32 * sy,
                    reg_rect.width as f32 * sx,
                    reg_rect.height as f32 * sy,
                ));
            } else {
                if let Some(old) = self.committed_image.take() {
                    let _ = window.drop_image(old);
                }
                self.committed_logical = None;
            }
            self.last_vp_dims = vp_key;
        }

        if let Some(draft_item) = active_draft {
            let d_sig =
                hash_single_redaction(src_ptr, full_rect, 0.0, 0.0, export_scale, draft_item)
                    ^ ((vp_key.0 as u64) << 32 | vp_key.1 as u64);
            if self.draft_sig != d_sig {
                let scaled_draft = draft_item.scaled(export_scale);
                if let Some((d_rect, d_frame)) = self.incremental.render_draft_region(
                    source_frame,
                    &scaled_draft,
                    &mut self.filter_cache,
                ) && let Some(new_img) = gpui_compat::bgra_frame_to_render_image(&d_frame)
                {
                    if let Some(old) = self.draft_image.replace(new_img) {
                        let _ = window.drop_image(old);
                    }
                    self.draft_logical = Some(LogicalRect::new(
                        d_rect.x as f32 * sx,
                        d_rect.y as f32 * sy,
                        d_rect.width as f32 * sx,
                        d_rect.height as f32 * sy,
                    ));
                    self.draft_sig = d_sig;
                } else {
                    self.clear_draft(window);
                }
            }
        } else if self.draft_image.is_some() {
            self.clear_draft(window);
        }

        self.collect_img_elements()
    }

    fn collect_img_elements(&self) -> Vec<AnyElement> {
        let mut out = Vec::with_capacity(2);
        if let (Some(image), Some(rect)) = (self.committed_image.clone(), self.committed_logical) {
            out.push(
                img(image)
                    .object_fit(ObjectFit::Fill)
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .into_any_element(),
            );
        }
        if let (Some(image), Some(rect)) = (self.draft_image.clone(), self.draft_logical) {
            out.push(
                img(image)
                    .object_fit(ObjectFit::Fill)
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .into_any_element(),
            );
        }
        out
    }
}

/// Cached Retina SVG-rendered GPU overlays for `Text` annotations that use artistic effects
/// (`Outline`, `Shadow`, `Glow`, `Emboss3d`), outer borders, or free rotation.
#[derive(Default)]
pub struct LiveTextEffectsCache {
    entries: HashMap<AnnotationId, (u64, LogicalRect, Arc<RenderImage>)>,
    draft_entry: Option<(u64, LogicalRect, Arc<RenderImage>, CaretLayout)>,
}

impl LiveTextEffectsCache {
    /// Drop any cached live draft GPU texture when no rich `TextDraft` is active.
    pub fn clear_draft(&mut self, window: &mut Window) {
        if let Some((_, _, old, _)) = self.draft_entry.take() {
            let _ = window.drop_image(old);
        }
    }

    /// Render an actively typed `TextDraft` with full WYSIWYG artistic effects, outer border,
    /// rotation, selection highlight, IME underline, and a 0ms-blink dual-contrast caret overlay.
    #[allow(clippy::too_many_arguments)]
    pub fn render_draft(
        &mut self,
        offset_x: f32,
        offset_y: f32,
        backing_scale: f32,
        draft_item: &AnnotationItem,
        caret_byte: usize,
        marked_range: Option<(usize, usize)>,
        selection_range: Option<(usize, usize)>,
        caret_visible: bool,
        window: &mut Window,
    ) -> Vec<AnyElement> {
        let mut h = DefaultHasher::new();
        hash_rich_text_item(draft_item, 1.0, backing_scale).hash(&mut h);
        caret_byte.hash(&mut h);
        marked_range.hash(&mut h);
        selection_range.hash(&mut h);
        let sig = h.finish();

        let needs_rebuild = self
            .draft_entry
            .as_ref()
            .is_none_or(|(cached_sig, _, _, _)| *cached_sig != sig);
        if needs_rebuild
            && let Some((rect, frame, caret)) = OffscreenCompositor::render_text_draft_bitmap(
                draft_item,
                backing_scale,
                caret_byte,
                marked_range,
                selection_range,
            )
            && let Some(new_img) = gpui_compat::bgra_frame_to_render_image(&frame)
            && let Some((_, _, old, _)) = self.draft_entry.replace((sig, rect, new_img, caret))
        {
            let _ = window.drop_image(old);
        }

        let mut out = Vec::with_capacity(2);
        if let Some((_, rect, image, caret)) = self.draft_entry.as_ref() {
            out.push(
                img(Arc::clone(image))
                    .object_fit(ObjectFit::Fill)
                    .absolute()
                    .left(px(offset_x + rect.x))
                    .top(px(offset_y + rect.y))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .into_any_element(),
            );
            if caret_visible {
                if caret.rotation_rad.abs() > 1e-4 {
                    let c = *caret;
                    out.push(
                        canvas(
                            |bounds, _, _| bounds,
                            move |_, _, window, _| {
                                let top_pt = rotate_vec2(
                                    Vec2::new(c.x + 1.0, c.top),
                                    c.pivot,
                                    c.rotation_rad,
                                );
                                let bot_pt = rotate_vec2(
                                    Vec2::new(c.x + 1.0, c.top + c.height),
                                    c.pivot,
                                    c.rotation_rad,
                                );
                                stroke_polyline(
                                    window,
                                    &[top_pt, bot_pt],
                                    false,
                                    offset_x,
                                    offset_y,
                                    4.0,
                                    StrokeDash::Solid,
                                    rgba(0x0C0C0EB8).into(),
                                );
                                stroke_polyline(
                                    window,
                                    &[top_pt, bot_pt],
                                    false,
                                    offset_x,
                                    offset_y,
                                    2.0,
                                    StrokeDash::Solid,
                                    rgb(0xFFFFFF).into(),
                                );
                            },
                        )
                        .absolute()
                        .inset_0()
                        .size_full()
                        .into_any_element(),
                    );
                } else {
                    out.push(
                        div()
                            .absolute()
                            .left(px(offset_x + caret.x - 1.0))
                            .top(px(offset_y + caret.top - 1.0))
                            .w(px(4.0))
                            .h(px(caret.height + 2.0))
                            .rounded(px(1.0))
                            .bg(rgba(0x0C0C0EB8))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(div().w(px(2.0)).h(px(caret.height)).bg(rgb(0xFFFFFF)))
                            .into_any_element(),
                    );
                }
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_items(
        &mut self,
        offset_x: f32,
        offset_y: f32,
        display_scale: f32,
        backing_scale: f32,
        items: &[AnnotationItem],
        editing_id: Option<AnnotationId>,
        window: &mut Window,
    ) -> Vec<AnyElement> {
        let mut active_ids = Vec::new();
        let mut elements = Vec::new();

        for item in items {
            if Some(item.id) == editing_id || !item.needs_rich_text_bitmap() {
                continue;
            }
            active_ids.push(item.id);
            let sig = hash_rich_text_item(item, display_scale, backing_scale);

            let needs_rebuild = self
                .entries
                .get(&item.id)
                .is_none_or(|(cached_sig, _, _)| *cached_sig != sig);
            if needs_rebuild {
                let scaled_item = item.scaled(display_scale);
                if let Some((rect, frame)) =
                    OffscreenCompositor::render_text_preview_bitmap(&scaled_item, backing_scale)
                    && let Some(new_img) = gpui_compat::bgra_frame_to_render_image(&frame)
                    && let Some((_, _, old)) = self.entries.insert(item.id, (sig, rect, new_img))
                {
                    let _ = window.drop_image(old);
                }
            }

            if let Some((_, rect, image)) = self.entries.get(&item.id) {
                elements.push(
                    img(Arc::clone(image))
                        .object_fit(ObjectFit::Fill)
                        .absolute()
                        .left(px(offset_x + rect.x))
                        .top(px(offset_y + rect.y))
                        .w(px(rect.width))
                        .h(px(rect.height))
                        .into_any_element(),
                );
            }
        }

        // Drop stale GPU textures for removed or reset text annotations.
        let stale_ids: Vec<AnnotationId> = self
            .entries
            .keys()
            .copied()
            .filter(|id| !active_ids.contains(id))
            .collect();
        for id in stale_ids {
            if let Some((_, _, old)) = self.entries.remove(&id) {
                let _ = window.drop_image(old);
            }
        }

        elements
    }
}

fn hash_rich_text_item(item: &AnnotationItem, display_scale: f32, backing_scale: f32) -> u64 {
    let mut h = DefaultHasher::new();
    display_scale.to_bits().hash(&mut h);
    backing_scale.to_bits().hash(&mut h);
    item.rotation_rad.to_bits().hash(&mut h);
    let st = &item.style;
    (st.color.r, st.color.g, st.color.b, st.color.a).hash(&mut h);
    (
        st.fill_color.r,
        st.fill_color.g,
        st.fill_color.b,
        st.fill_color.a,
    )
        .hash(&mut h);
    (
        st.outline_color.r,
        st.outline_color.g,
        st.outline_color.b,
        st.outline_color.a,
    )
        .hash(&mut h);
    st.outline_width.to_bits().hash(&mut h);
    st.opacity.to_bits().hash(&mut h);
    st.font_size.to_bits().hash(&mut h);
    st.text_bold.hash(&mut h);
    st.text_italic.hash(&mut h);
    std::mem::discriminant(&st.text_bg).hash(&mut h);
    std::mem::discriminant(&st.text_effect).hash(&mut h);
    match &item.geometry {
        AnnotationGeometry::Text {
            origin,
            content,
            bold,
            ..
        } => {
            1u8.hash(&mut h);
            origin.x.to_bits().hash(&mut h);
            origin.y.to_bits().hash(&mut h);
            content.hash(&mut h);
            bold.hash(&mut h);
        }
        AnnotationGeometry::StepNumber {
            center,
            number,
            radius,
        } => {
            2u8.hash(&mut h);
            center.x.to_bits().hash(&mut h);
            center.y.to_bits().hash(&mut h);
            number.hash(&mut h);
            radius.to_bits().hash(&mut h);
        }
        _ => {}
    }
    h.finish()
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

fn hash_single_redaction(
    src_ptr: usize,
    crop_rect: PhysicalRect,
    shift_x: f32,
    shift_y: f32,
    scale: f32,
    item: &AnnotationItem,
) -> u64 {
    let mut h = DefaultHasher::new();
    src_ptr.hash(&mut h);
    (crop_rect.x, crop_rect.y, crop_rect.width, crop_rect.height).hash(&mut h);
    shift_x.to_bits().hash(&mut h);
    shift_y.to_bits().hash(&mut h);
    scale.to_bits().hash(&mut h);
    item.rotation_rad.to_bits().hash(&mut h);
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
/// text overlays + Photoshop-grade selection & transform handles for one monitor during Snip.
#[allow(clippy::too_many_arguments)]
pub fn render_annotation_layers(
    monitor: &MonitorInfo,
    selection: LogicalRect,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<AnnotationId>,
    text_draft: Option<&TextDraft>,
    draft_style: AnnotationStyle,
    active_rotate_handle: Option<AnnotationHandle>,
    hovered_corner_rotate: Option<ResizeHandle>,
    caret_visible: bool,
    text_fx_cache: &mut LiveTextEffectsCache,
    window: &mut Window,
) -> Vec<AnyElement> {
    let offset_x = selection.x - monitor.logical_bounds.x;
    let offset_y = selection.y - monitor.logical_bounds.y;
    let backing_scale = monitor.scale_factor.max(1.0);
    let editing_text_id = text_draft
        .and_then(|td| td.editing_item.as_ref())
        .map(|it| it.id);

    let mut elements = render_items_internal(
        offset_x,
        offset_y,
        selection.width,
        selection.height,
        1.0,
        backing_scale,
        items,
        draft,
        selected_id,
        editing_text_id,
        active_rotate_handle,
        hovered_corner_rotate,
        text_fx_cache,
        window,
    );

    // WYSIWYG inline text editing: renders identically to committed text & exported PNG
    // with blinking dual-contrast caret at any mid-text cursor offset and selection highlights.
    if let Some(td) = text_draft {
        let mut style = draft_style;
        style.text_bold = td.bold || draft_style.text_bold;
        style.text_italic = td.italic || draft_style.text_italic;
        let rotation_rad = td.editing_item.as_ref().map_or(0.0, |it| it.rotation_rad);
        let (full_text, caret_byte, marked_range, selection_range) = td.display_snapshot();
        let is_empty = full_text.is_empty();

        let synthetic_draft = AnnotationItem {
            id: AnnotationId(u64::MAX),
            style,
            geometry: AnnotationGeometry::Text {
                origin: td.origin,
                content: full_text.clone(),
                max_width: None,
                bold: style.text_bold,
            },
            z_index: u32::MAX,
            rotation_rad,
        };

        if !is_empty && synthetic_draft.needs_rich_text_bitmap() {
            elements.extend(text_fx_cache.render_draft(
                offset_x,
                offset_y,
                backing_scale,
                &synthetic_draft,
                caret_byte,
                marked_range,
                selection_range,
                caret_visible,
                window,
            ));
        } else {
            text_fx_cache.clear_draft(window);
            let color = rgba8_to_hsla(style.color, style.opacity);
            let fs = style.font_size.max(10.0);
            let line_h = fs * 1.35;
            let pad_x = (fs * 0.45).max(7.0);
            let pad_y = (fs * 0.22).max(4.0);
            let rad = (fs * 0.32).clamp(4.0, 12.0);
            let caret_h = (fs * 1.12).max(14.0);

            // Zero-width inline caret anchor so moving/blinking the caret NEVER shifts glyphs!
            let zero_width_caret = |visible: bool| {
                let mut anchor = div().relative().w(px(0.0)).h(px(line_h));
                if visible {
                    let top_off = ((line_h - caret_h) * 0.5).max(0.0);
                    anchor = anchor.child(
                        div()
                            .absolute()
                            .left(px(-1.5))
                            .top(px(top_off))
                            .w(px(4.0))
                            .h(px(caret_h))
                            .rounded(px(1.0))
                            .bg(rgba(0x0C0C0EB8))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .w(px(2.0))
                                    .h(px((caret_h - 2.0).max(10.0)))
                                    .bg(rgb(0xFFFFFF)),
                            ),
                    );
                }
                anchor
            };

            let mut box_el = div()
                .absolute()
                .left(px(offset_x + td.origin.x))
                .top(px(offset_y + td.origin.y))
                .flex()
                .flex_col()
                .text_size(px(fs))
                .line_height(px(line_h));
            if style.text_bold {
                box_el = box_el.font_weight(FontWeight::BOLD);
            }
            if style.text_italic {
                box_el = box_el.italic();
            }

            match style.text_bg {
                TextBackground::Filled => {
                    box_el = box_el
                        .px(px(pad_x))
                        .py(px(pad_y))
                        .rounded(px(rad))
                        .bg(rgba8_to_hsla(style.fill_color, style.opacity));
                }
                TextBackground::Bordered => {
                    box_el = box_el
                        .px(px(pad_x))
                        .py(px(pad_y))
                        .rounded(px(rad))
                        .border_2()
                        .border_color(color)
                        .bg(rgba8_to_hsla(style.fill_color, style.opacity * 0.88));
                }
                TextBackground::None => {}
            }

            if is_empty {
                // Compact empty edit anchor: just the blinking vertical caret beam (zero box/border!).
                box_el = box_el.child(
                    div()
                        .w(px(4.0))
                        .h(px(line_h))
                        .flex()
                        .items_center()
                        .child(zero_width_caret(caret_visible)),
                );
            } else {
                let mut line_start = 0usize;
                for line in full_text.split('\n') {
                    let line_end = line_start + line.len();
                    let has_caret = caret_byte >= line_start && caret_byte <= line_end;
                    let rel_caret = if has_caret {
                        Some((caret_byte - line_start).min(line.len()))
                    } else {
                        None
                    };
                    let rel_sel = selection_range.and_then(|(s, e)| {
                        if e > line_start && s < line_end {
                            Some((
                                s.saturating_sub(line_start).min(line.len()),
                                e.saturating_sub(line_start).min(line.len()),
                            ))
                        } else {
                            None
                        }
                    });
                    let rel_mk = marked_range.and_then(|(s, e)| {
                        if e > line_start && s < line_end {
                            Some((
                                s.saturating_sub(line_start).min(line.len()),
                                e.saturating_sub(line_start).min(line.len()),
                            ))
                        } else {
                            None
                        }
                    });

                    // Collect sorted byte boundaries inside this line so we emit exact non-overlapping runs.
                    let mut cuts = vec![0usize, line.len()];
                    if let Some(c) = rel_caret {
                        cuts.push(c);
                    }
                    if let Some((s, e)) = rel_sel {
                        cuts.push(s);
                        cuts.push(e);
                    }
                    if let Some((s, e)) = rel_mk {
                        cuts.push(s);
                        cuts.push(e);
                    }
                    cuts.sort_unstable();
                    cuts.dedup();

                    let mut row = div()
                        .h(px(line_h))
                        .flex()
                        .items_center()
                        .whitespace_nowrap();
                    if line.is_empty() {
                        if has_caret {
                            row = row.child(zero_width_caret(caret_visible));
                        }
                        row = row.child(div().text_color(color).child(" "));
                    } else {
                        if rel_caret == Some(0) {
                            row = row.child(zero_width_caret(caret_visible));
                        }
                        for pair in cuts.windows(2) {
                            let (a, b) = (pair[0], pair[1]);
                            if b > a
                                && let Some(seg) = line.get(a..b)
                            {
                                let is_sel = rel_sel.is_some_and(|(s, e)| a >= s && b <= e);
                                let is_mk = rel_mk.is_some_and(|(s, e)| a >= s && b <= e);
                                let mut span = div().text_color(color).child(seg.to_string());
                                if is_sel {
                                    span = span.bg(rgba(0x3B82F666)).rounded(px(2.0));
                                }
                                if is_mk {
                                    span = span.border_b_1().border_color(rgb(0xF4F4F5));
                                }
                                row = row.child(span);
                            }
                            if rel_caret == Some(b) && b > 0 {
                                row = row.child(zero_width_caret(caret_visible));
                            }
                        }
                    }
                    box_el = box_el.child(row);
                    line_start = line_end + 1;
                }
            }
            elements.push(box_el.into_any_element());
        }
    } else {
        text_fx_cache.clear_draft(window);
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
    is_rotating: bool,
    text_fx_cache: &mut LiveTextEffectsCache,
    window: &mut Window,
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
        display_scale,
        window.scale_factor().max(1.0),
        &scaled_items,
        scaled_draft.as_ref(),
        selected_id,
        None,
        if is_rotating {
            Some(AnnotationHandle::Rotate)
        } else {
            None
        },
        None,
        text_fx_cache,
        window,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_items_internal(
    offset_x: f32,
    offset_y: f32,
    sel_w: f32,
    sel_h: f32,
    rich_text_scale: f32,
    backing_scale: f32,
    items: &[AnnotationItem],
    draft: Option<&AnnotationItem>,
    selected_id: Option<AnnotationId>,
    editing_text_id: Option<AnnotationId>,
    active_rotate_handle: Option<AnnotationHandle>,
    hovered_corner_rotate: Option<ResizeHandle>,
    text_fx_cache: &mut LiveTextEffectsCache,
    window: &mut Window,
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

    let selected_item = selected_id.and_then(|sid| all_items.iter().find(|i| i.id == sid).cloned());
    // Inline selection chrome is ONLY used for unrotated plain Text (zero effects, zero rotation).
    let inline_plain_text_selection = selected_item.as_ref().is_some_and(|it| {
        matches!(it.geometry, AnnotationGeometry::Text { .. }) && !it.needs_rich_text_bitmap()
    });

    if !all_items.is_empty() {
        let paint_items = all_items.clone();
        let canvas_selected = if inline_plain_text_selection {
            None
        } else {
            selected_item.clone()
        };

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

                // Pass 3: Oriented selection frame + rotation connector stem on canvas.
                if let Some(ref sel_it) = canvas_selected {
                    paint_selection_frame_lines(window, offset_x, offset_y, sel_it);
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full();
        elements.push(vec_canvas.into_any_element());
    }

    // Rich-effect / rotated Text annotations rendered at Retina quality via resvg cache (1:1 with export).
    elements.extend(text_fx_cache.render_items(
        offset_x,
        offset_y,
        rich_text_scale,
        backing_scale,
        &all_items,
        editing_text_id,
        window,
    ));

    // Plain unrotated Text & StepNumber digit overlays.
    for item in &all_items {
        if Some(item.id) == editing_text_id {
            continue;
        }
        match &item.geometry {
            AnnotationGeometry::Text {
                origin,
                content,
                bold,
                ..
            } => {
                if item.needs_rich_text_bitmap() {
                    continue;
                }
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

                // Attach 8-point + rotate handle chrome inline around the real laid-out plain Text box
                // so CJK / Emoji / Bold / Italic pill edges align to 0.0px!
                if inline_plain_text_selection && selected_id == Some(item.id) {
                    wrapper = wrapper.child(
                        render_inline_text_selection_chrome(hovered_corner_rotate)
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
                if item.needs_rich_text_bitmap() {
                    continue;
                }
                let r = radius.max(8.0);
                let text_size = step_badge_font_size(r, *number);
                let num_color =
                    rgba8_to_hsla(step_badge_digit_color(item.style.color), item.style.opacity);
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
                        .text_color(num_color)
                        .child(number.to_string())
                        .into_any_element(),
                );
            }
            _ => {}
        }
    }

    // Interactive handle knobs (Arrow endpoints, Polyline vertices, 8 oriented resize handles,
    // circular Rotate lollipop knob, Photoshop outer-corner rotate indicator, and live degree readout).
    if let Some(ref sel_it) = selected_item
        && !inline_plain_text_selection
    {
        elements.extend(render_selection_handle_knobs(
            offset_x,
            offset_y,
            sel_it,
            active_rotate_handle,
            hovered_corner_rotate,
        ));
    }

    // Live vertex anchor dots while constructing a multi-vertex Polyline so users clearly see
    // each locked vertex and the rubber-band continuation mode.
    if let Some(draft_item) = draft
        && let AnnotationGeometry::Polyline { points } = &draft_item.geometry
        && points.len() >= 2
    {
        let stroke_hex = ((draft_item.style.color.r as u32) << 16)
            | ((draft_item.style.color.g as u32) << 8)
            | (draft_item.style.color.b as u32);
        for (idx, &pt) in points[..points.len() - 1].iter().enumerate() {
            let sz = if idx == 0 { 9.0 } else { 8.0 };
            let half = sz * 0.5;
            elements.push(
                div()
                    .absolute()
                    .left(px(offset_x + pt.x - half))
                    .top(px(offset_y + pt.y - half))
                    .w(px(sz))
                    .h(px(sz))
                    .rounded_full()
                    .bg(rgb(0xFFFFFF))
                    .border_2()
                    .border_color(rgb(stroke_hex))
                    .into_any_element(),
            );
        }
    }

    elements
}

/// Inline selection chrome for unrotated plain Text (4 corners + 4 edge midpoints + rotate knob
/// + floating Photoshop outer-corner rotation affordance when hovering outside any corner).
fn render_inline_text_selection_chrome(hovered_corner_rotate: Option<ResizeHandle>) -> gpui::Div {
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
    let rotate_icon_fg = gpui::Rgba {
        r: 0.15,
        g: 0.15,
        b: 0.17,
        a: 1.0,
    };
    let mut chrome = div()
        .absolute()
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
        // Top stem + circular Rotate lollipop handle
        .child(
            div()
                .absolute()
                .left_1_2()
                .top(px(-24.0))
                .ml(px(-1.0))
                .w(px(2.0))
                .h(px(24.0))
                .bg(rgb(0xF4F4F5)),
        )
        .child(
            div()
                .absolute()
                .left_1_2()
                .top(px(-32.0))
                .ml(px(-8.0))
                .w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .bg(rgb(0xFFFFFF))
                .border_1()
                .border_color(rgb(0x27272A))
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::Rotate.render(10.0, rotate_icon_fg)),
        )
        // 4 corners + 4 edge midpoints (matches all 8 interactive resize handles)
        .child(dot().top(px(-3.0)).left(px(-3.0)))
        .child(dot().top(px(-3.0)).right(px(-3.0)))
        .child(dot().bottom(px(-3.0)).left(px(-3.0)))
        .child(dot().bottom(px(-3.0)).right(px(-3.0)))
        .child(dot().top(px(-3.0)).left_1_2().ml(px(-4.0)))
        .child(dot().bottom(px(-3.0)).left_1_2().ml(px(-4.0)))
        .child(dot().top_1_2().mt(px(-4.0)).left(px(-3.0)))
        .child(dot().top_1_2().mt(px(-4.0)).right(px(-3.0)));

    if let Some(corner) = hovered_corner_rotate {
        let icon_fg = gpui::Rgba {
            r: 0.96,
            g: 0.96,
            b: 0.97,
            a: 1.0,
        };
        let badge = div()
            .absolute()
            .w(px(18.0))
            .h(px(18.0))
            .rounded_full()
            .bg(rgba(0x18181BD9))
            .border_1()
            .border_color(rgba(0xFFFFFF66))
            .shadow_sm()
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::Rotate.render(11.0, icon_fg));
        let badge = match corner {
            ResizeHandle::NorthWest => badge.top(px(-24.0)).left(px(-24.0)),
            ResizeHandle::NorthEast => badge.top(px(-24.0)).right(px(-24.0)),
            ResizeHandle::SouthWest => badge.bottom(px(-24.0)).left(px(-24.0)),
            ResizeHandle::SouthEast => badge.bottom(px(-24.0)).right(px(-24.0)),
            _ => badge,
        };
        chrome = chrome.child(badge);
    }
    chrome
}

/// Paint the oriented selection bounding polygon & rotation connector stem on the GPU canvas.
fn paint_selection_frame_lines(window: &mut gpui::Window, ox: f32, oy: f32, item: &AnnotationItem) {
    match &item.geometry {
        AnnotationGeometry::Arrow { start, end, .. } => {
            stroke_polyline(
                window,
                &[*start, *end],
                false,
                ox,
                oy,
                1.2,
                StrokeDash::Dashed,
                rgba8_to_hsla(Rgba8::rgb(244, 244, 245), 0.55),
            );
        }
        AnnotationGeometry::Polyline { points } => {
            stroke_polyline(
                window,
                points,
                false,
                ox,
                oy,
                1.2,
                StrokeDash::Dashed,
                rgba8_to_hsla(Rgba8::rgb(244, 244, 245), 0.55),
            );
        }
        _ => {
            const HALO: f32 = 4.0;
            let Some(corners) = item.oriented_corners(HALO) else {
                return;
            };
            // Subtle dark outer halo + crisp white inner selection box at any rotation angle.
            stroke_polyline(
                window,
                &corners,
                true,
                ox,
                oy,
                3.2,
                StrokeDash::Solid,
                rgba8_to_hsla(Rgba8::rgb(24, 24, 27), 0.65),
            );
            stroke_polyline(
                window,
                &corners,
                true,
                ox,
                oy,
                1.5,
                StrokeDash::Solid,
                rgba8_to_hsla(Rgba8::rgb(244, 244, 245), 0.95),
            );
            if let Some(rot_pt) = item.rotate_handle_pos(HALO) {
                let top_mid = Vec2::new(
                    (corners[0].x + corners[1].x) * 0.5,
                    (corners[0].y + corners[1].y) * 0.5,
                );
                stroke_polyline(
                    window,
                    &[top_mid, rot_pt],
                    false,
                    ox,
                    oy,
                    3.0,
                    StrokeDash::Solid,
                    rgba8_to_hsla(Rgba8::rgb(24, 24, 27), 0.6),
                );
                stroke_polyline(
                    window,
                    &[top_mid, rot_pt],
                    false,
                    ox,
                    oy,
                    1.5,
                    StrokeDash::Solid,
                    rgba8_to_hsla(Rgba8::rgb(244, 244, 245), 0.95),
                );
            }
        }
    }
}

/// Render crisp interactive handle dots (Arrow endpoints, Polyline vertices, 8 oriented resize
/// handles, circular Rotate lollipop knob, Photoshop outer-corner rotation badge, and live degree readout).
fn render_selection_handle_knobs(
    ox: f32,
    oy: f32,
    item: &AnnotationItem,
    active_rotate_handle: Option<AnnotationHandle>,
    hovered_corner_rotate: Option<ResizeHandle>,
) -> Vec<AnyElement> {
    let is_rotating = matches!(
        active_rotate_handle,
        Some(AnnotationHandle::Rotate | AnnotationHandle::CornerRotate(_))
    );
    let mut out = Vec::new();
    let make_dot = |pt: Vec2, diameter: f32, border_hex: u32| {
        let half = diameter * 0.5;
        div()
            .absolute()
            .left(px(ox + pt.x - half))
            .top(px(oy + pt.y - half))
            .w(px(diameter))
            .h(px(diameter))
            .rounded_full()
            .bg(rgb(0xFFFFFF))
            .border_2()
            .border_color(rgb(border_hex))
            .into_any_element()
    };

    match &item.geometry {
        AnnotationGeometry::Arrow { start, end, .. } => {
            out.push(make_dot(*start, 11.0, 0x27272A));
            out.push(make_dot(*end, 11.0, 0x2563EB));
            return out;
        }
        AnnotationGeometry::Polyline { points } => {
            for &pt in points {
                out.push(make_dot(pt, 10.0, 0x27272A));
            }
            return out;
        }
        _ => {}
    }

    const HALO: f32 = 4.0;
    let Some((bmin, bmax)) = item.unrotated_bounds() else {
        return out;
    };
    let pivot = Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5);
    let hmin = Vec2::new(bmin.x - HALO, bmin.y - HALO);
    let hmax = Vec2::new(bmax.x + HALO, bmax.y + HALO);

    for handle in ResizeHandle::ALL {
        let pt = rotate_vec2(handle.anchor_vec2(hmin, hmax), pivot, item.rotation_rad);
        let size_px = if handle.is_corner() { 9.0 } else { 7.5 };
        out.push(make_dot(pt, size_px, 0x27272A));
    }

    // Photoshop-style outer-corner rotation affordance pill right outside whichever corner
    // rotation zone the user is hovering or actively dragging.
    let active_corner = match active_rotate_handle {
        Some(AnnotationHandle::CornerRotate(c)) => Some(c),
        _ => hovered_corner_rotate,
    };
    if let Some(corner) = active_corner
        && let Some(ind_pt) = item.corner_rotate_indicator_pos(corner, HALO)
    {
        let active_drag = matches!(
            active_rotate_handle,
            Some(AnnotationHandle::CornerRotate(_))
        );
        let icon_fg = gpui::Rgba {
            r: 0.96,
            g: 0.96,
            b: 0.97,
            a: 1.0,
        };
        out.push(
            div()
                .absolute()
                .left(px(ox + ind_pt.x - 9.0))
                .top(px(oy + ind_pt.y - 9.0))
                .w(px(18.0))
                .h(px(18.0))
                .rounded_full()
                .bg(if active_drag {
                    rgba(0x2563EBEE)
                } else {
                    rgba(0x18181BD9)
                })
                .border_1()
                .border_color(rgba(0xFFFFFF66))
                .shadow_sm()
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::Rotate.render(11.0, icon_fg))
                .into_any_element(),
        );
        if active_drag {
            let deg = item.rotation_degrees().round() as i32;
            out.push(
                div()
                    .absolute()
                    .left(px(ox + ind_pt.x + 12.0))
                    .top(px(oy + ind_pt.y - 10.0))
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(rgba(0x18181BE6))
                    .border_1()
                    .border_color(rgba(0xFFFFFF33))
                    .text_size(px(10.0))
                    .text_color(rgb(0xF4F4F5))
                    .child(format!("{deg}°"))
                    .into_any_element(),
            );
        }
    }

    if let Some(rot_pt) = item.rotate_handle_pos(HALO) {
        let rotate_fg = gpui::Rgba {
            r: 0.15,
            g: 0.15,
            b: 0.17,
            a: 1.0,
        };
        out.push(
            div()
                .absolute()
                .left(px(ox + rot_pt.x - 8.0))
                .top(px(oy + rot_pt.y - 8.0))
                .w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .bg(rgb(0xFFFFFF))
                .border_1()
                .border_color(rgb(0x27272A))
                .shadow_sm()
                .flex()
                .items_center()
                .justify_center()
                .child(Icon::Rotate.render(10.0, rotate_fg))
                .into_any_element(),
        );
        if is_rotating && matches!(active_rotate_handle, Some(AnnotationHandle::Rotate)) {
            let deg = item.rotation_degrees().round() as i32;
            out.push(
                div()
                    .absolute()
                    .left(px(ox + rot_pt.x + 12.0))
                    .top(px(oy + rot_pt.y - 10.0))
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(rgba(0x18181BE6))
                    .border_1()
                    .border_color(rgba(0xFFFFFF33))
                    .text_size(px(10.0))
                    .text_color(rgb(0xF4F4F5))
                    .child(format!("{deg}°"))
                    .into_any_element(),
            );
        }
    }

    out
}

/// Intersect a horizontal line `y = ym` with a closed polygon, returning its `[min_x, max_x]` span.
fn polygon_x_span_at_y(poly: &[Vec2], ym: f32) -> Option<(f32, f32)> {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if (a.y <= ym && b.y > ym) || (b.y <= ym && a.y > ym) {
            let t = (ym - a.y) / (b.y - a.y);
            let x = a.x + (b.x - a.x) * t;
            min_x = min_x.min(x);
            max_x = max_x.max(x);
        }
    }
    if min_x < max_x {
        Some((min_x, max_x))
    } else {
        None
    }
}

/// Paint unified spotlight dimming across `[0..sel_w, 0..sel_h]` outside the union of all
/// rounded-rect spotlight cutouts (supporting arbitrary rotation angles).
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
    let mut cutout_polys: Vec<Vec<Vec2>> = Vec::new();
    let mut mask_color = Rgba8::rgb(24, 24, 27);
    let mut mask_opacity = 0.58_f32;

    for item in items {
        if let AnnotationGeometry::Spotlight {
            min,
            max,
            corner_radius,
        } = item.geometry
        {
            let x0 = min.x.min(max.x);
            let y0 = min.y.min(max.y);
            let x1 = min.x.max(max.x);
            let y1 = min.y.max(max.y);
            if x1 - x0 >= 2.0 && y1 - y0 >= 2.0 {
                let r = corner_radius.clamp(0.0, ((x1 - x0) * 0.5).min((y1 - y0) * 0.5));
                let pivot = Vec2::new((x0 + x1) * 0.5, (y0 + y1) * 0.5);
                let poly: Vec<Vec2> = rounded_rect_points(x0, y0, x1, y1, r, 8)
                    .into_iter()
                    .map(|p| rotate_vec2(p, pivot, item.rotation_rad))
                    .collect();
                cutout_polys.push(poly);
                mask_color = item.style.color;
                mask_opacity = item.style.opacity.clamp(0.05, 0.95);
            }
        }
    }
    if cutout_polys.is_empty() {
        return;
    }

    // Collect scanline y-bands (subdivided cleanly to 2px across curved/rotated edges).
    let mut ys: Vec<f32> = Vec::with_capacity(cutout_polys.len() * 48 + 2);
    ys.push(0.0);
    ys.push(sel_h);
    for poly in &cutout_polys {
        let py_min = poly
            .iter()
            .map(|p| p.y)
            .fold(f32::INFINITY, f32::min)
            .clamp(0.0, sel_h);
        let py_max = poly
            .iter()
            .map(|p| p.y)
            .fold(f32::NEG_INFINITY, f32::max)
            .clamp(0.0, sel_h);
        ys.push(py_min);
        ys.push(py_max);
        let mut y = py_min;
        while y < py_max {
            ys.push(y);
            y += 2.0;
        }
    }
    ys.sort_by(|a, b| a.total_cmp(b));
    ys.dedup_by(|a, b| (*a - *b).abs() < 0.25);

    let dim_hsla = rgba8_to_hsla(mask_color, mask_opacity);
    let mut covered: Vec<(f32, f32)> = Vec::with_capacity(cutout_polys.len());

    for slab in ys.windows(2) {
        let ya = slab[0];
        let yb = slab[1];
        let sh = yb - ya;
        if sh < 0.2 {
            continue;
        }
        let ym = (ya + yb) * 0.5;
        covered.clear();

        for poly in &cutout_polys {
            if let Some((cx0, cx1)) = polygon_x_span_at_y(poly, ym) {
                let cx0 = cx0.clamp(0.0, sel_w);
                let cx1 = cx1.clamp(0.0, sel_w);
                if cx1 > cx0 + 0.1 {
                    covered.push((cx0, cx1));
                }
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
    for poly in cutout_polys {
        let pts: Vec<gpui::Point<Pixels>> = poly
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
    stroke_polyline_with_dash_base(
        window, points, closed, ox, oy, stroke_w, stroke_w, dash, color,
    );
}

/// Stroke a polyline while deriving dashed segment/gap lengths from `dash_base_w` (the primary
/// stroke width) so dual-sided outer contours stay 1:1 phase-locked to dashed primary strokes.
#[allow(clippy::too_many_arguments)]
fn stroke_polyline_with_dash_base(
    window: &mut gpui::Window,
    points: &[Vec2],
    closed: bool,
    ox: f32,
    oy: f32,
    stroke_w: f32,
    dash_base_w: f32,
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
            let base = dash_base_w.max(1.0);
            let dash_len = (base * 3.0).max(6.0);
            let gap_len = (base * 2.0).max(4.0);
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

fn rotate_points_if_needed(pts: Vec<Vec2>, item: &AnnotationItem) -> Vec<Vec2> {
    if item.rotation_rad.abs() <= 1e-5 {
        return pts;
    }
    let Some(pivot) = item.pivot() else {
        return pts;
    };
    pts.into_iter()
        .map(|p| rotate_vec2(p, pivot, item.rotation_rad))
        .collect()
}

fn paint_single_annotation(window: &mut gpui::Window, ox: f32, oy: f32, item: &AnnotationItem) {
    let color = rgba8_to_hsla(item.style.color, item.style.opacity);
    let fill_color = rgba8_to_hsla(item.style.effective_fill_color(), item.style.opacity);
    let ow = item.style.outline_width.max(0.0);
    let outline_color = rgba8_to_hsla(item.style.outline_color, item.style.opacity);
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

            // Pass 1: Shape interior fill
            if item.style.has_fill() {
                if r < 0.5 && item.rotation_rad.abs() <= 1e-5 {
                    window.paint_quad(fill(
                        Bounds::new(point(px(ox + x0), px(oy + y0)), size(px(w), px(h))),
                        fill_color,
                    ));
                } else {
                    let pts: Vec<_> =
                        rotate_points_if_needed(rounded_rect_points(x0, y0, x1, y1, r, 8), item)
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

            // Pass 2: Decorative Inner / Dual (Both Sides) / Outer border (on top of fill, beneath primary stroke)
            for contour in decorative_rect_borders(
                x0,
                y0,
                x1,
                y1,
                r,
                item.style.has_stroke(),
                sw_f,
                ow,
                item.style.stroke_align,
                item.style.stroke_dash,
            )
            .into_iter()
            .flatten()
            {
                let pts = rotate_points_if_needed(
                    rounded_rect_points(
                        contour.x0,
                        contour.y0,
                        contour.x1,
                        contour.y1,
                        contour.corner_radius,
                        8,
                    ),
                    item,
                );
                stroke_polyline_with_dash_base(
                    window,
                    &pts,
                    true,
                    ox,
                    oy,
                    contour.stroke_width,
                    sw_f,
                    contour.dash,
                    outline_color,
                );
            }

            // Pass 3: Primary stroke locked strictly on the shape contour
            if item.style.has_stroke() {
                let pts = rotate_points_if_needed(rounded_rect_points(x0, y0, x1, y1, r, 8), item);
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
            // Pass 1: Shape interior fill
            if item.style.has_fill() {
                let pts: Vec<_> =
                    rotate_points_if_needed(ellipse_points(*center, *radii, 48), item)
                        .into_iter()
                        .map(to_pt)
                        .collect();
                let mut pb = PathBuilder::fill();
                pb.add_polygon(&pts, true);
                if let Ok(path) = pb.build() {
                    window.paint_path(path, fill_color);
                }
            }

            // Pass 2: Decorative Inner / Dual (Both Sides) / Outer border
            for contour in decorative_ellipse_borders(
                *radii,
                item.style.has_stroke(),
                sw_f,
                ow,
                item.style.stroke_align,
                item.style.stroke_dash,
            )
            .into_iter()
            .flatten()
            {
                let pts = rotate_points_if_needed(ellipse_points(*center, contour.radii, 48), item);
                stroke_polyline_with_dash_base(
                    window,
                    &pts,
                    true,
                    ox,
                    oy,
                    contour.stroke_width,
                    sw_f,
                    contour.dash,
                    outline_color,
                );
            }

            // Pass 3: Primary stroke locked strictly on the ellipse contour
            if item.style.has_stroke() {
                let pts = rotate_points_if_needed(ellipse_points(*center, *radii, 48), item);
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
            let pts = rotate_points_if_needed(points.clone(), item);
            if ow > 0.5 {
                stroke_polyline_with_dash_base(
                    window,
                    &pts,
                    false,
                    ox,
                    oy,
                    sw_f + ow * 2.0,
                    sw_f,
                    item.style.stroke_dash,
                    outline_color,
                );
            }
            stroke_polyline(
                window,
                &pts,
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
                    if ow > 0.5 {
                        stroke_polyline(
                            window,
                            &poly,
                            true,
                            ox,
                            oy,
                            ow * 2.0,
                            StrokeDash::Solid,
                            outline_color,
                        );
                    }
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
                let shaft_pts = if len >= 1.0 {
                    let ux = dx / len;
                    let uy = dy / len;
                    let trim = (*head_size * 0.48).min(len * 0.35);
                    let shaft_start = if item.style.arrow_style == ArrowStyle::Double {
                        Vec2::new(start.x + ux * trim, start.y + uy * trim)
                    } else {
                        *start
                    };
                    let shaft_end = Vec2::new(end.x - ux * trim, end.y - uy * trim);
                    Some([shaft_start, shaft_end])
                } else {
                    None
                };
                let head_end = compute_arrow_head(*start, *end, *head_size);
                let head_start = if item.style.arrow_style == ArrowStyle::Double {
                    compute_arrow_head(*end, *start, *head_size)
                } else {
                    None
                };

                // Outer contour pass drawn underneath shaft + heads so joins stay crisp.
                if ow > 0.5 {
                    if let Some(ref spts) = shaft_pts {
                        stroke_polyline_with_dash_base(
                            window,
                            spts,
                            false,
                            ox,
                            oy,
                            sw_f + ow * 2.0,
                            sw_f,
                            item.style.stroke_dash,
                            outline_color,
                        );
                    }
                    if let Some(ref h) = head_end {
                        stroke_polyline(
                            window,
                            h,
                            true,
                            ox,
                            oy,
                            ow * 2.0,
                            StrokeDash::Solid,
                            outline_color,
                        );
                    }
                    if let Some(ref h) = head_start {
                        stroke_polyline(
                            window,
                            h,
                            true,
                            ox,
                            oy,
                            ow * 2.0,
                            StrokeDash::Solid,
                            outline_color,
                        );
                    }
                }

                if let Some(ref spts) = shaft_pts {
                    stroke_polyline(
                        window,
                        spts,
                        false,
                        ox,
                        oy,
                        sw_f,
                        item.style.stroke_dash,
                        color,
                    );
                }
                if let Some([tip, left, right]) = head_end {
                    let mut head = PathBuilder::fill();
                    head.add_polygon(&[to_pt(tip), to_pt(left), to_pt(right)], true);
                    if let Ok(path) = head.build() {
                        window.paint_path(path, color);
                    }
                }
                if let Some([tip, left, right]) = head_start {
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
                let draw_w = if *is_highlighter { sw_f.max(4.0) } else { sw_f };
                let pts: Vec<Vec2> =
                    rotate_points_if_needed(points.iter().map(|p| p.pos).collect(), item);
                if ow > 0.5 {
                    stroke_polyline(
                        window,
                        &pts,
                        false,
                        ox,
                        oy,
                        draw_w + ow * 2.0,
                        StrokeDash::Solid,
                        outline_color,
                    );
                }
                stroke_polyline(
                    window,
                    &pts,
                    false,
                    ox,
                    oy,
                    draw_w,
                    StrokeDash::Solid,
                    color,
                );
            }
        }
        AnnotationGeometry::Spotlight { .. } => {
            // Painted in unified Pass 1 (`paint_spotlights`).
        }
        AnnotationGeometry::StepNumber { center, radius, .. } => {
            if item.needs_rich_text_bitmap() {
                return;
            }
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
            if ow > 0.5 {
                let mut ring_pb = PathBuilder::stroke(px(ow));
                ring_pb.add_polygon(&pts, true);
                if let Ok(path) = ring_pb.build() {
                    window.paint_path(path, outline_color);
                }
            }
        }
        AnnotationGeometry::Mosaic { .. }
        | AnnotationGeometry::GaussianBlur { .. }
        | AnnotationGeometry::RedactRect { .. }
        | AnnotationGeometry::Text { .. }
        | AnnotationGeometry::AnnotationEraser { .. } => {}
    }
}
