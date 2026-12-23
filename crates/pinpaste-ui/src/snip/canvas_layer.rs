use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use gpui::{
    AnyElement, Bounds, Hsla, IntoElement, LineCap, LineJoin, ObjectFit, ParentElement, Path,
    PathBuilder, PathStyle, Pixels, RenderImage, StrokeOptions, Styled, StyledImage, Window,
    canvas, div, fill, img, point, px, rgb, rgba, size,
};
use image::RgbaImage;
use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationHandle, AnnotationId, AnnotationItem, AnnotationStyle,
    ArrowStyle, MosaicEffect, ResizeHandle, StrokeDash, compute_arrow_head,
    compute_tapered_arrow_polygon, dash_polyline, decorative_ellipse_borders,
    decorative_rect_borders, ellipse_points, rotate_vec2, rounded_rect_points,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::geometry::{LogicalRect, MonitorInfo, PhysicalRect, Vec2};
use pinpaste_core::snip::{BgraFrame, TextDraft};
use pinpaste_render::compositor::{
    CaretLayout, IncrementalRedactionCanvas, OffscreenCompositor, RedactionFilterCache,
};
use rayon::prelude::*;

use crate::gpui_compat;
use crate::icons::Icon;

/// Cached real-time O(1)-incremental sparse-tiled GPU redaction preview shared by
/// `SnipOverlayView` and `PinWindowView`.
///
/// - On `SnipOverlayView`: uploads only dirty `128x128` (`64 KB`) GPU tiles directly from
///   `(source_frame, phys_crop)` with zero 33 MB `crop_frame` allocation and < 0.1ms per pointer move.
/// - On `PinWindowView`: uses the exact same `128x128` tiled filter cache + incremental segment
///   rasterizer and stitches a seamless region texture so arbitrary smooth wheel zoom has zero seams.
#[derive(Default)]
pub struct LiveRedactionPreview {
    source_ptr: usize,
    crop_rect: Option<PhysicalRect>,
    filter_cache: RedactionFilterCache,
    incremental: IncrementalRedactionCanvas,
    committed_sig: u64,
    committed_gpu_tiles: HashMap<(u16, u16), (u64, LogicalRect, Arc<RenderImage>)>,
    draft_gpu_tiles: HashMap<(u16, u16), (u64, LogicalRect, Arc<RenderImage>)>,
    committed_logical: Option<LogicalRect>,
    committed_image: Option<Arc<RenderImage>>,
    draft_sig: u64,
    draft_logical: Option<LogicalRect>,
    draft_image: Option<Arc<RenderImage>>,
    last_vp_dims: (u32, u32),
}

/// When no active drawing `draft` exists and `selected_id` points to the topmost redaction in
/// `items`, promote that topmost redaction into the incremental `draft` slot so resizing, moving,
/// or block-size scrubbing it reuses all underlying static redaction tiles at 0.0ms cost!
fn split_active_topmost_redaction<'a>(
    items: &'a [AnnotationItem],
    draft: Option<&'a AnnotationItem>,
    selected_id: Option<AnnotationId>,
) -> (&'a [AnnotationItem], Option<&'a AnnotationItem>) {
    if let Some(d) = draft.filter(|d| d.is_redaction()) {
        return (items, Some(d));
    }
    if let Some(sid) = selected_id
        && let Some(last_red_idx) = items.iter().rposition(AnnotationItem::is_redaction)
        && items[last_red_idx].id == sid
    {
        return (&items[..last_red_idx], Some(&items[last_red_idx]));
    }
    (items, None)
}

impl LiveRedactionPreview {
    fn clear_committed(&mut self, window: &mut Window) {
        for (_, (_, _, old)) in self.committed_gpu_tiles.drain() {
            let _ = window.drop_image(old);
        }
        if let Some(old) = self.committed_image.take() {
            let _ = window.drop_image(old);
        }
        self.committed_logical = None;
        self.committed_sig = 0;
        self.incremental.clear();
    }

    fn clear_draft(&mut self, window: &mut Window) {
        for (_, (_, _, old)) in self.draft_gpu_tiles.drain() {
            let _ = window.drop_image(old);
        }
        if let Some(old) = self.draft_image.take() {
            let _ = window.drop_image(old);
        }
        self.draft_logical = None;
        self.draft_sig = 0;
        self.incremental.clear_draft();
    }

    fn clear_all(&mut self, window: &mut Window) {
        self.clear_committed(window);
        self.clear_draft(window);
    }

    /// Synchronize sparse `128x128` committed + active draft GPU redaction tiles for `SnipOverlayView`.
    ///
    /// Use the same pixel grid and edge samples as export for a single-screen selection.
    /// While dragging the selection, keep the current texture grid and change only its clip.
    #[allow(clippy::too_many_arguments)]
    pub fn render_for_snip(
        &mut self,
        source_frame: &Arc<BgraFrame>,
        monitor: &MonitorInfo,
        selection: LogicalRect,
        dragging_selection: bool,
        raw_items: &[AnnotationItem],
        draft: Option<&AnnotationItem>,
        selected_id: Option<AnnotationId>,
        window: &mut Window,
    ) -> Vec<AnyElement> {
        let (items, active_draft) = split_active_topmost_redaction(raw_items, draft, selected_id);
        let has_committed = items.iter().any(AnnotationItem::is_redaction);
        if !has_committed && active_draft.is_none() {
            if !self.committed_gpu_tiles.is_empty()
                || !self.draft_gpu_tiles.is_empty()
                || self.committed_image.is_some()
                || self.draft_image.is_some()
            {
                self.clear_all(window);
            }
            return Vec::new();
        }
        if source_frame.width == 0 || source_frame.height == 0 {
            self.clear_all(window);
            return Vec::new();
        }
        let Some(local_sel) = selection.intersect(monitor.logical_bounds) else {
            return Vec::new();
        };
        if local_sel.is_empty() {
            return Vec::new();
        }

        let src_ptr = Arc::as_ptr(source_frame) as usize;
        let scale = monitor.scale_factor.max(0.25);
        let inv_scale = 1.0 / scale;
        let full = PhysicalRect::new(0, 0, source_frame.width, source_frame.height);
        let selection_crop = monitor
            .logical_rect_to_local_physical(selection)
            .filter(|r| {
                local_sel == selection
                    && r.x as u32 + r.width <= source_frame.width
                    && r.y as u32 + r.height <= source_frame.height
            });
        let crop = if dragging_selection && self.source_ptr == src_ptr {
            self.crop_rect.unwrap_or(full)
        } else {
            selection_crop.unwrap_or(full)
        };
        let (shift_x, shift_y) = if selection_crop == Some(crop) {
            (0., 0.)
        } else {
            (
                selection.x - monitor.logical_bounds.x - crop.x as f32 * inv_scale,
                selection.y - monitor.logical_bounds.y - crop.y as f32 * inv_scale,
            )
        };

        if self.source_ptr != src_ptr || self.crop_rect != Some(crop) {
            self.clear_all(window);
            self.source_ptr = src_ptr;
            self.crop_rect = Some(crop);
            self.filter_cache.clear();
        }

        // Keep unchanged redactions on the GPU.
        let comm_sig = hash_committed_redactions(src_ptr, crop, shift_x, shift_y, scale, items);
        if self.committed_sig != comm_sig {
            self.committed_sig = comm_sig;
            let phys_committed = collect_scaled_redactions(items, None, shift_x, shift_y, scale);
            if self.incremental.sync_committed_in_crop(
                source_frame,
                crop,
                &phys_committed,
                &mut self.filter_cache,
            ) {
                // Promoted CPU tiles retain their generation, so the GPU texture can move too.
                for (coord, entry) in self.draft_gpu_tiles.drain() {
                    if self
                        .incremental
                        .committed_tiles()
                        .get(&coord)
                        .is_some_and(|t| t.generation == entry.0)
                    {
                        if let Some((_, _, old)) = self.committed_gpu_tiles.insert(coord, entry) {
                            let _ = window.drop_image(old);
                        }
                    } else {
                        let _ = window.drop_image(entry.2);
                    }
                }
                sync_gpu_tile_map_xy(
                    &mut self.committed_gpu_tiles,
                    self.incremental
                        .committed_tiles()
                        .iter()
                        .map(|(&coord, t)| (coord, t.rect, t.generation, t.pixels.as_slice())),
                    crop,
                    inv_scale,
                    inv_scale,
                    window,
                );
                self.draft_sig = 0;
            }
        }

        // Upload only the draft tiles whose generation changed.
        if let Some(draft_item) = active_draft {
            let d_sig = hash_single_redaction(src_ptr, crop, shift_x, shift_y, scale, draft_item);
            if self.draft_sig != d_sig {
                let mut scaled_draft = draft_item.clone();
                if shift_x.abs() > 1e-4 || shift_y.abs() > 1e-4 {
                    scaled_draft.translate(shift_x, shift_y);
                }
                let scaled_draft = scaled_draft.scaled(scale);
                self.incremental.update_draft_in_crop(
                    source_frame,
                    crop,
                    &scaled_draft,
                    &mut self.filter_cache,
                );
                sync_gpu_tile_map_xy(
                    &mut self.draft_gpu_tiles,
                    self.incremental
                        .draft_tiles()
                        .iter()
                        .map(|(&coord, t)| (coord, t.rect, t.generation, t.pixels.as_slice())),
                    crop,
                    inv_scale,
                    inv_scale,
                    window,
                );
                self.draft_sig = d_sig;
            }
        } else if !self.draft_gpu_tiles.is_empty() {
            self.clear_draft(window);
        }

        let local_clip = LogicalRect::new(
            local_sel.x - monitor.logical_bounds.x,
            local_sel.y - monitor.logical_bounds.y,
            local_sel.width,
            local_sel.height,
        );
        self.collect_clipped_tiled_img_elements(local_clip)
    }

    /// Synchronize committed + active draft GPU redaction layers for an image `PinWindowView`.
    ///
    /// Keeps a single seamless stitched `committed_image` for arbitrary fractional wheel zoom,
    /// while updating only dirty `128x128` (`64 KB`) GPU tiles during active live draft strokes!
    #[allow(clippy::too_many_arguments)]
    pub fn render_for_pin(
        &mut self,
        source_frame: &Arc<BgraFrame>,
        base_w: f32,
        vp_w: f32,
        vp_h: f32,
        raw_items: &[AnnotationItem],
        draft: Option<&AnnotationItem>,
        selected_id: Option<AnnotationId>,
        window: &mut Window,
    ) -> Vec<AnyElement> {
        let (items, active_draft) = split_active_topmost_redaction(raw_items, draft, selected_id);
        let has_committed = items.iter().any(AnnotationItem::is_redaction);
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
            self.filter_cache.clear();
        }

        let vp_changed = self.last_vp_dims != vp_key;
        let comm_sig = hash_committed_redactions(src_ptr, full_rect, 0.0, 0.0, export_scale, items);
        let committed_changed = if self.committed_sig != comm_sig {
            self.committed_sig = comm_sig;
            let phys_committed = collect_scaled_redactions(items, None, 0.0, 0.0, export_scale);
            self.incremental
                .sync_committed(source_frame, &phys_committed, &mut self.filter_cache)
        } else {
            false
        };
        if committed_changed {
            for (_, (_, _, old)) in self.draft_gpu_tiles.drain() {
                let _ = window.drop_image(old);
            }
            self.draft_sig = 0;
        }
        if committed_changed || vp_changed {
            if let Some(reg_rect) = self.incremental.committed_bounds() {
                if (committed_changed || self.committed_image.is_none())
                    && let Some((_, reg_frame)) =
                        self.incremental.extract_committed_region(source_frame)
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
                hash_single_redaction(src_ptr, full_rect, 0.0, 0.0, export_scale, draft_item);
            if self.draft_sig != d_sig || vp_changed {
                if self.draft_sig != d_sig {
                    let scaled_draft = draft_item.scaled(export_scale);
                    self.incremental.update_draft_in_crop(
                        source_frame,
                        full_rect,
                        &scaled_draft,
                        &mut self.filter_cache,
                    );
                    self.draft_sig = d_sig;
                }
                sync_gpu_tile_map_xy(
                    &mut self.draft_gpu_tiles,
                    self.incremental
                        .draft_tiles()
                        .iter()
                        .map(|(&coord, t)| (coord, t.rect, t.generation, t.pixels.as_slice())),
                    PhysicalRect::new(0, 0, source_frame.width, source_frame.height),
                    sx,
                    sy,
                    window,
                );
            }
        } else if !self.draft_gpu_tiles.is_empty() || self.draft_image.is_some() {
            self.clear_draft(window);
        }

        self.collect_pin_img_elements()
    }

    fn collect_clipped_tiled_img_elements(&self, clip: LogicalRect) -> Vec<AnyElement> {
        let total = self.committed_gpu_tiles.len() + self.draft_gpu_tiles.len();
        if total == 0 || clip.is_empty() {
            return Vec::new();
        }
        let mut coords: Vec<(u16, u16)> = self
            .committed_gpu_tiles
            .keys()
            .filter(|k| !self.draft_gpu_tiles.contains_key(k))
            .chain(self.draft_gpu_tiles.keys())
            .copied()
            .collect();
        coords.sort_unstable_by_key(|&(tx, ty)| (ty, tx));

        let mut clip_box = div()
            .absolute()
            .left(px(clip.x))
            .top(px(clip.y))
            .w(px(clip.width))
            .h(px(clip.height))
            .overflow_hidden();
        let mut any = false;
        for coord in coords {
            let entry = self
                .draft_gpu_tiles
                .get(&coord)
                .or_else(|| self.committed_gpu_tiles.get(&coord));
            if let Some((_, rect, image)) = entry
                && rect.intersect(clip).is_some()
            {
                any = true;
                clip_box = clip_box.child(
                    img(Arc::clone(image))
                        .object_fit(ObjectFit::Fill)
                        .absolute()
                        .left(px(rect.x - clip.x))
                        .top(px(rect.y - clip.y))
                        .w(px(rect.width))
                        .h(px(rect.height)),
                );
            }
        }
        if any {
            vec![clip_box.into_any_element()]
        } else {
            Vec::new()
        }
    }

    fn collect_pin_img_elements(&self) -> Vec<AnyElement> {
        let mut out = Vec::with_capacity(1 + self.draft_gpu_tiles.len());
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
        if !self.draft_gpu_tiles.is_empty() {
            let mut coords: Vec<(u16, u16)> = self.draft_gpu_tiles.keys().copied().collect();
            coords.sort_unstable_by_key(|&(tx, ty)| (ty, tx));
            for coord in coords {
                if let Some((_, rect, image)) = self.draft_gpu_tiles.get(&coord) {
                    out.push(
                        img(Arc::clone(image))
                            .object_fit(ObjectFit::Fill)
                            .absolute()
                            .left(px(rect.x))
                            .top(px(rect.y))
                            .w(px(rect.width))
                            .h(px(rect.height))
                            .into_any_element(),
                    );
                }
            }
        }
        out
    }
}

fn sync_gpu_tile_map_xy<'a>(
    gpu_tiles: &mut HashMap<(u16, u16), (u64, LogicalRect, Arc<RenderImage>)>,
    live_tiles: impl Iterator<Item = ((u16, u16), PhysicalRect, u64, &'a [u8])>,
    phys_crop: PhysicalRect,
    scale_x: f32,
    scale_y: f32,
    window: &mut Window,
) {
    let mut keep = HashSet::with_capacity(live_tiles.size_hint().0);
    for (coord, rect, gen_id, pixels) in live_tiles {
        keep.insert(coord);
        // A zoomed pin puts tile edges between pixels. Snap them so neighbors share an edge.
        let edge = |v: i32, scale: f32| f32::from(window.pixel_snap(px(v as f32 * scale)));
        let x0 = edge(phys_crop.x + rect.x, scale_x);
        let y0 = edge(phys_crop.y + rect.y, scale_y);
        let x1 = edge(phys_crop.x + rect.x + rect.width as i32, scale_x);
        let y1 = edge(phys_crop.y + rect.y + rect.height as i32, scale_y);
        let logical = LogicalRect::new(x0, y0, x1 - x0, y1 - y0);

        let needs_upload = gpu_tiles
            .get(&coord)
            .is_none_or(|(cached_gen, _, _)| *cached_gen != gen_id);
        if needs_upload {
            if let Some(new_img) =
                gpui_compat::bgra_slice_to_render_image(rect.width, rect.height, pixels)
                && let Some((_, _, old)) = gpu_tiles.insert(coord, (gen_id, logical, new_img))
            {
                let _ = window.drop_image(old);
            }
        } else if let Some(entry) = gpu_tiles.get_mut(&coord) {
            entry.1 = logical;
        }
    }

    let stale: Vec<(u16, u16)> = gpu_tiles
        .keys()
        .copied()
        .filter(|k| !keep.contains(k))
        .collect();
    for coord in stale {
        if let Some((_, _, old)) = gpu_tiles.remove(&coord) {
            let _ = window.drop_image(old);
        }
    }
}

#[inline]
fn q64(v: f32) -> i64 {
    (v * 64.0).round() as i64
}

#[inline]
fn q256(v: f32) -> i64 {
    (v * 256.0).round() as i64
}

fn hash_committed_redactions(
    src_ptr: usize,
    crop_rect: PhysicalRect,
    shift_x: f32,
    shift_y: f32,
    scale: f32,
    items: &[AnnotationItem],
) -> u64 {
    let mut h = DefaultHasher::new();
    src_ptr.hash(&mut h);
    (crop_rect.x, crop_rect.y, crop_rect.width, crop_rect.height).hash(&mut h);
    scale.to_bits().hash(&mut h);
    let mut count = 0usize;
    for item in items {
        if !item.is_redaction() {
            continue;
        }
        count += 1;
        hash_redaction_in_space(item, shift_x, shift_y, scale, &mut h);
    }
    count.hash(&mut h);
    h.finish()
}

#[derive(Clone)]
enum VectorPaintOp {
    Quad(Bounds<Pixels>, Hsla),
    Path(Path, Hsla),
}

impl VectorPaintOp {
    #[inline]
    fn paint(&self, window: &mut Window) {
        match self {
            Self::Quad(bounds, color) => window.paint_quad(fill(*bounds, *color)),
            Self::Path(path, color) => window.paint_path(path.clone(), *color),
        }
    }
}

#[derive(Clone, Copy)]
struct SpotlightCutoutSpec {
    min: Vec2,
    max: Vec2,
    corner_radius: f32,
    rotation_rad: f32,
    color: Rgba8,
    opacity: f32,
}

const FREEHAND_DRAFT_CHUNK_SPANS: usize = 48;

/// Incremental O(1) prefix-chunk cache for an actively drawn opaque `Freehand` brush draft.
///
/// Freezes completed 48-span C1 midpoint quadratic Bezier sub-paths into tight local GPU tile boxes
/// and only tessellates the live trailing `<= 50` points on each frame—keeping both CPU tessellation
/// and 4K Metal `path_tiles` fragment shading strictly O(1) even on 3,000-point scribbles.
#[derive(Default)]
struct IncrementalFreehandDraftCache {
    key: Option<u64>,
    frozen_chunks: usize,
    outline_chunks: Vec<Path>,
    stroke_chunks: Vec<Path>,
}

impl IncrementalFreehandDraftCache {
    fn clear(&mut self) {
        self.key = None;
        self.frozen_chunks = 0;
        self.outline_chunks.clear();
        self.stroke_chunks.clear();
    }
}

/// Per-window tessellated `gpui::Path` (`Arc<[PathCurve]>`) cache for committed vector annotations
/// and incremental O(1) opaque freehand draft chunks.
///
/// Prevents re-computing `rounded_rect_points` / `ellipse_points` / `dash_polyline` and re-running
/// `lyon_path` + `tiny_skia_path::stroke` on unchanged committed annotations during active drawing.
#[derive(Default)]
pub struct LiveVectorPathCache {
    entries: HashMap<AnnotationId, (u64, Arc<[VectorPaintOp]>)>,
    freehand_draft: IncrementalFreehandDraftCache,
}

impl LiveVectorPathCache {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.freehand_draft.clear();
    }

    fn resolve_draft(
        &mut self,
        ox: f32,
        oy: f32,
        draft: Option<&AnnotationItem>,
    ) -> Vec<VectorPaintOp> {
        let Some(item) = draft else {
            self.freehand_draft.clear();
            return Vec::new();
        };

        // Incremental O(1) chunked spline path for opaque unrotated Brush drafts with >= 3 points.
        if let AnnotationGeometry::Freehand {
            points,
            is_highlighter: false,
        } = &item.geometry
            && points.len() >= 3
            && item.rotation_rad.abs() <= 1e-5
            && item.style.opacity >= 0.999
            && item.style.color.a == 255
            && (item.style.outline_width <= 0.5 || item.style.outline_color.a == 255)
        {
            let sw_f = item.style.stroke_width.max(1.0);
            let ow = item.style.outline_width.max(0.0);
            let p0 = points[0].pos;
            let p1 = points[1].pos;

            let mut kh = DefaultHasher::new();
            sw_f.to_bits().hash(&mut kh);
            ow.to_bits().hash(&mut kh);
            q256(ox + p0.x).hash(&mut kh);
            q256(oy + p0.y).hash(&mut kh);
            // Include p1 once locked (`points.len() >= 3` locks p1!) so erasing/restarting resets cleanly.
            q256(ox + p1.x).hash(&mut kh);
            q256(oy + p1.y).hash(&mut kh);
            let key = kh.finish();

            let n = points.len();
            // Span `end_k` uses `points[end_k + 1]`; since `points[n - 1]` is the live mutable tip,
            // spans `1..=end_k` are 100% immutable as soon as `end_k + 1 < n - 1` (`n >= end_k + 3`).
            let available_chunks = (n.saturating_sub(3)) / FREEHAND_DRAFT_CHUNK_SPANS;
            if self.freehand_draft.key != Some(key)
                || available_chunks < self.freehand_draft.frozen_chunks
            {
                self.freehand_draft.clear();
                self.freehand_draft.key = Some(key);
            }

            while self.freehand_draft.frozen_chunks < available_chunks {
                let c = self.freehand_draft.frozen_chunks;
                let start_k = c * FREEHAND_DRAFT_CHUNK_SPANS + 1;
                let end_k = (c + 1) * FREEHAND_DRAFT_CHUNK_SPANS;
                if ow > 0.5
                    && let Some(op) = build_freehand_chunk_path(
                        points,
                        c == 0,
                        start_k,
                        end_k,
                        false,
                        ox,
                        oy,
                        sw_f + ow * 2.0,
                    )
                {
                    self.freehand_draft.outline_chunks.push(op);
                }
                if let Some(sp) =
                    build_freehand_chunk_path(points, c == 0, start_k, end_k, false, ox, oy, sw_f)
                {
                    self.freehand_draft.stroke_chunks.push(sp);
                }
                self.freehand_draft.frozen_chunks += 1;
            }

            let frozen = self.freehand_draft.frozen_chunks;
            let tail_start_k = frozen * FREEHAND_DRAFT_CHUNK_SPANS + 1;
            let tail_end_k = n - 2;
            let color = rgba8_to_hsla(item.style.color, item.style.opacity);
            let outline_color = rgba8_to_hsla(item.style.outline_color, item.style.opacity);

            let mut ops = Vec::with_capacity((frozen + 1) * if ow > 0.5 { 2 } else { 1 });
            if ow > 0.5 {
                for p in &self.freehand_draft.outline_chunks {
                    ops.push(VectorPaintOp::Path(p.clone(), outline_color));
                }
                if let Some(tail_o) = build_freehand_chunk_path(
                    points,
                    frozen == 0,
                    tail_start_k,
                    tail_end_k,
                    true,
                    ox,
                    oy,
                    sw_f + ow * 2.0,
                ) {
                    ops.push(VectorPaintOp::Path(tail_o, outline_color));
                }
            }
            for p in &self.freehand_draft.stroke_chunks {
                ops.push(VectorPaintOp::Path(p.clone(), color));
            }
            if let Some(tail_s) = build_freehand_chunk_path(
                points,
                frozen == 0,
                tail_start_k,
                tail_end_k,
                true,
                ox,
                oy,
                sw_f,
            ) {
                ops.push(VectorPaintOp::Path(tail_s, color));
            }
            return ops;
        }

        self.freehand_draft.clear();
        build_single_annotation_ops(ox, oy, item)
    }

    fn resolve_committed(
        &mut self,
        ox: f32,
        oy: f32,
        items: &[AnnotationItem],
    ) -> Vec<(usize, Arc<[VectorPaintOp]>)> {
        if items.is_empty() {
            self.entries.clear();
            return Vec::new();
        }
        let mut out = Vec::with_capacity(items.len());
        let mut keep_ids = HashSet::with_capacity(items.len());

        for (index, item) in items.iter().enumerate() {
            if item.is_redaction()
                || matches!(
                    item.geometry,
                    AnnotationGeometry::Spotlight { .. }
                        | AnnotationGeometry::Text { .. }
                        | AnnotationGeometry::AnnotationEraser { .. }
                )
            {
                continue;
            }
            if matches!(item.geometry, AnnotationGeometry::StepNumber { .. })
                && item.needs_rich_text_bitmap()
            {
                continue;
            }
            keep_ids.insert(item.id);
            let sig = hash_vector_item(item, ox, oy);
            let ops = match self.entries.get(&item.id) {
                Some((cached_sig, cached_ops)) if *cached_sig == sig => Arc::clone(cached_ops),
                _ => {
                    let built: Arc<[VectorPaintOp]> =
                        build_single_annotation_ops(ox, oy, item).into();
                    self.entries.insert(item.id, (sig, Arc::clone(&built)));
                    built
                }
            };
            if !ops.is_empty() {
                out.push((index, ops));
            }
        }

        if self.entries.len() > keep_ids.len() {
            self.entries.retain(|id, _| keep_ids.contains(id));
        }
        out
    }
}

fn hash_vector_item(item: &AnnotationItem, ox: f32, oy: f32) -> u64 {
    let mut h = DefaultHasher::new();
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
    st.stroke_width.to_bits().hash(&mut h);
    st.outline_width.to_bits().hash(&mut h);
    st.opacity.to_bits().hash(&mut h);
    st.filled.hash(&mut h);
    std::mem::discriminant(&st.fill_mode).hash(&mut h);
    std::mem::discriminant(&st.stroke_align).hash(&mut h);
    std::mem::discriminant(&st.stroke_dash).hash(&mut h);
    std::mem::discriminant(&st.arrow_style).hash(&mut h);

    // Hash actual monitor-local screen coordinates `(ox + pt.x, oy + pt.y)` so panning or
    // resizing `selection` (`ox += dx`, `pt.x -= dx`) hits 100% of cached `gpui::Path`s!
    match &item.geometry {
        AnnotationGeometry::Rect {
            min,
            max,
            corner_radius,
        } => {
            1u8.hash(&mut h);
            q256(ox + min.x).hash(&mut h);
            q256(oy + min.y).hash(&mut h);
            q256(ox + max.x).hash(&mut h);
            q256(oy + max.y).hash(&mut h);
            q256(*corner_radius).hash(&mut h);
        }
        AnnotationGeometry::Ellipse { center, radii } => {
            2u8.hash(&mut h);
            q256(ox + center.x).hash(&mut h);
            q256(oy + center.y).hash(&mut h);
            q256(radii.x).hash(&mut h);
            q256(radii.y).hash(&mut h);
        }
        AnnotationGeometry::Polyline { points } => {
            3u8.hash(&mut h);
            points.len().hash(&mut h);
            for pt in points {
                q256(ox + pt.x).hash(&mut h);
                q256(oy + pt.y).hash(&mut h);
            }
        }
        AnnotationGeometry::Arrow {
            start,
            end,
            head_size,
        } => {
            4u8.hash(&mut h);
            q256(ox + start.x).hash(&mut h);
            q256(oy + start.y).hash(&mut h);
            q256(ox + end.x).hash(&mut h);
            q256(oy + end.y).hash(&mut h);
            q256(*head_size).hash(&mut h);
        }
        AnnotationGeometry::Freehand {
            points,
            is_highlighter,
        } => {
            5u8.hash(&mut h);
            is_highlighter.hash(&mut h);
            points.len().hash(&mut h);
            for sp in points {
                q256(ox + sp.pos.x).hash(&mut h);
                q256(oy + sp.pos.y).hash(&mut h);
            }
        }
        AnnotationGeometry::StepNumber {
            center,
            number,
            radius,
        } => {
            6u8.hash(&mut h);
            q256(ox + center.x).hash(&mut h);
            q256(oy + center.y).hash(&mut h);
            number.hash(&mut h);
            q256(*radius).hash(&mut h);
        }
        _ => {}
    }
    h.finish()
}

/// An upright copy of a rotated text, kept so that turning it further only resamples pixels:
/// signature, bounds, pivot, pixel scale and the pixels themselves.
type TextBase = (u64, LogicalRect, Vec2, f32, BgraFrame);

struct RebuiltText {
    /// A new upright copy to remember, when the old one no longer matches.
    base: Option<TextBase>,
    image: Option<(LogicalRect, Arc<RenderImage>)>,
}

/// Draws one `Text` or `StepNumber` at the size it is shown at. Touches nothing shared, so
/// several can run at once.
fn rebuild_text_bitmap(
    item: &AnnotationItem,
    display_scale: f32,
    backing_scale: f32,
    cached_base: Option<&TextBase>,
) -> RebuiltText {
    let mut canonical = item.scaled(display_scale);
    match &mut canonical.geometry {
        AnnotationGeometry::Text { origin, .. } => *origin = Vec2::new(0.0, 0.0),
        AnnotationGeometry::StepNumber { center, .. } => *center = Vec2::new(0.0, 0.0),
        _ => {}
    }
    let upright = |item: &AnnotationItem| {
        let (rect, frame) = OffscreenCompositor::render_text_preview_bitmap(item, backing_scale)?;
        Some((rect, gpui_compat::bgra_frame_to_render_image(&frame)?))
    };
    if canonical.rotation_rad.abs() <= 1e-4 {
        return RebuiltText {
            base: None,
            image: upright(&canonical),
        };
    }

    let mut unrot = canonical.clone();
    unrot.rotation_rad = 0.0;
    // Blur-heavy effects (Glow/Shadow) are inherently soft-haloed, so 1.35x
    // supersampling avoids 4x `<feGaussianBlur>` area blowup during rapid HSV
    // color/size scrubbing while keeping crisp glyph strokes!
    let min_ss = if matches!(
        canonical.style.text_effect,
        pinpaste_core::annotation::TextEffect::Glow | pinpaste_core::annotation::TextEffect::Shadow
    ) {
        1.35
    } else {
        2.0
    };
    let src_scale = backing_scale.clamp(1.0, 4.0).max(min_ss);
    let base_sig = hash_rich_text_item(&unrot, 1.0, src_scale, false);
    let base = if cached_base.is_some_and(|(sig, ..)| *sig == base_sig) {
        None
    } else {
        let pivot = unrot.pivot().unwrap_or(Vec2::new(0.0, 0.0));
        OffscreenCompositor::render_text_preview_bitmap(&unrot, src_scale)
            .map(|(rect, frame)| (base_sig, rect, pivot, src_scale, frame))
    };
    let image = base
        .as_ref()
        .or(cached_base)
        .map(|(_, b_rect, pivot, s_sc, b_frame)| {
            let (rect, image) = rotate_text_frame_bilinear(
                b_frame,
                *b_rect,
                *pivot,
                *s_sc,
                canonical.rotation_rad,
                backing_scale,
            );
            (rect, gpui_compat::bgra_image_to_render_image(image))
        })
        .or_else(|| upright(&canonical));
    RebuiltText { base, image }
}

/// Cached Retina SVG-rendered GPU overlays for `Text` & `StepNumber` annotations, paired with
/// unrotated 2x-supersampled base bitmaps (for O(1) < 1ms bilinear live rotation!) and per-window
/// tessellated vector path caching (`LiveVectorPathCache`).
#[derive(Default)]
pub struct LiveTextEffectsCache {
    entries: HashMap<AnnotationId, (u64, LogicalRect, Arc<RenderImage>)>,
    unrotated_bases: HashMap<AnnotationId, TextBase>,
    draft_entry: Option<(u64, LogicalRect, Arc<RenderImage>, CaretLayout)>,
    vector_paths: LiveVectorPathCache,
}

impl LiveTextEffectsCache {
    pub fn clear_all(&mut self, window: &mut Window) {
        self.clear_draft(window);
        for (_, (_, _, old)) in self.entries.drain() {
            let _ = window.drop_image(old);
        }
        self.unrotated_bases.clear();
        self.vector_paths.clear();
    }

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
        hash_rich_text_item(draft_item, 1.0, backing_scale, true).hash(&mut h);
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
    fn render_items<'a>(
        &mut self,
        offset_x: f32,
        offset_y: f32,
        display_scale: f32,
        backing_scale: f32,
        items: impl IntoIterator<Item = &'a AnnotationItem>,
        editing_id: Option<AnnotationId>,
        window: &mut Window,
    ) -> Vec<(usize, AnyElement)> {
        let mut active_ids = HashSet::new();
        let mut shown = Vec::new();
        let mut outdated = Vec::new();

        for (index, item) in items.into_iter().enumerate() {
            if Some(item.id) == editing_id || !item.needs_rich_text_bitmap() {
                continue;
            }
            let anchor = match &item.geometry {
                AnnotationGeometry::Text { origin, .. } => *origin,
                AnnotationGeometry::StepNumber { center, .. } => *center,
                _ => continue,
            };
            active_ids.insert(item.id);
            shown.push((index, item.id, anchor));
            let sig = hash_rich_text_item(item, display_scale, backing_scale, false);
            if self
                .entries
                .get(&item.id)
                .is_none_or(|(cached_sig, _, _)| *cached_sig != sig)
            {
                outdated.push((item, sig));
            }
        }

        // Zooming a pin redraws every text on it in the same frame, so they are drawn side by
        // side instead of one after another.
        let bases = &self.unrotated_bases;
        let rebuild = |&(item, sig): &(&AnnotationItem, u64)| {
            let cached_base = bases.get(&item.id);
            let rebuilt = rebuild_text_bitmap(item, display_scale, backing_scale, cached_base);
            (item.id, sig, rebuilt)
        };
        let rebuilt: Vec<_> = if outdated.len() > 1 {
            outdated.par_iter().map(rebuild).collect()
        } else {
            outdated.iter().map(rebuild).collect()
        };
        for (id, sig, RebuiltText { base, image }) in rebuilt {
            if let Some(base) = base {
                self.unrotated_bases.insert(id, base);
            }
            if let Some((rel_rect, new_img)) = image
                && let Some((_, _, old)) = self.entries.insert(id, (sig, rel_rect, new_img))
            {
                let _ = window.drop_image(old);
            }
        }

        let mut elements = Vec::with_capacity(shown.len());
        for (index, id, anchor) in shown {
            if let Some((_, rel_rect, image)) = self.entries.get(&id) {
                let ax = anchor.x * display_scale;
                let ay = anchor.y * display_scale;
                elements.push((
                    index,
                    img(Arc::clone(image))
                        .object_fit(ObjectFit::Fill)
                        .absolute()
                        .left(px(offset_x + ax + rel_rect.x))
                        .top(px(offset_y + ay + rel_rect.y))
                        .w(px(rel_rect.width))
                        .h(px(rel_rect.height))
                        .into_any_element(),
                ));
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
            self.unrotated_bases.remove(&id);
        }

        elements
    }
}

/// Fast 2x-supersampled premultiplied bilinear rotation of a cached unrotated `Text`/`StepNumber`
/// bitmap so live canvas rotation & degree scrubbing of `Glow`/`Shadow`/`Emboss3d` text runs in
/// < 1ms per frame instead of ~20-25ms of repeated SVG `<feGaussianBlur>` rasterization.
fn rotate_text_frame_bilinear(
    src: &BgraFrame,
    base_rect: LogicalRect,
    pivot: Vec2,
    src_scale: f32,
    rotation_rad: f32,
    dst_backing_scale: f32,
) -> (LogicalRect, RgbaImage) {
    let corners = [
        Vec2::new(base_rect.x, base_rect.y),
        Vec2::new(base_rect.right(), base_rect.y),
        Vec2::new(base_rect.right(), base_rect.bottom()),
        Vec2::new(base_rect.x, base_rect.bottom()),
    ]
    .map(|p| rotate_vec2(p, pivot, rotation_rad));

    let min_x = corners
        .iter()
        .map(|c| c.x)
        .fold(f32::INFINITY, f32::min)
        .floor();
    let min_y = corners
        .iter()
        .map(|c| c.y)
        .fold(f32::INFINITY, f32::min)
        .floor();
    let max_x = corners
        .iter()
        .map(|c| c.x)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil();
    let max_y = corners
        .iter()
        .map(|c| c.y)
        .fold(f32::NEG_INFINITY, f32::max)
        .ceil();
    let out_rect = LogicalRect::new(
        min_x,
        min_y,
        (max_x - min_x).max(2.0),
        (max_y - min_y).max(2.0),
    );

    let dst_sc = dst_backing_scale.clamp(1.0, 4.0);
    let out_w = (out_rect.width * dst_sc).ceil().clamp(2.0, 4096.0) as u32;
    let out_h = (out_rect.height * dst_sc).ceil().clamp(2.0, 4096.0) as u32;
    // Holds BGRA, like every image handed to GPUI.
    let mut out = RgbaImage::new(out_w, out_h);

    let src_w = src.width as i32;
    let src_h = src.height as i32;
    if src_w <= 0 || src_h <= 0 {
        return (out_rect, out);
    }

    let cos_t = rotation_rad.cos();
    let sin_t = rotation_rad.sin();
    let ratio = src_scale / dst_sc;
    let step_fx = cos_t * ratio;
    let step_fy = -sin_t * ratio;
    let src_w_f = src_w as f32;
    let src_h_f = src_h as f32;
    let src_stride = src.stride as usize;
    let src_px = &src.pixels;

    #[inline(always)]
    fn sample_premul(px: &[u8], stride: usize, w: i32, h: i32, x: i32, y: i32) -> [f32; 4] {
        if x < 0 || x >= w || y < 0 || y >= h {
            return [0.0; 4];
        }
        let i = y as usize * stride + (x as usize) * 4;
        let a = px[i + 3];
        if a == 0 {
            return [0.0; 4];
        }
        let af = a as f32 * (1.0 / 255.0);
        [
            px[i] as f32 * af,
            px[i + 1] as f32 * af,
            px[i + 2] as f32 * af,
            a as f32,
        ]
    }

    let rows = out.par_chunks_mut(out_w as usize * 4).enumerate();
    rows.with_min_len(8).for_each(|(oy, out_row)| {
        let ly = out_rect.y + (oy as f32 + 0.5) / dst_sc;
        let dy = ly - pivot.y;
        let lx0 = out_rect.x + 0.5 / dst_sc;
        let dx0 = lx0 - pivot.x;
        let ulx0 = pivot.x + dx0 * cos_t + dy * sin_t;
        let uly0 = pivot.y - dx0 * sin_t + dy * cos_t;

        let mut fx = (ulx0 - base_rect.x) * src_scale - 0.5;
        let mut fy = (uly0 - base_rect.y) * src_scale - 0.5;

        for out_px in out_row.as_chunks_mut::<4>().0 {
            if fx > -1.0 && fx < src_w_f && fy > -1.0 && fy < src_h_f {
                let x0 = fx.floor() as i32;
                let y0 = fy.floor() as i32;
                let tx = fx - x0 as f32;
                let ty = fy - y0 as f32;

                let c00 = sample_premul(src_px, src_stride, src_w, src_h, x0, y0);
                let c10 = sample_premul(src_px, src_stride, src_w, src_h, x0 + 1, y0);
                let c01 = sample_premul(src_px, src_stride, src_w, src_h, x0, y0 + 1);
                let c11 = sample_premul(src_px, src_stride, src_w, src_h, x0 + 1, y0 + 1);

                let w00 = (1.0 - tx) * (1.0 - ty);
                let w10 = tx * (1.0 - ty);
                let w01 = (1.0 - tx) * ty;
                let w11 = tx * ty;

                let pa = c00[3] * w00 + c10[3] * w10 + c01[3] * w01 + c11[3] * w11;
                if pa >= 0.5 {
                    let pb = c00[0] * w00 + c10[0] * w10 + c01[0] * w01 + c11[0] * w11;
                    let pg = c00[1] * w00 + c10[1] * w10 + c01[1] * w01 + c11[1] * w11;
                    let pr = c00[2] * w00 + c10[2] * w10 + c01[2] * w01 + c11[2] * w11;
                    let inv_a = 255.0 / pa;
                    *out_px = [pb * inv_a, pg * inv_a, pr * inv_a, pa]
                        .map(|v| v.round().clamp(0.0, 255.0) as u8);
                }
            }
            fx += step_fx;
            fy += step_fy;
        }
    });

    (out_rect, out)
}

fn hash_rich_text_item(
    item: &AnnotationItem,
    display_scale: f32,
    backing_scale: f32,
    include_anchor: bool,
) -> u64 {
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
            if include_anchor {
                origin.x.to_bits().hash(&mut h);
                origin.y.to_bits().hash(&mut h);
            }
            content.hash(&mut h);
            bold.hash(&mut h);
        }
        AnnotationGeometry::StepNumber {
            center,
            number,
            radius,
        } => {
            2u8.hash(&mut h);
            if include_anchor {
                center.x.to_bits().hash(&mut h);
                center.y.to_bits().hash(&mut h);
            }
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
    scale.to_bits().hash(&mut h);
    hash_redaction_in_space(item, shift_x, shift_y, scale, &mut h);
    h.finish()
}

fn hash_redaction_in_space(
    item: &AnnotationItem,
    shift_x: f32,
    shift_y: f32,
    scale: f32,
    h: &mut impl Hasher,
) {
    item.rotation_rad.to_bits().hash(h);
    match &item.geometry {
        AnnotationGeometry::GaussianBlur {
            strokes,
            brush_radius,
            sigma,
        } => {
            1u8.hash(h);
            q64(*brush_radius * scale).hash(h);
            sigma.to_bits().hash(h);
            strokes.len().hash(h);
            for pt in strokes {
                q64((pt.x + shift_x) * scale).hash(h);
                q64((pt.y + shift_y) * scale).hash(h);
            }
        }
        AnnotationGeometry::Mosaic {
            strokes,
            brush_radius,
            block_size,
        } => {
            2u8.hash(h);
            q64(*brush_radius * scale).hash(h);
            block_size.hash(h);
            strokes.len().hash(h);
            for pt in strokes {
                q64((pt.x + shift_x) * scale).hash(h);
                q64((pt.y + shift_y) * scale).hash(h);
            }
        }
        AnnotationGeometry::RedactRect {
            min,
            max,
            effect,
            block_size,
            sigma,
        } => {
            3u8.hash(h);
            q64((min.x + shift_x) * scale).hash(h);
            q64((min.y + shift_y) * scale).hash(h);
            q64((max.x + shift_x) * scale).hash(h);
            q64((max.y + shift_y) * scale).hash(h);
            (*effect == MosaicEffect::Blur).hash(h);
            block_size.hash(h);
            sigma.to_bits().hash(h);
        }
        _ => {}
    }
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

        if !is_empty {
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
            let fs = style.font_size.max(10.0);
            let line_h = fs * 1.35;
            let caret_h = (fs * 1.12).max(14.0);
            let top_off = ((line_h - caret_h) * 0.5).max(0.0);
            if rotation_rad.abs() > 1e-4 {
                if caret_visible {
                    let pivot = td
                        .editing_item
                        .as_ref()
                        .and_then(|it| it.pivot())
                        .unwrap_or(td.origin);
                    let c_x = td.origin.x + 1.0;
                    let c_top = td.origin.y + top_off;
                    elements.push(
                        canvas(
                            |bounds, _, _| bounds,
                            move |_, _, window, _| {
                                let top_pt =
                                    rotate_vec2(Vec2::new(c_x, c_top), pivot, rotation_rad);
                                let bot_pt = rotate_vec2(
                                    Vec2::new(c_x, c_top + caret_h),
                                    pivot,
                                    rotation_rad,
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
                }
            } else {
                let mut anchor = div().relative().w(px(0.0)).h(px(line_h));
                if caret_visible {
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
                let box_el = div()
                    .absolute()
                    .left(px(offset_x + td.origin.x))
                    .top(px(offset_y + td.origin.y))
                    .w(px(4.0))
                    .h(px(line_h))
                    .flex()
                    .items_center()
                    .child(anchor);
                elements.push(box_el.into_any_element());
            }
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
        text_fx_cache.clear_all(window);
        return Vec::new();
    }
    let display_scale = (vp_w / base_w.max(1.0)).max(0.05);
    let scaled_items;
    let scaled_draft;
    let (items, draft) = if (display_scale - 1.0).abs() < f32::EPSILON {
        (items, draft)
    } else {
        scaled_items = items
            .iter()
            .map(|i| i.scaled(display_scale))
            .collect::<Vec<_>>();
        scaled_draft = draft.map(|d| d.scaled(display_scale));
        (scaled_items.as_slice(), scaled_draft.as_ref())
    };

    render_items_internal(
        0.0,
        0.0,
        vp_w,
        vp_h,
        1.0,
        window.scale_factor().max(1.0),
        items,
        draft,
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

fn vector_layer(
    offset_x: f32,
    offset_y: f32,
    sel_w: f32,
    sel_h: f32,
    spotlights: Vec<SpotlightCutoutSpec>,
    groups: Vec<Arc<[VectorPaintOp]>>,
    draft: Vec<VectorPaintOp>,
) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            paint_spotlights(window, offset_x, offset_y, sel_w, sel_h, &spotlights);
            for op in groups.iter().flat_map(|group| group.iter()).chain(&draft) {
                op.paint(window);
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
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
    let draft_redact_rect = draft.and_then(|d| match d.geometry {
        AnnotationGeometry::RedactRect { min, max, .. } => Some((min, max)),
        _ => None,
    });

    let selected_item =
        selected_id.and_then(|sid| items.iter().chain(draft).find(|i| i.id == sid).cloned());

    let mut spotlights: Vec<SpotlightCutoutSpec> = Vec::new();
    for item in items.iter().chain(draft) {
        if let AnnotationGeometry::Spotlight {
            min,
            max,
            corner_radius,
        } = item.geometry
        {
            spotlights.push(SpotlightCutoutSpec {
                min,
                max,
                corner_radius,
                rotation_rad: item.rotation_rad,
                color: item.style.color,
                opacity: item.style.opacity,
            });
        }
    }

    let committed_ops = text_fx_cache
        .vector_paths
        .resolve_committed(offset_x, offset_y, items);
    let draft_ops: Vec<VectorPaintOp> = text_fx_cache
        .vector_paths
        .resolve_draft(offset_x, offset_y, draft);

    // Keep foreground creation order identical to hit testing and export. A text bitmap
    // splits two runs of vector paths, but consecutive paths share a single canvas.
    let text_layers = text_fx_cache.render_items(
        offset_x,
        offset_y,
        rich_text_scale,
        backing_scale,
        items.iter().chain(draft),
        editing_text_id,
        window,
    );
    let mut vectors = committed_ops.into_iter().peekable();
    let mut backdrop = spotlights;
    for (index, image) in text_layers {
        let mut run = Vec::new();
        while let Some((_, ops)) = vectors.next_if(|(i, _)| *i < index) {
            run.push(ops);
        }
        if !run.is_empty() || !backdrop.is_empty() {
            elements.push(vector_layer(
                offset_x,
                offset_y,
                sel_w,
                sel_h,
                std::mem::take(&mut backdrop),
                run,
                Vec::new(),
            ));
        }
        elements.push(image);
    }
    if !backdrop.is_empty() || vectors.peek().is_some() || !draft_ops.is_empty() {
        elements.push(vector_layer(
            offset_x,
            offset_y,
            sel_w,
            sel_h,
            backdrop,
            vectors.map(|(_, ops)| ops).collect(),
            draft_ops,
        ));
    }

    if draft_redact_rect.is_some() || selected_item.is_some() {
        let canvas_selected = selected_item.clone();
        let vec_canvas = canvas(
            |bounds, _, _| bounds,
            move |_bounds, _, window, _cx| {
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

    // Interactive handle knobs (Arrow endpoints, Polyline vertices, 8 oriented resize handles,
    // circular Rotate lollipop knob, Photoshop outer-corner rotate indicator, and live degree readout).
    if let Some(ref sel_it) = selected_item {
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
    spotlights: &[SpotlightCutoutSpec],
) {
    if sel_w < 1.0 || sel_h < 1.0 || spotlights.is_empty() {
        return;
    }
    let mut cutout_polys: Vec<Vec<Vec2>> = Vec::with_capacity(spotlights.len());
    let mut mask_color = Rgba8::rgb(24, 24, 27);
    let mut mask_opacity = 0.58_f32;

    for sp in spotlights {
        let x0 = sp.min.x.min(sp.max.x);
        let y0 = sp.min.y.min(sp.max.y);
        let x1 = sp.min.x.max(sp.max.x);
        let y1 = sp.min.y.max(sp.max.y);
        if x1 - x0 >= 2.0 && y1 - y0 >= 2.0 {
            let r = sp
                .corner_radius
                .clamp(0.0, ((x1 - x0) * 0.5).min((y1 - y0) * 0.5));
            let pivot = Vec2::new((x0 + x1) * 0.5, (y0 + y1) * 0.5);
            let poly: Vec<Vec2> = rounded_rect_points(x0, y0, x1, y1, r, 8)
                .into_iter()
                .map(|p| rotate_vec2(p, pivot, sp.rotation_rad))
                .collect();
            cutout_polys.push(poly);
            mask_color = sp.color;
            mask_opacity = sp.opacity.clamp(0.05, 0.95);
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

/// Build a single `gpui::Path` for a solid or dashed polyline (batching all dash segments into
/// ONE `PathBuilder` + ONE GPU `path_winding::bin` pass, and matching `OffscreenCompositor`
/// round caps/joins 1:1).
fn build_polyline_path(
    points: &[Vec2],
    closed: bool,
    ox: f32,
    oy: f32,
    stroke_w: f32,
    dash_base_w: f32,
    dash: StrokeDash,
) -> Option<Path> {
    if points.len() < 2 {
        return None;
    }
    let sw_f = stroke_w.max(1.0);
    let to_pt = |v: Vec2| point(px(ox + v.x), px(oy + v.y));
    let style = PathStyle::Stroke(StrokeOptions {
        line_width: sw_f,
        line_cap: if dash == StrokeDash::Dashed {
            LineCap::Butt
        } else {
            LineCap::Round
        },
        line_join: LineJoin::Round,
        miter_limit: 4.0,
    });

    match dash {
        StrokeDash::Solid => {
            let mut pb = PathBuilder::stroke(px(sw_f)).with_style(style);
            if closed {
                let gp_pts: Vec<_> = points.iter().copied().map(to_pt).collect();
                pb.add_polygon(&gp_pts, true);
            } else {
                pb.move_to(to_pt(points[0]));
                for pt in &points[1..] {
                    pb.line_to(to_pt(*pt));
                }
            }
            pb.build().ok()
        }
        StrokeDash::Dashed => {
            let base = dash_base_w.max(1.0);
            let dash_len = (base * 3.0).max(6.0);
            let gap_len = (base * 2.0).max(4.0);
            let mut pb = PathBuilder::stroke(px(sw_f)).with_style(style);
            let mut has_segment = false;
            for seg in dash_polyline(points, closed, dash_len, gap_len) {
                if seg.len() < 2 {
                    continue;
                }
                has_segment = true;
                pb.move_to(to_pt(seg[0]));
                for pt in &seg[1..] {
                    pb.line_to(to_pt(*pt));
                }
            }
            if has_segment { pb.build().ok() } else { None }
        }
    }
}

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
    if let Some(path) = build_polyline_path(points, closed, ox, oy, stroke_w, dash_base_w, dash) {
        window.paint_path(path, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn push_polyline_op(
    ops: &mut Vec<VectorPaintOp>,
    points: &[Vec2],
    closed: bool,
    ox: f32,
    oy: f32,
    stroke_w: f32,
    dash_base_w: f32,
    dash: StrokeDash,
    color: Hsla,
) {
    if let Some(path) = build_polyline_path(points, closed, ox, oy, stroke_w, dash_base_w, dash) {
        ops.push(VectorPaintOp::Path(path, color));
    }
}

/// Build one sub-path of a C1-continuous midpoint quadratic Bezier freehand stroke
/// (`start_k..=end_k` quadratic spans, optionally including the leading cap segment from `points[0]`
/// and/or the trailing tip segment to `points[points.len() - 1]`).
#[allow(clippy::too_many_arguments)]
fn build_freehand_chunk_path(
    points: &[pinpaste_core::annotation::StrokePoint],
    include_head: bool,
    start_k: usize,
    end_k: usize,
    include_tail: bool,
    ox: f32,
    oy: f32,
    stroke_w: f32,
) -> Option<Path> {
    if points.len() < 2 {
        return None;
    }
    let sw_f = stroke_w.max(1.0);
    let to_pt = |v: Vec2| point(px(ox + v.x), px(oy + v.y));
    let mid = |a: Vec2, b: Vec2| Vec2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
    let style = PathStyle::Stroke(StrokeOptions {
        line_width: sw_f,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        miter_limit: 4.0,
    });
    let mut pb = PathBuilder::stroke(px(sw_f)).with_style(style);
    if points.len() == 2 {
        pb.move_to(to_pt(points[0].pos));
        pb.line_to(to_pt(points[1].pos));
        return pb.build().ok();
    }

    if include_head {
        pb.move_to(to_pt(points[0].pos));
        pb.line_to(to_pt(mid(points[0].pos, points[1].pos)));
    } else {
        pb.move_to(to_pt(mid(points[start_k - 1].pos, points[start_k].pos)));
    }
    if start_k <= end_k {
        for k in start_k..=end_k {
            let ctrl = points[k].pos;
            let next = points[k + 1].pos;
            pb.curve_to(to_pt(mid(ctrl, next)), to_pt(ctrl));
        }
    }
    if include_tail {
        pb.line_to(to_pt(points[points.len() - 1].pos));
    }
    pb.build().ok()
}

/// Build a full C1-continuous midpoint quadratic Bezier path across `pts` (`len >= 2`),
/// matching `OffscreenCompositor`'s `tiny_skia` `quad_to` path 1:1.
fn build_freehand_spline_path(pts: &[Vec2], ox: f32, oy: f32, stroke_w: f32) -> Option<Path> {
    if pts.len() < 2 {
        return None;
    }
    let sw_f = stroke_w.max(1.0);
    let to_pt = |v: Vec2| point(px(ox + v.x), px(oy + v.y));
    let mid = |a: Vec2, b: Vec2| Vec2::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5);
    let style = PathStyle::Stroke(StrokeOptions {
        line_width: sw_f,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        miter_limit: 4.0,
    });
    let mut pb = PathBuilder::stroke(px(sw_f)).with_style(style);
    pb.move_to(to_pt(pts[0]));
    if pts.len() == 2 {
        pb.line_to(to_pt(pts[1]));
    } else {
        pb.line_to(to_pt(mid(pts[0], pts[1])));
        for i in 1..pts.len() - 1 {
            let ctrl = pts[i];
            let next = pts[i + 1];
            pb.curve_to(to_pt(mid(ctrl, next)), to_pt(ctrl));
        }
        pb.line_to(to_pt(pts[pts.len() - 1]));
    }
    pb.build().ok()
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

fn build_single_annotation_ops(ox: f32, oy: f32, item: &AnnotationItem) -> Vec<VectorPaintOp> {
    let mut ops = Vec::with_capacity(4);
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
                return ops;
            }
            let r = corner_radius.max(0.0);

            // Pass 1: Shape interior fill
            if item.style.has_fill() {
                if r < 0.5 && item.rotation_rad.abs() <= 1e-5 {
                    ops.push(VectorPaintOp::Quad(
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
                        ops.push(VectorPaintOp::Path(path, fill_color));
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
                push_polyline_op(
                    &mut ops,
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
                push_polyline_op(
                    &mut ops,
                    &pts,
                    true,
                    ox,
                    oy,
                    sw_f,
                    sw_f,
                    item.style.stroke_dash,
                    color,
                );
            }
        }
        AnnotationGeometry::Ellipse { center, radii } => {
            if radii.x.abs() < 1.0 || radii.y.abs() < 1.0 {
                return ops;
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
                    ops.push(VectorPaintOp::Path(path, fill_color));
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
                push_polyline_op(
                    &mut ops,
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
                push_polyline_op(
                    &mut ops,
                    &pts,
                    true,
                    ox,
                    oy,
                    sw_f,
                    sw_f,
                    item.style.stroke_dash,
                    color,
                );
            }
        }
        AnnotationGeometry::Polyline { points } => {
            let rotated;
            let pts: &[Vec2] = if item.rotation_rad.abs() <= 1e-5 {
                points.as_slice()
            } else {
                rotated = rotate_points_if_needed(points.clone(), item);
                rotated.as_slice()
            };
            if ow > 0.5 {
                push_polyline_op(
                    &mut ops,
                    pts,
                    false,
                    ox,
                    oy,
                    sw_f + ow * 2.0,
                    sw_f,
                    item.style.stroke_dash,
                    outline_color,
                );
            }
            push_polyline_op(
                &mut ops,
                pts,
                false,
                ox,
                oy,
                sw_f,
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
                        push_polyline_op(
                            &mut ops,
                            &poly,
                            true,
                            ox,
                            oy,
                            ow * 2.0,
                            ow * 2.0,
                            StrokeDash::Solid,
                            outline_color,
                        );
                    }
                    let gp_pts: Vec<_> = poly.into_iter().map(to_pt).collect();
                    let mut pb = PathBuilder::fill();
                    pb.add_polygon(&gp_pts, true);
                    if let Ok(path) = pb.build() {
                        ops.push(VectorPaintOp::Path(path, color));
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
                        push_polyline_op(
                            &mut ops,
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
                        push_polyline_op(
                            &mut ops,
                            h,
                            true,
                            ox,
                            oy,
                            ow * 2.0,
                            ow * 2.0,
                            StrokeDash::Solid,
                            outline_color,
                        );
                    }
                    if let Some(ref h) = head_start {
                        push_polyline_op(
                            &mut ops,
                            h,
                            true,
                            ox,
                            oy,
                            ow * 2.0,
                            ow * 2.0,
                            StrokeDash::Solid,
                            outline_color,
                        );
                    }
                }

                if let Some(ref spts) = shaft_pts {
                    push_polyline_op(
                        &mut ops,
                        spts,
                        false,
                        ox,
                        oy,
                        sw_f,
                        sw_f,
                        item.style.stroke_dash,
                        color,
                    );
                }
                if let Some([tip, left, right]) = head_end {
                    let mut head = PathBuilder::fill();
                    head.add_polygon(&[to_pt(tip), to_pt(left), to_pt(right)], true);
                    if let Ok(path) = head.build() {
                        ops.push(VectorPaintOp::Path(path, color));
                    }
                }
                if let Some([tip, left, right]) = head_start {
                    let mut head = PathBuilder::fill();
                    head.add_polygon(&[to_pt(tip), to_pt(left), to_pt(right)], true);
                    if let Ok(path) = head.build() {
                        ops.push(VectorPaintOp::Path(path, color));
                    }
                }
            }
        },
        AnnotationGeometry::Freehand {
            points,
            is_highlighter,
        } => {
            let draw_w = if *is_highlighter { sw_f.max(4.0) } else { sw_f };
            if points.len() == 1 {
                let pt = rotate_points_if_needed(vec![points[0].pos], item)[0];
                let r = (draw_w * 0.5).max(0.75);
                if ow > 0.5 {
                    let outer_pts: Vec<gpui::Point<Pixels>> =
                        ellipse_points(pt, Vec2::new(r + ow, r + ow), 24)
                            .into_iter()
                            .map(to_pt)
                            .collect();
                    let mut pb = PathBuilder::fill();
                    pb.add_polygon(&outer_pts, true);
                    if let Ok(path) = pb.build() {
                        ops.push(VectorPaintOp::Path(path, outline_color));
                    }
                }
                let inner_pts: Vec<gpui::Point<Pixels>> = ellipse_points(pt, Vec2::new(r, r), 24)
                    .into_iter()
                    .map(to_pt)
                    .collect();
                let mut pb = PathBuilder::fill();
                pb.add_polygon(&inner_pts, true);
                if let Ok(path) = pb.build() {
                    ops.push(VectorPaintOp::Path(path, color));
                }
            } else if points.len() >= 2 {
                let pts: Vec<Vec2> =
                    rotate_points_if_needed(points.iter().map(|p| p.pos).collect(), item);
                if ow > 0.5
                    && let Some(path) = build_freehand_spline_path(&pts, ox, oy, draw_w + ow * 2.0)
                {
                    ops.push(VectorPaintOp::Path(path, outline_color));
                }
                if let Some(path) = build_freehand_spline_path(&pts, ox, oy, draw_w) {
                    ops.push(VectorPaintOp::Path(path, color));
                }
            }
        }
        AnnotationGeometry::Spotlight { .. } => {
            // Painted in unified Pass 1 (`paint_spotlights`).
        }
        AnnotationGeometry::StepNumber { center, radius, .. } => {
            if item.needs_rich_text_bitmap() {
                return ops;
            }
            let r = radius.max(8.0);
            let pts: Vec<gpui::Point<Pixels>> = ellipse_points(*center, Vec2::new(r, r), 40)
                .into_iter()
                .map(to_pt)
                .collect();
            let mut fill_pb = PathBuilder::fill();
            fill_pb.add_polygon(&pts, true);
            if let Ok(path) = fill_pb.build() {
                ops.push(VectorPaintOp::Path(path, color));
            }
            if ow > 0.5 {
                let mut ring_pb = PathBuilder::stroke(px(ow));
                ring_pb.add_polygon(&pts, true);
                if let Ok(path) = ring_pb.build() {
                    ops.push(VectorPaintOp::Path(path, outline_color));
                }
            }
        }
        AnnotationGeometry::Mosaic { .. }
        | AnnotationGeometry::GaussianBlur { .. }
        | AnnotationGeometry::RedactRect { .. }
        | AnnotationGeometry::Text { .. }
        | AnnotationGeometry::AnnotationEraser { .. } => {}
    }

    ops
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinpaste_core::annotation::{AnnotationTool, StrokeAlign, StrokePoint};
    use std::time::Instant;

    #[test]
    fn benchmark_4k_vector_path_tessellation_and_icons() {
        // 1. Large 1600x1000 Dashed Dual-Border Rounded Rect (3 contours batched into 3 paths instead of 1038!)
        let mut rect_style = AnnotationStyle::default_for_tool(AnnotationTool::Rect);
        rect_style.stroke_dash = StrokeDash::Dashed;
        rect_style.stroke_align = StrokeAlign::Center;
        rect_style.outline_width = 2.0;
        let rect_item = AnnotationItem {
            id: AnnotationId(99),
            style: rect_style,
            geometry: AnnotationGeometry::Rect {
                min: Vec2::new(100.0, 100.0),
                max: Vec2::new(1700.0, 1100.0),
                corner_radius: 12.0,
            },
            z_index: 0,
            rotation_rad: 0.0,
        };

        let t_dash = Instant::now();
        let dash_ops = build_single_annotation_ops(0.0, 0.0, &rect_item);
        let batched_dash_ms = t_dash.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(
            dash_ops.len(),
            2,
            "dual-border dashed rect must batch into 2 Path ops (dual outline + primary), got {}",
            dash_ops.len()
        );

        // 2. 15 committed 300-point Freehand strokes (cached in LiveVectorPathCache) + 1 active 300-point draft
        let mut committed_strokes: Vec<AnnotationItem> = Vec::new();
        for s_idx in 0..15 {
            let mut pts = Vec::with_capacity(300);
            for i in 0..300 {
                let t = i as f32;
                pts.push(StrokePoint {
                    pos: Vec2::new(
                        100.0 + t * 4.0,
                        120.0 + s_idx as f32 * 30.0 + (t * 0.2).sin() * 25.0,
                    ),
                    pressure: 1.0,
                });
            }
            let mut st = AnnotationStyle::default_for_tool(AnnotationTool::Brush);
            st.outline_width = 2.0;
            committed_strokes.push(AnnotationItem {
                id: AnnotationId(s_idx + 1),
                style: st,
                geometry: AnnotationGeometry::Freehand {
                    points: pts,
                    is_highlighter: false,
                },
                z_index: s_idx as u32,
                rotation_rad: 0.0,
            });
        }
        let mut draft_pts = Vec::with_capacity(300);
        for i in 0..300 {
            let t = i as f32;
            draft_pts.push(StrokePoint {
                pos: Vec2::new(100.0 + t * 4.0, 620.0 + (t * 0.2).cos() * 25.0),
                pressure: 1.0,
            });
        }
        let mut draft_st = AnnotationStyle::default_for_tool(AnnotationTool::Brush);
        draft_st.outline_width = 2.0;
        let draft_stroke = AnnotationItem {
            id: AnnotationId(0),
            style: draft_st,
            geometry: AnnotationGeometry::Freehand {
                points: draft_pts,
                is_highlighter: false,
            },
            z_index: 15,
            rotation_rad: 0.0,
        };

        let mut vec_cache = LiveVectorPathCache::default();
        // Warm committed cache once (as happens when strokes 1..15 were committed earlier)
        let _ = vec_cache.resolve_committed(0.0, 0.0, &committed_strokes);

        let t_freehand = Instant::now();
        let cached_groups = vec_cache.resolve_committed(0.0, 0.0, &committed_strokes);
        let active_draft_ops = build_single_annotation_ops(0.0, 0.0, &draft_stroke);
        let freehand_frame_ms = t_freehand.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(cached_groups.len(), 15);
        assert_eq!(active_draft_ops.len(), 2);

        // 3. 55 Toolbar SVG Icon::render calls per frame
        let fg = gpui::Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        };
        let t_icons = Instant::now();
        for _ in 0..55 {
            std::hint::black_box(Icon::Polyline.render(16.0, fg));
        }
        let icons_ms = t_icons.elapsed().as_secs_f64() * 1000.0;

        println!(
            "[BENCH 4K VECTOR/UI AFTER] dashed_rect_3contours={batched_dash_ms:.3}ms ({} paths) | 15_cached+1_draft_300pt_freehand={freehand_frame_ms:.3}ms | 55_svg_icons={icons_ms:.4}ms",
            dash_ops.len()
        );
        assert!(
            batched_dash_ms < 5.0 && freehand_frame_ms < 5.0 && icons_ms < 2.0,
            "vector/UI hot path exceeded frame budget: dashed={batched_dash_ms:.3}ms, freehand={freehand_frame_ms:.3}ms, icons={icons_ms:.4}ms"
        );
    }

    #[test]
    fn incremental_2000pt_brush_draft_freezes_48_span_chunks_under_2ms() {
        let mut vec_cache = LiveVectorPathCache::default();
        let mut brush_st = AnnotationStyle::default_for_tool(AnnotationTool::Brush);
        brush_st.outline_width = 2.0;

        let mut pts = Vec::with_capacity(2000);
        for i in 0..1999 {
            let t = i as f32;
            pts.push(StrokePoint {
                pos: Vec2::new(60.0 + t * 1.6, 400.0 + (t * 0.11).sin() * 140.0),
                pressure: 1.0,
            });
            if i >= 2 && (i % 48 == 3 || i == 1998) {
                let draft = AnnotationItem {
                    id: AnnotationId(0),
                    style: brush_st,
                    geometry: AnnotationGeometry::Freehand {
                        points: pts.clone(),
                        is_highlighter: false,
                    },
                    z_index: 0,
                    rotation_rad: 0.0,
                };
                let _ = vec_cache.resolve_draft(0.0, 0.0, Some(&draft));
            }
        }

        // Append the 2,000th point and measure O(1) incremental tail tessellation cost.
        pts.push(StrokePoint {
            pos: Vec2::new(
                60.0 + 1999.0 * 1.6,
                400.0 + (1999.0_f32 * 0.11).sin() * 140.0,
            ),
            pressure: 1.0,
        });
        let draft_2000 = AnnotationItem {
            id: AnnotationId(0),
            style: brush_st,
            geometry: AnnotationGeometry::Freehand {
                points: pts.clone(),
                is_highlighter: false,
            },
            z_index: 0,
            rotation_rad: 0.0,
        };
        let t_step = Instant::now();
        let ops = vec_cache.resolve_draft(0.0, 0.0, Some(&draft_2000));
        let step_2000_ms = t_step.elapsed().as_secs_f64() * 1000.0;

        let expected_frozen = (2000 - 3) / FREEHAND_DRAFT_CHUNK_SPANS;
        assert_eq!(vec_cache.freehand_draft.frozen_chunks, expected_frozen);
        // (41 frozen + 1 live tail) * 2 passes (all outlines first, then all primary strokes) = 84 ops.
        assert_eq!(ops.len(), (expected_frozen + 1) * 2);
        let outline_hsla = rgba8_to_hsla(brush_st.outline_color, brush_st.opacity);
        let primary_hsla = rgba8_to_hsla(brush_st.color, brush_st.opacity);
        for op in &ops[..(expected_frozen + 1)] {
            let VectorPaintOp::Path(_, c) = op else {
                panic!("expected Path op for outline chunk");
            };
            assert_eq!(*c, outline_hsla);
        }
        for op in &ops[(expected_frozen + 1)..] {
            let VectorPaintOp::Path(_, c) = op else {
                panic!("expected Path op for primary chunk");
            };
            assert_eq!(*c, primary_hsla);
        }
        assert!(
            step_2000_ms < 2.0,
            "2000th Brush draft point exceeded O(1) incremental budget: {step_2000_ms:.3}ms"
        );

        // Translucent Highlighter must stay a single unchunked path so overlapping round caps never double-darken!
        let hl_st = AnnotationStyle::default_for_tool(AnnotationTool::Highlighter);
        let hl_draft = AnnotationItem {
            id: AnnotationId(0),
            style: hl_st,
            geometry: AnnotationGeometry::Freehand {
                points: pts[..200].to_vec(),
                is_highlighter: true,
            },
            z_index: 0,
            rotation_rad: 0.0,
        };
        let hl_ops = vec_cache.resolve_draft(0.0, 0.0, Some(&hl_draft));
        assert_eq!(
            hl_ops.len(),
            1,
            "translucent Highlighter draft must render as 1 unchunked stroke path"
        );
    }

    #[test]
    fn selection_pan_preserves_cached_vector_paths_and_supersampled_text_rotation_is_crisp() {
        // 1. Committed vector stroke must achieve 100% Arc cache hit when selection pans (`ox += dx`, `item.translate(-dx, -dy)`)!
        let mut vec_cache = LiveVectorPathCache::default();
        let mut brush_st = AnnotationStyle::default_for_tool(AnnotationTool::Brush);
        brush_st.outline_width = 2.0;
        let pts: Vec<StrokePoint> = (0..120)
            .map(|i| StrokePoint {
                pos: Vec2::new(80.0 + i as f32 * 3.0, 120.0 + (i as f32 * 0.2).sin() * 25.0),
                pressure: 1.0,
            })
            .collect();
        let mut item = AnnotationItem {
            id: AnnotationId(7),
            style: brush_st,
            geometry: AnnotationGeometry::Freehand {
                points: pts,
                is_highlighter: false,
            },
            z_index: 0,
            rotation_rad: 0.0,
        };
        let first = vec_cache.resolve_committed(200.0, 150.0, std::slice::from_ref(&item));
        assert_eq!(first.len(), 1);

        // Pan selection by (+17.5, -9.25) while translating annotations by (-17.5, +9.25)
        item.translate(-17.5, 9.25);
        let after_pan =
            vec_cache.resolve_committed(200.0 + 17.5, 150.0 - 9.25, std::slice::from_ref(&item));
        assert_eq!(after_pan.len(), 1);
        assert!(
            Arc::ptr_eq(&first[0].1, &after_pan[0].1),
            "panning selection must reuse cached gpui::Path Arc with zero re-tessellation"
        );

        // 2. 2x-supersampled bilinear text rotation produces non-empty opaque pixels under < 3ms!
        let mut txt_st = AnnotationStyle::default_for_tool(AnnotationTool::Text);
        txt_st.text_effect = pinpaste_core::annotation::TextEffect::Glow;
        let txt_item = AnnotationItem {
            id: AnnotationId(8),
            style: txt_st,
            geometry: AnnotationGeometry::Text {
                origin: Vec2::new(0.0, 0.0),
                content: "Glow Rotate".into(),
                max_width: None,
                bold: true,
            },
            z_index: 1,
            rotation_rad: 0.0,
        };
        let pivot = txt_item.pivot().unwrap_or(Vec2::new(0.0, 0.0));
        let (base_rect, base_frame) =
            OffscreenCompositor::render_text_preview_bitmap(&txt_item, 2.0)
                .expect("base 2x text bitmap");
        let t_rot = Instant::now();
        let (rot_rect, rot_frame) = rotate_text_frame_bilinear(
            &base_frame,
            base_rect,
            pivot,
            2.0,
            28.0_f32.to_radians(),
            1.0,
        );
        let rot_ms = t_rot.elapsed().as_secs_f64() * 1000.0;
        assert!(rot_rect.width > base_rect.height && rot_frame.width() >= 16);
        assert!(
            rot_frame.pixels().any(|px| px[3] > 200),
            "rotated glow text bitmap must preserve opaque foreground pixels"
        );
        assert!(
            rot_ms < 5.0,
            "supersampled bilinear text rotation took too long: {rot_ms:.3}ms"
        );

        // 3. `split_active_topmost_redaction` promotes ONLY the topmost selected redaction
        //    (preserving z-order even when foreground vector items sit after it!).
        let mst = AnnotationStyle::default_for_tool(AnnotationTool::Mosaic);
        let r1 = AnnotationItem {
            id: AnnotationId(10),
            style: mst,
            geometry: AnnotationGeometry::RedactRect {
                min: Vec2::new(10.0, 10.0),
                max: Vec2::new(80.0, 80.0),
                effect: MosaicEffect::Pixelate,
                block_size: 6,
                sigma: 6.0,
            },
            z_index: 0,
            rotation_rad: 0.0,
        };
        let r2 = AnnotationItem {
            id: AnnotationId(11),
            style: mst,
            geometry: AnnotationGeometry::RedactRect {
                min: Vec2::new(40.0, 40.0),
                max: Vec2::new(140.0, 120.0),
                effect: MosaicEffect::Blur,
                block_size: 6,
                sigma: 6.0,
            },
            z_index: 1,
            rotation_rad: 0.0,
        };
        let fg = item.clone();
        let seq = vec![r1, r2, fg];

        // Selecting topmost redaction (id 11) splits `seq[..1]` as static committed + `Some(&seq[1])` as incremental draft!
        let (comm, promoted) = split_active_topmost_redaction(&seq, None, Some(AnnotationId(11)));
        assert_eq!(comm.len(), 1);
        assert_eq!(comm[0].id, AnnotationId(10));
        assert_eq!(promoted.map(|p| p.id), Some(AnnotationId(11)));

        // Selecting an underlying redaction (id 10) must NOT reorder it above id 11!
        let (comm_under, promoted_under) =
            split_active_topmost_redaction(&seq, None, Some(AnnotationId(10)));
        assert_eq!(comm_under.len(), 3);
        assert!(promoted_under.is_none());
    }
}
