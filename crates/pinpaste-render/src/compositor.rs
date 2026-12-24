use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};

use pinpaste_core::annotation::{
    AnnotationGeometry, AnnotationItem, ArrowStyle, MosaicEffect, STEP_BADGE_FONT_BYTES,
    STEP_BADGE_FONT_FAMILY, StrokeDash, TextBackground, TextEffect, compute_arrow_head,
    compute_tapered_arrow_polygon, decorative_ellipse_borders_scaled,
    decorative_rect_borders_scaled, estimate_text_line_width, inv_rotate_vec2,
    point_in_rounded_rect, rotate_vec2, rounded_rect_points, step_badge_digit_color,
    step_badge_font_size, text_annotation_box, text_annotation_box_scaled,
};
use pinpaste_core::color::Rgba8;
use pinpaste_core::geometry::{LogicalPoint, LogicalRect, PhysicalRect, Vec2};
use pinpaste_core::snip::{BgraFrame, CapturedDisplay};
use rayon::prelude::*;
use tiny_skia::{
    BlendMode, Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapMut,
    Rect, Stroke, StrokeDash as SkiaStrokeDash, Transform,
};

use crate::RenderError;
use crate::filters::{
    gaussian_blur_alpha_1ch, generate_gaussian_blur_subregion, generate_mosaic_subregion,
};

/// Tile side (in physical pixels) used for on-demand 1:1 redaction filtering and sparse GPU tiles.
/// Each `128x128` BGRA tile is 64 KB (fitting comfortably in CPU L1/L2 cache and uploading to
/// Metal in microseconds), and `128` is divisible by `4` so `128 / scale` is exact across standard DPIs.
pub const REDACTION_TILE_SIZE: u32 = 128;

fn redaction_tile_bounds(crop: PhysicalRect, tx: u16, ty: u16) -> PhysicalRect {
    let x0 = tx as u32 * REDACTION_TILE_SIZE;
    let y0 = ty as u32 * REDACTION_TILE_SIZE;
    let tw = REDACTION_TILE_SIZE.min(crop.width.saturating_sub(x0));
    let th = REDACTION_TILE_SIZE.min(crop.height.saturating_sub(y0));
    PhysicalRect::new(x0 as i32, y0 as i32, tw, th)
}

fn tile_span_for_rect(rect: PhysicalRect, max_w: u32, max_h: u32) -> Option<(u16, u16, u16, u16)> {
    if rect.is_empty() || max_w == 0 || max_h == 0 {
        return None;
    }
    let x0 = rect.x.clamp(0, max_w as i32) as u32;
    let y0 = rect.y.clamp(0, max_h as i32) as u32;
    let x1 = (rect.x + rect.width as i32).clamp(0, max_w as i32) as u32;
    let y1 = (rect.y + rect.height as i32).clamp(0, max_h as i32) as u32;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let tx0 = (x0 / REDACTION_TILE_SIZE) as u16;
    let ty0 = (y0 / REDACTION_TILE_SIZE) as u16;
    let tx1 = ((x1 - 1) / REDACTION_TILE_SIZE) as u16;
    let ty1 = ((y1 - 1) / REDACTION_TILE_SIZE) as u16;
    Some((tx0, ty0, tx1, ty1))
}

fn tile_coords((tx0, ty0, tx1, ty1): (u16, u16, u16, u16)) -> impl Iterator<Item = TileCoord> {
    (ty0..=ty1).flat_map(move |ty| (tx0..=tx1).map(move |tx| (tx, ty)))
}

fn for_each_tile<T: Send>(tiles: &mut [T], blend: impl Fn(&mut T) + Sync + Send) {
    if tiles.len() >= PARALLEL_MIN_WORK {
        tiles.par_iter_mut().for_each(blend);
    } else {
        tiles.iter_mut().for_each(blend);
    }
}

type TileCoord = (u16, u16);

/// The filter one redaction shows, rounded the way tiles are keyed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TileFilter {
    /// Sigma in tenths of a pixel.
    Blur(u32),
    /// Block side in pixels.
    Mosaic(u32),
}

impl TileFilter {
    fn blur(sigma: f32) -> Self {
        Self::Blur((sigma.clamp(0.5, 48.0) * 10.0).round() as u32)
    }

    fn mosaic(block_size: u32) -> Self {
        Self::Mosaic(block_size.max(2))
    }

    fn of(item: &AnnotationItem) -> Option<Self> {
        match item.geometry {
            AnnotationGeometry::GaussianBlur { sigma, .. } => Some(Self::blur(sigma)),
            AnnotationGeometry::Mosaic { block_size, .. } => Some(Self::mosaic(block_size)),
            AnnotationGeometry::RedactRect {
                effect,
                block_size,
                sigma,
                ..
            } => Some(match effect {
                MosaicEffect::Blur => Self::blur(sigma),
                MosaicEffect::Pixelate => Self::mosaic(block_size),
            }),
            _ => None,
        }
    }

    fn render(self, source: &BgraFrame, crop: PhysicalRect, sub: PhysicalRect) -> Vec<u8> {
        match self {
            Self::Blur(tenths) => {
                generate_gaussian_blur_subregion(source, crop, sub, tenths as f32 / 10.0)
            }
            Self::Mosaic(block) => generate_mosaic_subregion(source, crop, sub, block),
        }
    }
}

/// Columns and rows of neighboring tiles filtered in one go. They share the pixels a blur reads
/// around them. Larger blocks share more, smaller ones spread better over the cores.
const FILTER_BLOCK_TILES: (u16, u16) = (3, 3);

/// Below this many tiles or stamped segments, waking other cores costs more than it saves.
const PARALLEL_MIN_WORK: usize = 24;

/// On-demand `128x128` tile filter cache producing 100% bit-for-bit identical pixels to filtering
/// the full frame, without ever filtering untouched 4K regions.
#[derive(Default)]
pub struct RedactionFilterCache {
    source_key: Option<(usize, u32, u32, u32, PhysicalRect)>,
    blur: FilteredTiles,
    mosaic: FilteredTiles,
}

#[derive(Default)]
struct FilteredTiles {
    filter: Option<TileFilter>,
    tiles: HashMap<TileCoord, Box<[u8]>>,
}

impl RedactionFilterCache {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Filter the tiles of `coords` that are missing, on all cores when there are several,
    /// and return the tiles of that filter.
    fn prepare(
        &mut self,
        source: &BgraFrame,
        crop: PhysicalRect,
        filter: TileFilter,
        coords: impl IntoIterator<Item = TileCoord>,
    ) -> &HashMap<TileCoord, Box<[u8]>> {
        let key = (
            source.pixels.as_ptr() as usize,
            source.width,
            source.height,
            source.stride,
            crop,
        );
        if self.source_key != Some(key) {
            self.clear();
            self.source_key = Some(key);
        }
        let cached = match filter {
            TileFilter::Blur(_) => &mut self.blur,
            TileFilter::Mosaic(_) => &mut self.mosaic,
        };
        if cached.filter != Some(filter) {
            cached.filter = Some(filter);
            cached.tiles.clear();
        }

        let mut missing: Vec<TileCoord> = coords
            .into_iter()
            .filter(|coord| !cached.tiles.contains_key(coord))
            .collect();
        let block = |&(tx, ty): &TileCoord| (ty / FILTER_BLOCK_TILES.1, tx / FILTER_BLOCK_TILES.0);
        missing.sort_unstable_by_key(|coord| (block(coord), *coord));
        missing.dedup();
        let blocks: Vec<&[TileCoord]> = missing.chunk_by(|a, b| block(a) == block(b)).collect();
        let render = |coords: &&[TileCoord]| -> Vec<(TileCoord, Box<[u8]>)> {
            let bounds = |coord: &TileCoord| redaction_tile_bounds(crop, coord.0, coord.1);
            let area = coords
                .iter()
                .map(bounds)
                .reduce(union_physical_rect)
                .unwrap();
            let pixels = filter.render(source, crop, area);
            let cut = |coord: &TileCoord| {
                let tile = bounds(coord);
                let left = (tile.x - area.x) as usize * 4;
                let rows = pixels.chunks_exact(area.width as usize * 4);
                let mut cut = Vec::with_capacity((tile.width * tile.height * 4) as usize);
                for row in rows
                    .skip((tile.y - area.y) as usize)
                    .take(tile.height as usize)
                {
                    cut.extend_from_slice(&row[left..left + tile.width as usize * 4]);
                }
                (*coord, cut.into_boxed_slice())
            };
            coords.iter().map(cut).collect()
        };
        if blocks.len() > 1 {
            let rendered: Vec<_> = blocks.par_iter().map(render).collect();
            cached.tiles.extend(rendered.into_iter().flatten());
        } else {
            cached.tiles.extend(blocks.iter().flat_map(render));
        }
        &cached.tiles
    }
}

/// Sparse `128x128` BGRA tile with a monotonic `generation` counter for O(1) dirty GPU uploads.
#[derive(Debug, Clone)]
pub struct RedactionTile {
    pub rect: PhysicalRect,
    pub pixels: Vec<u8>,
    pub generation: u64,
}

#[derive(Debug, Clone)]
pub struct DraftRedactionTile {
    pub rect: PhysicalRect,
    /// Squared distance of every pixel from the brush stroke, empty for a rectangle.
    dist_sq: Vec<f32>,
    clip_sig: u64,
    pub pixels: Vec<u8>,
    pub generation: u64,
}

#[derive(Default)]
struct DraftAccumulator {
    is_incremental_brush: bool,
    is_incremental_rect: bool,
    style_key: u64,
    committed_epoch: u64,
    processed: Vec<Vec2>,
    item_sig: u64,
    bounds: Option<PhysicalRect>,
    tiles: HashMap<(u16, u16), DraftRedactionTile>,
}

impl DraftAccumulator {
    fn clear(&mut self) {
        self.is_incremental_brush = false;
        self.is_incremental_rect = false;
        self.style_key = 0;
        self.committed_epoch = 0;
        self.processed.clear();
        self.item_sig = 0;
        self.bounds = None;
        self.tiles.clear();
    }
}

fn copy_crop_subregion_from_source(
    source: &BgraFrame,
    crop: PhysicalRect,
    sub: PhysicalRect,
) -> Vec<u8> {
    let tw = sub.width as usize;
    let th = sub.height as usize;
    let row_bytes = tw * 4;
    let mut dst = Vec::with_capacity(row_bytes * th);
    let sx0 = (crop.x + sub.x).max(0) as usize * 4;
    let sy0 = (crop.y + sub.y).max(0) as usize;
    let src_stride = source.stride as usize;
    for ly in 0..th {
        let s = (sy0 + ly) * src_stride + sx0;
        dst.extend_from_slice(&source.pixels[s..s + row_bytes]);
    }
    dst
}

/// Persistent O(1)-incremental sparse-tiled redaction canvas backing GPUI live preview.
///
/// - Never allocates full-screen 4K `crop_frame` or `committed_pixels` buffers (33 MB -> ~64 KB/tile).
/// - Filters `128x128` tiles lazily on first touch (`< 0.1ms` vs `686ms` full-4K Gaussian blur).
/// - Incrementally stamps ONLY the single newly appended brush segment (`~40x40` px) on each
///   pointer move while remaining 100% bit-for-bit identical to one-shot `OffscreenCompositor` export.
#[derive(Default)]
pub struct IncrementalRedactionCanvas {
    source_key: Option<(usize, u32, u32, u32, PhysicalRect)>,
    next_gen: u64,
    committed_epoch: u64,
    committed_hashes: Vec<u64>,
    committed_bounds: Option<PhysicalRect>,
    committed_tiles: HashMap<(u16, u16), RedactionTile>,
    draft: DraftAccumulator,
}

impl IncrementalRedactionCanvas {
    pub fn clear(&mut self) {
        self.source_key = None;
        self.committed_hashes.clear();
        self.committed_bounds = None;
        self.committed_tiles.clear();
        self.draft.clear();
    }

    pub fn committed_bounds(&self) -> Option<PhysicalRect> {
        self.committed_bounds
            .filter(|_| !self.committed_tiles.is_empty())
    }

    pub fn committed_tiles(&self) -> &HashMap<(u16, u16), RedactionTile> {
        &self.committed_tiles
    }

    pub fn draft_tiles(&self) -> &HashMap<(u16, u16), DraftRedactionTile> {
        &self.draft.tiles
    }

    pub fn clear_draft(&mut self) {
        self.draft.clear();
    }

    /// Fast O(1)-per-item signature check without allocating or scaling `AnnotationItem`s.
    pub fn committed_matches(
        &self,
        source: &BgraFrame,
        crop: PhysicalRect,
        hashes: &[u64],
    ) -> bool {
        let key = (
            source.pixels.as_ptr() as usize,
            source.width,
            source.height,
            source.stride,
            crop,
        );
        self.source_key == Some(key) && self.committed_hashes == hashes
    }

    fn alloc_gen(&mut self) -> u64 {
        self.next_gen = self.next_gen.wrapping_add(1).max(1);
        self.next_gen
    }

    /// Synchronize sparse `128x128` committed redaction tiles directly from `(source, crop)`.
    /// Returns `true` iff the committed layer changed.
    pub fn sync_committed_in_crop(
        &mut self,
        source: &BgraFrame,
        crop: PhysicalRect,
        committed: &[AnnotationItem],
        cache: &mut RedactionFilterCache,
    ) -> bool {
        let key = (
            source.pixels.as_ptr() as usize,
            source.width,
            source.height,
            source.stride,
            crop,
        );
        let redactions: Vec<&AnnotationItem> =
            committed.iter().filter(|i| i.is_redaction()).collect();
        let hashes: Vec<u64> = redactions
            .iter()
            .copied()
            .map(hash_redaction_item)
            .collect();
        let same_target = self.source_key == Some(key);

        if same_target && hashes == self.committed_hashes {
            return false;
        }

        let can_append = same_target
            && hashes.len() > self.committed_hashes.len()
            && hashes[..self.committed_hashes.len()] == self.committed_hashes[..];

        // On mouse-up the last preview may be one or more samples behind the release.
        // Finish that stroke against the same base, then transfer the sparse tiles in place.
        let promote = can_append
            && hashes.len() == self.committed_hashes.len() + 1
            && redactions.last().is_some_and(|item| {
                item.rotation_rad.abs() <= 1e-5
                    && if matches!(item.geometry, AnnotationGeometry::RedactRect { .. }) {
                        self.draft.is_incremental_rect
                    } else {
                        self.draft.is_incremental_brush
                    }
            });
        if promote {
            self.update_draft_in_crop(source, crop, redactions[self.committed_hashes.len()], cache);
            for (coord, tile) in self.draft.tiles.drain() {
                if tile.generation != 0 {
                    self.committed_tiles.insert(
                        coord,
                        RedactionTile {
                            rect: tile.rect,
                            pixels: tile.pixels,
                            generation: tile.generation,
                        },
                    );
                }
            }
            if let Some(bounds) = self.draft.bounds {
                self.committed_bounds = Some(
                    self.committed_bounds
                        .map_or(bounds, |prev| union_physical_rect(prev, bounds)),
                );
            }
        }
        self.committed_epoch = self.committed_epoch.wrapping_add(1).max(1);
        self.draft.clear();
        if can_append {
            let start = self.committed_hashes.len() + usize::from(promote);
            for item in &redactions[start..] {
                self.blend_committed_item(source, crop, item, cache);
            }
            self.committed_hashes = hashes;
            return true;
        }

        self.source_key = Some(key);
        self.committed_hashes = hashes;
        self.committed_bounds = None;
        self.committed_tiles.clear();

        if redactions.is_empty() || crop.is_empty() {
            return true;
        }

        for item in redactions {
            self.blend_committed_item(source, crop, item, cache);
        }
        true
    }

    /// Convenience wrapper when `base` is already cropped to `(0, 0, base.width, base.height)`.
    pub fn sync_committed(
        &mut self,
        base: &BgraFrame,
        committed: &[AnnotationItem],
        cache: &mut RedactionFilterCache,
    ) -> bool {
        let full = PhysicalRect::new(0, 0, base.width, base.height);
        self.sync_committed_in_crop(base, full, committed, cache)
    }

    fn blend_committed_item(
        &mut self,
        source: &BgraFrame,
        crop: PhysicalRect,
        item: &AnnotationItem,
        cache: &mut RedactionFilterCache,
    ) {
        let Some(item_rect) = redaction_item_bounds(item, crop.width, crop.height) else {
            return;
        };
        let Some(span) = tile_span_for_rect(item_rect, crop.width, crop.height) else {
            return;
        };
        let Some(filter) = TileFilter::of(item) else {
            return;
        };
        let strokes = redaction_strokes(item);
        let r = redaction_brush_radius(item);
        // A thin diagonal stroke may have a screen-sized bounding box. Reject untouched
        // tiles before filtering, copying pixels or allocating coverage.
        let touches = |coord: &TileCoord| {
            if strokes.len() < 2 {
                return true;
            }
            let rect = redaction_tile_bounds(crop, coord.0, coord.1);
            let x = rect.x as f32;
            let y = rect.y as f32;
            strokes.windows(2).any(|seg| {
                let [a, b] = [seg[0], seg[1]];
                a.x.max(b.x) + r > x
                    && a.y.max(b.y) + r > y
                    && a.x.min(b.x) - r < x + rect.width as f32
                    && a.y.min(b.y) - r < y + rect.height as f32
            })
        };
        let coords: Vec<TileCoord> = tile_coords(span).filter(touches).collect();
        let filtered = cache.prepare(source, crop, filter, coords.iter().copied());
        let mut tiles: Vec<(TileCoord, Option<RedactionTile>)> = coords
            .into_iter()
            .map(|coord| (coord, self.committed_tiles.remove(&coord)))
            .collect();
        for_each_tile(&mut tiles, |(coord, tile)| {
            let tile = tile.get_or_insert_with(|| {
                let rect = redaction_tile_bounds(crop, coord.0, coord.1);
                RedactionTile {
                    rect,
                    pixels: copy_crop_subregion_from_source(source, crop, rect),
                    generation: 0,
                }
            });
            let filtered = &filtered[coord];
            blend_redaction_item_into_tile(&mut tile.pixels, tile.rect, filtered, item, &strokes);
        });
        for (coord, tile) in tiles {
            let Some(mut tile) = tile else { continue };
            tile.generation = self.alloc_gen();
            self.committed_tiles.insert(coord, tile);
        }

        self.committed_bounds = Some(match self.committed_bounds {
            Some(prev) => union_physical_rect(prev, item_rect),
            None => item_rect,
        });
    }

    /// Incrementally update the active draft redaction inside `(source, crop)` in O(1) time per
    /// newly appended brush segment. Returns `true` if any draft tile changed.
    pub fn update_draft_in_crop(
        &mut self,
        source: &BgraFrame,
        crop: PhysicalRect,
        draft: &AnnotationItem,
        cache: &mut RedactionFilterCache,
    ) -> bool {
        let key = (
            source.pixels.as_ptr() as usize,
            source.width,
            source.height,
            source.stride,
            crop,
        );
        if self.source_key != Some(key) {
            self.source_key = Some(key);
            self.committed_hashes.clear();
            self.committed_bounds = None;
            self.committed_tiles.clear();
            self.committed_epoch = self.committed_epoch.wrapping_add(1).max(1);
            self.draft.clear();
        }
        if crop.is_empty() {
            self.draft.clear();
            return false;
        }

        // Fast O(1) incremental path for unrotated live brush strokes (Blur or Pixelate).
        if draft.rotation_rad.abs() <= 1e-5 {
            let brush = match &draft.geometry {
                AnnotationGeometry::GaussianBlur { strokes, .. }
                | AnnotationGeometry::Mosaic { strokes, .. } => {
                    TileFilter::of(draft).map(|filter| (strokes.as_slice(), filter))
                }
                _ => None,
            };

            if let Some((strokes, filter)) = brush {
                let radius = redaction_brush_radius(draft);
                if strokes.is_empty() {
                    let had = !self.draft.tiles.is_empty();
                    self.draft.clear();
                    return had;
                }
                let mut h = DefaultHasher::new();
                std::mem::discriminant(&filter).hash(&mut h);
                let (TileFilter::Blur(param) | TileFilter::Mosaic(param)) = filter;
                param.hash(&mut h);
                radius.to_bits().hash(&mut h);
                let style_key = h.finish();

                let can_continue = self.draft.is_incremental_brush
                    && self.draft.style_key == style_key
                    && self.draft.committed_epoch == self.committed_epoch
                    && !self.draft.processed.is_empty()
                    && strokes.starts_with(&self.draft.processed);

                if can_continue && strokes.len() == self.draft.processed.len() {
                    return false;
                }

                if !can_continue {
                    self.draft.clear();
                    self.draft.is_incremental_brush = true;
                    self.draft.style_key = style_key;
                    self.draft.committed_epoch = self.committed_epoch;
                }
                let start_idx = self.draft.processed.len();

                let changed = self.stamp_draft_brush(
                    source,
                    crop,
                    &strokes[start_idx.saturating_sub(1)..],
                    radius,
                    brush_feather(filter, radius),
                    filter,
                    cache,
                ) || !can_continue;

                self.draft
                    .processed
                    .extend_from_slice(&strokes[start_idx..]);
                self.draft.bounds = redaction_item_bounds(draft, crop.width, crop.height);
                return changed;
            }
        }

        // Incremental diffing path for unrotated `RedactRect` drag preview: preserves 100% of
        // unchanged interior `128x128` tiles & their GPU `generation` IDs across drag frames so
        // only newly entered/exited or partial border tiles re-blend or upload to Metal!
        if draft.rotation_rad.abs() <= 1e-5
            && let AnnotationGeometry::RedactRect {
                min,
                max,
                effect,
                block_size,
                sigma,
            } = &draft.geometry
        {
            let sig = hash_redaction_item(draft) ^ self.committed_epoch.rotate_left(17);
            if self.draft.is_incremental_rect && self.draft.item_sig == sig {
                return false;
            }
            let mut sh = DefaultHasher::new();
            (*effect == MosaicEffect::Blur).hash(&mut sh);
            block_size.hash(&mut sh);
            ((sigma.clamp(0.5, 48.0) * 10.0).round() as u32).hash(&mut sh);
            let rect_style = sh.finish();

            if !self.draft.is_incremental_rect
                || self.draft.style_key != rect_style
                || self.draft.committed_epoch != self.committed_epoch
            {
                self.draft.clear();
                self.draft.is_incremental_rect = true;
                self.draft.style_key = rect_style;
                self.draft.committed_epoch = self.committed_epoch;
            }
            self.draft.item_sig = sig;

            let Some(item_rect) = redaction_item_bounds(draft, crop.width, crop.height) else {
                let had = !self.draft.tiles.is_empty();
                self.draft.tiles.clear();
                self.draft.bounds = None;
                return had;
            };
            let Some((tx0, ty0, tx1, ty1)) = tile_span_for_rect(item_rect, crop.width, crop.height)
            else {
                let had = !self.draft.tiles.is_empty();
                self.draft.tiles.clear();
                self.draft.bounds = None;
                return had;
            };
            self.draft.bounds = Some(item_rect);

            let prev_len = self.draft.tiles.len();
            self.draft
                .tiles
                .retain(|&(tx, ty), _| tx >= tx0 && tx <= tx1 && ty >= ty0 && ty <= ty1);
            let mut any_changed = self.draft.tiles.len() != prev_len;

            let x0 = min.x.min(max.x);
            let y0 = min.y.min(max.y);
            let x1 = min.x.max(max.x);
            let y1 = min.y.max(max.y);

            let mut stale = Vec::new();
            for coord in tile_coords((tx0, ty0, tx1, ty1)) {
                let sub = redaction_tile_bounds(crop, coord.0, coord.1);
                let sx0 = sub.x as f32;
                let sy0 = sub.y as f32;
                let sx1 = (sub.x + sub.width as i32) as f32;
                let sy1 = (sub.y + sub.height as i32) as f32;
                let mut th = DefaultHasher::new();
                x0.clamp(sx0, sx1).to_bits().hash(&mut th);
                y0.clamp(sy0, sy1).to_bits().hash(&mut th);
                x1.clamp(sx0, sx1).to_bits().hash(&mut th);
                y1.clamp(sy0, sy1).to_bits().hash(&mut th);
                let clip_sig = th.finish().max(1);
                if self
                    .draft
                    .tiles
                    .get(&coord)
                    .is_none_or(|t| t.clip_sig != clip_sig || t.rect != sub)
                {
                    stale.push((coord, clip_sig));
                }
            }
            any_changed |= !stale.is_empty();
            self.blend_draft_tiles(source, crop, draft, stale, cache);
            return any_changed;
        }

        // Fallback path for rotated redaction strokes/rects: still strictly tiled!
        let sig = hash_redaction_item(draft) ^ self.committed_epoch.rotate_left(17);
        if !self.draft.is_incremental_brush
            && !self.draft.is_incremental_rect
            && self.draft.item_sig == sig
        {
            return false;
        }
        self.draft.clear();
        self.draft.item_sig = sig;
        self.draft.committed_epoch = self.committed_epoch;

        let Some(item_rect) = redaction_item_bounds(draft, crop.width, crop.height) else {
            return true;
        };
        let Some(span) = tile_span_for_rect(item_rect, crop.width, crop.height) else {
            return true;
        };
        self.draft.bounds = Some(item_rect);

        let all = tile_coords(span).map(|coord| (coord, 0)).collect();
        self.blend_draft_tiles(source, crop, draft, all, cache);
        true
    }

    fn base_pixels(&self, source: &BgraFrame, crop: PhysicalRect, coord: TileCoord) -> Vec<u8> {
        match self.committed_tiles.get(&coord) {
            Some(tile) => tile.pixels.clone(),
            None => copy_crop_subregion_from_source(
                source,
                crop,
                redaction_tile_bounds(crop, coord.0, coord.1),
            ),
        }
    }

    /// Draw the whole `draft` again in the given tiles, over what is committed there.
    fn blend_draft_tiles(
        &mut self,
        source: &BgraFrame,
        crop: PhysicalRect,
        draft: &AnnotationItem,
        tiles: Vec<(TileCoord, u64)>,
        cache: &mut RedactionFilterCache,
    ) {
        let Some(filter) = TileFilter::of(draft) else {
            return;
        };
        let filtered = cache.prepare(source, crop, filter, tiles.iter().map(|&(coord, _)| coord));
        let strokes = redaction_strokes(draft);
        let mut work: Vec<(TileCoord, u64, Vec<u8>)> = tiles
            .into_iter()
            .map(|(coord, clip_sig)| (coord, clip_sig, Vec::new()))
            .collect();
        let this = &*self;
        for_each_tile(&mut work, |(coord, _, pixels)| {
            *pixels = this.base_pixels(source, crop, *coord);
            let rect = redaction_tile_bounds(crop, coord.0, coord.1);
            blend_redaction_item_into_tile(pixels, rect, &filtered[coord], draft, &strokes);
        });
        for (coord, clip_sig, pixels) in work {
            let generation = self.alloc_gen();
            self.draft.tiles.insert(
                coord,
                DraftRedactionTile {
                    rect: redaction_tile_bounds(crop, coord.0, coord.1),
                    dist_sq: Vec::new(),
                    clip_sig,
                    pixels,
                    generation,
                },
            );
        }
    }

    /// Stamp the segments between `points` onto the brush draft. A tile only depends on its own
    /// segments, so a long stroke that has to be drawn again is spread over the cores.
    #[allow(clippy::too_many_arguments)]
    fn stamp_draft_brush(
        &mut self,
        source: &BgraFrame,
        crop: PhysicalRect,
        points: &[Vec2],
        radius: f32,
        feather: f32,
        filter: TileFilter,
        cache: &mut RedactionFilterCache,
    ) -> bool {
        struct Work {
            coord: TileCoord,
            tile: Option<DraftRedactionTile>,
            segments: Vec<BrushSegment>,
            modified: bool,
        }

        let mut segments: HashMap<TileCoord, Vec<BrushSegment>> = HashMap::new();
        let mut stamps = 0;
        for segment in BrushSegment::all(points, radius) {
            let Some(span) = segment.tile_span(crop) else {
                continue;
            };
            for coord in tile_coords(span) {
                segments.entry(coord).or_default().push(segment);
                stamps += 1;
            }
        }

        let filtered = cache.prepare(source, crop, filter, segments.keys().copied());
        let mut work: Vec<Work> = segments
            .into_iter()
            .map(|(coord, segments)| Work {
                coord,
                tile: self.draft.tiles.remove(&coord),
                segments,
                modified: false,
            })
            .collect();
        let this = &*self;
        let edge = BrushEdge::new(radius, feather);
        let stamp = |work: &mut Work| {
            let tile = work.tile.get_or_insert_with(|| {
                let rect = redaction_tile_bounds(crop, work.coord.0, work.coord.1);
                DraftRedactionTile {
                    rect,
                    dist_sq: vec![f32::INFINITY; (rect.width * rect.height) as usize],
                    clip_sig: 0,
                    pixels: this.base_pixels(source, crop, work.coord),
                    generation: 0,
                }
            });
            let filtered = filtered[&work.coord].as_chunks::<4>().0;
            let committed = this.committed_tiles.get(&work.coord);
            let committed = committed.map(|t| t.pixels.as_chunks::<4>().0);
            let rect = tile.rect;
            let base = |i: usize| {
                if let Some(committed) = committed {
                    return committed[i];
                }
                let x = crop.x.max(0) as usize + rect.x as usize + i % rect.width as usize;
                let y = crop.y.max(0) as usize + rect.y as usize + i / rect.width as usize;
                let s = y * source.stride as usize + x * 4;
                source.pixels[s..s + 4].try_into().unwrap()
            };
            let pixels = tile.pixels.as_chunks_mut::<4>().0;
            stamp_segments(
                &mut tile.dist_sq,
                rect,
                &work.segments,
                edge,
                |i, coverage| {
                    pixels[i] = mix_filtered(base(i), filtered[i], coverage);
                    work.modified = true;
                },
            );
        };
        if stamps >= PARALLEL_MIN_WORK && work.len() > 1 {
            work.par_iter_mut().for_each(stamp);
        } else {
            work.iter_mut().for_each(stamp);
        }

        let mut any_modified = false;
        for work in work {
            let Some(mut tile) = work.tile else { continue };
            if work.modified {
                tile.generation = self.alloc_gen();
                any_modified = true;
            }
            self.draft.tiles.insert(work.coord, tile);
        }
        any_modified
    }

    /// Assemble the tight committed overlay region (used by `PinWindowView` where arbitrary smooth
    /// wheel zoom requires a single seamless texture).
    pub fn extract_committed_region_in_crop(
        &self,
        source: &BgraFrame,
        crop: PhysicalRect,
    ) -> Option<(PhysicalRect, BgraFrame)> {
        let rect = self.committed_bounds?;
        if rect.is_empty() || self.committed_tiles.is_empty() {
            return None;
        }
        Some((
            rect,
            stitch_tiles_into_region(source, crop, rect, |coord| {
                self.committed_tiles
                    .get(&coord)
                    .map(|t| t.pixels.as_slice())
            }),
        ))
    }

    pub fn extract_committed_region(&self, base: &BgraFrame) -> Option<(PhysicalRect, BgraFrame)> {
        self.extract_committed_region_in_crop(
            base,
            PhysicalRect::new(0, 0, base.width, base.height),
        )
    }

    /// Update and extract the tight active draft bounding region (used by `PinWindowView` & benchmarks).
    pub fn render_draft_region_in_crop(
        &mut self,
        source: &BgraFrame,
        crop: PhysicalRect,
        draft: &AnnotationItem,
        cache: &mut RedactionFilterCache,
    ) -> Option<(PhysicalRect, BgraFrame)> {
        self.update_draft_in_crop(source, crop, draft, cache);
        let rect = self.draft.bounds?;
        if rect.is_empty() || self.draft.tiles.is_empty() {
            return None;
        }
        Some((
            rect,
            stitch_tiles_into_region(source, crop, rect, |coord| {
                self.draft
                    .tiles
                    .get(&coord)
                    .map(|t| t.pixels.as_slice())
                    .or_else(|| {
                        self.committed_tiles
                            .get(&coord)
                            .map(|t| t.pixels.as_slice())
                    })
            }),
        ))
    }

    pub fn render_draft_region(
        &mut self,
        base: &BgraFrame,
        draft: &AnnotationItem,
        cache: &mut RedactionFilterCache,
    ) -> Option<(PhysicalRect, BgraFrame)> {
        self.render_draft_region_in_crop(
            base,
            PhysicalRect::new(0, 0, base.width, base.height),
            draft,
            cache,
        )
    }
}

fn stitch_tiles_into_region<'a>(
    source: &'a BgraFrame,
    crop: PhysicalRect,
    rect: PhysicalRect,
    tile_lookup: impl Fn((u16, u16)) -> Option<&'a [u8]>,
) -> BgraFrame {
    let rw = rect.width;
    let rh = rect.height;
    let mut out = copy_crop_subregion_from_source(source, crop, rect);

    if let Some((tx0, ty0, tx1, ty1)) = tile_span_for_rect(rect, crop.width, crop.height) {
        let dst_stride = (rw * 4) as usize;
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let Some(tile_px) = tile_lookup((tx, ty)) else {
                    continue;
                };
                let t_rect = redaction_tile_bounds(crop, tx, ty);
                let Some(inter) = intersect_physical_rect(rect, t_rect) else {
                    continue;
                };
                let tile_stride = (t_rect.width * 4) as usize;
                let copy_bytes = (inter.width * 4) as usize;
                let tx_off = ((inter.x - t_rect.x) as usize) * 4;
                let dx_off = ((inter.x - rect.x) as usize) * 4;
                for row in 0..inter.height as usize {
                    let s = ((inter.y - t_rect.y) as usize + row) * tile_stride + tx_off;
                    let d = ((inter.y - rect.y) as usize + row) * dst_stride + dx_off;
                    out[d..d + copy_bytes].copy_from_slice(&tile_px[s..s + copy_bytes]);
                }
            }
        }
    }

    BgraFrame {
        width: rw,
        height: rh,
        stride: rw * 4,
        pixels: out.into(),
    }
}

fn intersect_physical_rect(a: PhysicalRect, b: PhysicalRect) -> Option<PhysicalRect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = (a.x + a.width as i32).min(b.x + b.width as i32);
    let y1 = (a.y + a.height as i32).min(b.y + b.height as i32);
    if x1 <= x0 || y1 <= y0 {
        None
    } else {
        Some(PhysicalRect::new(
            x0,
            y0,
            (x1 - x0) as u32,
            (y1 - y0) as u32,
        ))
    }
}

fn union_physical_rect(a: PhysicalRect, b: PhysicalRect) -> PhysicalRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    let x1 = (a.x + a.width as i32).max(b.x + b.width as i32);
    let y1 = (a.y + a.height as i32).max(b.y + b.height as i32);
    PhysicalRect::new(x0, y0, (x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32)
}

fn hash_redaction_item(item: &AnnotationItem) -> u64 {
    let mut h = DefaultHasher::new();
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

fn redaction_item_bounds(item: &AnnotationItem, base_w: u32, base_h: u32) -> Option<PhysicalRect> {
    if base_w == 0 || base_h == 0 {
        return None;
    }
    let bw = base_w as i32;
    let bh = base_h as i32;
    let (mut x0, mut y0, mut x1, mut y1) = match &item.geometry {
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
                return None;
            }
            let pad = brush_radius.max(2.0).ceil() as i32 + 2;
            let (mut mn_x, mut mn_y, mut mx_x, mut mx_y) = (bw, bh, 0, 0);
            if item.rotation_rad.abs() > 1e-5
                && let Some(pivot) = item.pivot()
            {
                for &pt in strokes {
                    let rp = rotate_vec2(pt, pivot, item.rotation_rad);
                    mn_x = mn_x.min(rp.x.floor() as i32 - pad);
                    mn_y = mn_y.min(rp.y.floor() as i32 - pad);
                    mx_x = mx_x.max(rp.x.ceil() as i32 + pad);
                    mx_y = mx_y.max(rp.y.ceil() as i32 + pad);
                }
            } else {
                for pt in strokes {
                    mn_x = mn_x.min(pt.x.floor() as i32 - pad);
                    mn_y = mn_y.min(pt.y.floor() as i32 - pad);
                    mx_x = mx_x.max(pt.x.ceil() as i32 + pad);
                    mx_y = mx_y.max(pt.y.ceil() as i32 + pad);
                }
            }
            (mn_x, mn_y, mx_x, mx_y)
        }
        AnnotationGeometry::RedactRect { min, max, .. } => {
            if item.rotation_rad.abs() > 1e-5
                && let Some(corners) = item.oriented_corners(1.0)
            {
                let mn_x = corners
                    .iter()
                    .map(|c| c.x)
                    .fold(f32::INFINITY, f32::min)
                    .floor() as i32;
                let mn_y = corners
                    .iter()
                    .map(|c| c.y)
                    .fold(f32::INFINITY, f32::min)
                    .floor() as i32;
                let mx_x = corners
                    .iter()
                    .map(|c| c.x)
                    .fold(f32::NEG_INFINITY, f32::max)
                    .ceil() as i32;
                let mx_y = corners
                    .iter()
                    .map(|c| c.y)
                    .fold(f32::NEG_INFINITY, f32::max)
                    .ceil() as i32;
                (mn_x, mn_y, mx_x, mx_y)
            } else {
                (
                    min.x.min(max.x).floor() as i32 - 1,
                    min.y.min(max.y).floor() as i32 - 1,
                    min.x.max(max.x).ceil() as i32 + 1,
                    min.y.max(max.y).ceil() as i32 + 1,
                )
            }
        }
        _ => return None,
    };
    x0 = x0.clamp(0, bw);
    y0 = y0.clamp(0, bh);
    x1 = x1.clamp(0, bw);
    y1 = y1.clamp(0, bh);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(PhysicalRect::new(
        x0,
        y0,
        (x1 - x0) as u32,
        (y1 - y0) as u32,
    ))
}

fn redaction_brush_radius(item: &AnnotationItem) -> f32 {
    match item.geometry {
        AnnotationGeometry::GaussianBlur { brush_radius, .. }
        | AnnotationGeometry::Mosaic { brush_radius, .. } => brush_radius.max(2.0),
        _ => 0.0,
    }
}

fn brush_feather(filter: TileFilter, radius: f32) -> f32 {
    match filter {
        TileFilter::Blur(_) => (radius * 0.22).clamp(1.2, 2.5),
        TileFilter::Mosaic(_) => 1.0,
    }
}

/// The points of a brush redaction where they show on screen. Empty for a rectangle.
fn redaction_strokes(item: &AnnotationItem) -> Cow<'_, [Vec2]> {
    let (AnnotationGeometry::GaussianBlur { strokes, .. }
    | AnnotationGeometry::Mosaic { strokes, .. }) = &item.geometry
    else {
        return Cow::Borrowed(&[]);
    };
    match item.pivot() {
        Some(pivot) if item.rotation_rad.abs() > 1e-5 => strokes
            .iter()
            .map(|&p| rotate_vec2(p, pivot, item.rotation_rad))
            .collect(),
        _ => Cow::Borrowed(strokes),
    }
}

/// How much a brush covers a pixel, by the distance of the pixel from the stroke.
#[derive(Clone, Copy)]
struct BrushEdge {
    radius: f32,
    inner: f32,
    inv_feather: f32,
}

impl BrushEdge {
    fn new(radius: f32, feather: f32) -> Self {
        Self {
            radius,
            inner: (radius - feather).max(0.0),
            inv_feather: if feather > 1e-3 { 1.0 / feather } else { 0.0 },
        }
    }

    fn coverage(self, dist_sq: f32) -> f32 {
        if dist_sq >= self.radius * self.radius {
            return 0.0;
        }
        let dist = dist_sq.sqrt();
        if dist <= self.inner || self.inv_feather == 0.0 {
            return 1.0;
        }
        let t = ((self.radius - dist) * self.inv_feather).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }
}

/// One capsule of a brush stroke and the pixels it can reach.
#[derive(Clone, Copy)]
struct BrushSegment {
    a: Vec2,
    b: Vec2,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

impl BrushSegment {
    fn new(a: Vec2, b: Vec2, radius: f32) -> Self {
        Self {
            a,
            b,
            x0: (a.x.min(b.x) - radius - 1.0).floor() as i32,
            y0: (a.y.min(b.y) - radius - 1.0).floor() as i32,
            x1: (a.x.max(b.x) + radius + 1.0).ceil() as i32,
            y1: (a.y.max(b.y) + radius + 1.0).ceil() as i32,
        }
    }

    /// The segments between `points`. A single point is a dot.
    fn all(points: &[Vec2], radius: f32) -> impl Iterator<Item = Self> + '_ {
        let dot = (points.len() == 1).then(|| Self::new(points[0], points[0], radius));
        let lines = points
            .windows(2)
            .map(move |p| Self::new(p[0], p[1], radius));
        dot.into_iter().chain(lines)
    }

    fn touches(&self, rect: PhysicalRect) -> bool {
        self.x0 < rect.x + rect.width as i32
            && self.x1 > rect.x
            && self.y0 < rect.y + rect.height as i32
            && self.y1 > rect.y
    }

    fn tile_span(&self, crop: PhysicalRect) -> Option<(u16, u16, u16, u16)> {
        let x0 = self.x0.clamp(0, crop.width as i32);
        let y0 = self.y0.clamp(0, crop.height as i32);
        let x1 = self.x1.clamp(0, crop.width as i32);
        let y1 = self.y1.clamp(0, crop.height as i32);
        if x1 <= x0 || y1 <= y0 {
            return None;
        }
        let rect = PhysicalRect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32);
        tile_span_for_rect(rect, crop.width, crop.height)
    }

    /// Lower `row`, the pixels of row `y` from `x` on, to the squared distance from this segment.
    /// No branches, so it compiles to vector instructions.
    fn lower(&self, row: &mut [f32], x: i32, y: i32) {
        let Self { a, b, .. } = *self;
        let (mut abx, mut aby) = (b.x - a.x, b.y - a.y);
        let mut len_sq = abx * abx + aby * aby;
        if len_sq < 1e-4 {
            (abx, aby, len_sq) = (0.0, 0.0, 1.0);
        }
        let py = y as f32 + 0.5;
        let along_y = (py - a.y) * aby;
        for (i, dist_sq) in row.iter_mut().enumerate() {
            let px = (x + i as i32) as f32 + 0.5;
            let t = (((px - a.x) * abx + along_y) / len_sq).clamp(0.0, 1.0);
            let dx = px - (a.x + abx * t);
            let dy = py - (a.y + aby * t);
            *dist_sq = dist_sq.min(dx * dx + dy * dy);
        }
    }
}

/// Add `segments` to a tile whose pixels are `dist_sq` away from the stroke so far. Calls `paint`
/// with the index and the new coverage of every pixel that is covered more than before.
fn stamp_segments(
    dist_sq: &mut [f32],
    rect: PhysicalRect,
    segments: &[BrushSegment],
    edge: BrushEdge,
    mut paint: impl FnMut(usize, f32),
) {
    let width = rect.width as usize;
    let reach = edge.radius * edge.radius;
    let mut before = vec![0.0_f32; width];
    for (i, row) in dist_sq.chunks_exact_mut(width).enumerate() {
        let y = rect.y + i as i32;
        let (mut from, mut to) = (width, 0);
        for segment in segments {
            if y < segment.y0 || y >= segment.y1 {
                continue;
            }
            let x0 = (segment.x0 - rect.x).clamp(0, width as i32) as usize;
            let x1 = (segment.x1 - rect.x).clamp(0, width as i32) as usize;
            if x0 >= x1 {
                continue;
            }
            if from >= to {
                before.copy_from_slice(row);
            }
            from = from.min(x0);
            to = to.max(x1);
            segment.lower(&mut row[x0..x1], rect.x + x0 as i32, y);
        }
        for x in from..to {
            if row[x] >= reach || row[x] >= before[x] {
                continue;
            }
            let coverage = edge.coverage(row[x]);
            if coverage > 0.001 && coverage > edge.coverage(before[x]) {
                paint(i * width + x, coverage);
            }
        }
    }
}

/// `filtered` over `base` where a brush covers `coverage` of the pixel.
fn mix_filtered(base: [u8; 4], filtered: [u8; 4], coverage: f32) -> [u8; 4] {
    if coverage >= 0.999 {
        return filtered;
    }
    std::array::from_fn(|c| {
        let mixed = base[c] as f32 * (1.0 - coverage) + filtered[c] as f32 * coverage;
        mixed.round().clamp(0.0, 255.0) as u8
    })
}

fn blend_redaction_item_into_tile(
    tile_out: &mut [u8],
    tile_rect: PhysicalRect,
    filtered: &[u8],
    item: &AnnotationItem,
    strokes: &[Vec2],
) {
    if let AnnotationGeometry::RedactRect { min, max, .. } = item.geometry {
        blend_rect_into_tile(tile_out, tile_rect, filtered, min, max, item.rotation_rad);
    } else if let Some(filter) = TileFilter::of(item) {
        let radius = redaction_brush_radius(item);
        let feather = brush_feather(filter, radius);
        blend_stroke_into_tile(tile_out, tile_rect, filtered, strokes, radius, feather);
    }
}

fn system_fontdb() -> &'static Arc<fontdb::Database> {
    static FONT_DB: OnceLock<Arc<fontdb::Database>> = OnceLock::new();
    FONT_DB.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        keep_system_fonts_mapped(&mut db);
        db.load_font_data(STEP_BADGE_FONT_BYTES.to_vec());
        Arc::new(db)
    })
}

/// Leave the fonts that ship with the system mapped. Otherwise every glyph and every lookup of a
/// missing character opens, maps and unmaps its font file again.
fn keep_system_fonts_mapped(db: &mut fontdb::Database) {
    #[cfg(target_os = "macos")]
    let system_dir = std::path::PathBuf::from("/System/Library");
    #[cfg(target_os = "windows")]
    let system_dir = std::path::PathBuf::from(
        std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()),
    )
    .join("Fonts");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let system_dir = std::path::PathBuf::from("/usr/share/fonts");

    let ids: Vec<fontdb::ID> = db
        .faces()
        .filter(|face| {
            matches!(&face.source, fontdb::Source::File(path) if path.starts_with(&system_dir))
        })
        .map(|face| face.id)
        .collect();
    for id in ids {
        // SAFETY: nobody rewrites these files in place. macOS keeps them on a read-only volume or
        // swaps whole assets, Windows refuses to change a mapped file, and Linux packages replace
        // files by renaming. Fonts the user installed stay unmapped.
        let _ = unsafe { db.make_shared_face_data(id) };
    }
}

/// Exact shaped logical coordinates of the live text caret returned by
/// `OffscreenCompositor::render_text_draft_bitmap` so the UI can blink the caret at 0ms cost
/// without re-rasterizing the SVG bitmap on every blink tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaretLayout {
    pub x: f32,
    pub top: f32,
    pub height: f32,
    pub pivot: Vec2,
    pub rotation_rad: f32,
}

#[derive(Debug, Clone, Copy)]
struct TextDraftRenderOpts {
    caret_byte: usize,
    marked_range: Option<(usize, usize)>,
    selection_range: Option<(usize, usize)>,
}

/// The pixels of a selection, within the picture they come from.
#[derive(Debug, Clone)]
pub struct SelectionPixels {
    /// All of a display, or the selection put together from several.
    pub picture: BgraFrame,
    /// Where the top left corner of `picture` is on the desktop.
    pub origin: LogicalPoint,
    /// Pixels of `picture` per point of the desktop.
    pub scale: f32,
    /// The selection within `picture`.
    pub crop: PhysicalRect,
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
        let SelectionPixels {
            picture,
            crop,
            scale,
            ..
        } = Self::selection_pixels(displays, selection)?;
        let all = PhysicalRect::new(0, 0, picture.width, picture.height);
        if crop == all && picture.stride == picture.width * 4 {
            return Ok((picture, scale));
        }
        Ok((Self::crop_frame(&picture, crop)?, scale))
    }

    /// Where `crop_displays` takes the pixels of `selection` from.
    pub fn selection_pixels(
        displays: &[&CapturedDisplay],
        selection: LogicalRect,
    ) -> Result<SelectionPixels, RenderError> {
        const NOTHING: RenderError = RenderError::InvalidDimensions {
            width: 0,
            height: 0,
        };
        let overlapping: Vec<(&CapturedDisplay, LogicalRect)> = displays
            .iter()
            .filter_map(|d| Some((*d, selection.intersect(d.monitor.logical_bounds)?)))
            .collect();

        if overlapping.is_empty() {
            return Err(NOTHING);
        }

        // Fast exact 1:1 physical crop ONLY when the selection lies completely inside a single display
        // (if partially off-monitor, fall through to the selection-sized canvas so `(0,0)` stays anchored
        // to `(selection.x, selection.y)` and annotations never shift!).
        if let &[(disp, inter)] = overlapping.as_slice() {
            let monitor = &disp.monitor;
            let eps = 0.5 / monitor.scale_factor.max(0.25);
            let fully_inside = (inter.x - selection.x).abs() <= eps
                && (inter.y - selection.y).abs() <= eps
                && (inter.width - selection.width).abs() <= eps
                && (inter.height - selection.height).abs() <= eps;
            if fully_inside {
                let crop = monitor
                    .logical_rect_to_local_physical(selection)
                    .ok_or(NOTHING)?;
                return Ok(SelectionPixels {
                    picture: disp.frame.clone(),
                    origin: LogicalPoint::new(monitor.logical_bounds.x, monitor.logical_bounds.y),
                    scale: monitor.scale_factor,
                    crop,
                });
            }
        }

        // Cross-display or partial-off-display selection: assemble slices onto a unified canvas at
        // the highest overlapping scale using telescoping endpoint rounding (zero 1px seams!).
        let scale = overlapping
            .iter()
            .map(|(d, _)| d.monitor.scale_factor)
            .fold(1.0_f32, f32::max);
        let width = (selection.width * scale).round().max(1.0) as u32;
        let height = (selection.height * scale).round().max(1.0) as u32;
        let mut pixels = vec![0u8; width as usize * height as usize * 4];

        for (disp, inter) in overlapping {
            let CapturedDisplay { monitor, frame, .. } = disp;
            let edge = |at: f32, start: f32, size: u32| {
                ((at - start) * scale).round().clamp(0.0, size as f32) as usize
            };
            let columns =
                edge(inter.x, selection.x, width)..edge(inter.right(), selection.x, width);
            let rows =
                edge(inter.y, selection.y, height)..edge(inter.bottom(), selection.y, height);
            // The pixels of the display that lie there. On a display with a lower scale they repeat,
            // but none is left out or in a different place than `snap_to_pixels` puts it.
            let ratio = monitor.scale_factor / scale;
            let pick = |i: usize, from_edge: f32, size: u32| {
                let first = (from_edge * monitor.scale_factor).round();
                let at = first + (i as f32 + 0.5) * ratio;
                at.clamp(0.0, size.saturating_sub(1) as f32) as usize
            };
            let bounds = monitor.logical_bounds;
            let from: Vec<usize> = columns
                .clone()
                .map(|x| pick(x, selection.x - bounds.x, frame.width) * 4)
                .collect();
            let (Some(&left), Some(&right)) = (from.first(), from.last()) else {
                continue;
            };
            let in_a_row = right - left == (from.len() - 1) * 4;
            for y in rows {
                let line = pick(y, selection.y - bounds.y, frame.height) * frame.stride as usize;
                let line = &frame.pixels[line..];
                let out = &mut pixels[y * width as usize * 4..][columns.start * 4..columns.end * 4];
                if in_a_row {
                    out.copy_from_slice(&line[left..right + 4]);
                    continue;
                }
                for (out, &from) in out.as_chunks_mut::<4>().0.iter_mut().zip(&from) {
                    out.copy_from_slice(&line[from..from + 4]);
                }
            }
        }

        Ok(SelectionPixels {
            picture: BgraFrame {
                width,
                height,
                stride: width * 4,
                pixels: pixels.into(),
            },
            origin: LogicalPoint::new(selection.x, selection.y),
            scale,
            crop: PhysicalRect::new(0, 0, width, height),
        })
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
        let w = frame.width as usize;
        let h = frame.height as usize;
        let src_stride = frame.stride as usize;

        if rot == 0 || rot == 180 {
            let rev_x = if rot == 180 { !flip_x } else { flip_x };
            let rev_y = if rot == 180 { !flip_y } else { flip_y };
            let row_bytes = w * 4;
            let mut out = vec![0u8; row_bytes * h];
            for y in 0..h {
                let dy = if rev_y { h - 1 - y } else { y };
                let s_row = &frame.pixels[y * src_stride..y * src_stride + row_bytes];
                let d_row = &mut out[dy * row_bytes..(dy + 1) * row_bytes];
                if !rev_x {
                    d_row.copy_from_slice(s_row);
                } else {
                    for (src, dst) in s_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .rev()
                        .zip(d_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        *dst = *src;
                    }
                }
            }
            return BgraFrame {
                width: frame.width,
                height: frame.height,
                stride: frame.width * 4,
                pixels: out.into(),
            };
        }

        // 90° / 270°: 32x32 L1-cache-blocked transpose eliminates 15 KB/col stride cache thrashing on 4K!
        let out_w = h;
        let out_h = w;
        let dst_stride = out_w * 4;
        let mut out = vec![0u8; dst_stride * out_h];
        const BLOCK: usize = 32;
        for by in (0..h).step_by(BLOCK) {
            let y_end = (by + BLOCK).min(h);
            for bx in (0..w).step_by(BLOCK) {
                let x_end = (bx + BLOCK).min(w);
                for y in by..y_end {
                    let sy = if flip_y { h - 1 - y } else { y };
                    let dx = if rot == 90 { h - 1 - sy } else { sy };
                    let s_row = y * src_stride;
                    for x in bx..x_end {
                        let sx = if flip_x { w - 1 - x } else { x };
                        let dy = if rot == 90 { sx } else { w - 1 - sx };
                        let s_off = s_row + x * 4;
                        let d_off = dy * dst_stride + dx * 4;
                        out[d_off..d_off + 4].copy_from_slice(&frame.pixels[s_off..s_off + 4]);
                    }
                }
            }
        }

        BgraFrame {
            width: out_w as u32,
            height: out_h as u32,
            stride: (out_w * 4) as u32,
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
        let mut canvas = IncrementalRedactionCanvas::default();
        canvas.sync_committed(base, annotations, cache);
        canvas.extract_committed_region(base)
    }

    /// Render a single `Text` annotation (with artistic effects, outer stroke border, or free
    /// rotation) into a Retina-scaled tight transparent BGRA bitmap for 1:1 live GPUI preview.
    pub fn render_text_preview_bitmap(
        item: &AnnotationItem,
        scale: f32,
    ) -> Option<(LogicalRect, BgraFrame)> {
        let (rect, frame, _) = render_text_bitmap_internal(item, scale, None)?;
        Some((rect, frame))
    }

    /// Render an actively typed `TextDraft` (WYSIWYG with live artistic effects, outer stroke
    /// border, rotation, selection highlight, and IME composition underline) plus the exact
    /// shaped `CaretLayout` so the UI can blink the caret without re-rasterizing the SVG.
    pub fn render_text_draft_bitmap(
        item: &AnnotationItem,
        scale: f32,
        caret_byte: usize,
        marked_range: Option<(usize, usize)>,
        selection_range: Option<(usize, usize)>,
    ) -> Option<(LogicalRect, BgraFrame, CaretLayout)> {
        let (rect, frame, caret) = render_text_bitmap_internal(
            item,
            scale,
            Some(TextDraftRenderOpts {
                caret_byte,
                marked_range,
                selection_range,
            }),
        )?;
        Some((rect, frame, caret?))
    }

    /// Pre-warm the system `fontdb` database and `usvg`/`resvg` CJK+ASCII shaping tables on a
    /// background thread at app launch so the very first `StepNumber` or `Text` keystroke never
    /// stalls the main UI thread (~200ms cold scan -> 0ms).
    pub fn warmup() {
        let db = Arc::clone(system_fontdb());
        let opts = usvg::Options {
            fontdb: db,
            ..usvg::Options::default()
        };
        let warmup_svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"24\" height=\"24\"><text x=\"2\" y=\"16\" font-family=\"PingFang SC, Hiragino Sans GB, Microsoft YaHei, Segoe UI, Helvetica Neue, Arial, sans-serif\" font-size=\"12\">A1\u{6D4B}</text></svg>";
        if let Ok(tree) = usvg::Tree::from_str(warmup_svg, &opts)
            && let Some(mut pm) = Pixmap::new(24, 24)
        {
            resvg::render(&tree, Transform::identity(), &mut pm.as_mut());
        }
    }

    pub fn composite(
        base: &BgraFrame,
        annotations: &[AnnotationItem],
    ) -> Result<BgraFrame, RenderError> {
        Self::composite_with_scale(base, annotations, 1.0)
    }

    /// Composite already-scaled `annotations` onto `base`, passing `ui_scale` (e.g. `2.0` on
    /// Retina exports) so borders, dashes, spotlight rims, pill paddings, and text effects match
    /// live GPUI preview pixel-for-pixel at any DPI.
    pub fn composite_with_scale(
        base: &BgraFrame,
        annotations: &[AnnotationItem],
        ui_scale: f32,
    ) -> Result<BgraFrame, RenderError> {
        if annotations.is_empty() {
            return Ok(base.clone());
        }
        let sc = ui_scale.clamp(0.5, 4.0);
        let mut pixmap =
            Pixmap::new(base.width, base.height).ok_or(RenderError::PixmapAllocationFailed)?;

        // Load base BGRA pixels into premultiplied RGBA pixmap (SIMD fast branch for opaque pixels).
        const BAND_ROWS: usize = 16;
        let row_bytes = base.width as usize * 4;
        let stride = base.stride as usize;
        pixmap
            .data_mut()
            .par_chunks_mut(row_bytes * BAND_ROWS)
            .enumerate()
            .for_each(|(band, dst)| {
                for (row, d_row) in dst.chunks_exact_mut(row_bytes).enumerate() {
                    let src_off = (band * BAND_ROWS + row) * stride;
                    let s_row = &base.pixels[src_off..src_off + row_bytes];
                    for (s, d) in s_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(d_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        let a = s[3];
                        if a == 255 {
                            *d = [s[2], s[1], s[0], 255];
                        } else if a == 0 {
                            *d = [0, 0, 0, 0];
                        } else {
                            let af = a as f32 * (1.0 / 255.0);
                            *d = [
                                (s[2] as f32 * af).round() as u8,
                                (s[1] as f32 * af).round() as u8,
                                (s[0] as f32 * af).round() as u8,
                                a,
                            ];
                        }
                    }
                }
            });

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
            let reg_row_bytes = region.width as usize * 4;
            for y in 0..region.height as usize {
                let src_off = y * region.stride as usize;
                let dst_off = ((ry0 + y) * pw + rx0) * 4;
                let s_row = &region.pixels[src_off..src_off + reg_row_bytes];
                let d_row = &mut dst[dst_off..dst_off + reg_row_bytes];
                for (s, d) in s_row
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .zip(d_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    let a = s[3];
                    if a == 255 {
                        *d = [s[2], s[1], s[0], 255];
                    } else if a == 0 {
                        *d = [0, 0, 0, 0];
                    } else {
                        let af = a as f32 * (1.0 / 255.0);
                        *d = [
                            (s[2] as f32 * af).round() as u8,
                            (s[1] as f32 * af).round() as u8,
                            (s[0] as f32 * af).round() as u8,
                            a,
                        ];
                    }
                }
            }
        }

        // Pass 2: Unified spotlight dimming mask (all spotlight cutouts remain bright together,
        // and annotations drawn afterward stay sharp above the dimmed surround).
        render_spotlights(&mut pixmap, annotations, sc);

        for item in annotations {
            render_annotation(&mut pixmap, item, sc);
        }

        // Convert premultiplied RGBA pixmap back to straight BGRA.
        let bgra = pixmap_to_straight_bgra(&pixmap);

        Ok(BgraFrame {
            width: base.width,
            height: base.height,
            stride: base.width * 4,
            pixels: bgra.into(),
        })
    }
}

fn pixmap_to_straight_bgra(pixmap: &Pixmap) -> Vec<u8> {
    let mut bgra = vec![0u8; pixmap.data().len()];
    let band = pixmap.width() as usize * 4 * 16;
    bgra.par_chunks_mut(band)
        .zip(pixmap.data().par_chunks(band))
        .for_each(|(dst, src)| {
            for (src_px, dst_px) in src
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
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
        });
    bgra
}

/// `resvg::render`, one band of rows per task. The bands follow the drawing and not the pixmap, so
/// the same text gets the same bands wherever it is drawn.
fn render_tree(tree: &usvg::Tree, transform: Transform, pixmap: &mut PixmapMut) {
    let (width, height) = (pixmap.width(), pixmap.height());
    let bounds = tree.root().abs_layer_bounding_box().transform(transform);
    let (top, bottom) = bounds.map_or((0, height), |b| {
        // One spare row on both sides for anti-aliasing.
        let row = |y: f32| y.clamp(0.0, height as f32) as u32;
        (row(b.top().floor() - 1.0), row(b.bottom().ceil() + 1.0))
    });
    let stride = width as usize * 4;
    let band_rows = ((bottom - top) as usize).div_ceil(12).max(8);
    let rows = &mut pixmap.data_mut()[top as usize * stride..bottom as usize * stride];
    rows.par_chunks_mut(stride * band_rows)
        .enumerate()
        .for_each(|(i, band)| {
            let y = top as usize + i * band_rows;
            let height = (band.len() / stride) as u32;
            if let Some(mut band) = PixmapMut::from_bytes(band, width, height) {
                resvg::render(tree, transform.post_translate(0.0, -(y as f32)), &mut band);
            }
        });
}

/// Stack `depth` copies of `stamp` over `pixmap`, each one pixel further down and right, the
/// furthest first.
fn stack_extrusion(pixmap: &mut PixmapMut, stamp: &Pixmap, depth: usize) {
    let stride = pixmap.width() as usize * 4;
    let height = stamp.height() as usize;
    let used = |row: &[u8]| {
        let px = row.as_chunks::<4>().0;
        let first = px.iter().position(|p| p[3] != 0)?;
        Some(first..px.iter().rposition(|p| p[3] != 0)? + 1)
    };
    let spans: Vec<Option<std::ops::Range<usize>>> =
        stamp.data().par_chunks(stride).map(used).collect();
    pixmap
        .data_mut()
        .par_chunks_mut(stride)
        .enumerate()
        .for_each(|(y, dst)| {
            let dst = dst.as_chunks_mut::<4>().0;
            for step in (1..=depth.min(y)).rev() {
                let from = y - step;
                if from >= height {
                    continue;
                }
                let Some(span) = spans[from].clone() else {
                    continue;
                };
                let src = &stamp.data()[from * stride..][..stride].as_chunks::<4>().0[span.clone()];
                for (d, s) in dst.iter_mut().skip(span.start + step).zip(src) {
                    let inv = 255 - s[3] as u32;
                    for c in 0..4 {
                        // `v / 255`, rounded.
                        let v = d[c] as u32 * inv + 128;
                        d[c] = (s[c] as u32 + ((v + (v >> 8)) >> 8)).min(255) as u8;
                    }
                }
            }
        });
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

fn make_stroke_scaled(width: f32, dash: StrokeDash, sc: f32) -> Stroke {
    make_stroke_with_dash_base_scaled(width, width, dash, sc)
}

/// Build a `tiny-skia` stroke whose dash/gap lengths derive from `dash_base_w` (the primary stroke
/// width), keeping dual-sided outer contours 1:1 phase-locked to dashed primary strokes!
fn make_stroke_with_dash_base_scaled(
    width: f32,
    dash_base_w: f32,
    dash: StrokeDash,
    sc: f32,
) -> Stroke {
    let sw = width.max(sc);
    let base = dash_base_w.max(sc);
    let skia_dash = match dash {
        StrokeDash::Solid => None,
        StrokeDash::Dashed => SkiaStrokeDash::new(
            vec![(base * 3.0).max(6.0 * sc), (base * 2.0).max(4.0 * sc)],
            0.0,
        ),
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

/// Dim every pixel outside the union of `AnnotationGeometry::Spotlight` rounded rects (supports rotation).
fn render_spotlights(pixmap: &mut Pixmap, annotations: &[AnnotationItem], sc: f32) {
    let mut cutouts: Vec<(f32, f32, f32, f32, f32, f32)> = Vec::new();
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
                cutouts.push((x0, y0, x1, y1, corner_radius.max(0.0), item.rotation_rad));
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
            if cutouts.iter().any(|&(x0, y0, x1, y1, r, rot)| {
                let p = if rot.abs() > 1e-5 {
                    let pivot = Vec2::new((x0 + x1) * 0.5, (y0 + y1) * 0.5);
                    inv_rotate_vec2(Vec2::new(px, py), pivot, rot)
                } else {
                    Vec2::new(px, py)
                };
                point_in_rounded_rect(p.x, p.y, x0, y0, x1, y1, r)
            }) {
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
    let rim_stroke = make_stroke_scaled(1.5 * sc, StrokeDash::Solid, sc);
    for (x0, y0, x1, y1, r, rot) in cutouts {
        if let Some(path) = build_rounded_rect_path(x0, y0, x1, y1, r) {
            let xform = if rot.abs() > 1e-5 {
                Transform::from_rotate_at(rot.to_degrees(), (x0 + x1) * 0.5, (y0 + y1) * 0.5)
            } else {
                Transform::identity()
            };
            pixmap.stroke_path(&path, &rim_paint, &rim_stroke, xform, None);
        }
    }
}

fn item_rotation_transform(item: &AnnotationItem) -> Transform {
    if item.rotation_rad.abs() > 1e-5
        && let Some(pivot) = item.pivot()
    {
        Transform::from_rotate_at(item.rotation_rad.to_degrees(), pivot.x, pivot.y)
    } else {
        Transform::identity()
    }
}

fn render_annotation(pixmap: &mut Pixmap, item: &AnnotationItem, sc: f32) {
    let base_opacity = item.style.opacity.clamp(0.0, 1.0);
    let paint = make_paint(item.style.color, item.style.opacity);
    let fill_paint = make_paint(item.style.effective_fill_color(), item.style.opacity);
    let ow = item.style.outline_width.max(0.0);
    let outline_paint = make_paint(item.style.outline_color, item.style.opacity);
    let stroke = make_stroke_scaled(item.style.stroke_width, item.style.stroke_dash, sc);
    let xform = item_rotation_transform(item);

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

            // Pass 1: Shape interior fill
            if item.style.has_fill()
                && let Some(path) = build_rounded_rect_path(x0, y0, x1, y1, r)
            {
                pixmap.fill_path(&path, &fill_paint, FillRule::Winding, xform, None);
            }

            // Pass 2: Decorative Inner / Dual (Both Sides) / Outer border (on top of fill, beneath primary stroke)
            for contour in decorative_rect_borders_scaled(
                x0,
                y0,
                x1,
                y1,
                r,
                item.style.has_stroke(),
                item.style.stroke_width,
                ow,
                item.style.stroke_align,
                item.style.stroke_dash,
                sc,
            )
            .into_iter()
            .flatten()
            {
                if let Some(path) = build_rounded_rect_path(
                    contour.x0,
                    contour.y0,
                    contour.x1,
                    contour.y1,
                    contour.corner_radius,
                ) {
                    let o_stroke = make_stroke_with_dash_base_scaled(
                        contour.stroke_width,
                        item.style.stroke_width,
                        contour.dash,
                        sc,
                    );
                    pixmap.stroke_path(&path, &outline_paint, &o_stroke, xform, None);
                }
            }

            // Pass 3: Primary stroke locked strictly on the shape contour
            if item.style.has_stroke()
                && let Some(path) = build_rounded_rect_path(x0, y0, x1, y1, r)
            {
                pixmap.stroke_path(&path, &paint, &stroke, xform, None);
            }
        }
        AnnotationGeometry::Ellipse { center, radii } => {
            let rx = radii.x.abs();
            let ry = radii.y.abs();

            // Pass 1: Shape interior fill
            if item.style.has_fill()
                && let Some(rect) =
                    Rect::from_ltrb(center.x - rx, center.y - ry, center.x + rx, center.y + ry)
                && let Some(path) = PathBuilder::from_oval(rect)
            {
                pixmap.fill_path(&path, &fill_paint, FillRule::Winding, xform, None);
            }

            // Pass 2: Decorative Inner / Dual (Both Sides) / Outer border
            for contour in decorative_ellipse_borders_scaled(
                *radii,
                item.style.has_stroke(),
                item.style.stroke_width,
                ow,
                item.style.stroke_align,
                item.style.stroke_dash,
                sc,
            )
            .into_iter()
            .flatten()
            {
                if let Some(rect) = Rect::from_ltrb(
                    center.x - contour.radii.x,
                    center.y - contour.radii.y,
                    center.x + contour.radii.x,
                    center.y + contour.radii.y,
                ) && let Some(path) = PathBuilder::from_oval(rect)
                {
                    let o_stroke = make_stroke_with_dash_base_scaled(
                        contour.stroke_width,
                        item.style.stroke_width,
                        contour.dash,
                        sc,
                    );
                    pixmap.stroke_path(&path, &outline_paint, &o_stroke, xform, None);
                }
            }

            // Pass 3: Primary stroke locked strictly on the ellipse contour
            if item.style.has_stroke()
                && let Some(rect) =
                    Rect::from_ltrb(center.x - rx, center.y - ry, center.x + rx, center.y + ry)
                && let Some(path) = PathBuilder::from_oval(rect)
            {
                pixmap.stroke_path(&path, &paint, &stroke, xform, None);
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
                    if ow > 0.5 * sc {
                        let o_stroke = make_stroke_with_dash_base_scaled(
                            item.style.stroke_width.max(sc) + ow * 2.0,
                            item.style.stroke_width,
                            item.style.stroke_dash,
                            sc,
                        );
                        pixmap.stroke_path(&path, &outline_paint, &o_stroke, xform, None);
                    }
                    pixmap.stroke_path(&path, &paint, &stroke, xform, None);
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
                        if ow > 0.5 * sc {
                            let o_stroke = make_stroke_scaled(ow * 2.0, StrokeDash::Solid, sc);
                            pixmap.stroke_path(
                                &path,
                                &outline_paint,
                                &o_stroke,
                                Transform::identity(),
                                None,
                            );
                        }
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
                let shaft_path = if len >= 1.0 {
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
                    shaft.finish()
                } else {
                    None
                };
                let head_end =
                    compute_arrow_head(*start, *end, *head_size).and_then(|[t, l, r]| {
                        let mut pb = PathBuilder::new();
                        pb.move_to(t.x, t.y);
                        pb.line_to(l.x, l.y);
                        pb.line_to(r.x, r.y);
                        pb.close();
                        pb.finish()
                    });
                let head_start = if item.style.arrow_style == ArrowStyle::Double {
                    compute_arrow_head(*end, *start, *head_size).and_then(|[t, l, r]| {
                        let mut pb = PathBuilder::new();
                        pb.move_to(t.x, t.y);
                        pb.line_to(l.x, l.y);
                        pb.line_to(r.x, r.y);
                        pb.close();
                        pb.finish()
                    })
                } else {
                    None
                };

                // Outer contour pass drawn completely underneath the shaft + heads so joins stay clean.
                if ow > 0.5 * sc {
                    let shaft_o = make_stroke_with_dash_base_scaled(
                        item.style.stroke_width.max(sc) + ow * 2.0,
                        item.style.stroke_width,
                        item.style.stroke_dash,
                        sc,
                    );
                    let head_o = make_stroke_scaled(ow * 2.0, StrokeDash::Solid, sc);
                    if let Some(ref p) = shaft_path {
                        pixmap.stroke_path(
                            p,
                            &outline_paint,
                            &shaft_o,
                            Transform::identity(),
                            None,
                        );
                    }
                    if let Some(ref p) = head_end {
                        pixmap.stroke_path(p, &outline_paint, &head_o, Transform::identity(), None);
                    }
                    if let Some(ref p) = head_start {
                        pixmap.stroke_path(p, &outline_paint, &head_o, Transform::identity(), None);
                    }
                }

                if let Some(ref p) = shaft_path {
                    pixmap.stroke_path(p, &paint, &stroke, Transform::identity(), None);
                }
                if let Some(ref p) = head_end {
                    pixmap.fill_path(p, &paint, FillRule::Winding, Transform::identity(), None);
                }
                if let Some(ref p) = head_start {
                    pixmap.fill_path(p, &paint, FillRule::Winding, Transform::identity(), None);
                }
            }
        },
        AnnotationGeometry::Freehand {
            points,
            is_highlighter,
        } => {
            let sw_base = if *is_highlighter {
                item.style.stroke_width.max(4.0 * sc)
            } else {
                item.style.stroke_width.max(sc)
            };
            if points.len() == 1 {
                let p0 = points[0].pos;
                let r = sw_base * 0.5;
                if ow > 0.5 * sc {
                    let ro = r + ow;
                    if let Some(rect) = Rect::from_ltrb(p0.x - ro, p0.y - ro, p0.x + ro, p0.y + ro)
                        && let Some(path) = PathBuilder::from_oval(rect)
                    {
                        pixmap.fill_path(&path, &outline_paint, FillRule::Winding, xform, None);
                    }
                }
                if let Some(rect) = Rect::from_ltrb(p0.x - r, p0.y - r, p0.x + r, p0.y + r)
                    && let Some(path) = PathBuilder::from_oval(rect)
                {
                    pixmap.fill_path(&path, &paint, FillRule::Winding, xform, None);
                }
            } else if points.len() >= 2 {
                let draw_stroke = make_stroke_scaled(sw_base, StrokeDash::Solid, sc);
                let mut pb = PathBuilder::new();
                let p0 = points[0].pos;
                pb.move_to(p0.x, p0.y);
                if points.len() == 2 {
                    let p1 = points[1].pos;
                    pb.line_to(p1.x, p1.y);
                } else {
                    let p1 = points[1].pos;
                    pb.line_to((p0.x + p1.x) * 0.5, (p0.y + p1.y) * 0.5);
                    for i in 1..points.len() - 1 {
                        let ctrl = points[i].pos;
                        let next = points[i + 1].pos;
                        pb.quad_to(
                            ctrl.x,
                            ctrl.y,
                            (ctrl.x + next.x) * 0.5,
                            (ctrl.y + next.y) * 0.5,
                        );
                    }
                    let last = points[points.len() - 1].pos;
                    pb.line_to(last.x, last.y);
                }
                if let Some(path) = pb.finish() {
                    if ow > 0.5 * sc {
                        let o_stroke =
                            make_stroke_scaled(sw_base + ow * 2.0, StrokeDash::Solid, sc);
                        pixmap.stroke_path(&path, &outline_paint, &o_stroke, xform, None);
                    }
                    pixmap.stroke_path(&path, &paint, &draw_stroke, xform, None);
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
            let mut style = item.style;
            style.text_bold = style.text_bold || *bold;
            let (bmin, bmax) = text_annotation_box_scaled(*origin, content, &style, sc);
            let pivot = Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5);
            render_text_svg(
                pixmap,
                *origin,
                pivot,
                content,
                style.font_size.max(10.0 * sc),
                sc,
                style.color,
                style.fill_color,
                style.outline_color,
                style.outline_width.max(0.0),
                base_opacity,
                style.text_bold,
                style.text_italic,
                style.text_bg,
                style.text_effect,
                item.rotation_rad,
                None,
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
                radius.max(10.0 * sc),
                item.style.color,
                item.style.outline_color,
                ow,
                base_opacity,
                item.rotation_rad,
            );
        }
        AnnotationGeometry::AnnotationEraser { .. } => {}
    }
}

/// Blend a brush stroke from the matching `filt_tile` into `tile_out`, both covering `tile_rect`.
fn blend_stroke_into_tile(
    tile_out: &mut [u8],
    tile_rect: PhysicalRect,
    filt_tile: &[u8],
    strokes: &[Vec2],
    radius: f32,
    feather: f32,
) {
    let segments: Vec<BrushSegment> = BrushSegment::all(strokes, radius)
        .filter(|segment| segment.touches(tile_rect))
        .collect();
    if segments.is_empty() || tile_rect.is_empty() {
        return;
    }
    let mut dist_sq = vec![f32::INFINITY; (tile_rect.width * tile_rect.height) as usize];
    let edge = BrushEdge::new(radius, feather);
    let filtered = filt_tile.as_chunks::<4>().0;
    let pixels = tile_out.as_chunks_mut::<4>().0;
    stamp_segments(&mut dist_sq, tile_rect, &segments, edge, |i, coverage| {
        pixels[i] = mix_filtered(pixels[i], filtered[i], coverage);
    });
}

/// Blend a rectangular redaction (axis-aligned or rotated) from a matching `128x128` `filt_tile`
/// into `tile_out` (both covering `tile_rect`).
fn blend_rect_into_tile(
    tile_out: &mut [u8],
    tile_rect: PhysicalRect,
    filt_tile: &[u8],
    min: Vec2,
    max: Vec2,
    rotation_rad: f32,
) {
    let x0 = min.x.min(max.x);
    let y0 = min.y.min(max.y);
    let x1 = min.x.max(max.x);
    let y1 = min.y.max(max.y);
    if x1 - x0 < 0.5 || y1 - y0 < 0.5 || tile_rect.is_empty() {
        return;
    }
    let rx0 = tile_rect.x;
    let ry0 = tile_rect.y;
    let rw = tile_rect.width;
    let rx1 = rx0 + rw as i32;
    let ry1 = ry0 + tile_rect.height as i32;
    let tile_stride = (rw * 4) as usize;

    if rotation_rad.abs() > 1e-5 {
        let pivot = Vec2::new((x0 + x1) * 0.5, (y0 + y1) * 0.5);
        let corners = [
            Vec2::new(x0, y0),
            Vec2::new(x1, y0),
            Vec2::new(x1, y1),
            Vec2::new(x0, y1),
        ]
        .map(|p| rotate_vec2(p, pivot, rotation_rad));
        let cx0 = (corners
            .iter()
            .map(|c| c.x)
            .fold(f32::INFINITY, f32::min)
            .floor() as i32
            - 1)
        .clamp(rx0, rx1);
        let cy0 = (corners
            .iter()
            .map(|c| c.y)
            .fold(f32::INFINITY, f32::min)
            .floor() as i32
            - 1)
        .clamp(ry0, ry1);
        let cx1 = (corners
            .iter()
            .map(|c| c.x)
            .fold(f32::NEG_INFINITY, f32::max)
            .ceil() as i32
            + 1)
        .clamp(rx0, rx1);
        let cy1 = (corners
            .iter()
            .map(|c| c.y)
            .fold(f32::NEG_INFINITY, f32::max)
            .ceil() as i32
            + 1)
        .clamp(ry0, ry1);
        let half_w = (x1 - x0) * 0.5;
        let half_h = (y1 - y0) * 0.5;

        for y in cy0..cy1 {
            let py = y as f32 + 0.5;
            let row_off = (y - ry0) as usize * tile_stride;
            for x in cx0..cx1 {
                let px = x as f32 + 0.5;
                let lp = inv_rotate_vec2(Vec2::new(px, py), pivot, rotation_rad);
                let dx = half_w - (lp.x - pivot.x).abs();
                let dy = half_h - (lp.y - pivot.y).abs();
                let cov = (dx + 0.5).clamp(0.0, 1.0) * (dy + 0.5).clamp(0.0, 1.0);
                if cov <= 0.001 {
                    continue;
                }
                let d = row_off + ((x - rx0) as usize) * 4;
                if cov >= 0.999 {
                    tile_out[d..d + 4].copy_from_slice(&filt_tile[d..d + 4]);
                } else {
                    let inv = 1.0 - cov;
                    for c in 0..4 {
                        let blended = tile_out[d + c] as f32 * inv + filt_tile[d + c] as f32 * cov;
                        tile_out[d + c] = blended.round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        return;
    }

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
        let row_off = (y - ry0) as usize * tile_stride;
        for x in cx0..cx1 {
            let px0 = x as f32;
            let px1 = px0 + 1.0;
            let cov_x = (px1.min(x1) - px0.max(x0)).clamp(0.0, 1.0);
            let alpha = cov_x * cov_y;
            if alpha <= 0.001 {
                continue;
            }
            let d = row_off + ((x - rx0) as usize) * 4;
            if alpha >= 0.999 {
                tile_out[d..d + 4].copy_from_slice(&filt_tile[d..d + 4]);
            } else {
                let inv = 1.0 - alpha;
                for c in 0..4 {
                    let blended = tile_out[d + c] as f32 * inv + filt_tile[d + c] as f32 * alpha;
                    tile_out[d + c] = blended.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

fn render_text_bitmap_internal(
    item: &AnnotationItem,
    scale: f32,
    draft_opts: Option<TextDraftRenderOpts>,
) -> Option<(LogicalRect, BgraFrame, Option<CaretLayout>)> {
    let sc = scale.clamp(0.5, 4.0);
    if let AnnotationGeometry::StepNumber {
        center,
        number,
        radius,
    } = &item.geometry
    {
        let r = radius.max(8.0);
        let ow = item.style.outline_width.max(0.0);
        let ring_w = if ow > 0.5 { ow } else { 0.0 };
        let pad = (r + ring_w * 0.5 + 4.0).ceil();
        let min_x = (center.x - pad).floor();
        let min_y = (center.y - pad).floor();
        let log_w = (pad * 2.0).max(4.0);
        let log_h = log_w;
        let phys_w = (log_w * sc).ceil().clamp(2.0, 2048.0) as u32;
        let phys_h = (log_h * sc).ceil().clamp(2.0, 2048.0) as u32;
        let mut pixmap = Pixmap::new(phys_w, phys_h)?;
        let shifted_center = Vec2::new((center.x - min_x) * sc, (center.y - min_y) * sc);
        let alpha = ((item.style.color.a as f32 / 255.0) * item.style.opacity).clamp(0.0, 1.0);
        render_step_number_svg(
            &mut pixmap,
            shifted_center,
            *number,
            r * sc,
            item.style.color,
            item.style.outline_color,
            ow * sc,
            alpha,
            item.rotation_rad,
        );
        let bgra = pixmap_to_straight_bgra(&pixmap);
        return Some((
            LogicalRect::new(min_x, min_y, log_w, log_h),
            BgraFrame {
                width: phys_w,
                height: phys_h,
                stride: phys_w * 4,
                pixels: bgra.into(),
            },
            None,
        ));
    }

    let AnnotationGeometry::Text {
        origin,
        content,
        bold,
        ..
    } = &item.geometry
    else {
        return None;
    };
    if content.is_empty() {
        return None;
    }
    let mut style = item.style;
    style.text_bold = style.text_bold || *bold;
    let (bmin, bmax) = text_annotation_box(*origin, content, &style);
    let pivot = Vec2::new((bmin.x + bmax.x) * 0.5, (bmin.y + bmax.y) * 0.5);

    // Generous effect pad covers glyph outline, drop shadow, glow halo, 3D extrusion,
    // plus extra right-side headroom for wide bold/italic glyphs and the live text caret.
    let fx_pad = (style.outline_width.max(0.0) * 1.6
        + match style.text_effect {
            TextEffect::None => 6.0,
            TextEffect::Outline => 12.0,
            TextEffect::Shadow => 16.0,
            TextEffect::Glow => 22.0,
            TextEffect::Emboss3d => 16.0,
        })
    .ceil();
    let extra_right = (style.font_size.max(10.0) * 0.85).max(18.0)
        + if draft_opts.is_some() { 14.0 } else { 0.0 };

    let corners = [
        Vec2::new(bmin.x - fx_pad, bmin.y - fx_pad),
        Vec2::new(bmax.x + fx_pad + extra_right, bmin.y - fx_pad),
        Vec2::new(bmax.x + fx_pad + extra_right, bmax.y + fx_pad),
        Vec2::new(bmin.x - fx_pad, bmax.y + fx_pad),
    ]
    .map(|p| rotate_vec2(p, pivot, item.rotation_rad));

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
    let log_w = (max_x - min_x).max(4.0);
    let log_h = (max_y - min_y).max(4.0);

    let phys_w = (log_w * sc).ceil().clamp(2.0, 4096.0) as u32;
    let phys_h = (log_h * sc).ceil().clamp(2.0, 4096.0) as u32;
    let mut pixmap = Pixmap::new(phys_w, phys_h)?;

    let shifted_origin = Vec2::new((origin.x - min_x) * sc, (origin.y - min_y) * sc);
    let shifted_pivot = Vec2::new((pivot.x - min_x) * sc, (pivot.y - min_y) * sc);
    let base_opacity = style.opacity.clamp(0.0, 1.0);
    let caret_phys = render_text_svg(
        &mut pixmap,
        shifted_origin,
        shifted_pivot,
        content,
        style.font_size.max(10.0) * sc,
        sc,
        style.color,
        style.fill_color,
        style.outline_color,
        style.outline_width.max(0.0) * sc,
        base_opacity,
        style.text_bold,
        style.text_italic,
        style.text_bg,
        style.text_effect,
        item.rotation_rad,
        draft_opts,
    );
    let caret_logical = caret_phys.map(|(cx, ctop, ch)| CaretLayout {
        x: min_x + cx / sc,
        top: min_y + ctop / sc,
        height: ch / sc,
        pivot,
        rotation_rad: item.rotation_rad,
    });

    let bgra = pixmap_to_straight_bgra(&pixmap);
    Some((
        LogicalRect::new(min_x, min_y, log_w, log_h),
        BgraFrame {
            width: phys_w,
            height: phys_h,
            stride: phys_w * 4,
            pixels: bgra.into(),
        },
        caret_logical,
    ))
}

/// Measure horizontal advance at `byte_in_line` within `line` using an invisible `usvg` probe node
/// when available, accounting accurately for trailing spaces.
fn measure_line_offset_x(
    tree: &usvg::Tree,
    probe_id: &str,
    line_x: f32,
    prefix: &str,
    font_size: f32,
    bold: bool,
    sc: f32,
) -> f32 {
    if prefix.is_empty() {
        return line_x;
    }
    let trailing_spaces = prefix
        .chars()
        .rev()
        .take_while(|c| c.is_whitespace())
        .count();
    if prefix.trim().is_empty() {
        return line_x + trailing_spaces as f32 * font_size * 0.34;
    }
    if let Some(node) = tree.node_by_id(probe_id) {
        node.bounding_box().right() + trailing_spaces as f32 * font_size * 0.34 + 1.5 * sc
    } else {
        line_x + estimate_text_line_width(prefix, font_size, bold) + 1.5 * sc
    }
}

#[allow(clippy::too_many_arguments)]
fn render_text_svg(
    pixmap: &mut Pixmap,
    origin: Vec2,
    pivot: Vec2,
    content: &str,
    font_size: f32,
    ui_scale: f32,
    color: Rgba8,
    bg_color: Rgba8,
    outline_color: Rgba8,
    outline_width: f32,
    opacity: f32,
    bold: bool,
    italic: bool,
    text_bg: TextBackground,
    text_effect: TextEffect,
    rotation_rad: f32,
    draft_opts: Option<TextDraftRenderOpts>,
) -> Option<(f32, f32, f32)> {
    let sc = ui_scale.clamp(0.5, 4.0);
    let line_height = font_size * 1.35;
    let weight = if bold { "700" } else { "500" };
    let font_style = if italic { "italic" } else { "normal" };
    let font_family = "PingFang SC, Hiragino Sans GB, Microsoft YaHei, Segoe UI, Helvetica Neue, Arial, sans-serif";

    let glyph_stroke_w = match text_effect {
        TextEffect::Outline | TextEffect::Emboss3d => {
            if outline_width > 0.5 {
                outline_width * 2.0
            } else {
                0.0
            }
        }
        _ => {
            if outline_width > 0.5 {
                outline_width * 2.0
            } else {
                0.0
            }
        }
    };

    let outline_pad = if text_bg != TextBackground::None && glyph_stroke_w > 0.5 {
        glyph_stroke_w * 0.35
    } else {
        0.0
    };
    let pad_x = if text_bg != TextBackground::None {
        (font_size * 0.45).max(7.0 * sc) + outline_pad
    } else {
        0.0
    };
    let pad_y = if text_bg != TextBackground::None {
        (font_size * 0.22).max(4.0 * sc) + outline_pad * 0.7
    } else {
        0.0
    };
    let border = if text_bg == TextBackground::Bordered {
        2.0 * sc
    } else {
        0.0
    };

    let mut body = String::new();
    let lines: Vec<&str> = content.split('\n').collect();
    let mut line_starts = Vec::with_capacity(lines.len());
    let mut acc_byte = 0usize;
    for l in &lines {
        line_starts.push(acc_byte);
        acc_byte += l.len() + 1;
    }

    let glow_outer_std = (font_size * 0.22).clamp(2.8 * sc, 10.0 * sc);
    let glow_inner_std = (font_size * 0.08).clamp(1.2 * sc, 4.0 * sc);
    let shadow_std = (font_size * 0.11).clamp(1.5 * sc, 5.0 * sc);
    let fg_op = ((color.a as f32 / 255.0) * opacity).clamp(0.0, 1.0);
    let bg_op = ((bg_color.a as f32 / 255.0) * opacity).clamp(0.0, 1.0);
    let out_op = ((outline_color.a as f32 / 255.0) * opacity).clamp(0.0, 1.0);

    // Compute tight `userSpaceOnUse` SVG filter bounds around the unrotated text block instead of
    // per-line `objectBoundingBox` `width="220%"` (which over-allocates hundreds of empty blank
    // pixels on wide lines and runs N*2 separate Gaussian blur passes!).
    let max_est_line_w = lines
        .iter()
        .map(|l| estimate_text_line_width(l, font_size, bold))
        .fold(font_size, f32::max);
    let std_max = match text_effect {
        TextEffect::Glow => glow_outer_std,
        TextEffect::Shadow => shadow_std + (font_size * 0.14).max(4.0 * sc),
        _ => 0.0,
    };
    let fx_margin = (std_max * 2.8 + outline_width + 6.0 * sc).ceil();
    let fx_x = (origin.x - fx_margin).floor();
    let fx_y = (origin.y - fx_margin).floor();
    let fx_w = (max_est_line_w + (pad_x + border) * 2.0 + font_size * 0.45 + fx_margin * 2.0)
        .ceil()
        .max(16.0);
    let fx_h = (lines.len() as f32 * line_height + (pad_y + border) * 2.0 + fx_margin * 2.0)
        .ceil()
        .max(16.0);

    // Track exact caret line/prefix & optional selection/marked line probes for zero-drift layout.
    let mut caret_line_info: Option<(usize, String)> = None;
    let mut sel_line_probes: Vec<(usize, String, String)> = Vec::new();
    let mut marked_line_probes: Vec<(usize, String, String)> = Vec::new();

    let mut effect_group = String::new();
    let mut stroke_and_fill = String::new();

    for (idx, line) in lines.iter().copied().enumerate() {
        let escaped = xml_escape(line);
        let x = origin.x + pad_x + border;
        let y = origin.y + pad_y + border + font_size + idx as f32 * line_height;

        // 1. Background artistic effect pass (grouped so multi-line Shadow/Glow blurs once!)
        match text_effect {
            TextEffect::Shadow => {
                let dx = (font_size * 0.10).clamp(2.0 * sc, 6.0 * sc);
                let dy = (font_size * 0.13).clamp(2.5 * sc, 7.0 * sc);
                effect_group.push_str(&format!(
                    r#"<text x="{:.1}" y="{:.1}" font-family="{font_family}" font-size="{:.1}" font-weight="{weight}" font-style="{font_style}" fill="rgb(0,0,0)" fill-opacity="{:.3}">{escaped}</text>"#,
                    x + dx,
                    y + dy,
                    font_size,
                    (opacity * 0.85).clamp(0.0, 1.0),
                ));
            }
            TextEffect::Glow => {
                let glow_stroke_w = (font_size * 0.20).clamp(2.8 * sc, 8.5 * sc) + outline_width;
                effect_group.push_str(&format!(
                    r#"<text x="{:.1}" y="{:.1}" font-family="{font_family}" font-size="{:.1}" font-weight="{weight}" font-style="{font_style}" fill="rgb({},{},{})" stroke="rgb({},{},{})" stroke-width="{:.1}" stroke-linejoin="round" fill-opacity="{:.3}" stroke-opacity="{:.3}">{escaped}</text>"#,
                    x,
                    y,
                    font_size,
                    outline_color.r,
                    outline_color.g,
                    outline_color.b,
                    outline_color.r,
                    outline_color.g,
                    outline_color.b,
                    glow_stroke_w,
                    (opacity * 0.94).clamp(0.0, 1.0),
                    (opacity * 0.95).clamp(0.0, 1.0),
                ));
            }
            TextEffect::Emboss3d => {
                let out_luma = 0.299 * outline_color.r as f32
                    + 0.587 * outline_color.g as f32
                    + 0.114 * outline_color.b as f32;
                let (dr, dg, db) = if out_luma > 130.0 {
                    (
                        (outline_color.r as f32 * 0.68).round() as u8,
                        (outline_color.g as f32 * 0.68).round() as u8,
                        (outline_color.b as f32 * 0.68).round() as u8,
                    )
                } else if out_luma > 45.0 {
                    (
                        (outline_color.r as f32 * 0.62).round() as u8,
                        (outline_color.g as f32 * 0.62).round() as u8,
                        (outline_color.b as f32 * 0.62).round() as u8,
                    )
                } else {
                    (
                        outline_color.r.max(46),
                        outline_color.g.max(46),
                        outline_color.b.max(54),
                    )
                };
                effect_group.push_str(&format!(
                    r#"<text x="{:.1}" y="{:.1}" font-family="{font_family}" font-size="{:.1}" font-weight="{weight}" font-style="{font_style}" fill="rgb({dr},{dg},{db})" stroke="rgb({dr},{dg},{db})" stroke-width="{:.1}" stroke-linejoin="round" fill-opacity="{:.3}" stroke-opacity="{:.3}">{escaped}</text>"#,
                    x,
                    y,
                    font_size,
                    glyph_stroke_w * 0.90,
                    (opacity * 0.92).clamp(0.0, 1.0),
                    (opacity * 0.92).clamp(0.0, 1.0),
                ));
            }
            TextEffect::None | TextEffect::Outline => {}
        }

        // 2. Crisp vector glyph outer stroke contour pass
        if glyph_stroke_w > 0.5 {
            stroke_and_fill.push_str(&format!(
                r#"<text x="{:.1}" y="{:.1}" font-family="{font_family}" font-size="{:.1}" font-weight="{weight}" font-style="{font_style}" fill="none" stroke="rgb({},{},{})" stroke-width="{:.1}" stroke-linejoin="round" stroke-linecap="round" stroke-opacity="{:.3}">{escaped}</text>"#,
                x,
                y,
                font_size,
                outline_color.r,
                outline_color.g,
                outline_color.b,
                glyph_stroke_w,
                out_op,
            ));
        }

        // 3. Crisp foreground glyph fill (tagged with `pp_line_{idx}` so background pills hug exact shaped text width)
        stroke_and_fill.push_str(&format!(
            r#"<text id="pp_line_{idx}" x="{:.1}" y="{:.1}" font-family="{font_family}" font-size="{:.1}" font-weight="{weight}" font-style="{font_style}" fill="rgb({},{},{})" fill-opacity="{:.3}">{escaped}</text>"#,
            x, y, font_size, color.r, color.g, color.b, fg_op,
        ));

        // 4. Invisible shaped measurement probes for mid-text caret, selection, and IME underline
        if let Some(opts) = draft_opts {
            let ls = line_starts[idx];
            let le = ls + line.len();
            if opts.caret_byte >= ls && opts.caret_byte <= le {
                let rel = (opts.caret_byte - ls).min(line.len());
                let prefix = line.get(..rel).unwrap_or(line);
                if !prefix.trim().is_empty() {
                    let esc_p = xml_escape(prefix);
                    body.push_str(&format!(
                        r#"<text id="pp_caret_prefix" x="{:.1}" y="{:.1}" font-family="{font_family}" font-size="{:.1}" font-weight="{weight}" font-style="{font_style}" fill="rgb(255,255,255)" fill-opacity="0">{esc_p}</text>"#,
                        x, y, font_size
                    ));
                }
                caret_line_info = Some((idx, prefix.to_string()));
            }
            if let Some((ss, se)) = opts.selection_range
                && se > ls
                && ss < le
            {
                let rel_s = ss.saturating_sub(ls).min(line.len());
                let rel_e = se.saturating_sub(ls).min(line.len());
                let ps = line.get(..rel_s).unwrap_or("");
                let pe = line.get(..rel_e).unwrap_or(line);
                if !ps.trim().is_empty() {
                    let esc_ps = xml_escape(ps);
                    body.push_str(&format!(
                        r#"<text id="pp_sel_s_{idx}" x="{:.1}" y="{:.1}" font-family="{font_family}" font-size="{:.1}" font-weight="{weight}" font-style="{font_style}" fill="rgb(255,255,255)" fill-opacity="0">{esc_ps}</text>"#,
                        x, y, font_size
                    ));
                }
                if !pe.trim().is_empty() {
                    let esc_pe = xml_escape(pe);
                    body.push_str(&format!(
                        r#"<text id="pp_sel_e_{idx}" x="{:.1}" y="{:.1}" font-family="{font_family}" font-size="{:.1}" font-weight="{weight}" font-style="{font_style}" fill="rgb(255,255,255)" fill-opacity="0">{esc_pe}</text>"#,
                        x, y, font_size
                    ));
                }
                sel_line_probes.push((idx, ps.to_string(), pe.to_string()));
            }
            if let Some((ms, me)) = opts.marked_range
                && me > ls
                && ms < le
            {
                let rel_s = ms.saturating_sub(ls).min(line.len());
                let rel_e = me.saturating_sub(ls).min(line.len());
                let ps = line.get(..rel_s).unwrap_or("");
                let pe = line.get(..rel_e).unwrap_or(line);
                if !ps.trim().is_empty() {
                    let esc_ps = xml_escape(ps);
                    body.push_str(&format!(
                        r#"<text id="pp_mk_s_{idx}" x="{:.1}" y="{:.1}" font-family="{font_family}" font-size="{:.1}" font-weight="{weight}" font-style="{font_style}" fill="rgb(255,255,255)" fill-opacity="0">{esc_ps}</text>"#,
                        x, y, font_size
                    ));
                }
                if !pe.trim().is_empty() {
                    let esc_pe = xml_escape(pe);
                    body.push_str(&format!(
                        r#"<text id="pp_mk_e_{idx}" x="{:.1}" y="{:.1}" font-family="{font_family}" font-size="{:.1}" font-weight="{weight}" font-style="{font_style}" fill="rgb(255,255,255)" fill-opacity="0">{esc_pe}</text>"#,
                        x, y, font_size
                    ));
                }
                marked_line_probes.push((idx, ps.to_string(), pe.to_string()));
            }
        }
    }

    let mut full_body = String::with_capacity(stroke_and_fill.len() + body.len() + 32);
    full_body.push_str(&stroke_and_fill);
    full_body.push_str(&body);

    // Keep SVG unrotated and apply `xform` at render time so every `usvg` measurement probe
    // (`pp_line_*`, `pp_caret_prefix`, `pp_sel_*`, `pp_mk_*`) stays in exact local coordinates.
    // Lay out the glyphs and their effect copy side by side.
    let layout = |body: &str| {
        let options = usvg::Options {
            fontdb: Arc::clone(system_fontdb()),
            ..usvg::Options::default()
        };
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{}" height="{}">{body}</svg>"#,
            pixmap.width(),
            pixmap.height(),
        );
        usvg::Tree::from_str(&svg, &options).ok()
    };
    let (tree, fx_tree) = if effect_group.is_empty() {
        (layout(&full_body), None)
    } else {
        rayon::join(|| layout(&full_body), || layout(&effect_group))
    };
    let tree = tree?;
    let mut pixmap_mut = pixmap.as_mut();
    let line_x = origin.x + pad_x + border;
    let xform = if rotation_rad.abs() > 1e-5 {
        Transform::from_rotate_at(rotation_rad.to_degrees(), pivot.x, pivot.y)
    } else {
        Transform::identity()
    };

    // Pass A: Exact tight background pill (hug actual `usvg`-shaped glyph widths, zero right-side slack!)
    if text_bg != TextBackground::None && !lines.is_empty() {
        let mut max_line_w = font_size * 0.8;
        for (idx, line) in lines.iter().copied().enumerate() {
            let w = if line.is_empty() {
                0.0
            } else {
                let right = measure_line_offset_x(
                    &tree,
                    &format!("pp_line_{idx}"),
                    line_x,
                    line,
                    font_size,
                    bold,
                    sc,
                );
                (right - line_x).max(0.0)
            };
            max_line_w = max_line_w.max(w);
        }
        let box_w = max_line_w + (pad_x + border) * 2.0;
        let box_h = lines.len() as f32 * line_height + (pad_y + border) * 2.0;
        let rx = (font_size * 0.32).clamp(4.0 * sc, 12.0 * sc);
        match text_bg {
            TextBackground::Filled => {
                if let Some(path) = build_rounded_rect_path(
                    origin.x,
                    origin.y,
                    origin.x + box_w,
                    origin.y + box_h,
                    rx,
                ) {
                    let mut p = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    p.set_color(Color::from_rgba8(
                        bg_color.r,
                        bg_color.g,
                        bg_color.b,
                        (bg_op * 255.0).round().clamp(0.0, 255.0) as u8,
                    ));
                    pixmap_mut.fill_path(&path, &p, FillRule::Winding, xform, None);
                }
            }
            TextBackground::Bordered => {
                let half_b = border * 0.5;
                if let Some(path) = build_rounded_rect_path(
                    origin.x + half_b,
                    origin.y + half_b,
                    origin.x + box_w - half_b,
                    origin.y + box_h - half_b,
                    rx,
                ) {
                    let mut fill_p = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    fill_p.set_color(Color::from_rgba8(
                        bg_color.r,
                        bg_color.g,
                        bg_color.b,
                        (bg_op * 0.88 * 255.0).round().clamp(0.0, 255.0) as u8,
                    ));
                    pixmap_mut.fill_path(&path, &fill_p, FillRule::Winding, xform, None);

                    let mut stroke_p = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    stroke_p.set_color(Color::from_rgba8(
                        color.r,
                        color.g,
                        color.b,
                        (fg_op * 255.0).round().clamp(0.0, 255.0) as u8,
                    ));
                    let stroke = Stroke {
                        width: border,
                        ..Stroke::default()
                    };
                    pixmap_mut.stroke_path(&path, &stroke_p, &stroke, xform, None);
                }
            }
            TextBackground::None => {}
        }
    }

    // Pass B: Selection highlights rendered BEHIND foreground glyphs with automatic contrast
    // against blue pills so selected text stays 100% razor-sharp!
    if draft_opts.is_some() {
        let sel_color = if text_bg != TextBackground::None
            && bg_color.b > 140
            && bg_color.b > bg_color.r.saturating_add(40)
        {
            Color::from_rgba8(255, 255, 255, 105)
        } else {
            Color::from_rgba8(59, 130, 246, 128)
        };
        for (idx, ps, pe) in sel_line_probes {
            let sx = measure_line_offset_x(
                &tree,
                &format!("pp_sel_s_{idx}"),
                line_x,
                &ps,
                font_size,
                bold,
                sc,
            );
            let ex = measure_line_offset_x(
                &tree,
                &format!("pp_sel_e_{idx}"),
                line_x,
                &pe,
                font_size,
                bold,
                sc,
            );
            let top = origin.y + pad_y + border + idx as f32 * line_height + font_size * 0.06;
            let h = (font_size * 1.22).max(12.0 * sc);
            if ex > sx + 0.5
                && let Some(path) = build_rounded_rect_path(sx, top, ex, top + h, 3.0 * sc)
            {
                let mut p = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                p.set_color(sel_color);
                pixmap_mut.fill_path(&path, &p, FillRule::Winding, xform, None);
            }
        }
    }

    // Pass B2: Monochromatic 1-channel integer Gaussian blur for Shadow / Neon Glow (avoids
    // `resvg`'s 4-channel `f64` IIR filter passes, running ~30x faster!).
    if let Some(fx_tree) = &fx_tree
        && matches!(text_effect, TextEffect::Shadow | TextEffect::Glow)
    {
        let fx_corners = [
            Vec2::new(fx_x, fx_y),
            Vec2::new(fx_x + fx_w, fx_y),
            Vec2::new(fx_x + fx_w, fx_y + fx_h),
            Vec2::new(fx_x, fx_y + fx_h),
        ]
        .map(|p| rotate_vec2(p, pivot, rotation_rad));
        let pw_i = pixmap_mut.width() as i32;
        let ph_i = pixmap_mut.height() as i32;
        let px0 = (fx_corners
            .iter()
            .map(|c| c.x)
            .fold(f32::INFINITY, f32::min)
            .floor() as i32)
            .clamp(0, pw_i);
        let py0 = (fx_corners
            .iter()
            .map(|c| c.y)
            .fold(f32::INFINITY, f32::min)
            .floor() as i32)
            .clamp(0, ph_i);
        let px1 = (fx_corners
            .iter()
            .map(|c| c.x)
            .fold(f32::NEG_INFINITY, f32::max)
            .ceil() as i32)
            .clamp(px0, pw_i);
        let py1 = (fx_corners
            .iter()
            .map(|c| c.y)
            .fold(f32::NEG_INFINITY, f32::max)
            .ceil() as i32)
            .clamp(py0, ph_i);
        let sub_w = (px1 - px0) as u32;
        let sub_h = (py1 - py0) as u32;

        if sub_w >= 2
            && sub_h >= 2
            && let Some(mut sub_pm) = Pixmap::new(sub_w, sub_h)
        {
            let sub_xform = xform.post_translate(-(px0 as f32), -(py0 as f32));
            render_tree(fx_tree, sub_xform, &mut sub_pm.as_mut());
            let sw = sub_w as usize;
            let sh = sub_h as usize;
            let mut alpha = vec![0u8; sw * sh];
            for (a_dst, px) in alpha
                .iter_mut()
                .zip(sub_pm.data().as_chunks::<4>().0.iter())
            {
                *a_dst = px[3];
            }

            let (cr, cg, cb, blurred_a) = if text_effect == TextEffect::Shadow {
                (
                    0u32,
                    0u32,
                    0u32,
                    gaussian_blur_alpha_1ch(&alpha, sw, sh, shadow_std),
                )
            } else {
                let (mut b_out, b_in) = rayon::join(
                    || gaussian_blur_alpha_1ch(&alpha, sw, sh, glow_outer_std),
                    || gaussian_blur_alpha_1ch(&alpha, sw, sh, glow_inner_std),
                );
                for (ao, &ai) in b_out.iter_mut().zip(b_in.iter()) {
                    let inv = (255 - *ao as u32) * (255 - ai as u32);
                    *ao = (255 - (inv + 127) / 255) as u8;
                }
                (
                    outline_color.r as u32,
                    outline_color.g as u32,
                    outline_color.b as u32,
                    b_out,
                )
            };

            let dst_w = pixmap_mut.width() as usize;
            let dst_data = pixmap_mut.data_mut();
            for ly in 0..sh {
                let a_row = &blurred_a[ly * sw..(ly + 1) * sw];
                let d_off = ((py0 as usize + ly) * dst_w + px0 as usize) * 4;
                let d_row = &mut dst_data[d_off..d_off + sw * 4];
                for (&sa_u8, d) in a_row.iter().zip(d_row.as_chunks_mut::<4>().0.iter_mut()) {
                    if sa_u8 == 0 {
                        continue;
                    }
                    let sa = sa_u8 as u32;
                    let sr = (cr * sa + 127) / 255;
                    let sg = (cg * sa + 127) / 255;
                    let sb = (cb * sa + 127) / 255;
                    let inv_sa = 255 - sa;
                    d[0] = (sr + (d[0] as u32 * inv_sa + 127) / 255).min(255) as u8;
                    d[1] = (sg + (d[1] as u32 * inv_sa + 127) / 255).min(255) as u8;
                    d[2] = (sb + (d[2] as u32 * inv_sa + 127) / 255).min(255) as u8;
                    d[3] = (sa + (d[3] as u32 * inv_sa + 127) / 255).min(255) as u8;
                }
            }
        }
    }

    // Pass B3: 3D extrusion, the same glyphs stacked one pixel apart.
    if let Some(fx_tree) = &fx_tree
        && text_effect == TextEffect::Emboss3d
    {
        let depth = (font_size * 0.16).clamp(3.0 * sc, 9.0 * sc).round() as usize;
        if rotation_rad.abs() > 1e-5 {
            for step in (1..=depth).rev() {
                let step = step as f32;
                render_tree(fx_tree, xform.pre_translate(step, step), &mut pixmap_mut);
            }
        } else if let Some(mut stamp) = Pixmap::new(pixmap_mut.width(), pixmap_mut.height()) {
            render_tree(fx_tree, xform, &mut stamp.as_mut());
            stack_extrusion(&mut pixmap_mut, &stamp, depth);
        }
    }

    // Pass C: Crisp vector glyphs + outlines ON TOP of pill, selection & effect
    render_tree(&tree, xform, &mut pixmap_mut);

    let _opts = draft_opts?;

    // Pass D: Crisp underline beneath active IME composition text.
    for (idx, ps, pe) in marked_line_probes {
        let sx = measure_line_offset_x(
            &tree,
            &format!("pp_mk_s_{idx}"),
            line_x,
            &ps,
            font_size,
            bold,
            sc,
        );
        let ex = measure_line_offset_x(
            &tree,
            &format!("pp_mk_e_{idx}"),
            line_x,
            &pe,
            font_size,
            bold,
            sc,
        );
        let top = origin.y + pad_y + border + idx as f32 * line_height + font_size * 0.12;
        let h = (font_size * 1.12).max(12.0 * sc);
        let u_y = top + h - 1.5 * sc;
        if let Some(u_rect) = Rect::from_xywh(sx, u_y, (ex - sx).max(2.0 * sc), 1.8 * sc) {
            let mut p = Paint::default();
            p.set_color(Color::from_rgba8(244, 244, 245, 240));
            pixmap_mut.fill_rect(u_rect, &p, xform, None);
        }
    }

    // Compute exact caret layout (returned so GPUI blinks it at 0ms without re-rendering SVG).
    let (caret_idx, caret_prefix) = caret_line_info.unwrap_or_else(|| {
        (
            lines.len().saturating_sub(1),
            lines.last().copied().unwrap_or("").to_string(),
        )
    });
    let caret_x = measure_line_offset_x(
        &tree,
        "pp_caret_prefix",
        line_x,
        &caret_prefix,
        font_size,
        bold,
        sc,
    );
    let caret_top = origin.y + pad_y + border + caret_idx as f32 * line_height + font_size * 0.10;
    let caret_h = (font_size * 1.14).max(12.0 * sc);
    Some((caret_x, caret_top, caret_h))
}

#[allow(clippy::too_many_arguments)]
fn render_step_number_svg(
    pixmap: &mut Pixmap,
    center: Vec2,
    number: u32,
    radius: f32,
    fill_color: Rgba8,
    outline_color: Rgba8,
    outline_width: f32,
    opacity: f32,
    rotation_rad: f32,
) {
    let font_size = step_badge_font_size(radius, number);
    let digit = step_badge_digit_color(fill_color);
    let fill_op = ((fill_color.a as f32 / 255.0) * opacity).clamp(0.0, 1.0);
    let out_op = ((outline_color.a as f32 / 255.0) * opacity).clamp(0.0, 1.0);
    let ring_attrs = if outline_width > 0.5 {
        format!(
            r#"stroke="rgb({},{},{})" stroke-opacity="{:.3}" stroke-width="{:.1}""#,
            outline_color.r, outline_color.g, outline_color.b, out_op, outline_width
        )
    } else {
        r#"stroke="none""#.to_string()
    };
    let options = usvg::Options {
        fontdb: Arc::clone(system_fontdb()),
        ..usvg::Options::default()
    };

    // Measure the exact vector ink bounding box of the shaped digits (`1..=99`) so every
    // single- and double-digit label (e.g. `10`, `11`, `14`, `77`, `99`) centers optically
    // on `(center.x, center.y)` with sub-pixel accuracy on both live GPU and exported PNG.
    let probe_svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="512" height="512"><text id="pp_step_num" x="0" y="0" font-family="{fam}" font-size="{fs:.2}" font-weight="700">{num}</text></svg>"#,
        fam = STEP_BADGE_FONT_FAMILY,
        fs = font_size,
        num = number,
    );
    let (tx, ty, anchor_attr) = usvg::Tree::from_str(&probe_svg, &options)
        .ok()
        .and_then(|tree| {
            let bb = tree.node_by_id("pp_step_num")?.bounding_box();
            if bb.width() > 0.1 && bb.height() > 0.1 {
                let ink_cx = (bb.left() + bb.right()) * 0.5;
                let ink_cy = (bb.top() + bb.bottom()) * 0.5;
                Some((center.x - ink_cx, center.y - ink_cy, ""))
            } else {
                None
            }
        })
        .unwrap_or((
            center.x,
            center.y + font_size * 0.365,
            r#" text-anchor="middle""#,
        ));

    let inner = format!(
        r#"<circle cx="{cx:.2}" cy="{cy:.2}" r="{rad:.2}" fill="rgb({r},{g},{b})" fill-opacity="{op:.3}" {ring_attrs} />
           <text x="{tx:.3}" y="{ty:.3}"{anchor} font-family="{fam}" font-size="{fs:.2}" font-weight="700" fill="rgb({dr},{dg},{db})" fill-opacity="{op:.3}">{num}</text>"#,
        cx = center.x,
        cy = center.y,
        rad = radius,
        r = fill_color.r,
        g = fill_color.g,
        b = fill_color.b,
        dr = digit.r,
        dg = digit.g,
        db = digit.b,
        op = fill_op,
        ring_attrs = ring_attrs,
        tx = tx,
        ty = ty,
        anchor = anchor_attr,
        fam = STEP_BADGE_FONT_FAMILY,
        fs = font_size,
        num = number,
    );
    let wrapped = if rotation_rad.abs() > 1e-5 {
        format!(
            r#"<g transform="rotate({:.3} {:.2} {:.2})">{inner}</g>"#,
            rotation_rad.to_degrees(),
            center.x,
            center.y,
        )
    } else {
        inner
    };
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}">{wrapped}</svg>"#,
        w = pixmap.width(),
        h = pixmap.height(),
    );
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
            rotation_rad: 0.0,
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
            rotation_rad: 0.0,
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
            rotation_rad: 0.0,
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
            rotation_rad: 0.0,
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
            rotation_rad: 0.0,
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
    fn windows_mixed_dpi_snap_and_export_share_physical_seams() {
        use pinpaste_core::geometry::{DisplayId, LogicalPoint, MonitorInfo};
        use pinpaste_core::snip::{DetectedElement, DetectedKind, SnipSession, windows_snip_space};
        for (origin, left_scale, right_scale) in [
            (0, 1., 1.5),
            (0, 1., 2.),
            (-1920, 2., 1.),
            (-1920, 1.25, 1.5),
        ] {
            let display = |id, x, scale, color: [u8; 4]| CapturedDisplay {
                monitor: MonitorInfo {
                    id: DisplayId(id),
                    name: String::new(),
                    is_primary: x == 0,
                    logical_bounds: LogicalRect::new(x as f32, 0., 1920., 60.).divided_by(scale),
                    physical_bounds: PhysicalRect::new(x, 0, 1920, 60),
                    scale_factor: scale,
                },
                frame: BgraFrame::from_rgba(1920, 60, &color.repeat(1920 * 60)),
                mosaic_cache: None,
                blur_cache: None,
            };
            let mut displays = vec![
                display(1, origin, left_scale, [255, 0, 0, 255]),
                display(2, origin + 1920, right_scale, [0, 0, 255, 255]),
            ];
            let seam = (origin + 1920) as f32;
            let rect = LogicalRect::new(seam - 120., 10., 800., 40.);
            let mut windows = vec![DetectedElement {
                bounds_logical: rect,
                display_id: DisplayId(2),
                z_order: 0,
                kind: DetectedKind::Window {
                    pid: 42,
                    title: String::new(),
                },
            }];
            let native = [displays[0].monitor.clone(), displays[1].monitor.clone()];
            let (target, bounds, dpi) =
                pinpaste_core::snip::windows_pin_placement(&native, rect, 1.);
            assert_eq!(target.unwrap().id, DisplayId(2));
            assert_eq!(dpi, right_scale);
            assert_eq!(bounds, rect.divided_by(right_scale));
            assert_eq!(windows_snip_space(&mut displays, &mut windows), 1.);
            assert_eq!(
                displays[0].monitor.logical_bounds.right(),
                displays[1].monitor.logical_bounds.x
            );
            let mut session = SnipSession::new(1, displays.clone(), windows);
            for x in [seam - 70., seam + 50.] {
                let point = LogicalPoint::new(x, 30.);
                session.update_hover(point);
                assert_eq!(session.active_hover_rect, Some(rect));
                session.begin_drag(point);
                session.finish_drag();
                assert_eq!(session.selection, Some(rect));
                session.clear_selection();
            }
            let (out, scale) =
                OffscreenCompositor::crop_displays(&[&displays[0], &displays[1]], rect).unwrap();
            assert_eq!((out.width, out.height, scale), (800, 40, 1.));
            assert_eq!(out.pixel_at(119, 10), Some(Rgba8::rgb(255, 0, 0)));
            assert_eq!(out.pixel_at(120, 10), Some(Rgba8::rgb(0, 0, 255)));
        }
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
    fn a_selection_across_screens_keeps_the_pixels_of_each() {
        use pinpaste_core::geometry::{DisplayId, MonitorInfo};

        let screen = |id: u8, left: f32, width: u32, scale: f32| {
            let height = 90;
            let pixels = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
            CapturedDisplay {
                monitor: MonitorInfo {
                    id: DisplayId(id as u64),
                    name: String::new(),
                    is_primary: id == 1,
                    logical_bounds: LogicalRect::new(
                        left,
                        0.0,
                        width as f32 / scale,
                        height as f32 / scale,
                    ),
                    physical_bounds: PhysicalRect::new(0, 0, width, height),
                    scale_factor: scale,
                },
                frame: BgraFrame {
                    width,
                    height,
                    stride: width * 4,
                    pixels: pixels
                        .flat_map(|(x, y)| [x as u8, (x >> 8) as u8 | id << 6, y as u8, 255])
                        .collect(),
                },
                mosaic_cache: None,
                blur_cache: None,
            }
        };
        let pixel = |frame: &BgraFrame, x: u32, y: u32| -> [u8; 4] {
            let start = (y * frame.stride + x * 4) as usize;
            frame.pixels[start..start + 4].try_into().unwrap()
        };

        // Of these widths, `x / width * width` is less than `x` for some `x` in single precision.
        let [a, b] = [screen(1, 0.0, 777, 1.0), screen(2, 777.0, 1511, 1.0)];
        for start in [0.0, 100.0, 100.3, 100.7] {
            let selection = LogicalRect::new(start, 3.0, 2000.0, 40.0);
            let (out, _) = OffscreenCompositor::crop_displays(&[&a, &b], selection).unwrap();
            assert_eq!((out.width, out.height), (2000, 40));
            for (x, y) in (0..40).flat_map(|y| (0..2000).map(move |x| (x, y))) {
                let from = start.round() as u32 + x;
                let expected = match from.checked_sub(777) {
                    Some(from) => pixel(&b.frame, from, y + 3),
                    None => pixel(&a.frame, from, y + 3),
                };
                assert_eq!(pixel(&out, x, y), expected, "from {start}: {x}, {y}");
            }
        }

        // One pixel of the second screen is as large as four of the first.
        let [a, b] = [screen(1, 0.0, 778, 2.0), screen(2, 389.0, 300, 1.0)];
        let selection = LogicalRect::new(100.0, 3.0, 500.0, 40.0);
        let (out, scale) = OffscreenCompositor::crop_displays(&[&a, &b], selection).unwrap();
        assert_eq!((out.width, out.height, scale), (1000, 80, 2.0));
        for (x, y) in (0..80).flat_map(|y| (0..1000).map(move |x| (x, y))) {
            let expected = if x < 578 {
                pixel(&a.frame, x + 200, y + 6)
            } else {
                pixel(&b.frame, (x - 578) / 2, y / 2 + 3)
            };
            assert_eq!(pixel(&out, x, y), expected, "{x}, {y}");
        }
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
            rotation_rad: 0.0,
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

        // 1. Inner / Dual (Both Sides) / Outer decorative borders on black canvas
        let black = BgraFrame::from_rgba(100, 100, &[0, 0, 0, 255].repeat(100 * 100));
        let make_rect = |align: StrokeAlign, fill_mode: ShapeFillMode| {
            let mut style = AnnotationStyle {
                color: Rgba8::rgb(255, 0, 0),
                fill_color: Rgba8::rgb(0, 0, 255),
                outline_color: Rgba8::rgb(255, 255, 255),
                stroke_width: 4.0,
                outline_width: 3.0,
                stroke_align: align,
                ..Default::default()
            };
            style.set_fill_mode(fill_mode);
            AnnotationItem {
                id: AnnotationId(1),
                style,
                geometry: AnnotationGeometry::Rect {
                    min: Vec2::new(24.0, 24.0),
                    max: Vec2::new(76.0, 76.0),
                    corner_radius: 0.0,
                },
                z_index: 0,
                rotation_rad: 0.0,
            }
        };

        // 1a. Inner Border (StrokeAndFill): outside (20,50) stays pure black, primary (24,50) is Red,
        // inner border (27,50) is White, center (50,50) is Blue fill!
        let out_in = OffscreenCompositor::composite(
            &black,
            &[make_rect(StrokeAlign::Inside, ShapeFillMode::StrokeAndFill)],
        )
        .unwrap();
        assert_eq!(out_in.pixel_at(20, 50), Some(Rgba8::rgb(0, 0, 0)));
        assert_eq!(out_in.pixel_at(24, 50), Some(Rgba8::rgb(255, 0, 0)));
        assert_eq!(out_in.pixel_at(27, 50), Some(Rgba8::rgb(255, 255, 255)));
        assert_eq!(out_in.pixel_at(50, 50), Some(Rgba8::rgb(0, 0, 255)));

        // 1b. Dual Border (StrokeAndFill): BOTH outside (20,50) AND inside (27,50) are White,
        // sandwiching the primary Red stroke at (24,50)!
        let out_dual = OffscreenCompositor::composite(
            &black,
            &[make_rect(StrokeAlign::Center, ShapeFillMode::StrokeAndFill)],
        )
        .unwrap();
        assert_eq!(out_dual.pixel_at(20, 50), Some(Rgba8::rgb(255, 255, 255)));
        assert_eq!(out_dual.pixel_at(24, 50), Some(Rgba8::rgb(255, 0, 0)));
        assert_eq!(out_dual.pixel_at(27, 50), Some(Rgba8::rgb(255, 255, 255)));

        // 1c. Outer Border (StrokeAndFill): outside (20,50) is White, primary (24,50) is Red,
        // inside (27,50) is pure Blue fill (no inner white line)!
        let out_out = OffscreenCompositor::composite(
            &black,
            &[make_rect(
                StrokeAlign::Outside,
                ShapeFillMode::StrokeAndFill,
            )],
        )
        .unwrap();
        assert_eq!(out_out.pixel_at(20, 50), Some(Rgba8::rgb(255, 255, 255)));
        assert_eq!(out_out.pixel_at(24, 50), Some(Rgba8::rgb(255, 0, 0)));
        assert_eq!(out_out.pixel_at(27, 50), Some(Rgba8::rgb(0, 0, 255)));

        // 1d. Filled-only Dual Border: outside (22,50) is White, 3px Blue strip at (25,50),
        // inset inner border (28,50) is White, center (50,50) is Blue!
        let out_filled_dual = OffscreenCompositor::composite(
            &black,
            &[make_rect(StrokeAlign::Center, ShapeFillMode::Filled)],
        )
        .unwrap();
        assert_eq!(
            out_filled_dual.pixel_at(22, 50),
            Some(Rgba8::rgb(255, 255, 255))
        );
        assert_eq!(
            out_filled_dual.pixel_at(25, 50),
            Some(Rgba8::rgb(0, 0, 255))
        );
        assert_eq!(
            out_filled_dual.pixel_at(28, 50),
            Some(Rgba8::rgb(255, 255, 255))
        );
        assert_eq!(
            out_filled_dual.pixel_at(50, 50),
            Some(Rgba8::rgb(0, 0, 255))
        );

        // 1e. Dashed Hollow Dual Border must remain 1:1 phase-locked with clean black gaps (no merged white tube)
        let mut dashed_dual = make_rect(StrokeAlign::Center, ShapeFillMode::Hollow);
        dashed_dual.style.stroke_dash = StrokeDash::Dashed;
        let out_dashed = OffscreenCompositor::composite(&black, &[dashed_dual]).unwrap();
        // Top edge y=24 from x=24..76 should have BOTH pure red dash pixels AND pure black gap pixels!
        let mut saw_red = false;
        let mut saw_gap = false;
        for x in 28..72 {
            let p = out_dashed.pixel_at(x, 24).unwrap();
            if p.r > 220 && p.g < 40 && p.b < 40 {
                saw_red = true;
            }
            if p.r < 10 && p.g < 10 && p.b < 10 {
                saw_gap = true;
            }
        }
        assert!(
            saw_red && saw_gap,
            "dashed dual border must keep clean open gaps between red dashes (saw_red={saw_red}, saw_gap={saw_gap})"
        );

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
            rotation_rad: 0.0,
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
            rotation_rad: 0.0,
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
            rotation_rad: 0.0,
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

    #[test]
    fn incremental_redaction_canvas_matches_full_composite_and_renders_outlines_and_text_fx() {
        // 1. Incremental redaction append across 10 strokes + active draft matches composite bit-for-bit
        let mut rgba = Vec::with_capacity(64 * 64 * 4);
        for y in 0..64u32 {
            for x in 0..64u32 {
                let v = if (x / 2 + y / 2).is_multiple_of(2) {
                    240u8
                } else {
                    20u8
                };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let base = BgraFrame::from_rgba(64, 64, &rgba);
        let mut cache = RedactionFilterCache::default();
        let mut inc = IncrementalRedactionCanvas::default();
        let mut committed = Vec::new();
        for i in 0..8u32 {
            committed.push(AnnotationItem::new(
                AnnotationStyle::default(),
                AnnotationGeometry::Mosaic {
                    strokes: vec![
                        Vec2::new(6.0 + i as f32 * 6.0, 10.0),
                        Vec2::new(6.0 + i as f32 * 6.0, 30.0),
                    ],
                    brush_radius: 5.0,
                    block_size: 4,
                },
            ));
            assert!(inc.sync_committed(&base, &committed, &mut cache));
        }
        // Re-syncing with identical committed list is a zero-work no-op
        assert!(!inc.sync_committed(&base, &committed, &mut cache));

        let draft = AnnotationItem::new(
            AnnotationStyle::default(),
            AnnotationGeometry::GaussianBlur {
                strokes: vec![Vec2::new(10.0, 20.0), Vec2::new(50.0, 20.0)],
                brush_radius: 6.0,
                sigma: 3.0,
            },
        );
        let (draft_rect, draft_frame) = inc
            .render_draft_region(&base, &draft, &mut cache)
            .expect("draft region");
        let mut all = committed.clone();
        all.push(draft);
        let full = OffscreenCompositor::composite(&base, &all).unwrap();
        for dy in 0..draft_frame.height {
            for dx in 0..draft_frame.width {
                assert_eq!(
                    draft_frame.pixel_at(dx, dy),
                    full.pixel_at(draft_rect.x as u32 + dx, draft_rect.y as u32 + dy),
                    "incremental draft diverged at ({dx},{dy})"
                );
            }
        }

        // 2. Universal outer contour border renders white rim around red arrow on black canvas
        let black = BgraFrame::from_rgba(120, 80, &[0, 0, 0, 255].repeat(120 * 80));
        let outlined_arrow = AnnotationItem::new(
            AnnotationStyle {
                color: Rgba8::rgb(239, 68, 68),
                outline_color: Rgba8::rgb(255, 255, 255),
                outline_width: 3.0,
                stroke_width: 4.0,
                arrow_style: ArrowStyle::Tapered,
                ..Default::default()
            },
            AnnotationGeometry::Arrow {
                start: Vec2::new(16.0, 40.0),
                end: Vec2::new(100.0, 40.0),
                head_size: 18.0,
            },
        );
        let out_a = OffscreenCompositor::composite(&black, &[outlined_arrow]).unwrap();
        let white_outline_px = (0..80u32)
            .flat_map(|y| (0..120u32).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                out_a
                    .pixel_at(x, y)
                    .is_some_and(|c| c.r > 220 && c.g > 220 && c.b > 220)
            })
            .count();
        assert!(
            white_outline_px > 40,
            "expected visible white outer border around arrow, got {white_outline_px}"
        );

        // 3. All 4 artistic TextEffects + rotation produce valid non-empty preview bitmaps
        for fx in [
            TextEffect::Outline,
            TextEffect::Shadow,
            TextEffect::Glow,
            TextEffect::Emboss3d,
        ] {
            let mut item = AnnotationItem::new(
                AnnotationStyle {
                    color: Rgba8::rgb(255, 255, 255),
                    outline_color: Rgba8::rgb(59, 130, 246),
                    outline_width: 3.0,
                    font_size: 24.0,
                    text_bold: true,
                    text_effect: fx,
                    ..Default::default()
                },
                AnnotationGeometry::Text {
                    origin: Vec2::new(20.0, 20.0),
                    content: "Effect".into(),
                    max_width: None,
                    bold: true,
                },
            );
            item.rotation_rad = 15.0_f32.to_radians();
            let (rect, bmp) =
                OffscreenCompositor::render_text_preview_bitmap(&item, 1.0).expect("text bitmap");
            assert!(rect.width > 40.0 && rect.height > 20.0);
            let visible = (0..bmp.height)
                .flat_map(|y| (0..bmp.width).map(move |x| (x, y)))
                .filter(|&(x, y)| bmp.pixel_at(x, y).is_some_and(|c| c.a > 20))
                .count();
            assert!(
                visible > 80,
                "expected visible pixels for {fx:?}, got {visible}"
            );
        }

        // 4. Live WYSIWYG TextDraft bitmap renders distinct Outline / Glow / 3D / Plain + caret
        let default_text_style =
            AnnotationStyle::default_for_tool(pinpaste_core::annotation::AnnotationTool::Text);
        let draft_outline = AnnotationItem::new(
            default_text_style,
            AnnotationGeometry::Text {
                origin: Vec2::new(10.0, 10.0),
                content: "1111".into(),
                max_width: None,
                bold: true,
            },
        );
        let (_, bmp_outline, caret_end) =
            OffscreenCompositor::render_text_draft_bitmap(&draft_outline, 2.0, 4, None, None)
                .expect("outline draft bitmap");
        let (_, _, caret_mid) =
            OffscreenCompositor::render_text_draft_bitmap(&draft_outline, 2.0, 2, None, None)
                .expect("mid caret");
        assert!(
            caret_mid.x < caret_end.x - 4.0,
            "mid-text caret must sit strictly left of end caret: mid={} end={}",
            caret_mid.x,
            caret_end.x
        );
        let red_outline_px = (0..bmp_outline.height)
            .flat_map(|y| (0..bmp_outline.width).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                bmp_outline
                    .pixel_at(x, y)
                    .is_some_and(|c| c.a > 120 && c.r > 200 && c.g < 100 && c.b < 100)
            })
            .count();
        assert!(
            red_outline_px > 120,
            "expected visible #EF4444 red outline pixels on live draft, got {red_outline_px}"
        );

        let mut plain_style = default_text_style;
        plain_style.text_effect = TextEffect::None;
        plain_style.outline_width = 0.0;
        let draft_plain = AnnotationItem::new(
            plain_style,
            AnnotationGeometry::Text {
                origin: Vec2::new(10.0, 10.0),
                content: "1111".into(),
                max_width: None,
                bold: true,
            },
        );
        let (_, bmp_plain, _) =
            OffscreenCompositor::render_text_draft_bitmap(&draft_plain, 2.0, 4, None, None)
                .expect("plain draft bitmap");
        let red_plain_px = (0..bmp_plain.height)
            .flat_map(|y| (0..bmp_plain.width).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                bmp_plain
                    .pixel_at(x, y)
                    .is_some_and(|c| c.a > 120 && c.r > 200 && c.g < 100 && c.b < 100)
            })
            .count();
        assert_eq!(
            red_plain_px, 0,
            "plain text draft must not retain outline pixels after clearing outline"
        );

        // 5. Rotated StepNumber live preview bitmap matches rotated offscreen export
        let mut rot_step = AnnotationItem::new(
            AnnotationStyle::default_for_tool(
                pinpaste_core::annotation::AnnotationTool::StepNumber,
            ),
            AnnotationGeometry::StepNumber {
                center: Vec2::new(32.0, 32.0),
                number: 7,
                radius: 16.0,
            },
        );
        rot_step.rotation_rad = 30.0_f32.to_radians();
        assert!(rot_step.needs_rich_text_bitmap());
        let (srect, sbmp) =
            OffscreenCompositor::render_text_preview_bitmap(&rot_step, 2.0).expect("step bitmap");
        assert!(srect.width >= 32.0 && sbmp.width >= 64);
        let step_red_px = (0..sbmp.height)
            .flat_map(|y| (0..sbmp.width).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                sbmp.pixel_at(x, y)
                    .is_some_and(|c| c.a > 200 && c.r > 200 && c.g < 100)
            })
            .count();
        assert!(
            step_red_px > 500,
            "expected solid rotated step badge bitmap"
        );
    }

    #[test]
    fn thirty_mosaic_strokes_on_full_hd_stay_fast_per_draft_frame() {
        let base = BgraFrame::from_rgba(1920, 1080, &[30, 30, 34, 255].repeat(1920 * 1080));
        let mut cache = RedactionFilterCache::default();
        let mut inc = IncrementalRedactionCanvas::default();
        let mut committed = Vec::new();

        for i in 0..30u32 {
            let y = 30.0 + (i as f32) * 32.0;
            committed.push(AnnotationItem::new(
                AnnotationStyle::default(),
                AnnotationGeometry::Mosaic {
                    strokes: vec![Vec2::new(40.0, y), Vec2::new(400.0, y)],
                    brush_radius: 13.0,
                    block_size: 6,
                },
            ));
            inc.sync_committed(&base, &committed, &mut cache);
        }

        // Measure 30 consecutive live pointer-move frames on stroke #31 after 30 committed strokes on 1080p!
        let start = std::time::Instant::now();
        let mut pts = vec![Vec2::new(100.0, 500.0)];
        for step in 1..=30u32 {
            pts.push(Vec2::new(100.0 + step as f32 * 8.0, 500.0));
            let draft = AnnotationItem::new(
                AnnotationStyle::default(),
                AnnotationGeometry::Mosaic {
                    strokes: pts.clone(),
                    brush_radius: 13.0,
                    block_size: 6,
                },
            );
            assert!(!inc.sync_committed(&base, &committed, &mut cache));
            let (rect, _) = inc
                .render_draft_region(&base, &draft, &mut cache)
                .expect("draft");
            assert!(rect.width < 400 && rect.height < 60);
        }
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        assert!(
            elapsed_ms < 250.0,
            "30 live draft frames after 30 committed strokes on 1080p took {elapsed_ms:.2}ms"
        );
    }

    #[test]
    fn all_twelve_tools_interactive_post_draw_controls_produce_visible_pixel_diffs() {
        use pinpaste_core::annotation::{
            AnnotationTool, ArrowStyle, MosaicEffect, MosaicShape, ShapeFillMode, StrokeAlign,
            StrokeDash, TextBackground, TextEffect,
        };
        use pinpaste_core::geometry::{
            DisplayId, LogicalPoint, LogicalRect, MonitorInfo, PhysicalRect,
        };
        use pinpaste_core::snip::{CapturedDisplay, SnipSession};

        // Textured dark editor-like canvas so Fill, Mosaic, Blur, and Spotlight are all unmistakable.
        let (w, h) = (480u32, 320u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                let stripe = ((x / 3 + y / 3) % 2) as u8;
                let block = if (160..240).contains(&x) { 140 } else { 0 };
                rgba[i] = 16 + stripe * 44 + block;
                rgba[i + 1] = 18 + stripe * 52 + block / 2;
                rgba[i + 2] = 24 + stripe * 70;
                rgba[i + 3] = 255;
            }
        }
        let base = BgraFrame::from_rgba(w, h, &rgba);
        let mon = MonitorInfo {
            id: DisplayId(1),
            name: "Test".into(),
            is_primary: true,
            logical_bounds: LogicalRect::new(0.0, 0.0, w as f32, h as f32),
            physical_bounds: PhysicalRect::new(0, 0, w, h),
            scale_factor: 1.0,
        };
        let make_session = || {
            let mut s = SnipSession::new(
                1,
                vec![CapturedDisplay {
                    monitor: mon.clone(),
                    frame: base.clone(),
                    mosaic_cache: None,
                    blur_cache: None,
                }],
                vec![],
            );
            s.select_rect(LogicalRect::new(0.0, 0.0, w as f32, h as f32));
            s
        };
        let render = |s: &SnipSession| {
            OffscreenCompositor::composite(&base, &s.annotations.items).expect("composite")
        };
        let diff_px = |a: &BgraFrame, b: &BgraFrame| -> usize {
            a.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .zip(b.pixels.as_chunks::<4>().0.iter())
                .filter(|(p, q)| {
                    p[0].abs_diff(q[0]) > 2 || p[1].abs_diff(q[1]) > 2 || p[2].abs_diff(q[2]) > 2
                })
                .count()
        };
        let assert_control_visible =
            |s: &mut SnipSession, prev: &mut BgraFrame, label: &str, f: fn(&mut SnipSession)| {
                f(s);
                let next = render(s);
                let changed = diff_px(prev, &next);
                assert!(
                    changed > 0,
                    "interactive control `{label}` produced 0 changed pixels!"
                );
                *prev = next;
            };

        // 1. RECT: draw default Rect, then tweak EVERY SINGLE control WITHOUT leaving Rect tool!
        {
            let mut s = make_session();
            s.set_active_tool(Some(AnnotationTool::Rect));
            s.begin_drag(LogicalPoint::new(80.0, 60.0));
            s.update_drag(LogicalPoint::new(260.0, 190.0));
            s.finish_drag();
            assert!(s.annotations.selected_id.is_some());
            let mut prev = render(&s);
            assert!(diff_px(&base, &prev) > 100, "initial Rect must be visible");

            assert_control_visible(&mut s, &mut prev, "Rect FillMode::Filled", |s| {
                s.update_active_style(|st| st.set_fill_mode(ShapeFillMode::Filled));
            });
            assert_control_visible(&mut s, &mut prev, "Rect FillColor Emerald", |s| {
                s.update_active_style(|st| st.fill_color = Rgba8::rgb(34, 197, 94));
            });
            assert_control_visible(&mut s, &mut prev, "Rect FillMode::StrokeAndFill", |s| {
                s.update_active_style(|st| st.set_fill_mode(ShapeFillMode::StrokeAndFill));
            });
            assert_control_visible(&mut s, &mut prev, "Rect StrokeWidth 8px", |s| {
                s.update_active_style(|st| st.stroke_width = 8.0);
            });
            assert_control_visible(&mut s, &mut prev, "Rect OutlineWidth 3px White", |s| {
                s.update_active_style(|st| {
                    st.outline_width = 3.0;
                    st.outline_color = Rgba8::rgb(255, 255, 255);
                });
            });
            assert_control_visible(&mut s, &mut prev, "Rect Border::Inside", |s| {
                s.update_active_style(|st| st.stroke_align = StrokeAlign::Inside);
            });
            assert_control_visible(&mut s, &mut prev, "Rect Border::Dual (Center)", |s| {
                s.update_active_style(|st| st.stroke_align = StrokeAlign::Center);
            });
            assert_control_visible(&mut s, &mut prev, "Rect Border::Outside", |s| {
                s.update_active_style(|st| st.stroke_align = StrokeAlign::Outside);
            });
            assert_control_visible(&mut s, &mut prev, "Rect StrokeDash::Dashed", |s| {
                s.update_active_style(|st| st.stroke_dash = StrokeDash::Dashed);
            });
            assert_control_visible(&mut s, &mut prev, "Rect CornerRadius 22px", |s| {
                s.update_active_style(|st| st.corner_radius = 22.0);
            });
            assert_control_visible(&mut s, &mut prev, "Rect StrokeColor Yellow", |s| {
                s.update_active_style(|st| st.color = Rgba8::rgb(234, 179, 8));
            });
            assert_control_visible(&mut s, &mut prev, "Rect Opacity 50%", |s| {
                s.update_active_style(|st| st.opacity = 0.5);
            });
            assert_control_visible(&mut s, &mut prev, "Rect Rotation 20 deg", |s| {
                s.set_selected_rotation_deg(20.0);
            });
            // Dragging empty canvas immediately authors a 2nd Rect cleanly
            s.begin_drag(LogicalPoint::new(320.0, 60.0));
            s.update_drag(LogicalPoint::new(430.0, 150.0));
            s.finish_drag();
            assert_eq!(s.annotations.items.len(), 2);
        }

        // 2. ELLIPSE: draw default Ellipse, then tweak EVERY control live!
        {
            let mut s = make_session();
            s.set_active_tool(Some(AnnotationTool::Ellipse));
            s.begin_drag(LogicalPoint::new(100.0, 70.0));
            s.update_drag(LogicalPoint::new(280.0, 210.0));
            s.finish_drag();
            let mut prev = render(&s);
            assert!(diff_px(&base, &prev) > 100);

            assert_control_visible(&mut s, &mut prev, "Ellipse StrokeAndFill", |s| {
                s.update_active_style(|st| st.set_fill_mode(ShapeFillMode::StrokeAndFill));
            });
            assert_control_visible(&mut s, &mut prev, "Ellipse FillColor Purple", |s| {
                s.update_active_style(|st| st.fill_color = Rgba8::rgb(168, 85, 247));
            });
            assert_control_visible(&mut s, &mut prev, "Ellipse StrokeWidth 8px", |s| {
                s.update_active_style(|st| st.stroke_width = 8.0);
            });
            assert_control_visible(&mut s, &mut prev, "Ellipse Outline 3px", |s| {
                s.update_active_style(|st| st.outline_width = 3.0);
            });
            assert_control_visible(&mut s, &mut prev, "Ellipse Border::Inside", |s| {
                s.update_active_style(|st| st.stroke_align = StrokeAlign::Inside);
            });
            assert_control_visible(&mut s, &mut prev, "Ellipse Border::Dual", |s| {
                s.update_active_style(|st| st.stroke_align = StrokeAlign::Center);
            });
            assert_control_visible(&mut s, &mut prev, "Ellipse Border::Outside", |s| {
                s.update_active_style(|st| st.stroke_align = StrokeAlign::Outside);
            });
            assert_control_visible(&mut s, &mut prev, "Ellipse Dashed", |s| {
                s.update_active_style(|st| st.stroke_dash = StrokeDash::Dashed);
            });
            assert_control_visible(&mut s, &mut prev, "Ellipse Opacity 45%", |s| {
                s.update_active_style(|st| st.opacity = 0.45);
            });
            assert_control_visible(&mut s, &mut prev, "Ellipse Rotation 28 deg", |s| {
                s.set_selected_rotation_deg(28.0);
            });
        }

        // 3. ARROW: draw Arrow, tweak Single/Double/Tapered, Dashed, Outline, Width, Color, endpoint drag!
        {
            let mut s = make_session();
            s.set_active_tool(Some(AnnotationTool::Arrow));
            s.begin_drag(LogicalPoint::new(70.0, 200.0));
            s.update_drag(LogicalPoint::new(340.0, 90.0));
            s.finish_drag();
            let mut prev = render(&s);
            assert!(diff_px(&base, &prev) > 100);

            assert_control_visible(&mut s, &mut prev, "Arrow Single", |s| {
                s.update_active_style(|st| st.arrow_style = ArrowStyle::Single);
            });
            assert_control_visible(&mut s, &mut prev, "Arrow Double", |s| {
                s.update_active_style(|st| st.arrow_style = ArrowStyle::Double);
            });
            assert_control_visible(&mut s, &mut prev, "Arrow Dashed", |s| {
                s.update_active_style(|st| st.stroke_dash = StrokeDash::Dashed);
            });
            assert_control_visible(&mut s, &mut prev, "Arrow Outline 3px", |s| {
                s.update_active_style(|st| st.outline_width = 3.0);
            });
            assert_control_visible(&mut s, &mut prev, "Arrow Color Cyan", |s| {
                s.update_active_style(|st| st.color = Rgba8::rgb(6, 182, 212));
            });
            assert_control_visible(&mut s, &mut prev, "Arrow Tapered", |s| {
                s.update_active_style(|st| st.arrow_style = ArrowStyle::Tapered);
            });
            // Drag ArrowEnd endpoint handle directly while STILL in Arrow tool!
            assert_control_visible(&mut s, &mut prev, "Arrow direct endpoint drag", |s| {
                s.begin_drag(LogicalPoint::new(340.0, 90.0));
                s.update_drag(LogicalPoint::new(390.0, 230.0));
                s.finish_drag();
            });
            assert_eq!(s.annotations.items.len(), 1);
        }

        // 4. POLYLINE: draw line, tweak Dashed, Outline, Width, Color, Opacity!
        {
            let mut s = make_session();
            s.set_active_tool(Some(AnnotationTool::Polyline));
            s.begin_drag(LogicalPoint::new(60.0, 120.0));
            s.update_drag(LogicalPoint::new(360.0, 180.0));
            s.finish_drag();
            let mut prev = render(&s);

            assert_control_visible(&mut s, &mut prev, "Polyline Dashed", |s| {
                s.update_active_style(|st| st.stroke_dash = StrokeDash::Dashed);
            });
            assert_control_visible(&mut s, &mut prev, "Polyline Outline 3px", |s| {
                s.update_active_style(|st| st.outline_width = 3.0);
            });
            assert_control_visible(&mut s, &mut prev, "Polyline Width 9px", |s| {
                s.update_active_style(|st| st.stroke_width = 9.0);
            });
            assert_control_visible(&mut s, &mut prev, "Polyline Color Orange", |s| {
                s.update_active_style(|st| st.color = Rgba8::rgb(249, 115, 22));
            });
        }

        // 5 & 6. BRUSH & HIGHLIGHTER: changing style after stroke #1 prepares stroke #2 cleanly
        // without corrupting stroke #1; selecting stroke #1 in `Select` live-restyles every control!
        for tool in [AnnotationTool::Brush, AnnotationTool::Highlighter] {
            let mut s = make_session();
            s.set_active_tool(Some(tool));
            s.begin_drag(LogicalPoint::new(60.0, 140.0));
            s.update_drag(LogicalPoint::new(260.0, 140.0));
            s.finish_drag();
            assert!(s.annotations.selected_id.is_none());
            let before_next = render(&s);

            // Picking a new color for stroke #2 must NOT silently overwrite stroke #1!
            s.update_active_style(|st| st.color = Rgba8::rgb(236, 72, 153));
            assert_eq!(
                diff_px(&before_next, &render(&s)),
                0,
                "{tool:?}: changing style while unselected must not mutate previous stroke"
            );

            // Overlapping stroke #2 uses the new Pink color without grabbing a bounding box
            s.begin_drag(LogicalPoint::new(100.0, 140.0));
            s.update_drag(LogicalPoint::new(220.0, 190.0));
            s.finish_drag();
            assert_eq!(s.annotations.items.len(), 2);

            // Selecting stroke #1 in `Select` tool live-restyles every control!
            s.set_active_tool(Some(AnnotationTool::Select));
            s.begin_drag(LogicalPoint::new(80.0, 140.0));
            s.finish_drag();
            assert!(s.annotations.selected_id.is_some());
            let mut prev = render(&s);
            assert_control_visible(&mut s, &mut prev, "Selected Freehand Color Cyan", |s| {
                s.update_active_style(|st| st.color = Rgba8::rgb(6, 182, 212));
            });
            assert_control_visible(&mut s, &mut prev, "Selected Freehand Width 18px", |s| {
                s.update_active_style(|st| st.stroke_width = 18.0);
            });
            assert_control_visible(&mut s, &mut prev, "Selected Freehand Outline 2px", |s| {
                s.update_active_style(|st| st.outline_width = 2.0);
            });
        }

        // 7. SPOTLIGHT: draw spotlight, tweak CornerRadius & Opacity!
        {
            let mut s = make_session();
            s.set_active_tool(Some(AnnotationTool::Spotlight));
            s.begin_drag(LogicalPoint::new(90.0, 70.0));
            s.update_drag(LogicalPoint::new(300.0, 210.0));
            s.finish_drag();
            let mut prev = render(&s);

            assert_control_visible(&mut s, &mut prev, "Spotlight CornerRadius 28px", |s| {
                s.update_active_style(|st| st.corner_radius = 28.0);
            });
            assert_control_visible(&mut s, &mut prev, "Spotlight Opacity 85%", |s| {
                s.update_active_style(|st| st.opacity = 0.85);
            });
        }

        // 8. STEP NUMBER: stamping #1 then changing color leaves #1 intact and styles #2 (incl. White
        // badge auto-contrasting dark digit!); selecting #1 in `Select` live-restyles every control!
        {
            let mut s = make_session();
            s.set_active_tool(Some(AnnotationTool::StepNumber));
            s.begin_drag(LogicalPoint::new(150.0, 140.0));
            let after_one = render(&s);

            // Switch to Pure White badge with 0px ring for badge #2 -> must NOT mutate #1!
            s.update_active_style(|st| {
                st.color = Rgba8::rgb(255, 255, 255);
                st.outline_width = 0.0;
            });
            assert_eq!(diff_px(&after_one, &render(&s)), 0);
            s.begin_drag(LogicalPoint::new(260.0, 140.0));
            assert_eq!(s.annotations.items.len(), 2);
            let after_two = render(&s);
            // Verify White badge #2 has readable dark pixels inside its center (NOT white-on-white!)
            let dark_digit_px = (250..270u32)
                .flat_map(|y| (130..150u32).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    after_two
                        .pixel_at(x, y)
                        .is_some_and(|c| c.r < 90 && c.g < 90 && c.b < 90)
                })
                .count();
            assert!(
                dark_digit_px > 5,
                "white StepNumber badge must render contrasting dark digit, got {dark_digit_px} dark px"
            );

            // Selecting badge #1 in `Select` live-restyles Color, FontSize, Outline 0px <-> 4px!
            s.set_active_tool(Some(AnnotationTool::Select));
            s.begin_drag(LogicalPoint::new(150.0, 140.0));
            s.finish_drag();
            assert!(s.annotations.selected_id.is_some());
            let mut prev = render(&s);
            assert_control_visible(&mut s, &mut prev, "Selected StepNumber Color Blue", |s| {
                s.update_active_style(|st| st.color = Rgba8::rgb(59, 130, 246));
            });
            assert_control_visible(
                &mut s,
                &mut prev,
                "Selected StepNumber FontSize 32px",
                |s| {
                    s.update_active_style(|st| st.font_size = 32.0);
                },
            );
            assert_control_visible(
                &mut s,
                &mut prev,
                "Selected StepNumber Outline 0px Off",
                |s| {
                    s.update_active_style(|st| st.outline_width = 0.0);
                },
            );
            assert_control_visible(
                &mut s,
                &mut prev,
                "Selected StepNumber Outline 4px On",
                |s| {
                    s.update_active_style(|st| st.outline_width = 4.0);
                },
            );
        }

        // 9. MOSAIC (Brush & Rect): rapid strokes stay independent; selecting in `Select` live-restyles
        // Blur <-> Pixelate, BlockSize, BlurSigma, Width!
        {
            let mut s = make_session();
            s.set_active_tool(Some(AnnotationTool::Mosaic));
            s.begin_drag(LogicalPoint::new(70.0, 130.0));
            s.update_drag(LogicalPoint::new(340.0, 130.0));
            s.finish_drag();
            let after_stroke = render(&s);
            assert!(diff_px(&base, &after_stroke) > 200);

            // Select stroke #1 in `Select` tool -> live Blur <-> Pixelate, Sigma, BlockSize, Width!
            s.set_active_tool(Some(AnnotationTool::Select));
            s.begin_drag(LogicalPoint::new(150.0, 130.0));
            s.finish_drag();
            assert!(s.annotations.selected_id.is_some());
            let mut prev = render(&s);
            assert_control_visible(&mut s, &mut prev, "Mosaic Brush -> Blur", |s| {
                s.update_active_style(|st| st.mosaic_effect = MosaicEffect::Blur);
            });
            assert_control_visible(&mut s, &mut prev, "Mosaic BlurSigma 14", |s| {
                s.update_active_style(|st| st.blur_sigma = 14.0);
            });
            assert_control_visible(&mut s, &mut prev, "Mosaic Blur -> Pixelate", |s| {
                s.update_active_style(|st| st.mosaic_effect = MosaicEffect::Pixelate);
            });
            assert_control_visible(&mut s, &mut prev, "Mosaic BlockSize 14", |s| {
                s.update_active_style(|st| st.mosaic_block_size = 14);
            });
            assert_control_visible(&mut s, &mut prev, "Mosaic Brush Width 44px", |s| {
                s.update_active_style(|st| st.stroke_width = 44.0);
            });

            // Switch to Mosaic Rect mode, draw rect, then select it and live-switch Blur!
            s.set_active_tool(Some(AnnotationTool::Mosaic));
            s.update_active_style(|st| st.mosaic_shape = MosaicShape::Rect);
            s.begin_drag(LogicalPoint::new(80.0, 200.0));
            s.update_drag(LogicalPoint::new(300.0, 280.0));
            s.finish_drag();
            s.set_active_tool(Some(AnnotationTool::Select));
            s.begin_drag(LogicalPoint::new(150.0, 240.0));
            s.finish_drag();
            let mut rect_prev = render(&s);
            assert_control_visible(&mut s, &mut rect_prev, "Mosaic Rect -> Blur", |s| {
                s.update_active_style(|st| st.mosaic_effect = MosaicEffect::Blur);
            });
        }

        // 10. TEXT: commit text, then restyle AFTER commit WITHOUT leaving Text tool!
        {
            let mut s = make_session();
            s.set_active_tool(Some(AnnotationTool::Text));
            s.begin_drag(LogicalPoint::new(80.0, 120.0));
            if let Some(ref mut td) = s.text_draft {
                td.set_content("PinPaste QA".into());
            }
            s.commit_text_draft();
            assert!(s.annotations.selected_id.is_some());
            let mut prev = render(&s);
            assert!(diff_px(&base, &prev) > 100);

            assert_control_visible(&mut s, &mut prev, "Text Bg Filled", |s| {
                s.update_active_style(|st| {
                    st.fill_color = Rgba8::rgb(59, 130, 246);
                    st.text_bg = TextBackground::Filled;
                });
            });
            assert_control_visible(&mut s, &mut prev, "Text Bg Bordered", |s| {
                s.update_active_style(|st| st.text_bg = TextBackground::Bordered);
            });
            assert_control_visible(&mut s, &mut prev, "Text Effect Glow", |s| {
                s.update_active_style(|st| {
                    st.text_bg = TextBackground::None;
                    st.text_effect = TextEffect::Glow;
                    st.outline_color = Rgba8::rgb(6, 182, 212);
                });
            });
            assert_control_visible(&mut s, &mut prev, "Text Effect Emboss3d", |s| {
                s.update_active_style(|st| st.text_effect = TextEffect::Emboss3d);
            });
            assert_control_visible(&mut s, &mut prev, "Text FontSize 32px", |s| {
                s.update_active_style(|st| st.font_size = 32.0);
            });
            assert_control_visible(&mut s, &mut prev, "Text Rotation 15 deg", |s| {
                s.set_selected_rotation_deg(15.0);
            });
        }

        // 11 & 12. SELECT + ERASER: select, restyle, delete, erase, undo!
        {
            let mut s = make_session();
            s.set_active_tool(Some(AnnotationTool::Rect));
            s.begin_drag(LogicalPoint::new(80.0, 80.0));
            s.update_drag(LogicalPoint::new(220.0, 180.0));
            s.finish_drag();
            s.set_active_tool(Some(AnnotationTool::Select));
            s.begin_drag(LogicalPoint::new(80.0, 120.0));
            s.finish_drag();
            assert!(s.annotations.selected_id.is_some());
            let mut prev = render(&s);
            assert_control_visible(&mut s, &mut prev, "Select restyle color", |s| {
                s.update_active_style(|st| st.color = Rgba8::rgb(34, 197, 94));
            });

            s.set_active_tool(Some(AnnotationTool::Eraser));
            s.begin_drag(LogicalPoint::new(80.0, 120.0));
            s.finish_drag();
            assert!(s.annotations.items.is_empty());
            assert_eq!(diff_px(&base, &render(&s)), 0);
            assert!(s.annotations.undo());
            assert_eq!(s.annotations.items.len(), 1);
        }
    }

    #[test]
    fn step_number_badges_center_single_and_double_digits_precisely() {
        use pinpaste_core::annotation::AnnotationTool;
        let base = BgraFrame::from_rgba(120, 120, &[24, 24, 27, 255].repeat(120 * 120));
        let cx = 60.0_f32;
        let cy = 60.0_f32;
        for &radius in &[14.0_f32, 22.0_f32] {
            for &num in &[1u32, 4, 7, 9, 10, 11, 12, 14, 17, 20, 35, 44, 77, 88, 99] {
                let mut style = AnnotationStyle::default_for_tool(AnnotationTool::StepNumber);
                style.color = Rgba8::rgb(59, 130, 246);
                style.outline_width = 0.0;
                let item = AnnotationItem {
                    id: AnnotationId(num as u64),
                    style,
                    geometry: AnnotationGeometry::StepNumber {
                        center: Vec2::new(cx, cy),
                        number: num,
                        radius,
                    },
                    z_index: 0,
                    rotation_rad: 0.0,
                };
                assert!(
                    item.needs_rich_text_bitmap(),
                    "all StepNumber badges must use the Retina SVG cache for 1:1 centering"
                );
                let out = OffscreenCompositor::composite(&base, &[item]).unwrap();
                let (mut min_x, mut max_x) = (u32::MAX, 0u32);
                let (mut min_y, mut max_y) = (u32::MAX, 0u32);
                for y in 0..out.height {
                    for x in 0..out.width {
                        let px = out.pixel_at(x, y).unwrap();
                        // White digit ink pixels inside the blue circle
                        if px.r > 200 && px.g > 200 && px.b > 200 {
                            min_x = min_x.min(x);
                            max_x = max_x.max(x);
                            min_y = min_y.min(y);
                            max_y = max_y.max(y);
                        }
                    }
                }
                assert!(
                    min_x < max_x && min_y < max_y,
                    "badge #{num} rendered empty"
                );
                let ink_cx = (min_x as f32 + max_x as f32 + 1.0) * 0.5;
                let ink_cy = (min_y as f32 + max_y as f32 + 1.0) * 0.5;
                let dx = (ink_cx - cx).abs();
                let dy = (ink_cy - cy).abs();
                assert!(
                    dx <= 0.6 && dy <= 0.6,
                    "StepNumber #{num} (r={radius}) off-center: ink=({ink_cx:.2},{ink_cy:.2}) vs circle=({cx},{cy}) (dx={dx:.2}, dy={dy:.2})"
                );
            }
        }
    }

    #[test]
    fn active_color_targets_match_real_composited_pixels_1_to_1_across_all_tools() {
        use pinpaste_core::annotation::{
            AnnotationTool, ArrowStyle, ShapeFillMode, StrokePoint, TextBackground, TextEffect,
            active_color_targets,
        };

        let base = BgraFrame::from_rgba(220, 160, &[20, 22, 26, 255].repeat(220 * 160));
        let diff_px = |a: &BgraFrame, b: &BgraFrame| -> usize {
            a.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .zip(b.pixels.as_chunks::<4>().0.iter())
                .filter(|(p, q)| {
                    p[0].abs_diff(q[0]) > 2 || p[1].abs_diff(q[1]) > 2 || p[2].abs_diff(q[2]) > 2
                })
                .count()
        };

        let verify = |label: &str,
                      tool: AnnotationTool,
                      style: AnnotationStyle,
                      geometry: AnnotationGeometry| {
            let targets = active_color_targets(tool, &style);
            let render_with = |st: AnnotationStyle| {
                OffscreenCompositor::composite(&base, &[AnnotationItem::new(st, geometry.clone())])
                    .unwrap()
            };
            let orig = render_with(style);

            // 1. Stroke / primary color
            let mut s_stroke = style;
            s_stroke.color = if style.color.g > 150 {
                Rgba8::rgb(12, 34, 240)
            } else {
                Rgba8::rgb(20, 235, 110)
            };
            let stroke_diff = diff_px(&orig, &render_with(s_stroke));
            assert_eq!(
                stroke_diff > 0,
                targets.stroke,
                "{label}: stroke target mismatch (targets.stroke={}, diff={stroke_diff})",
                targets.stroke
            );

            // 2. Fill / background color
            let mut s_fill = style;
            s_fill.fill_color = if style.fill_color.g > 150 {
                Rgba8::rgb(235, 40, 210)
            } else {
                Rgba8::rgb(30, 240, 190)
            };
            let fill_diff = diff_px(&orig, &render_with(s_fill));
            assert_eq!(
                fill_diff > 0,
                targets.fill,
                "{label}: fill target mismatch (targets.fill={}, diff={fill_diff})",
                targets.fill
            );

            // 3. Outline / effect color
            let mut s_out = style;
            s_out.outline_color = if style.outline_color.g > 150 {
                Rgba8::rgb(250, 30, 195)
            } else {
                Rgba8::rgb(45, 245, 70)
            };
            let out_diff = diff_px(&orig, &render_with(s_out));
            assert_eq!(
                out_diff > 0,
                targets.outline,
                "{label}: outline target mismatch (targets.outline={}, diff={out_diff})",
                targets.outline
            );
        };

        // Rect & Ellipse across all 6 (FillMode × Outline) combinations
        let rect_geo = AnnotationGeometry::Rect {
            min: Vec2::new(40.0, 30.0),
            max: Vec2::new(170.0, 120.0),
            corner_radius: 6.0,
        };
        let ell_geo = AnnotationGeometry::Ellipse {
            center: Vec2::new(110.0, 80.0),
            radii: Vec2::new(60.0, 40.0),
        };
        for (tool, geo) in [
            (AnnotationTool::Rect, rect_geo),
            (AnnotationTool::Ellipse, ell_geo),
        ] {
            for fm in [
                ShapeFillMode::Hollow,
                ShapeFillMode::Filled,
                ShapeFillMode::StrokeAndFill,
            ] {
                for ow in [0.0_f32, 3.0_f32] {
                    let mut st = AnnotationStyle::default_for_tool(tool);
                    st.set_fill_mode(fm);
                    st.outline_width = ow;
                    verify(&format!("{tool:?}/{fm:?}/ow={ow}"), tool, st, geo.clone());
                }
            }
        }

        // Arrow (Single & Tapered), Polyline, Brush, Highlighter × (ow=0, ow=3)
        for ow in [0.0_f32, 3.0_f32] {
            for astyle in [ArrowStyle::Single, ArrowStyle::Tapered] {
                let mut st = AnnotationStyle::default_for_tool(AnnotationTool::Arrow);
                st.arrow_style = astyle;
                st.outline_width = ow;
                verify(
                    &format!("Arrow/{astyle:?}/ow={ow}"),
                    AnnotationTool::Arrow,
                    st,
                    AnnotationGeometry::Arrow {
                        start: Vec2::new(30.0, 80.0),
                        end: Vec2::new(180.0, 80.0),
                        head_size: 18.0,
                    },
                );
            }
            let mut pl = AnnotationStyle::default_for_tool(AnnotationTool::Polyline);
            pl.outline_width = ow;
            verify(
                &format!("Polyline/ow={ow}"),
                AnnotationTool::Polyline,
                pl,
                AnnotationGeometry::Polyline {
                    points: vec![
                        Vec2::new(30.0, 110.0),
                        Vec2::new(100.0, 40.0),
                        Vec2::new(180.0, 100.0),
                    ],
                },
            );
            let mut br = AnnotationStyle::default_for_tool(AnnotationTool::Brush);
            br.outline_width = ow;
            verify(
                &format!("Brush/ow={ow}"),
                AnnotationTool::Brush,
                br,
                AnnotationGeometry::Freehand {
                    points: vec![
                        StrokePoint {
                            pos: Vec2::new(30.0, 80.0),
                            pressure: 1.0,
                        },
                        StrokePoint {
                            pos: Vec2::new(180.0, 80.0),
                            pressure: 1.0,
                        },
                    ],
                    is_highlighter: false,
                },
            );
            let mut hi = AnnotationStyle::default_for_tool(AnnotationTool::Highlighter);
            hi.outline_width = ow;
            verify(
                &format!("Highlighter/ow={ow}"),
                AnnotationTool::Highlighter,
                hi,
                AnnotationGeometry::Freehand {
                    points: vec![
                        StrokePoint {
                            pos: Vec2::new(30.0, 80.0),
                            pressure: 1.0,
                        },
                        StrokePoint {
                            pos: Vec2::new(180.0, 80.0),
                            pressure: 1.0,
                        },
                    ],
                    is_highlighter: true,
                },
            );
            let mut sn = AnnotationStyle::default_for_tool(AnnotationTool::StepNumber);
            sn.outline_width = ow;
            verify(
                &format!("StepNumber/ow={ow}"),
                AnnotationTool::StepNumber,
                sn,
                AnnotationGeometry::StepNumber {
                    center: Vec2::new(110.0, 80.0),
                    number: 1,
                    radius: 18.0,
                },
            );
        }

        // Spotlight
        verify(
            "Spotlight",
            AnnotationTool::Spotlight,
            AnnotationStyle::default_for_tool(AnnotationTool::Spotlight),
            AnnotationGeometry::Spotlight {
                min: Vec2::new(50.0, 40.0),
                max: Vec2::new(170.0, 120.0),
                corner_radius: 8.0,
            },
        );

        // Text across Background × Effect combinations
        let text_geo = AnnotationGeometry::Text {
            origin: Vec2::new(40.0, 50.0),
            content: "PinPaste".into(),
            max_width: None,
            bold: true,
        };
        for (bg, fx, ow) in [
            (TextBackground::None, TextEffect::None, 0.0_f32),
            (TextBackground::None, TextEffect::Outline, 3.0),
            (TextBackground::None, TextEffect::Shadow, 0.0),
            (TextBackground::None, TextEffect::Glow, 0.0),
            (TextBackground::None, TextEffect::Emboss3d, 3.0),
            (TextBackground::Filled, TextEffect::None, 0.0),
            (TextBackground::Bordered, TextEffect::Outline, 3.0),
        ] {
            let mut st = AnnotationStyle::default_for_tool(AnnotationTool::Text);
            st.text_bg = bg;
            st.text_effect = fx;
            st.outline_width = ow;
            verify(
                &format!("Text/{bg:?}/{fx:?}/ow={ow}"),
                AnnotationTool::Text,
                st,
                text_geo.clone(),
            );
        }
    }

    #[test]
    fn partial_off_monitor_crop_preserves_annotation_coords_and_2x_scale_composites_single_point_dab()
     {
        // Monitor 2x Retina at (0, 0, 200, 150) -> 400x300 physical pixels filled with bright blue
        let mon_frame = BgraFrame::from_rgba(400, 300, &[30, 120, 240, 255].repeat(400 * 300));
        let disp = CapturedDisplay {
            monitor: pinpaste_core::geometry::MonitorInfo {
                id: pinpaste_core::geometry::DisplayId(1),
                name: "Retina".into(),
                is_primary: true,
                logical_bounds: LogicalRect::new(0.0, 0.0, 200.0, 150.0),
                physical_bounds: PhysicalRect::new(0, 0, 400, 300),
                scale_factor: 2.0,
            },
            frame: mon_frame,
            mosaic_cache: None,
            blur_cache: None,
        };
        // Selection (-20, -10, 120, 90) extends 20pt left and 10pt above the monitor!
        // Output canvas MUST still be 240x180 physical pixels so local annotation coords stay 1:1!
        let sel = LogicalRect::new(-20.0, -10.0, 120.0, 90.0);
        let (cropped, scale) = OffscreenCompositor::crop_displays(&[&disp], sel).unwrap();
        assert!((scale - 2.0).abs() < 1e-4);
        assert_eq!((cropped.width, cropped.height), (240, 180));
        // Top-left (-20,-10) is off-monitor (transparent black), while local (30, 20) -> monitor (10, 10) -> phys (60, 40) is blue!
        assert_eq!(cropped.pixel_at(5, 5).unwrap().a, 0);
        assert_eq!(
            cropped.pixel_at(60, 40).unwrap(),
            Rgba8::new(30, 120, 240, 255)
        );

        // Single-point Freehand dab at local (50, 40) -> phys (100, 80) renders solid red ink at 2x!
        use pinpaste_core::annotation::{AnnotationTool, StrokePoint};
        let mut brush_st = AnnotationStyle::default_for_tool(AnnotationTool::Brush);
        brush_st.color = Rgba8::rgb(239, 68, 68);
        brush_st.stroke_width = 8.0;
        brush_st.outline_width = 2.0;
        brush_st.outline_color = Rgba8::rgb(255, 255, 255);
        let dab = AnnotationItem::new(
            brush_st,
            AnnotationGeometry::Freehand {
                points: vec![StrokePoint {
                    pos: Vec2::new(50.0, 40.0),
                    pressure: 1.0,
                }],
                is_highlighter: false,
            },
        )
        .scaled(scale);
        let out = OffscreenCompositor::composite_with_scale(&cropped, &[dab], scale).unwrap();
        let center_px = out.pixel_at(100, 80).unwrap();
        assert_eq!(center_px, Rgba8::new(239, 68, 68, 255));
    }

    #[test]
    fn benchmark_4k_live_redaction_hot_path() {
        use std::time::Instant;

        let w = 3840u32;
        let h = 2160u32;
        let mut pixels = vec![0u8; (w * h * 4) as usize];
        for (i, chunk) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            chunk[0] = (i & 0xFF) as u8;
            chunk[1] = ((i >> 4) & 0xFF) as u8;
            chunk[2] = ((i >> 8) & 0xFF) as u8;
            chunk[3] = 255;
        }
        let base_4k = BgraFrame {
            width: w,
            height: h,
            stride: w * 4,
            pixels: pixels.into(),
        };
        let crop = PhysicalRect::new(0, 0, w, h);

        let mut cache = RedactionFilterCache::default();
        let mut canvas = IncrementalRedactionCanvas::default();
        let mut blur_strokes = vec![Vec2::new(400.0, 300.0), Vec2::new(406.0, 304.0)];
        let style =
            AnnotationStyle::default_for_tool(pinpaste_core::annotation::AnnotationTool::Mosaic);
        let first_blur = AnnotationItem::new(
            style,
            AnnotationGeometry::GaussianBlur {
                strokes: blur_strokes.clone(),
                brush_radius: 26.0,
                sigma: 6.0,
            },
        );
        // 1. First dab of GaussianBlur (sigma = 6.0) directly on 4K source (zero 33MB crop!)
        // The fastest of a few cold starts: the tests run side by side, and a single slow start
        // says more about how busy the machine is than about the code.
        let mut first_blur_ms = f64::MAX;
        for _ in 0..5 {
            cache = RedactionFilterCache::default();
            canvas = IncrementalRedactionCanvas::default();
            let t_blur1 = Instant::now();
            canvas.update_draft_in_crop(&base_4k, crop, &first_blur, &mut cache);
            first_blur_ms = first_blur_ms.min(t_blur1.elapsed().as_secs_f64() * 1000.0);
        }

        // 2. Feed points 2..149 incrementally, then time the 150th dab across 1400x900 physical pixels!
        for step in 2..149 {
            let t = step as f32;
            let x = 400.0 + t * 9.0;
            let y = 300.0 + (t * 0.25).sin() * 420.0 + 420.0;
            blur_strokes.push(Vec2::new(x, y));
            let draft_step = AnnotationItem::new(
                style,
                AnnotationGeometry::GaussianBlur {
                    strokes: blur_strokes.clone(),
                    brush_radius: 26.0,
                    sigma: 6.0,
                },
            );
            canvas.update_draft_in_crop(&base_4k, crop, &draft_step, &mut cache);
        }
        {
            let t = 149.0_f32;
            blur_strokes.push(Vec2::new(
                400.0 + t * 9.0,
                300.0 + (t * 0.25).sin() * 420.0 + 420.0,
            ));
        }
        let blur_150 = AnnotationItem::new(
            style,
            AnnotationGeometry::GaussianBlur {
                strokes: blur_strokes.clone(),
                brush_radius: 26.0,
                sigma: 6.0,
            },
        );
        let prev_gens: HashMap<(u16, u16), u64> = canvas
            .draft_tiles()
            .iter()
            .map(|(&k, v)| (k, v.generation))
            .collect();
        let t_blur150 = Instant::now();
        canvas.update_draft_in_crop(&base_4k, crop, &blur_150, &mut cache);
        let blur_150_ms = t_blur150.elapsed().as_secs_f64() * 1000.0;
        let dirty_tiles_150 = canvas
            .draft_tiles()
            .iter()
            .filter(|(k, v)| prev_gens.get(k) != Some(&v.generation))
            .count();

        // Verify 150-step incremental draft matches one-shot OffscreenCompositor export bit-for-bit!
        let (exp_rect, exp_region) = OffscreenCompositor::build_redaction_overlay_region(
            &base_4k,
            std::slice::from_ref(&blur_150),
            &mut RedactionFilterCache::default(),
        )
        .unwrap();
        let inc_region = stitch_tiles_into_region(&base_4k, crop, exp_rect, |coord| {
            canvas
                .draft_tiles()
                .get(&coord)
                .map(|t| t.pixels.as_slice())
        });
        assert_eq!(
            inc_region.pixels, exp_region.pixels,
            "150-step incremental GaussianBlur draft must match one-shot export bit-for-bit!"
        );

        // 3. First dab & 150th dab of Pixelate Mosaic (block_size = 10) on 4K
        canvas.clear_draft();
        let mut mosaic_strokes = vec![Vec2::new(300.0, 250.0), Vec2::new(306.0, 254.0)];
        let first_mosaic = AnnotationItem::new(
            style,
            AnnotationGeometry::Mosaic {
                strokes: mosaic_strokes.clone(),
                brush_radius: 26.0,
                block_size: 10,
            },
        );
        let t_mos1 = Instant::now();
        canvas.update_draft_in_crop(&base_4k, crop, &first_mosaic, &mut cache);
        let first_mosaic_ms = t_mos1.elapsed().as_secs_f64() * 1000.0;

        for step in 2..149 {
            let t = step as f32;
            let x = 300.0 + t * 9.0;
            let y = 250.0 + (t * 0.25).cos() * 420.0 + 420.0;
            mosaic_strokes.push(Vec2::new(x, y));
            let draft_step = AnnotationItem::new(
                style,
                AnnotationGeometry::Mosaic {
                    strokes: mosaic_strokes.clone(),
                    brush_radius: 26.0,
                    block_size: 10,
                },
            );
            canvas.update_draft_in_crop(&base_4k, crop, &draft_step, &mut cache);
        }
        {
            let t = 149.0_f32;
            mosaic_strokes.push(Vec2::new(
                300.0 + t * 9.0,
                250.0 + (t * 0.25).cos() * 420.0 + 420.0,
            ));
        }
        let mosaic_150 = AnnotationItem::new(
            style,
            AnnotationGeometry::Mosaic {
                strokes: mosaic_strokes,
                brush_radius: 26.0,
                block_size: 10,
            },
        );
        let t_mos150 = Instant::now();
        canvas.update_draft_in_crop(&base_4k, crop, &mosaic_150, &mut cache);
        let mosaic_150_ms = t_mos150.elapsed().as_secs_f64() * 1000.0;

        println!(
            "[BENCH 4K REDACTION AFTER] crop_4k=0.00ms | blur_1st={first_blur_ms:.3}ms | blur_150th={blur_150_ms:.3}ms (dirty_tiles={dirty_tiles_150}x128x128) | mosaic_1st={first_mosaic_ms:.3}ms | mosaic_150th={mosaic_150_ms:.3}ms"
        );
        assert!(
            first_blur_ms < 5.0
                && blur_150_ms < 2.0
                && first_mosaic_ms < 5.0
                && mosaic_150_ms < 2.0,
            "4K live redaction exceeded frame budget: blur_1st={first_blur_ms:.3}ms, blur_150th={blur_150_ms:.3}ms, mosaic_1st={first_mosaic_ms:.3}ms, mosaic_150th={mosaic_150_ms:.3}ms"
        );
    }

    #[test]
    fn freehand_c1_midpoint_bezier_renders_smooth_curve_through_apex() {
        let base = BgraFrame::from_rgba(300, 200, &[20, 20, 20, 255].repeat(300 * 200));
        let mut style =
            AnnotationStyle::default_for_tool(pinpaste_core::annotation::AnnotationTool::Brush);
        style.stroke_width = 6.0;
        let arc = AnnotationItem::new(
            style,
            AnnotationGeometry::Freehand {
                points: vec![
                    pinpaste_core::annotation::StrokePoint {
                        pos: Vec2::new(50.0, 150.0),
                        pressure: 1.0,
                    },
                    pinpaste_core::annotation::StrokePoint {
                        pos: Vec2::new(150.0, 30.0),
                        pressure: 1.0,
                    },
                    pinpaste_core::annotation::StrokePoint {
                        pos: Vec2::new(250.0, 150.0),
                        pressure: 1.0,
                    },
                ],
                is_highlighter: false,
            },
        );
        let out = OffscreenCompositor::composite(&base, &[arc]).expect("composite brush arc");

        // C1 midpoint quadratic Bezier `(50,150) -> (150,30) -> (250,150)` has midpoints
        // `(100,90)` and `(200,90)`, so its t=0.5 apex is `(150, 60)` (`0.25*90 + 0.5*30 + 0.25*90 = 60`).
        let apex_idx = (60 * 300 + 150) * 4;
        let apex_b = out.pixels[apex_idx];
        let apex_g = out.pixels[apex_idx + 1];
        let apex_r = out.pixels[apex_idx + 2];
        assert_eq!(
            (apex_r, apex_g, apex_b),
            (239, 68, 68),
            "Bezier apex (150, 60) must render opaque brand red #EF4444, got RGB=({apex_r}, {apex_g}, {apex_b})"
        );

        // Raw control point (150, 30) is 30px above the smooth Bezier apex and must stay background!
        let ctrl_idx = (30 * 300 + 150) * 4;
        assert_eq!(
            (
                out.pixels[ctrl_idx + 2],
                out.pixels[ctrl_idx + 1],
                out.pixels[ctrl_idx]
            ),
            (20, 20, 20),
            "unrendered control point (150, 30) must remain background"
        );
    }

    #[test]
    fn incremental_redact_rect_preserves_interior_tile_generations_and_matches_export_bit_for_bit()
    {
        OffscreenCompositor::warmup();
        let w = 1024u32;
        let h = 768u32;
        let mut raw = vec![0u8; (w * h * 4) as usize];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let i = (y * w as usize + x) * 4;
                raw[i] = ((x * 7 + y * 3) & 0xFF) as u8;
                raw[i + 1] = (((x * 5) ^ (y * 11)) & 0xFF) as u8;
                raw[i + 2] = ((x * 13 + y * 17) & 0xFF) as u8;
                raw[i + 3] = 255;
            }
        }
        let base = BgraFrame {
            width: w,
            height: h,
            stride: w * 4,
            pixels: raw.into(),
        };

        // 0-annotation fast path must share `Arc<[u8]>` with zero pixel copying!
        let zero_out = OffscreenCompositor::composite(&base, &[]).expect("empty composite");
        assert!(Arc::ptr_eq(&base.pixels, &zero_out.pixels));

        let crop = PhysicalRect::new(0, 0, w, h);
        let style =
            AnnotationStyle::default_for_tool(pinpaste_core::annotation::AnnotationTool::Mosaic);
        let mut canvas = IncrementalRedactionCanvas::default();
        let mut cache = RedactionFilterCache::default();

        let rect_step1 = AnnotationItem::new(
            style,
            AnnotationGeometry::RedactRect {
                min: Vec2::new(64.0, 64.0),
                max: Vec2::new(720.0, 540.0),
                effect: MosaicEffect::Blur,
                block_size: 6,
                sigma: 6.0,
            },
        );
        assert!(canvas.update_draft_in_crop(&base, crop, &rect_step1, &mut cache));
        let gen_step1: HashMap<(u16, u16), u64> = canvas
            .draft_tiles()
            .iter()
            .map(|(&k, v)| (k, v.generation))
            .collect();
        // Interior tile (2, 2) covers `[256..384, 256..384]`, strictly inside `[64..720, 64..540]`.
        let interior_gen = *gen_step1.get(&(2, 2)).expect("interior tile (2,2)");

        // Dragging bottom-right corner from `(720, 540)` to `(744, 558)` MUST preserve interior tile
        // generations (avoiding redundant CPU blending & Metal GPU texture uploads) while matching
        // one-shot export 100% bit-for-bit!
        let rect_step2 = AnnotationItem::new(
            style,
            AnnotationGeometry::RedactRect {
                min: Vec2::new(64.0, 64.0),
                max: Vec2::new(744.0, 558.0),
                effect: MosaicEffect::Blur,
                block_size: 6,
                sigma: 6.0,
            },
        );
        assert!(canvas.update_draft_in_crop(&base, crop, &rect_step2, &mut cache));
        assert_eq!(
            canvas.draft_tiles().get(&(2, 2)).map(|t| t.generation),
            Some(interior_gen),
            "fully covered interior tile (2,2) must retain its GPU generation across RedactRect drags"
        );

        let (exp_rect, exp_region) = OffscreenCompositor::build_redaction_overlay_region(
            &base,
            std::slice::from_ref(&rect_step2),
            &mut RedactionFilterCache::default(),
        )
        .unwrap();
        let inc_region = stitch_tiles_into_region(&base, crop, exp_rect, |coord| {
            canvas
                .draft_tiles()
                .get(&coord)
                .map(|t| t.pixels.as_slice())
        });
        assert_eq!(
            inc_region.pixels, exp_region.pixels,
            "incremental RedactRect drag tiles must match one-shot export bit-for-bit"
        );
    }

    #[test]
    fn tiles_filtered_together_match_tiles_filtered_alone() {
        let (w, h) = (900u32, 420u32);
        let rgba: Vec<u8> = (0..w * h)
            .flat_map(|i| [(i * 7) as u8, (i / w * 5) as u8, (i % w) as u8, 255])
            .collect();
        let source = BgraFrame::from_rgba(w, h, &rgba);
        let crop = PhysicalRect::new(13, 9, 860, 400);
        // A gap, neighbors in both directions, the short last column and the short last row.
        let coords = [
            (0, 0),
            (0, 1),
            (1, 1),
            (2, 0),
            (3, 0),
            (4, 0),
            (5, 0),
            (6, 0),
            (1, 2),
            (6, 3),
        ];
        for filter in [
            TileFilter::blur(4.0),
            TileFilter::blur(20.0),
            TileFilter::mosaic(10),
        ] {
            let mut cache = RedactionFilterCache::default();
            // Some tiles are already there, as while dragging.
            cache.prepare(&source, crop, filter, [(3, 0)]);
            let tiles = cache.prepare(&source, crop, filter, coords);
            assert_eq!(tiles.len(), coords.len());
            for (coord, tile) in tiles {
                let alone =
                    filter.render(&source, crop, redaction_tile_bounds(crop, coord.0, coord.1));
                assert!(tile[..] == alone[..], "{filter:?} differs at {coord:?}");
            }
        }
    }

    #[test]
    fn released_rectangle_keeps_its_tiles_and_matches_export() {
        let (w, h) = (900u32, 600u32);
        let rgba: Vec<u8> = (0..w * h)
            .flat_map(|i| [(i * 7) as u8, (i / w * 5) as u8, (i % w) as u8, 255])
            .collect();
        let base = BgraFrame::from_rgba(w, h, &rgba);
        let full = PhysicalRect::new(0, 0, w, h);
        let rect = |x1: f32, y1: f32| AnnotationItem {
            id: pinpaste_core::annotation::AnnotationId(1),
            style: Default::default(),
            geometry: AnnotationGeometry::RedactRect {
                min: Vec2::new(40.0, 30.0),
                max: Vec2::new(x1, y1),
                effect: MosaicEffect::Blur,
                block_size: 10,
                sigma: 12.0,
            },
            z_index: 1,
            rotation_rad: 0.0,
        };
        let mut cache = RedactionFilterCache::default();
        let mut canvas = IncrementalRedactionCanvas::default();
        canvas.update_draft_in_crop(&base, full, &rect(700.0, 500.0), &mut cache);
        let interior = canvas.draft_tiles()[&(2, 2)].generation;

        // The button is released a little further than the last drawn frame.
        let released = [rect(733.5, 541.25)];
        assert!(canvas.sync_committed_in_crop(&base, full, &released, &mut cache));
        assert_eq!(canvas.committed_tiles()[&(2, 2)].generation, interior);
        let live = canvas.extract_committed_region(&base).unwrap();
        let export = OffscreenCompositor::build_redaction_overlay_region(
            &base,
            &released,
            &mut RedactionFilterCache::default(),
        )
        .unwrap();
        assert_eq!(live.0, export.0);
        assert!(live.1.pixels[..] == export.1.pixels[..]);
    }

    #[test]
    fn replacing_brush_interior_invalidates_incremental_mask() {
        let base = BgraFrame::from_rgba(128, 128, &vec![255; 128 * 128 * 4]);
        let mut cache = RedactionFilterCache::default();
        let mut canvas = IncrementalRedactionCanvas::default();
        let stroke = |y| {
            AnnotationItem::new(
                AnnotationStyle::default(),
                AnnotationGeometry::Mosaic {
                    strokes: vec![Vec2::new(10., 20.), Vec2::new(64., y), Vec2::new(110., 20.)],
                    brush_radius: 5.,
                    block_size: 8,
                },
            )
        };
        let crop = PhysicalRect::new(0, 0, 128, 128);
        canvas.update_draft_in_crop(&base, crop, &stroke(20.), &mut cache);
        canvas.update_draft_in_crop(&base, crop, &stroke(90.), &mut cache);
        let tile = &canvas.draft_tiles()[&(0, 0)];
        assert!(tile.dist_sq[90 * 128 + 64] < 1.);
        assert!(tile.dist_sq[20 * 128 + 64] > 25.);
    }

    #[test]
    fn promoted_mask_includes_release_segment_and_preserves_prior_layers() {
        let rgba = (0..256 * 128)
            .flat_map(|i| [(i % 157) as u8, (i % 241) as u8, 0, 255])
            .collect::<Vec<_>>();
        let base = BgraFrame::from_rgba(256, 128, &rgba);
        let mut cache = RedactionFilterCache::default();
        let mut canvas = IncrementalRedactionCanvas::default();
        let mut items = vec![AnnotationItem::new(
            AnnotationStyle::default(),
            AnnotationGeometry::GaussianBlur {
                strokes: vec![Vec2::new(55., 60.), Vec2::new(170., 70.)],
                brush_radius: 20.,
                sigma: 3.,
            },
        )];
        canvas.sync_committed(&base, &items, &mut cache);
        let mut draft = AnnotationItem::new(
            AnnotationStyle::default(),
            AnnotationGeometry::Mosaic {
                strokes: vec![Vec2::new(20., 35.), Vec2::new(92., 69.)],
                brush_radius: 13.,
                block_size: 9,
            },
        );
        canvas.update_draft_in_crop(&base, PhysicalRect::new(0, 0, 256, 128), &draft, &mut cache);
        if let AnnotationGeometry::Mosaic { strokes, .. } = &mut draft.geometry {
            strokes.push(Vec2::new(234., 78.));
        }
        items.push(draft);
        canvas.sync_committed(&base, &items, &mut cache);
        let (rect, actual) = canvas.extract_committed_region(&base).unwrap();
        let (reference, expected) =
            OffscreenCompositor::build_redaction_overlay_region(&base, &items, &mut cache).unwrap();
        assert_eq!(rect, reference);
        assert!(actual.pixels == expected.pixels);
    }

    #[test]
    fn diagonal_blur_commit_keeps_sparse_tiles() {
        let base = BgraFrame::from_rgba(3840, 2160, &vec![255; 3840 * 2160 * 4]);
        let mut cache = RedactionFilterCache::default();
        let mut canvas = IncrementalRedactionCanvas::default();
        let stroke = AnnotationItem::new(
            AnnotationStyle::default(),
            AnnotationGeometry::GaussianBlur {
                strokes: (0..=900)
                    .map(|i| Vec2::new(100. + 4. * i as f32, 100. + 2. * i as f32))
                    .collect(),
                brush_radius: 12.,
                sigma: 6.,
            },
        );
        canvas.update_draft_in_crop(
            &base,
            PhysicalRect::new(0, 0, 3840, 2160),
            &stroke,
            &mut cache,
        );
        let touched = canvas.draft_tiles().len();
        let start = std::time::Instant::now();
        canvas.sync_committed(&base, &[stroke], &mut cache);
        eprintln!(
            "4K blur commit {:?}, draft tiles {touched}, committed tiles {}",
            start.elapsed(),
            canvas.committed_tiles().len()
        );
        assert!(!canvas.committed_tiles().is_empty());
        assert!(canvas.committed_tiles().len() <= touched);
        assert!(canvas.draft_tiles().is_empty());
    }
}
