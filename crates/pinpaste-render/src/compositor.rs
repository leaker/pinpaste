use std::sync::{Arc, OnceLock};

use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationItem, ArrowStyle, MosaicEffect, STEP_BADGE_FONT_BYTES,
    STEP_BADGE_FONT_FAMILY, StrokeDash, TextBackground, adjusted_ellipse_for_align,
    adjusted_rect_for_align, compute_arrow_head, compute_tapered_arrow_polygon,
    estimate_text_line_width, point_in_rounded_rect, rounded_rect_points, step_badge_font_size,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::geometry::{LogicalRect, PhysicalRect, Vec2};
use pinpaste_core::snip::{BgraFrame, CapturedDisplay};
use tiny_skia::{
    BlendMode, Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke,
    StrokeDash as SkiaStrokeDash, Transform,
};

use crate::RenderError;
use crate::filters::{generate_gaussian_blur_sigma, generate_mosaic};

/// Reusable per-crop filtered-frame cache so live GPU redaction preview never recomputes full
/// Gaussian blur / pixelation across every pointer-move frame during a brush drag.
#[derive(Default)]
pub struct RedactionFilterCache {
    blur: Option<(u32, BgraFrame)>,
    mosaic: Option<(u32, BgraFrame)>,
}

impl RedactionFilterCache {
    pub fn clear(&mut self) {
        self.blur = None;
        self.mosaic = None;
    }

    pub fn get_blur<'a>(&'a mut self, base: &BgraFrame, sigma: f32) -> &'a BgraFrame {
        let clamped = sigma.clamp(0.5, 48.0);
        let key = (clamped * 10.0).round() as u32;
        if self.blur.as_ref().is_none_or(|(k, _)| *k != key) {
            self.blur = Some((key, generate_gaussian_blur_sigma(base, key as f32 / 10.0)));
        }
        &self.blur.as_ref().expect("populated above").1
    }

    pub fn get_mosaic<'a>(&'a mut self, base: &BgraFrame, block_size: u32) -> &'a BgraFrame {
        let bs = block_size.max(2);
        if self.mosaic.as_ref().is_none_or(|(k, _)| *k != bs) {
            self.mosaic = Some((bs, generate_mosaic(base, bs)));
        }
        &self.mosaic.as_ref().expect("populated above").1
    }
}

fn system_fontdb() -> &'static Arc<fontdb::Database> {
    static FONT_DB: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
    FONT_DB.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        db.load_font_data(STEP_BADGE_FONT_BYTES.to_vec());
        Arc::new(db)
    })
}

/// Offscreen 1:1 physical-pixel compositor used for clipboard copy, file export, and pin generation.
pub struct OffscreenCompositor;

impl OffscreenCompositor {
    /// Crop a logical desktop selection across one or multiple displays (handling mixed scale factors).
    /// Returns `(cropped_frame, output_scale_factor)`.
    pub fn crop_displays(
        displays: &[&CapturedDisplay],
        selection: LogicalRect,
    ) -> Result<(BgraFrame, f32), RenderError> {
        let mut overlapping: Vec<(&CapturedDisplay, LogicalRect)> = displays
            .iter()
            .filter_map(|d| Some((*d, selection.intersect(d.monitor.logical_bounds)?)))
            .collect();

        if overlapping.is_empty() {
            return Err(RenderError::InvalidDimensions {
                width: 0,
                height: 0,
            });
        }

        // Fast exact 1:1 physical crop when the selection lies completely on a single display.
        if overlapping.len() == 1 {
            let (disp, _) = overlapping.remove(0);
            let phys = disp
                .monitor
                .logical_rect_to_local_physical(selection)
                .ok_or(RenderError::InvalidDimensions {
                    width: 0,
                    height: 0,
                })?;
            let cropped = Self::crop_frame(&disp.frame, phys)?;
            return Ok((cropped, disp.monitor.scale_factor));
        }

        // Cross-display selection: assemble slices onto a unified canvas at the highest overlapping scale.
        let out_scale = overlapping
            .iter()
            .map(|(d, _)| d.monitor.scale_factor)
            .fold(1.0_f32, f32::max);
        let out_w = (selection.width * out_scale).round().max(1.0) as u32;
        let out_h = (selection.height * out_scale).round().max(1.0) as u32;
        let mut out = vec![0u8; (out_w * out_h * 4) as usize];

        for (disp, inter) in overlapping {
            let Some(src_rect) = disp.monitor.logical_rect_to_local_physical(inter) else {
                continue;
            };
            let dst_x0 = ((inter.x - selection.x) * out_scale).round().max(0.0) as u32;
            let dst_y0 = ((inter.y - selection.y) * out_scale).round().max(0.0) as u32;
            let dst_w = ((inter.width * out_scale).round().max(1.0) as u32)
                .min(out_w.saturating_sub(dst_x0));
            let dst_h = ((inter.height * out_scale).round().max(1.0) as u32)
                .min(out_h.saturating_sub(dst_y0));

            for dy in 0..dst_h {
                let sy = src_rect.y as u32
                    + ((dy as f32 / dst_h as f32) * src_rect.height as f32)
                        .floor()
                        .min((src_rect.height.saturating_sub(1)) as f32)
                        as u32;
                let src_row = (sy * disp.frame.stride) as usize;
                let dst_row = ((dst_y0 + dy) * out_w * 4) as usize;
                for dx in 0..dst_w {
                    let sx = src_rect.x as u32
                        + ((dx as f32 / dst_w as f32) * src_rect.width as f32)
                            .floor()
                            .min((src_rect.width.saturating_sub(1)) as f32)
                            as u32;
                    let s_off = src_row + (sx * 4) as usize;
                    let d_off = dst_row + ((dst_x0 + dx) * 4) as usize;
                    out[d_off..d_off + 4].copy_from_slice(&disp.frame.pixels[s_off..s_off + 4]);
                }
            }
        }

        Ok((
            BgraFrame {
                width: out_w,
                height: out_h,
                stride: out_w * 4,
                pixels: out.into(),
            },
            out_scale,
        ))
    }

    /// Apply 90-degree clockwise rotation steps and horizontal/vertical flips to a `BgraFrame`.
    pub fn transform_frame(
        frame: &BgraFrame,
        rotation_deg: i16,
        flip_x: bool,
        flip_y: bool,
    ) -> BgraFrame {
        let rot = rotation_deg.rem_euclid(360);
        if rot == 0 && !flip_x && !flip_y {
            return frame.clone();
        }
        let w = frame.width;
        let h = frame.height;
        let (out_w, out_h) = if rot == 90 || rot == 270 {
            (h, w)
        } else {
            (w, h)
        };
        let mut out = vec![0u8; (out_w * out_h * 4) as usize];

        for y in 0..h {
            let src_row = (y * frame.stride) as usize;
            for x in 0..w {
                let sx = if flip_x { w - 1 - x } else { x };
                let sy = if flip_y { h - 1 - y } else { y };
                let (dx, dy) = match rot {
                    90 => (h - 1 - sy, sx),
                    180 => (w - 1 - sx, h - 1 - sy),
                    270 => (sy, w - 1 - sx),
                    _ => (sx, sy),
                };
                let s_off = src_row + (x * 4) as usize;
                let d_off = ((dy * out_w + dx) * 4) as usize;
                out[d_off..d_off + 4].copy_from_slice(&frame.pixels[s_off..s_off + 4]);
            }
        }

        BgraFrame {
            width: out_w,
            height: out_h,
            stride: out_w * 4,
            pixels: out.into(),
        }
    }

    pub fn crop_frame(frame: &BgraFrame, rect: PhysicalRect) -> Result<BgraFrame, RenderError> {
        if rect.is_empty() {
            return Err(RenderError::InvalidDimensions {
                width: rect.width,
                height: rect.height,
            });
        }
        let x0 = rect.x.max(0) as u32;
        let y0 = rect.y.max(0) as u32;
        let max_w = frame.width.saturating_sub(x0);
        let max_h = frame.height.saturating_sub(y0);
        let w = rect.width.min(max_w);
        let h = rect.height.min(max_h);
        if w == 0 || h == 0 {
            return Err(RenderError::InvalidDimensions {
                width: w,
                height: h,
            });
        }

        let mut out = vec![0u8; (w * h * 4) as usize];
        for row in 0..h {
            let src_off = ((y0 + row) * frame.stride + x0 * 4) as usize;
            let dst_off = (row * w * 4) as usize;
            let row_len = (w * 4) as usize;
            out[dst_off..dst_off + row_len]
                .copy_from_slice(&frame.pixels[src_off..src_off + row_len]);
        }

        Ok(BgraFrame {
            width: w,
            height: h,
            stride: w * 4,
            pixels: out.into(),
        })
    }

    /// Render all redaction annotations (`GaussianBlur`, `Mosaic`, `RedactRect`) into a tight
    /// physical bounding region blended smoothly over `base`.
    ///
    /// Shared 1:1 between GPUI live preview (`img(...)`) and `OffscreenCompositor::composite` so
    /// on-screen frosted Gaussian blur / pixelation matches the exported PNG pixel-for-pixel.
    pub fn build_redaction_overlay_region(
        base: &BgraFrame,
        annotations: &[AnnotationItem],
        cache: &mut RedactionFilterCache,
    ) -> Option<(PhysicalRect, BgraFrame)> {
        if base.width == 0 || base.height == 0 {
            return None;
        }
        let bw = base.width as i32;
        let bh = base.height as i32;

        // Compute tight integer union bounding box of every redaction item.
        let mut bx0 = bw;
        let mut by0 = bh;
        let mut bx1 = 0i32;
        let mut by1 = 0i32;
        let mut has_any = false;

        for item in annotations {
            match &item.geometry {
                AnnotationGeometry::GaussianBlur {
                    strokes,
                    brush_radius,
                    ..
                }
                | AnnotationGeometry::Mosaic {
                    strokes,
                    brush_radius,
                    ..
                } => {
                    if strokes.is_empty() {
                        continue;
                    }
                    let pad = brush_radius.max(2.0).ceil() as i32 + 2;
                    for pt in strokes {
                        bx0 = bx0.min(pt.x.floor() as i32 - pad);
                        by0 = by0.min(pt.y.floor() as i32 - pad);
                        bx1 = bx1.max(pt.x.ceil() as i32 + pad);
                        by1 = by1.max(pt.y.ceil() as i32 + pad);
                    }
                    has_any = true;
                }
                AnnotationGeometry::RedactRect { min, max, .. } => {
                    let x0 = min.x.min(max.x).floor() as i32 - 1;
                    let y0 = min.y.min(max.y).floor() as i32 - 1;
                    let x1 = min.x.max(max.x).ceil() as i32 + 1;
                    let y1 = min.y.max(max.y).ceil() as i32 + 1;
                    if x1 <= x0 || y1 <= y0 {
                        continue;
                    }
                    bx0 = bx0.min(x0);
                    by0 = by0.min(y0);
                    bx1 = bx1.max(x1);
                    by1 = by1.max(y1);
                    has_any = true;
                }
                _ => {}
            }
        }

        if !has_any {
            return None;
        }
        bx0 = bx0.clamp(0, bw);
        by0 = by0.clamp(0, bh);
        bx1 = bx1.clamp(0, bw);
        by1 = by1.clamp(0, bh);
        if bx1 <= bx0 || by1 <= by0 {
            return None;
        }

        let rw = (bx1 - bx0) as u32;
        let rh = (by1 - by0) as u32;
        let mut out = vec![0u8; (rw * rh * 4) as usize];

        // Seed tight region directly from `base` so feathered edges blend smoothly with zero dark fringe.
        for row in 0..rh {
            let src_off = ((by0 as u32 + row) * base.stride + (bx0 as u32) * 4) as usize;
            let dst_off = (row * rw * 4) as usize;
            let row_len = (rw * 4) as usize;
            out[dst_off..dst_off + row_len]
                .copy_from_slice(&base.pixels[src_off..src_off + row_len]);
        }

        for item in annotations {
            match &item.geometry {
                AnnotationGeometry::GaussianBlur {
                    strokes,
                    brush_radius,
                    sigma,
                } => {
                    let filtered = cache.get_blur(base, *sigma);
                    let r = brush_radius.max(2.0);
                    let feather = (r * 0.22).clamp(1.2, 2.5);
                    blend_stroke_into_region(
                        &mut out, bx0, by0, rw, rh, filtered, strokes, r, feather,
                    );
                }
                AnnotationGeometry::Mosaic {
                    strokes,
                    brush_radius,
                    block_size,
                } => {
                    let filtered = cache.get_mosaic(base, *block_size);
                    let r = brush_radius.max(2.0);
                    blend_stroke_into_region(&mut out, bx0, by0, rw, rh, filtered, strokes, r, 1.0);
                }
                AnnotationGeometry::RedactRect {
                    min,
                    max,
                    effect,
                    block_size,
                    sigma,
                } => {
                    let filtered = match effect {
                        MosaicEffect::Blur => cache.get_blur(base, *sigma),
                        MosaicEffect::Pixelate => cache.get_mosaic(base, *block_size),
                    };
                    blend_rect_into_region(&mut out, bx0, by0, rw, rh, filtered, *min, *max);
                }
                _ => {}
            }
        }

        Some((
            PhysicalRect::new(bx0, by0, rw, rh),
            BgraFrame {
                width: rw,
                height: rh,
                stride: rw * 4,
                pixels: out.into(),
            },
        ))
    }

    pub fn composite(
        base: &BgraFrame,
        annotations: &[AnnotationItem],
    ) -> Result<BgraFrame, RenderError> {
        let mut pixmap =
            Pixmap::new(base.width, base.height).ok_or(RenderError::PixmapAllocationFailed)?;

        // Load base BGRA pixels into premultiplied RGBA pixmap.
        let dst = pixmap.data_mut();
        for y in 0..base.height as usize {
            let src_row = y * base.stride as usize;
            let dst_row = y * base.width as usize * 4;
            for x in 0..base.width as usize {
                let s = src_row + x * 4;
                let d = dst_row + x * 4;
                let b = base.pixels[s];
                let g = base.pixels[s + 1];
                let r = base.pixels[s + 2];
                let a = base.pixels[s + 3];
                let af = a as f32 / 255.0;
                dst[d] = (r as f32 * af).round() as u8;
                dst[d + 1] = (g as f32 * af).round() as u8;
                dst[d + 2] = (b as f32 * af).round() as u8;
                dst[d + 3] = a;
            }
        }

        // Pass 1: Unified pixel-accurate redaction layer (frosted Gaussian blur & pixelation),
        // identical to GPUI's live preview overlay and rendered underneath vector overlays.
        let mut redaction_cache = RedactionFilterCache::default();
        if let Some((rect, region)) =
            Self::build_redaction_overlay_region(base, annotations, &mut redaction_cache)
        {
            let dst = pixmap.data_mut();
            let pw = base.width as usize;
            let rx0 = rect.x.max(0) as usize;
            let ry0 = rect.y.max(0) as usize;
            for y in 0..region.height as usize {
                let src_row = y * region.stride as usize;
                let dst_row = (ry0 + y) * pw * 4;
                for x in 0..region.width as usize {
                    let s = src_row + x * 4;
                    let d = dst_row + (rx0 + x) * 4;
                    let b = region.pixels[s];
                    let g = region.pixels[s + 1];
                    let r = region.pixels[s + 2];
                    let a = region.pixels[s + 3];
                    let af = a as f32 / 255.0;
                    dst[d] = (r as f32 * af).round() as u8;
                    dst[d + 1] = (g as f32 * af).round() as u8;
                    dst[d + 2] = (b as f32 * af).round() as u8;
                    dst[d + 3] = a;
                }
            }
        }

        // Pass 2: Unified spotlight dimming mask (all spotlight cutouts remain bright together,
        // and annotations drawn afterward stay sharp above the dimmed surround).
        render_spotlights(&mut pixmap, annotations);

        for item in annotations {
            render_annotation(&mut pixmap, item);
        }

        // Convert premultiplied RGBA pixmap back to straight BGRA.
        let mut bgra = vec![0u8; (base.width * base.height * 4) as usize];
        for (src_px, dst_px) in pixmap
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .zip(bgra.as_chunks_mut::<4>().0.iter_mut())
        {
            let a = src_px[3];
            if a == 0 {
                dst_px.copy_from_slice(&[0, 0, 0, 0]);
            } else if a == 255 {
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
                dst_px[3] = 255;
            } else {
                let inv = 255.0 / a as f32;
                dst_px[0] = (src_px[2] as f32 * inv).min(255.0).round() as u8;
                dst_px[1] = (src_px[1] as f32 * inv).min(255.0).round() as u8;
                dst_px[2] = (src_px[0] as f32 * inv).min(255.0).round() as u8;
                dst_px[3] = a;
            }
        }

        Ok(BgraFrame {
            width: base.width,
            height: base.height,
            stride: base.width * 4,
            pixels: bgra.into(),
        })
    }
}

fn build_rounded_rect_path(x0: f32, y0: f32, x1: f32, y1: f32, corner_radius: f32) -> Option<Path> {
    if x1 <= x0 + 0.1 || y1 <= y0 + 0.1 {
        return None;
    }
    if corner_radius < 0.5 {
        return Rect::from_ltrb(x0, y0, x1, y1).map(PathBuilder::from_rect);
    }
    let pts = rounded_rect_points(x0, y0, x1, y1, corner_radius, 8);
    if pts.len() < 3 {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].x, pts[0].y);
    for pt in &pts[1..] {
        pb.line_to(pt.x, pt.y);
    }
    pb.close();
    pb.finish()
}

fn make_paint(color: Rgba8, opacity: f32) -> Paint<'static> {
    let alpha = ((color.a as f32 / 255.0) * opacity).clamp(0.0, 1.0);
    let mut paint = Paint {
        anti_alias: true,
        blend_mode: BlendMode::SourceOver,
        ..Paint::default()
    };
    paint.set_color(Color::from_rgba8(
        color.r,
        color.g,
        color.b,
        (alpha * 255.0).round() as u8,
    ));
    paint
}

fn make_stroke(width: f32, dash: StrokeDash) -> Stroke {
    let sw = width.max(1.0);
    let skia_dash = match dash {
        StrokeDash::Solid => None,
        StrokeDash::Dashed => {
            SkiaStrokeDash::new(vec![(sw * 3.0).max(6.0), (sw * 2.0).max(4.0)], 0.0)
        }
    };
    Stroke {
        width: sw,
        line_cap: if dash == StrokeDash::Dashed {
            LineCap::Butt
        } else {
            LineCap::Round
        },
        line_join: LineJoin::Round,
        dash: skia_dash,
        ..Stroke::default()
    }
}

/// Dim every pixel outside the union of `AnnotationGeometry::Spotlight` rounded rects.
fn render_spotlights(pixmap: &mut Pixmap, annotations: &[AnnotationItem]) {
    let mut cutouts: Vec<(f32, f32, f32, f32, f32)> = Vec::new();
    let mut mask_color = Rgba8::rgb(24, 24, 27);
    let mut mask_opacity = 0.58_f32;

    for item in annotations {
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
                cutouts.push((x0, y0, x1, y1, corner_radius.max(0.0)));
                mask_color = item.style.color;
                mask_opacity = item.style.opacity.clamp(0.05, 0.95);
            }
        }
    }
    if cutouts.is_empty() {
        return;
    }

    let w = pixmap.width();
    let h = pixmap.height();
    let src_a = ((mask_color.a as f32 / 255.0) * mask_opacity).clamp(0.0, 0.95);
    let inv_a = 1.0 - src_a;
    let sr = mask_color.r as f32 * src_a;
    let sg = mask_color.g as f32 * src_a;
    let sb = mask_color.b as f32 * src_a;
    let dst = pixmap.data_mut();

    for y in 0..h {
        let py = y as f32 + 0.5;
        let row = (y * w * 4) as usize;
        for x in 0..w {
            let px = x as f32 + 0.5;
            if cutouts
                .iter()
                .any(|&(x0, y0, x1, y1, r)| point_in_rounded_rect(px, py, x0, y0, x1, y1, r))
            {
                continue;
            }
            let off = row + (x * 4) as usize;
            // Both `dst` and `(sr, sg, sb, src_a)` are premultiplied RGBA.
            dst[off] = (sr + dst[off] as f32 * inv_a).min(255.0).round() as u8;
            dst[off + 1] = (sg + dst[off + 1] as f32 * inv_a).min(255.0).round() as u8;
            dst[off + 2] = (sb + dst[off + 2] as f32 * inv_a).min(255.0).round() as u8;
            dst[off + 3] = ((src_a * 255.0) + dst[off + 3] as f32 * inv_a)
                .min(255.0)
                .round() as u8;
        }
    }

    // Crisp subtle inner highlight ring on each cutout so spotlights stay legible on dark themes.
    let rim_paint = make_paint(Rgba8::rgb(244, 244, 245), 0.35);
    let rim_stroke = make_stroke(1.5, StrokeDash::Solid);
    for (x0, y0, x1, y1, r) in cutouts {
        if let Some(path) = build_rounded_rect_path(x0, y0, x1, y1, r) {
            pixmap.stroke_path(&path, &rim_paint, &rim_stroke, Transform::identity(), None);
        }
    }
}

fn render_annotation(pixmap: &mut Pixmap, item: &AnnotationItem) {
    let alpha = ((item.style.color.a as f32 / 255.0) * item.style.opacity).clamp(0.0, 1.0);
    let paint = make_paint(item.style.color, item.style.opacity);
    let fill_paint = make_paint(item.style.effective_fill_color(), item.style.opacity);
    let stroke = make_stroke(item.style.stroke_width, item.style.stroke_dash);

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
            let r = corner_radius.max(0.0);

            if item.style.has_fill()
                && let Some(path) = build_rounded_rect_path(x0, y0, x1, y1, r)
            {
                pixmap.fill_path(
                    &path,
                    &fill_paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
            if item.style.has_stroke()
                && let Some((ax0, ay0, ax1, ay1, ar)) = adjusted_rect_for_align(
                    x0,
                    y0,
                    x1,
                    y1,
                    r,
                    item.style.stroke_width,
                    item.style.stroke_align,
                )
                && let Some(path) = build_rounded_rect_path(ax0, ay0, ax1, ay1, ar)
            {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        AnnotationGeometry::Ellipse { center, radii } => {
            let rx = radii.x.abs();
            let ry = radii.y.abs();
            if item.style.has_fill()
                && let Some(rect) =
                    Rect::from_ltrb(center.x - rx, center.y - ry, center.x + rx, center.y + ry)
                && let Some(path) = PathBuilder::from_oval(rect)
            {
                pixmap.fill_path(
                    &path,
                    &fill_paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
            if item.style.has_stroke()
                && let Some(adj) = adjusted_ellipse_for_align(
                    *radii,
                    item.style.stroke_width,
                    item.style.stroke_align,
                )
                && let Some(rect) = Rect::from_ltrb(
                    center.x - adj.x,
                    center.y - adj.y,
                    center.x + adj.x,
                    center.y + adj.y,
                )
                && let Some(path) = PathBuilder::from_oval(rect)
            {
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        AnnotationGeometry::Polyline { points } => {
            if points.len() >= 2 {
                let mut pb = PathBuilder::new();
                pb.move_to(points[0].x, points[0].y);
                for pt in &points[1..] {
                    pb.line_to(pt.x, pt.y);
                }
                if let Some(path) = pb.finish() {
                    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                }
            }
        }
        AnnotationGeometry::Arrow {
            start,
            end,
            head_size,
        } => match item.style.arrow_style {
            ArrowStyle::Tapered => {
                if let Some(poly) =
                    compute_tapered_arrow_polygon(*start, *end, item.style.stroke_width, *head_size)
                {
                    let mut pb = PathBuilder::new();
                    pb.move_to(poly[0].x, poly[0].y);
                    for pt in &poly[1..] {
                        pb.line_to(pt.x, pt.y);
                    }
                    pb.close();
                    if let Some(path) = pb.finish() {
                        pixmap.fill_path(
                            &path,
                            &paint,
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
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
                    let mut shaft = PathBuilder::new();
                    shaft.move_to(shaft_start.x, shaft_start.y);
                    shaft.line_to(shaft_end.x, shaft_end.y);
                    if let Some(path) = shaft.finish() {
                        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                    }
                }
                if let Some([tip, left, right]) = compute_arrow_head(*start, *end, *head_size) {
                    let mut head = PathBuilder::new();
                    head.move_to(tip.x, tip.y);
                    head.line_to(left.x, left.y);
                    head.line_to(right.x, right.y);
                    head.close();
                    if let Some(path) = head.finish() {
                        pixmap.fill_path(
                            &path,
                            &paint,
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    }
                }
                if item.style.arrow_style == ArrowStyle::Double
                    && let Some([tip, left, right]) = compute_arrow_head(*end, *start, *head_size)
                {
                    let mut head = PathBuilder::new();
                    head.move_to(tip.x, tip.y);
                    head.line_to(left.x, left.y);
                    head.line_to(right.x, right.y);
                    head.close();
                    if let Some(path) = head.finish() {
                        pixmap.fill_path(
                            &path,
                            &paint,
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    }
                }
            }
        },
        AnnotationGeometry::Freehand {
            points,
            is_highlighter,
        } => {
            if points.len() >= 2 {
                let draw_stroke = make_stroke(
                    if *is_highlighter {
                        item.style.stroke_width.max(4.0)
                    } else {
                        item.style.stroke_width
                    },
                    StrokeDash::Solid,
                );
                let mut pb = PathBuilder::new();
                pb.move_to(points[0].pos.x, points[0].pos.y);
                for pt in &points[1..] {
                    pb.line_to(pt.pos.x, pt.pos.y);
                }
                if let Some(path) = pb.finish() {
                    pixmap.stroke_path(&path, &paint, &draw_stroke, Transform::identity(), None);
                }
            }
        }
        AnnotationGeometry::Spotlight { .. } => {
            // Rendered in the unified pass (`render_spotlights`) before foreground overlays.
        }
        AnnotationGeometry::Mosaic { .. }
        | AnnotationGeometry::GaussianBlur { .. }
        | AnnotationGeometry::RedactRect { .. } => {
            // Rendered in the unified pixel-accurate redaction pass before vector overlays.
        }
        AnnotationGeometry::Text {
            origin,
            content,
            bold,
            ..
        } => {
            render_text_svg(
                pixmap,
                *origin,
                content,
                item.style.font_size.max(10.0),
                item.style.color,
                item.style.fill_color,
                alpha,
                *bold || item.style.text_bold,
                item.style.text_italic,
                item.style.text_bg,
            );
        }
        AnnotationGeometry::StepNumber {
            center,
            number,
            radius,
        } => {
            render_step_number_svg(
                pixmap,
                *center,
                *number,
                radius.max(10.0),
                item.style.color.r,
                item.style.color.g,
                item.style.color.b,
                alpha,
            );
        }
        AnnotationGeometry::AnnotationEraser { .. } => {}
    }
}

/// Blend a smooth capsule-distance brush stroke from `filtered` into an opaque BGRA sub-region
/// using a continuous `smoothstep` feathered coverage mask (zero scalloped dab seams).
#[allow(clippy::too_many_arguments)]
fn blend_stroke_into_region(
    out: &mut [u8],
    rx0: i32,
    ry0: i32,
    rw: u32,
    rh: u32,
    filtered: &BgraFrame,
    strokes: &[Vec2],
    radius: f32,
    feather: f32,
) {
    if strokes.is_empty() || rw == 0 || rh == 0 {
        return;
    }
    let rx1 = rx0 + rw as i32;
    let ry1 = ry0 + rh as i32;
    let pad = radius.ceil() as i32 + 1;

    let mut ix0 = rx1;
    let mut iy0 = ry1;
    let mut ix1 = rx0;
    let mut iy1 = ry0;
    for pt in strokes {
        ix0 = ix0.min(pt.x.floor() as i32 - pad);
        iy0 = iy0.min(pt.y.floor() as i32 - pad);
        ix1 = ix1.max(pt.x.ceil() as i32 + pad);
        iy1 = iy1.max(pt.y.ceil() as i32 + pad);
    }
    ix0 = ix0.clamp(rx0, rx1);
    iy0 = iy0.clamp(ry0, ry1);
    ix1 = ix1.clamp(rx0, rx1);
    iy1 = iy1.clamp(ry0, ry1);
    if ix1 <= ix0 || iy1 <= iy0 {
        return;
    }

    let lw = (ix1 - ix0) as usize;
    let lh = (iy1 - iy0) as usize;
    let mut cov = vec![0.0_f32; lw * lh];
    let inner_r = (radius - feather).max(0.0);
    let inv_feather = if feather > 1e-3 { 1.0 / feather } else { 0.0 };

    let mut stamp_segment = |a: Vec2, b: Vec2| {
        let abx = b.x - a.x;
        let aby = b.y - a.y;
        let ab_len_sq = abx * abx + aby * aby;
        let sx0 = (a.x.min(b.x) - radius - 1.0).floor() as i32;
        let sy0 = (a.y.min(b.y) - radius - 1.0).floor() as i32;
        let sx1 = (a.x.max(b.x) + radius + 1.0).ceil() as i32;
        let sy1 = (a.y.max(b.y) + radius + 1.0).ceil() as i32;
        let cx0 = sx0.clamp(ix0, ix1);
        let cy0 = sy0.clamp(iy0, iy1);
        let cx1 = sx1.clamp(ix0, ix1);
        let cy1 = sy1.clamp(iy0, iy1);
        let r_sq = radius * radius;

        for y in cy0..cy1 {
            let py = y as f32 + 0.5;
            let row = (y - iy0) as usize * lw;
            for x in cx0..cx1 {
                let px = x as f32 + 0.5;
                let dist_sq = if ab_len_sq < 1e-4 {
                    let dx = px - a.x;
                    let dy = py - a.y;
                    dx * dx + dy * dy
                } else {
                    let t = (((px - a.x) * abx + (py - a.y) * aby) / ab_len_sq).clamp(0.0, 1.0);
                    let dx = px - (a.x + abx * t);
                    let dy = py - (a.y + aby * t);
                    dx * dx + dy * dy
                };
                if dist_sq >= r_sq {
                    continue;
                }
                let dist = dist_sq.sqrt();
                let alpha = if dist <= inner_r || inv_feather == 0.0 {
                    1.0
                } else {
                    let t = ((radius - dist) * inv_feather).clamp(0.0, 1.0);
                    t * t * (3.0 - 2.0 * t)
                };
                let slot = &mut cov[row + (x - ix0) as usize];
                if alpha > *slot {
                    *slot = alpha;
                }
            }
        }
    };

    if strokes.len() == 1 {
        stamp_segment(strokes[0], strokes[0]);
    } else {
        for seg in strokes.windows(2) {
            stamp_segment(seg[0], seg[1]);
        }
    }

    for y in iy0..iy1 {
        let cov_row = (y - iy0) as usize * lw;
        let src_row = (y as u32 * filtered.stride) as usize;
        let dst_row = ((y - ry0) as u32 * rw * 4) as usize;
        for x in ix0..ix1 {
            let alpha = cov[cov_row + (x - ix0) as usize];
            if alpha <= 0.001 {
                continue;
            }
            let s = src_row + (x as usize) * 4;
            let d = dst_row + ((x - rx0) as usize) * 4;
            if alpha >= 0.999 {
                out[d..d + 4].copy_from_slice(&filtered.pixels[s..s + 4]);
            } else {
                let inv = 1.0 - alpha;
                for c in 0..4 {
                    let blended = out[d + c] as f32 * inv + filtered.pixels[s + c] as f32 * alpha;
                    out[d + c] = blended.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

/// Blend an axis-aligned rectangular redaction from `filtered` into an opaque BGRA sub-region
/// with exact sub-pixel edge coverage.
#[allow(clippy::too_many_arguments)]
fn blend_rect_into_region(
    out: &mut [u8],
    rx0: i32,
    ry0: i32,
    rw: u32,
    rh: u32,
    filtered: &BgraFrame,
    min: Vec2,
    max: Vec2,
) {
    let x0 = min.x.min(max.x);
    let y0 = min.y.min(max.y);
    let x1 = min.x.max(max.x);
    let y1 = min.y.max(max.y);
    if x1 - x0 < 0.5 || y1 - y0 < 0.5 {
        return;
    }
    let rx1 = rx0 + rw as i32;
    let ry1 = ry0 + rh as i32;
    let cx0 = (x0.floor() as i32).clamp(rx0, rx1);
    let cy0 = (y0.floor() as i32).clamp(ry0, ry1);
    let cx1 = (x1.ceil() as i32).clamp(rx0, rx1);
    let cy1 = (y1.ceil() as i32).clamp(ry0, ry1);

    for y in cy0..cy1 {
        let py0 = y as f32;
        let py1 = py0 + 1.0;
        let cov_y = (py1.min(y1) - py0.max(y0)).clamp(0.0, 1.0);
        if cov_y <= 0.001 {
            continue;
        }
        let src_row = (y as u32 * filtered.stride) as usize;
        let dst_row = ((y - ry0) as u32 * rw * 4) as usize;
        for x in cx0..cx1 {
            let px0 = x as f32;
            let px1 = px0 + 1.0;
            let cov_x = (px1.min(x1) - px0.max(x0)).clamp(0.0, 1.0);
            let alpha = cov_x * cov_y;
            if alpha <= 0.001 {
                continue;
            }
            let s = src_row + (x as usize) * 4;
            let d = dst_row + ((x - rx0) as usize) * 4;
            if alpha >= 0.999 {
                out[d..d + 4].copy_from_slice(&filtered.pixels[s..s + 4]);
            } else {
                let inv = 1.0 - alpha;
                for c in 0..4 {
                    let blended = out[d + c] as f32 * inv + filtered.pixels[s + c] as f32 * alpha;
                    out[d + c] = blended.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_text_svg(
    pixmap: &mut Pixmap,
    origin: Vec2,
    content: &str,
    font_size: f32,
    color: Rgba8,
    bg_color: Rgba8,
    opacity: f32,
    bold: bool,
    italic: bool,
    text_bg: TextBackground,
) {
    let line_height = font_size * 1.35;
    let weight = if bold { "700" } else { "500" };
    let font_style = if italic { "italic" } else { "normal" };
    let pad_x = if text_bg != TextBackground::None {
        (font_size * 0.45).max(7.0)
    } else {
        0.0
    };
    let pad_y = if text_bg != TextBackground::None {
        (font_size * 0.22).max(4.0)
    } else {
        0.0
    };
    let border = if text_bg == TextBackground::Bordered {
        2.0
    } else {
        0.0
    };

    let mut body = String::new();
    let lines: Vec<&str> = content.split('\n').collect();
    if text_bg != TextBackground::None && !lines.is_empty() {
        let max_line_w = lines
            .iter()
            .map(|l| estimate_text_line_width(l, font_size, bold))
            .fold(font_size * 1.0, f32::max);
        let box_w = max_line_w + (pad_x + border) * 2.0;
        let box_h = lines.len() as f32 * line_height + (pad_y + border) * 2.0;
        let rx = (font_size * 0.32).clamp(4.0, 12.0);
        match text_bg {
            TextBackground::Filled => {
                body.push_str(&format!(
                    r#"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="{:.1}" ry="{:.1}" fill="rgb({},{},{})" fill-opacity="{:.3}" />"#,
                    origin.x, origin.y, box_w, box_h, rx, rx, bg_color.r, bg_color.g, bg_color.b, opacity
                ));
            }
            TextBackground::Bordered => {
                body.push_str(&format!(
                    r#"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="{:.1}" ry="{:.1}" fill="rgb({},{},{})" fill-opacity="{:.3}" stroke="rgb({},{},{})" stroke-opacity="{:.3}" stroke-width="2" />"#,
                    origin.x + 1.0,
                    origin.y + 1.0,
                    (box_w - 2.0).max(1.0),
                    (box_h - 2.0).max(1.0),
                    rx,
                    rx,
                    bg_color.r,
                    bg_color.g,
                    bg_color.b,
                    (opacity * 0.88).clamp(0.0, 1.0),
                    color.r,
                    color.g,
                    color.b,
                    opacity,
                ));
            }
            TextBackground::None => {}
        }
    }

    for (idx, line) in lines.into_iter().enumerate() {
        let escaped = xml_escape(line);
        let x = origin.x + pad_x + border;
        let y = origin.y + pad_y + border + font_size + idx as f32 * line_height;
        body.push_str(&format!(
            r#"<text x="{:.1}" y="{:.1}" font-family="PingFang SC, Hiragino Sans GB, Microsoft YaHei, Segoe UI, Helvetica Neue, Arial, sans-serif" font-size="{:.1}" font-weight="{}" font-style="{}" fill="rgb({},{},{})" fill-opacity="{:.3}">{}</text>"#,
            x, y, font_size, weight, font_style, color.r, color.g, color.b, opacity, escaped
        ));
    }

    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}">{}</svg>"#,
        pixmap.width(),
        pixmap.height(),
        body
    );

    let options = usvg::Options {
        fontdb: Arc::clone(system_fontdb()),
        ..usvg::Options::default()
    };
    if let Ok(tree) = usvg::Tree::from_str(&svg, &options) {
        let mut pixmap_mut = pixmap.as_mut();
        resvg::render(&tree, Transform::identity(), &mut pixmap_mut);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_step_number_svg(
    pixmap: &mut Pixmap,
    center: Vec2,
    number: u32,
    radius: f32,
    r: u8,
    g: u8,
    b: u8,
    opacity: f32,
) {
    let font_size = step_badge_font_size(radius, number);
    // `PinPasteDigits` has exact digit geometric vertical center at +0.365 em above baseline.
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}">
            <circle cx="{cx:.1}" cy="{cy:.1}" r="{rad:.1}" fill="rgb({r},{g},{b})" fill-opacity="{op:.3}" stroke="white" stroke-width="{sw:.1}" />
            <text x="{cx:.1}" y="{ty:.2}" text-anchor="middle" font-family="{fam}" font-size="{fs:.2}" font-weight="700" fill="white" fill-opacity="{op:.3}">{num}</text>
        </svg>"#,
        w = pixmap.width(),
        h = pixmap.height(),
        cx = center.x,
        cy = center.y,
        rad = radius,
        r = r,
        g = g,
        b = b,
        op = opacity,
        sw = (radius * 0.14).max(1.5),
        ty = center.y + font_size * 0.365,
        fam = STEP_BADGE_FONT_FAMILY,
        fs = font_size,
        num = number,
    );
    let options = usvg::Options {
        fontdb: Arc::clone(system_fontdb()),
        ..usvg::Options::default()
    };
    if let Ok(tree) = usvg::Tree::from_str(&svg, &options) {
        let mut pixmap_mut = pixmap.as_mut();
        resvg::render(&tree, Transform::identity(), &mut pixmap_mut);
    }
}

fn xml_escape(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinpaste_core::annotation::{AnnotationId, AnnotationStyle};
    use pinpaste_core::color::Rgba8;

    #[test]
    fn composites_filled_rect_onto_frame() {
        let base = BgraFrame::from_rgba(16, 16, &[0, 0, 0, 255].repeat(16 * 16));
        let item = AnnotationItem {
            id: AnnotationId(1),
            style: AnnotationStyle {
                color: Rgba8::rgb(255, 0, 0),
                filled: true,
                ..Default::default()
            },
            geometry: AnnotationGeometry::Rect {
                min: Vec2::new(4.0, 4.0),
                max: Vec2::new(12.0, 12.0),
                corner_radius: 0.0,
            },
            z_index: 0,
        };
        let out = OffscreenCompositor::composite(&base, &[item]).unwrap();
        assert_eq!(out.pixel_at(8, 8), Some(Rgba8::rgb(255, 0, 0)));
        assert_eq!(out.pixel_at(1, 1), Some(Rgba8::rgb(0, 0, 0)));
    }

    #[test]
    fn composites_mosaic_and_blur_strokes() {
        // Checkerboard base so mosaic/blur visibly modifies pixels under stroke
        let mut rgba = Vec::with_capacity(32 * 32 * 4);
        for y in 0..32 {
            for x in 0..32 {
                if (x + y) % 2 == 0 {
                    rgba.extend_from_slice(&[255, 255, 255, 255]);
                } else {
                    rgba.extend_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
        let base = BgraFrame::from_rgba(32, 32, &rgba);
        let mosaic_item = AnnotationItem {
            id: AnnotationId(1),
            style: AnnotationStyle::default(),
            geometry: AnnotationGeometry::Mosaic {
                strokes: vec![Vec2::new(8.0, 8.0), Vec2::new(12.0, 8.0)],
                brush_radius: 6.0,
                block_size: 4,
            },
            z_index: 0,
        };
        let blur_item = AnnotationItem {
            id: AnnotationId(2),
            style: AnnotationStyle::default(),
            geometry: AnnotationGeometry::GaussianBlur {
                strokes: vec![Vec2::new(24.0, 24.0)],
                brush_radius: 5.0,
                sigma: 3.0,
            },
            z_index: 1,
        };
        let out = OffscreenCompositor::composite(&base, &[mosaic_item, blur_item]).unwrap();
        // Averaged checkerboard pixel under mosaic should be mid-gray (~127), not pure 0 or 255
        let m_px = out.pixel_at(8, 8).unwrap();
        assert!(
            m_px.r > 80 && m_px.r < 180,
            "expected mid-gray mosaic pixel, got {m_px:?}"
        );
        // Smooth Gaussian blur over checkerboard also averages cleanly to mid-gray
        let b_px = out.pixel_at(24, 24).unwrap();
        assert!(
            b_px.r > 80 && b_px.r < 180,
            "expected mid-gray blurred pixel, got {b_px:?}"
        );
        // Untouched corner stays original black
        assert_eq!(out.pixel_at(0, 31), Some(Rgba8::rgb(0, 0, 0)));

        // RedactRect (Blur) + live overlay region match composite 1:1
        let rect_item = AnnotationItem {
            id: AnnotationId(3),
            style: AnnotationStyle::default(),
            geometry: AnnotationGeometry::RedactRect {
                min: Vec2::new(4.0, 18.0),
                max: Vec2::new(16.0, 28.0),
                effect: MosaicEffect::Blur,
                block_size: 5,
                sigma: 3.5,
            },
            z_index: 2,
        };
        let mut cache = RedactionFilterCache::default();
        let (ov_rect, ov_frame) = OffscreenCompositor::build_redaction_overlay_region(
            &base,
            std::slice::from_ref(&rect_item),
            &mut cache,
        )
        .expect("overlay region");
        let comp = OffscreenCompositor::composite(&base, &[rect_item]).unwrap();
        for dy in 0..ov_frame.height {
            for dx in 0..ov_frame.width {
                assert_eq!(
                    ov_frame.pixel_at(dx, dy),
                    comp.pixel_at(ov_rect.x as u32 + dx, ov_rect.y as u32 + dy),
                    "live overlay and composite must match bit-for-bit at ({dx},{dy})"
                );
            }
        }
    }

    #[test]
    fn composites_text_annotation_onto_frame() {
        let base = BgraFrame::from_rgba(160, 60, &[0, 0, 0, 255].repeat(160 * 60));
        let text_item = AnnotationItem {
            id: AnnotationId(1),
            style: AnnotationStyle {
                color: Rgba8::rgb(255, 255, 0),
                font_size: 24.0,
                ..Default::default()
            },
            geometry: AnnotationGeometry::Text {
                origin: Vec2::new(10.0, 10.0),
                content: "PinPaste 标注".into(),
                max_width: None,
                bold: true,
            },
            z_index: 0,
        };
        let out = OffscreenCompositor::composite(&base, &[text_item]).unwrap();
        // Verify at least some yellow glyph pixels were drawn onto the black canvas
        let lit_pixels = (0..60)
            .flat_map(|y| (0..160).map(move |x| (x, y)))
            .filter(|&(x, y)| out.pixel_at(x, y).is_some_and(|c| c.r > 100 && c.g > 100))
            .count();
        assert!(
            lit_pixels > 20,
            "expected rendered glyph pixels, got {lit_pixels}"
        );
    }

    #[test]
    fn crops_across_stacked_dual_monitors() {
        use pinpaste_core::geometry::{DisplayId, MonitorInfo};

        let top_mon = MonitorInfo {
            id: DisplayId(1),
            name: "Top4K".into(),
            is_primary: true,
            logical_bounds: LogicalRect::new(0.0, 0.0, 100.0, 60.0),
            physical_bounds: PhysicalRect::new(0, 0, 100, 60),
            scale_factor: 1.0,
        };
        let bottom_mon = MonitorInfo {
            id: DisplayId(2),
            name: "BottomFHD".into(),
            is_primary: false,
            logical_bounds: LogicalRect::new(20.0, 60.0, 60.0, 40.0),
            physical_bounds: PhysicalRect::new(20, 60, 60, 40),
            scale_factor: 1.0,
        };

        let top_disp = CapturedDisplay {
            monitor: top_mon,
            frame: BgraFrame::from_rgba(100, 60, &[255, 0, 0, 255].repeat(100 * 60)),
            mosaic_cache: None,
            blur_cache: None,
        };
        let bottom_disp = CapturedDisplay {
            monitor: bottom_mon,
            frame: BgraFrame::from_rgba(60, 40, &[0, 0, 255, 255].repeat(60 * 40)),
            mosaic_cache: None,
            blur_cache: None,
        };

        let sel = LogicalRect::new(30.0, 50.0, 20.0, 20.0);
        let (out, scale) =
            OffscreenCompositor::crop_displays(&[&top_disp, &bottom_disp], sel).unwrap();
        assert_eq!(scale, 1.0);
        assert_eq!((out.width, out.height), (20, 20));
        assert_eq!(out.pixel_at(5, 5), Some(Rgba8::rgb(255, 0, 0)));
        assert_eq!(out.pixel_at(5, 15), Some(Rgba8::rgb(0, 0, 255)));
    }

    #[test]
    fn rotates_and_flips_frame() {
        let frame = BgraFrame::from_rgba(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255]);
        let rotated = OffscreenCompositor::transform_frame(&frame, 90, false, false);
        assert_eq!((rotated.width, rotated.height), (1, 2));
        assert_eq!(rotated.pixel_at(0, 0), Some(Rgba8::rgb(255, 0, 0)));
        assert_eq!(rotated.pixel_at(0, 1), Some(Rgba8::rgb(0, 0, 255)));

        let flipped = OffscreenCompositor::transform_frame(&frame, 0, true, false);
        assert_eq!(flipped.pixel_at(0, 0), Some(Rgba8::rgb(0, 0, 255)));
        assert_eq!(flipped.pixel_at(1, 0), Some(Rgba8::rgb(255, 0, 0)));
    }

    #[test]
    fn composites_step_number_badge_onto_frame() {
        let base = BgraFrame::from_rgba(80, 80, &[255, 255, 255, 255].repeat(80 * 80));
        let badge = AnnotationItem {
            id: AnnotationId(1),
            style: AnnotationStyle {
                color: Rgba8::rgb(239, 68, 68),
                ..Default::default()
            },
            geometry: AnnotationGeometry::StepNumber {
                center: Vec2::new(40.0, 40.0),
                number: 1,
                radius: 16.0,
            },
            z_index: 0,
        };
        let out = OffscreenCompositor::composite(&base, &[badge]).unwrap();
        let red_pixels = (0..80u32)
            .flat_map(|y| (0..80u32).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                out.pixel_at(x, y)
                    .is_some_and(|c| c.r > 200 && c.g < 100 && c.b < 100)
            })
            .count();
        assert!(
            red_pixels > 100,
            "step number badge should render visible circle"
        );
    }

    #[test]
    fn composites_stroke_align_dual_color_dashed_arrows_text_bg_and_spotlight() {
        use pinpaste_core::annotation::{ShapeFillMode, StrokeAlign};

        // 1. Inside vs Outside stroke alignment on black canvas
        let black = BgraFrame::from_rgba(80, 80, &[0, 0, 0, 255].repeat(80 * 80));
        let mut inside_style = AnnotationStyle {
            color: Rgba8::rgb(255, 0, 0),
            fill_color: Rgba8::rgb(0, 0, 255),
            stroke_width: 6.0,
            stroke_align: StrokeAlign::Inside,
            ..Default::default()
        };
        inside_style.set_fill_mode(ShapeFillMode::StrokeAndFill);
        let inside_rect = AnnotationItem {
            id: AnnotationId(1),
            style: inside_style,
            geometry: AnnotationGeometry::Rect {
                min: Vec2::new(20.0, 20.0),
                max: Vec2::new(60.0, 60.0),
                corner_radius: 4.0,
            },
            z_index: 0,
        };
        let out_in = OffscreenCompositor::composite(&black, &[inside_rect]).unwrap();
        // Outside (18, 40) stays black because stroke is strictly Inside!
        assert_eq!(out_in.pixel_at(17, 40), Some(Rgba8::rgb(0, 0, 0)));
        // Just inside left edge (22, 40) is Red stroke
        assert_eq!(out_in.pixel_at(22, 40), Some(Rgba8::rgb(255, 0, 0)));
        // Center (40, 40) is Blue independent fill color
        assert_eq!(out_in.pixel_at(40, 40), Some(Rgba8::rgb(0, 0, 255)));

        // Outside stroke extends outward to x=16 while keeping (22, 40) untouched
        let outside_rect = AnnotationItem {
            id: AnnotationId(2),
            style: AnnotationStyle {
                color: Rgba8::rgb(0, 255, 0),
                stroke_width: 6.0,
                stroke_align: StrokeAlign::Outside,
                ..Default::default()
            },
            geometry: AnnotationGeometry::Rect {
                min: Vec2::new(20.0, 20.0),
                max: Vec2::new(60.0, 60.0),
                corner_radius: 0.0,
            },
            z_index: 0,
        };
        let out_out = OffscreenCompositor::composite(&black, &[outside_rect]).unwrap();
        assert_eq!(out_out.pixel_at(17, 40), Some(Rgba8::rgb(0, 255, 0)));
        assert_eq!(out_out.pixel_at(22, 40), Some(Rgba8::rgb(0, 0, 0)));

        // 2. Spotlight dims surrounding white pixels while keeping cutout pure white
        let white = BgraFrame::from_rgba(80, 80, &[255, 255, 255, 255].repeat(80 * 80));
        let spotlight = AnnotationItem {
            id: AnnotationId(3),
            style: AnnotationStyle {
                color: Rgba8::rgb(0, 0, 0),
                opacity: 0.6,
                ..Default::default()
            },
            geometry: AnnotationGeometry::Spotlight {
                min: Vec2::new(25.0, 25.0),
                max: Vec2::new(55.0, 55.0),
                corner_radius: 6.0,
            },
            z_index: 0,
        };
        let out_sp = OffscreenCompositor::composite(&white, &[spotlight]).unwrap();
        assert_eq!(out_sp.pixel_at(40, 40), Some(Rgba8::rgb(255, 255, 255)));
        let outside_px = out_sp.pixel_at(5, 5).unwrap();
        assert!(
            outside_px.r < 130,
            "expected dimmed pixel outside spotlight, got {outside_px:?}"
        );

        // 3. Tapered arrow & double dashed arrow & text with filled pill background
        let tapered = AnnotationItem {
            id: AnnotationId(4),
            style: AnnotationStyle {
                color: Rgba8::rgb(255, 100, 0),
                stroke_width: 4.0,
                arrow_style: ArrowStyle::Tapered,
                ..Default::default()
            },
            geometry: AnnotationGeometry::Arrow {
                start: Vec2::new(10.0, 40.0),
                end: Vec2::new(70.0, 40.0),
                head_size: 16.0,
            },
            z_index: 0,
        };
        let out_arr = OffscreenCompositor::composite(&black, &[tapered]).unwrap();
        assert!(out_arr.pixel_at(60, 40).is_some_and(|c| c.r > 200));

        let text_bg = AnnotationItem {
            id: AnnotationId(5),
            style: AnnotationStyle {
                color: Rgba8::rgb(255, 255, 255),
                fill_color: Rgba8::rgb(239, 68, 68),
                font_size: 18.0,
                text_bold: true,
                text_italic: true,
                text_bg: TextBackground::Filled,
                ..Default::default()
            },
            geometry: AnnotationGeometry::Text {
                origin: Vec2::new(8.0, 12.0),
                content: "Pro".into(),
                max_width: None,
                bold: true,
            },
            z_index: 0,
        };
        let out_txt = OffscreenCompositor::composite(&black, &[text_bg]).unwrap();
        let red_bg_pixels = (0..80u32)
            .flat_map(|y| (0..80u32).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                out_txt
                    .pixel_at(x, y)
                    .is_some_and(|c| c.r > 200 && c.g < 100 && c.b < 100)
            })
            .count();
        assert!(
            red_bg_pixels > 100,
            "expected filled red pill behind text, got {red_bg_pixels}"
        );
    }
}
