//! Which pixels a redaction covers, tile by tile.

use std::collections::HashMap;

use pinpaste_core::geometry::{PhysicalRect, Vec2};
use rayon::prelude::*;

/// Tile side (in physical pixels) used for drawing redactions and for sparse GPU tiles.
/// Each `128x128` BGRA tile is 64 KB (fitting comfortably in CPU L1/L2 cache and uploading to
/// Metal in microseconds), and `128` is divisible by `4` so `128 / scale` is exact across standard DPIs.
pub const REDACTION_TILE_SIZE: u32 = 128;

pub(super) const SIDE: usize = REDACTION_TILE_SIZE as usize;

/// Column and row of a tile.
pub type TileCoord = (u16, u16);

/// One bit per pixel of a tile, row by row.
pub(super) type TileBits = [[u64; SIDE / 64]; SIDE];

/// Below this many tiles or stamped segments, waking other cores costs more than it saves.
pub(super) const PARALLEL_MIN_WORK: usize = 24;

pub(super) fn tile_bounds(crop: PhysicalRect, (tx, ty): TileCoord) -> PhysicalRect {
    let x0 = tx as u32 * REDACTION_TILE_SIZE;
    let y0 = ty as u32 * REDACTION_TILE_SIZE;
    let tw = REDACTION_TILE_SIZE.min(crop.width.saturating_sub(x0));
    let th = REDACTION_TILE_SIZE.min(crop.height.saturating_sub(y0));
    PhysicalRect::new(x0 as i32, y0 as i32, tw, th)
}

/// The tiles touched by the pixels `x0..x1`, `y0..y1`.
fn tiles_between(
    crop: PhysicalRect,
    [x0, y0, x1, y1]: [i32; 4],
) -> impl Iterator<Item = TileCoord> + Clone {
    let span = |from: i32, to: i32, size: u32| {
        let from = from.clamp(0, size as i32) as u32;
        let to = to.clamp(0, size as i32) as u32;
        let first = from / REDACTION_TILE_SIZE;
        let end = if from < to {
            to.div_ceil(REDACTION_TILE_SIZE)
        } else {
            first
        };
        first as u16..end as u16
    };
    let columns = span(x0, x1, crop.width);
    span(y0, y1, crop.height).flat_map(move |ty| columns.clone().map(move |tx| (tx, ty)))
}

/// The part of one tile that a redaction covers.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Area {
    /// `x0, y0, x1, y1` within the tile, in pixels of the crop. An edge can run through a pixel.
    Rect([f32; 4]),
    /// How much of every pixel is covered, 255 being all of it.
    Mask(Box<[u8]>),
}

/// `value` of the pixel `at` is covered by `lo..hi`.
fn overlap(at: i32, lo: f32, hi: f32) -> f32 {
    let at = at as f32;
    ((at + 1.0).min(hi) - at.max(lo)).clamp(0.0, 1.0)
}

fn to_byte(coverage: f32) -> u8 {
    (coverage * 255.0 + 0.5) as u8
}

impl Area {
    fn whole(tile: PhysicalRect) -> Self {
        let (x, y) = (tile.x as f32, tile.y as f32);
        Self::Rect([x, y, x + tile.width as f32, y + tile.height as f32])
    }

    /// Nothing below shows through anywhere in the tile.
    pub(super) fn is_whole(&self, tile: PhysicalRect) -> bool {
        *self == Self::whole(tile)
    }

    /// Set the bits of every pixel that is covered at all.
    pub(super) fn hide(&self, tile: PhysicalRect, bits: &mut TileBits) {
        let width = tile.width as usize;
        match self {
            Self::Rect(_) => {
                self.each_row(tile, tile, |y, row| {
                    let first = row.iter().position(|&c| c > 0).unwrap_or(width);
                    let end = row.iter().rposition(|&c| c > 0).map_or(0, |i| i + 1);
                    for (i, word) in bits[y].iter_mut().enumerate() {
                        let from = first.clamp(i * 64, i * 64 + 64) - i * 64;
                        let to = end.clamp(i * 64, i * 64 + 64) - i * 64;
                        if from < to {
                            *word |= (u64::MAX >> (64 - (to - from))) << from;
                        }
                    }
                });
            }
            Self::Mask(mask) => {
                for (row, bits) in mask.chunks_exact(width).zip(bits) {
                    for (chunk, word) in row.chunks(64).zip(bits) {
                        for (i, eight) in chunk.chunks(8).enumerate() {
                            let mut bytes = [0u8; 8];
                            bytes[..eight.len()].copy_from_slice(eight);
                            *word |= nonzero_bytes(u64::from_le_bytes(bytes)) << (i * 8);
                        }
                    }
                }
            }
        }
    }

    /// Call `row` with every row of `part` of the tile that is covered somewhere, and how much its
    /// pixels are.
    fn each_row(&self, tile: PhysicalRect, part: PhysicalRect, mut row: impl FnMut(usize, &[u8])) {
        let (width, height) = (part.width as usize, part.height as usize);
        match self {
            &Self::Rect([x0, y0, x1, y1]) => {
                let mut line = [0u8; SIDE];
                let mut drawn = 0.0;
                for y in 0..height {
                    let across = overlap(part.y + y as i32, y0, y1);
                    if to_byte(across) == 0 {
                        continue;
                    }
                    if across != drawn {
                        drawn = across;
                        for (x, c) in line[..width].iter_mut().enumerate() {
                            *c = to_byte(overlap(part.x + x as i32, x0, x1) * across);
                        }
                    }
                    row(y, &line[..width]);
                }
            }
            Self::Mask(mask) => {
                let (left, top) = ((part.x - tile.x) as usize, (part.y - tile.y) as usize);
                let lines = mask.chunks_exact(tile.width as usize);
                for (y, line) in lines.skip(top).take(height).enumerate() {
                    row(y, &line[left..left + width]);
                }
            }
        }
    }

    /// Put `paint`, the pixels of `part` of the tile, over `out`, those of all of it, where the
    /// tile is covered.
    pub(super) fn blend(
        &self,
        tile: PhysicalRect,
        out: &mut [[u8; 4]],
        part: PhysicalRect,
        paint: &[[u8; 4]],
    ) {
        const RUN: usize = 16;
        let (stride, width) = (tile.width as usize, part.width as usize);
        let corner = (part.y - tile.y) as usize * stride + (part.x - tile.x) as usize;
        self.each_row(tile, part, |y, coverage| {
            let out = out[corner + y * stride..][..width].chunks_mut(RUN);
            let paint = paint[y * width..][..width].chunks(RUN);
            for ((out, paint), coverage) in out.zip(paint).zip(coverage.chunks(RUN)) {
                if coverage.iter().all(|&c| c == 0) {
                    continue;
                }
                if coverage.iter().all(|&c| c == 255) {
                    out.copy_from_slice(paint);
                    continue;
                }
                for ((out, paint), &c) in out.iter_mut().zip(paint).zip(coverage) {
                    let c = c as u32;
                    *out = std::array::from_fn(|i| {
                        ((out[i] as u32 * (255 - c) + paint[i] as u32 * c + 127) / 255) as u8
                    });
                }
            }
        });
    }
}

/// The smallest rectangle around the pixels of `tile` whose bits are set, or all of the tile if
/// there are none.
pub(super) fn around(bits: &TileBits, tile: PhysicalRect) -> PhysicalRect {
    let covered = |row: &[u64; 2]| *row != [0; 2];
    let ends = (
        bits.iter().position(covered),
        bits.iter().rposition(covered),
    );
    let (Some(top), Some(bottom)) = ends else {
        return tile;
    };
    let [left, right] = bits
        .iter()
        .fold([0; 2], |all, row| [all[0] | row[0], all[1] | row[1]]);
    let columns = (right as u128) << 64 | left as u128;
    let first = columns.trailing_zeros();
    let end = u128::BITS - columns.leading_zeros();
    PhysicalRect::new(
        tile.x + first as i32,
        tile.y + top as i32,
        end - first,
        (bottom - top + 1) as u32,
    )
}

/// One bit for every byte of `bytes` that is not zero, the lowest byte first.
pub(super) fn nonzero_bytes(bytes: u64) -> u64 {
    const LOW: u64 = 0x7f7f_7f7f_7f7f_7f7f;
    let high = (((bytes & LOW) + LOW) | bytes) & !LOW;
    (high >> 7).wrapping_mul(0x0102_0408_1020_4080) >> 56
}

/// What a redaction covers of one tile. The stamp changes whenever the area does.
#[derive(Debug)]
pub(super) struct Cover {
    pub(super) stamp: u64,
    pub(super) area: Area,
}

/// Everything one redaction covers.
#[derive(Debug, Default)]
pub(super) struct Covers {
    pub(super) tiles: HashMap<TileCoord, Cover>,
    /// `x0, y0, x1, y1` around all of it, in pixels.
    pub(super) bounds: Option<[i32; 4]>,
}

impl Covers {
    /// Cover exactly the given rectangle, leaving tiles alone that look the same as before.
    pub(super) fn set_rect(
        &mut self,
        crop: PhysicalRect,
        a: Vec2,
        b: Vec2,
        rotation: f32,
        stamps: &mut u64,
    ) {
        let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
        let (x1, y1) = (a.x.max(b.x), a.y.max(b.y));
        if x1 - x0 < 0.5 || y1 - y0 < 0.5 {
            *self = Self::default();
            return;
        }
        let turned = (rotation.abs() > 1e-5).then(|| Turned::new([x0, y0, x1, y1], rotation));
        let bounds = turned.as_ref().map_or_else(
            || {
                [
                    x0.floor() as i32,
                    y0.floor() as i32,
                    x1.ceil() as i32,
                    y1.ceil() as i32,
                ]
            },
            Turned::bounds,
        );
        self.bounds = Some(bounds);

        let mut stale: HashMap<TileCoord, Cover> = std::mem::take(&mut self.tiles);
        let area = |coord: TileCoord| -> Option<Area> {
            let tile = tile_bounds(crop, coord);
            if let Some(turned) = &turned {
                return turned.area(tile);
            }
            let (tx, ty) = (tile.x as f32, tile.y as f32);
            let clipped = [
                x0.max(tx),
                y0.max(ty),
                x1.min(tx + tile.width as f32),
                y1.min(ty + tile.height as f32),
            ];
            (clipped[0] < clipped[2] && clipped[1] < clipped[3]).then_some(Area::Rect(clipped))
        };
        let coords = tiles_between(crop, bounds);
        let areas: Vec<(TileCoord, Option<Area>)> = if turned.is_some() {
            let coords: Vec<TileCoord> = coords.collect();
            coords.into_par_iter().map(|c| (c, area(c))).collect()
        } else {
            coords.map(|c| (c, area(c))).collect()
        };
        self.tiles.reserve(areas.len());
        for (coord, area) in areas {
            let Some(area) = area else { continue };
            let cover = match stale.remove(&coord) {
                Some(cover) if cover.area == area => cover,
                _ => Cover {
                    stamp: next(stamps),
                    area,
                },
            };
            self.tiles.insert(coord, cover);
        }
    }

    /// Add the stroke through `points` to what is covered. A tile only depends on its own
    /// segments, so a long stroke is spread over the cores.
    pub(super) fn add_stroke(
        &mut self,
        crop: PhysicalRect,
        points: &[Vec2],
        edge: BrushEdge,
        stamps: &mut u64,
    ) {
        struct Work {
            tile: PhysicalRect,
            coord: TileCoord,
            cover: Option<Cover>,
            segments: Vec<BrushSegment>,
            changed: bool,
        }

        let mut segments: HashMap<TileCoord, Vec<BrushSegment>> = HashMap::new();
        let mut count = 0;
        for segment in BrushSegment::all(points, edge.radius) {
            let [x0, y0, x1, y1] = segment.bounds;
            self.bounds = Some(self.bounds.map_or(segment.bounds, |b| {
                [b[0].min(x0), b[1].min(y0), b[2].max(x1), b[3].max(y1)]
            }));
            for coord in tiles_between(crop, segment.bounds) {
                segments.entry(coord).or_default().push(segment);
                count += 1;
            }
        }
        let mut work: Vec<Work> = segments
            .into_iter()
            .map(|(coord, segments)| Work {
                tile: tile_bounds(crop, coord),
                coord,
                cover: self.tiles.remove(&coord),
                segments,
                changed: false,
            })
            .collect();
        let stamp = |work: &mut Work| {
            let cover = work.cover.get_or_insert_with(|| Cover {
                stamp: 0,
                area: Area::Mask(
                    vec![0; (work.tile.width * work.tile.height) as usize].into_boxed_slice(),
                ),
            });
            let Area::Mask(mask) = &mut cover.area else {
                return; // covered all over already
            };
            work.changed = edge.stamp(mask, work.tile, &work.segments);
            if work.changed && mask.iter().all(|&c| c == 255) {
                cover.area = Area::whole(work.tile);
            }
        };
        if count >= PARALLEL_MIN_WORK && work.len() > 1 {
            work.par_iter_mut().for_each(stamp);
        } else {
            work.iter_mut().for_each(stamp);
        }
        for work in work {
            let Some(mut cover) = work.cover else {
                continue;
            };
            if work.changed {
                cover.stamp = next(stamps);
            }
            // The corner of a segment's box can reach into a tile that the brush does not touch.
            if cover.stamp != 0 {
                self.tiles.insert(work.coord, cover);
            }
        }
    }
}

fn next(stamps: &mut u64) -> u64 {
    *stamps += 1;
    *stamps
}

/// A rectangle turned around its center.
struct Turned {
    center: Vec2,
    half: Vec2,
    sin: f32,
    cos: f32,
}

impl Turned {
    fn new([x0, y0, x1, y1]: [f32; 4], rotation: f32) -> Self {
        let (sin, cos) = rotation.sin_cos();
        Self {
            center: Vec2::new((x0 + x1) * 0.5, (y0 + y1) * 0.5),
            half: Vec2::new((x1 - x0) * 0.5, (y1 - y0) * 0.5),
            sin,
            cos,
        }
    }

    /// Half the size of the upright box around a turned box of `half` size.
    fn reach(&self, half: Vec2) -> Vec2 {
        let (sin, cos) = (self.sin.abs(), self.cos.abs());
        Vec2::new(half.x * cos + half.y * sin, half.x * sin + half.y * cos)
    }

    fn bounds(&self) -> [i32; 4] {
        let reach = self.reach(self.half);
        [
            (self.center.x - reach.x).floor() as i32 - 1,
            (self.center.y - reach.y).floor() as i32 - 1,
            (self.center.x + reach.x).ceil() as i32 + 1,
            (self.center.y + reach.y).ceil() as i32 + 1,
        ]
    }

    /// `(x, y)` seen from the center, along the sides of the rectangle.
    fn local(&self, x: f32, y: f32) -> Vec2 {
        let (dx, dy) = (x - self.center.x, y - self.center.y);
        Vec2::new(dx * self.cos + dy * self.sin, dy * self.cos - dx * self.sin)
    }

    fn area(&self, tile: PhysicalRect) -> Option<Area> {
        let half = Vec2::new(tile.width as f32 * 0.5, tile.height as f32 * 0.5);
        let middle = self.local(tile.x as f32 + half.x, tile.y as f32 + half.y);
        let reach = self.reach(half);
        let (x, y) = (middle.x.abs(), middle.y.abs());
        if x - reach.x > self.half.x + 1.0 || y - reach.y > self.half.y + 1.0 {
            return None;
        }
        if x + reach.x < self.half.x - 1.0 && y + reach.y < self.half.y - 1.0 {
            return Some(Area::whole(tile));
        }
        let width = tile.width as usize;
        let mut mask = vec![0u8; width * tile.height as usize].into_boxed_slice();
        for (row, line) in mask.chunks_exact_mut(width).enumerate() {
            let start = self.local(tile.x as f32 + 0.5, (tile.y + row as i32) as f32 + 0.5);
            for (column, c) in line.iter_mut().enumerate() {
                let x = start.x + column as f32 * self.cos;
                let y = start.y - column as f32 * self.sin;
                let dx = (self.half.x - x.abs() + 0.5).clamp(0.0, 1.0);
                let dy = (self.half.y - y.abs() + 0.5).clamp(0.0, 1.0);
                *c = to_byte(dx * dy);
            }
        }
        mask.iter().any(|&c| c > 0).then_some(Area::Mask(mask))
    }
}

/// How much a brush covers a pixel, by the distance of the pixel from the stroke.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct BrushEdge {
    pub(super) radius: f32,
    /// Width of the soft edge, inside the radius.
    pub(super) feather: f32,
}

impl BrushEdge {
    /// Coverage in 255ths. No branches, so a row of it compiles to vector instructions.
    fn coverage(self, dist_sq: f32) -> u8 {
        let t = ((self.radius - dist_sq.sqrt()) / self.feather).clamp(0.0, 1.0);
        to_byte(t * t * (3.0 - 2.0 * t))
    }

    /// Raise `mask`, the coverage of the pixels of `tile`, to what `segments` cover.
    /// Returns whether any pixel changed.
    fn stamp(self, mask: &mut [u8], tile: PhysicalRect, segments: &[BrushSegment]) -> bool {
        let width = tile.width as usize;
        let mut dist_sq = [0.0_f32; SIDE];
        let mut changed = false;
        for (i, row) in mask.chunks_exact_mut(width).enumerate() {
            let y = tile.y + i as i32;
            let (mut from, mut to) = (width, 0);
            for segment in segments {
                let [x0, y0, x1, y1] = segment.bounds;
                let x0 = (x0 - tile.x).clamp(0, width as i32) as usize;
                let x1 = (x1 - tile.x).clamp(0, width as i32) as usize;
                if y < y0 || y >= y1 || x0 >= x1 {
                    continue;
                }
                if from >= to {
                    dist_sq.fill(f32::INFINITY);
                }
                from = from.min(x0);
                to = to.max(x1);
                segment.lower(&mut dist_sq[x0..x1], tile.x + x0 as i32, y);
            }
            if from >= to {
                continue;
            }
            for (c, &d) in row[from..to].iter_mut().zip(&dist_sq[from..to]) {
                let new = self.coverage(d).max(*c);
                changed |= new != *c;
                *c = new;
            }
        }
        changed
    }
}

/// One capsule of a brush stroke.
#[derive(Debug, Clone, Copy)]
struct BrushSegment {
    a: Vec2,
    b: Vec2,
    /// `x0, y0, x1, y1` of the pixels it can reach.
    bounds: [i32; 4],
}

impl BrushSegment {
    fn new(a: Vec2, b: Vec2, radius: f32) -> Self {
        Self {
            a,
            b,
            bounds: [
                (a.x.min(b.x) - radius).floor() as i32,
                (a.y.min(b.y) - radius).floor() as i32,
                (a.x.max(b.x) + radius).ceil() as i32,
                (a.y.max(b.y) + radius).ceil() as i32,
            ],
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

    /// Lower `row`, the pixels of row `y` from `x` on, to the squared distance from this segment.
    /// No branches, so it compiles to vector instructions.
    fn lower(&self, row: &mut [f32], x: i32, y: i32) {
        let Self { a, b, .. } = *self;
        let (mut abx, mut aby) = (b.x - a.x, b.y - a.y);
        let mut len_sq = abx * abx + aby * aby;
        if len_sq < 1e-4 {
            (abx, aby, len_sq) = (0.0, 0.0, 1.0);
        }
        let (along_x, along_y) = (abx / len_sq, aby / len_sq);
        let py = y as f32 + 0.5;
        let along_y = (py - a.y) * along_y;
        for (i, dist_sq) in row.iter_mut().enumerate() {
            let px = (x + i as i32) as f32 + 0.5;
            let t = ((px - a.x) * along_x + along_y).clamp(0.0, 1.0);
            let dx = px - (a.x + abx * t);
            let dy = py - (a.y + aby * t);
            *dist_sq = dist_sq.min(dx * dx + dy * dy);
        }
    }
}
