//! Redactions: blocks or a blur over parts of a screenshot.
//!
//! What is under a redaction cannot be recovered from it, because it is never read. The colors
//! come from the pixels that stay visible right around it, and the grain from the position alone.
//! Averaging or blurring what is there would look closer to it, but every block still tells what
//! it was made of, and text can be read back by trying out letters. That effect remains for people
//! who only want to decorate, as `AnnotationStyle::mosaic_from_original`.

mod backdrop;
mod cover;
mod pattern;

use std::borrow::Cow;
use std::cmp::Reverse;
use std::collections::HashMap;
use std::sync::Arc;

use pinpaste_core::annotation::{AnnotationGeometry, AnnotationItem, MosaicEffect, rotate_vec2};
use pinpaste_core::geometry::{PhysicalRect, Vec2};
use pinpaste_core::snip::BgraFrame;
use rayon::prelude::*;

use crate::filters::{generate_gaussian_blur_subregion, generate_mosaic_subregion};
use backdrop::{Backdrop, BackdropView, distance};
use cover::{Area, BrushEdge, Covers, SIDE, TileBits, around, tile_bounds};
pub use cover::{REDACTION_TILE_SIZE, TileCoord};
use pattern::Filter;

/// How much to draw at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pace {
    /// Everything, for a picture that is kept.
    Finish,
    /// What the user does now. A redaction far away can take a few more updates to follow the
    /// colors around it.
    Live,
}

/// Tiles that follow the backdrop in one live update, while redactions change and while nothing
/// else is to be drawn.
const FOLLOW_BUSY: usize = 4;
const FOLLOW_IDLE: usize = 12;

/// Tiles that are compared with the backdrop in one such idle update.
const COMPARE_IDLE: usize = 48;

/// While redactions change, tiles closer than this to the colors around them wait.
const VISIBLE: u8 = 8;

/// Below this many tiles, waking other cores costs more than it saves: to draw them, and for less.
const PARALLEL_MIN_DRAWN: usize = 6;
const PARALLEL_MIN_TILES: usize = 24;

/// Annotations closer to their place than this have not moved, in pixels.
const SLACK: f32 = 1.0 / 64.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Some tiles are new, different or gone.
    pub changed: bool,
    /// Another update would change nothing.
    pub settled: bool,
}

/// A piece of the picture with everything redacted in it.
#[derive(Debug)]
pub struct RedactionTile {
    /// In pixels of the crop.
    pub rect: PhysicalRect,
    pub pixels: Vec<u8>,
    /// Goes up with every change.
    pub generation: u64,
    layers: Vec<Layer>,
    /// What `layers` cover lies within this part of `rect`.
    part: PhysicalRect,
    /// The backdrop there that the filters of `layers` were painted over.
    views: Vec<(Filter, BackdropView)>,
    /// The color of the backdrop then.
    shade: [u8; 4],
    /// `pixels` do not show `layers` yet.
    due: bool,
    /// The backdrop may have changed since.
    behind: bool,
}

/// One redaction within a tile.
#[derive(Debug, Clone, Copy)]
struct Layer {
    mark: usize,
    /// The one of the `Cover`.
    stamp: u64,
    filter: Filter,
}

impl Layer {
    fn looks_like(&self, other: &Self) -> bool {
        self.stamp == other.stamp && self.filter == other.filter
    }
}

/// Where a redaction lies, in pixels of the crop.
#[derive(Debug, Clone)]
enum Shape<'a> {
    Rect {
        a: Vec2,
        b: Vec2,
        rotation: f32,
    },
    Stroke {
        points: Cow<'a, [Vec2]>,
        edge: BrushEdge,
    },
}

impl<'a> Shape<'a> {
    fn of(item: &'a AnnotationItem) -> Option<(Self, Filter)> {
        // Files can be damaged. Further out, pixels cannot be told apart any more.
        const FAR: f32 = 1e6;
        let near = |p: Vec2| Vec2::new(p.x.clamp(-FAR, FAR), p.y.clamp(-FAR, FAR));
        let turned = item.rotation_rad.abs() > 1e-5;
        let (strokes, radius, filter) = match &item.geometry {
            &AnnotationGeometry::RedactRect {
                min,
                max,
                effect,
                block_size,
                sigma,
            } => {
                let shape = Self::Rect {
                    a: near(min),
                    b: near(max),
                    rotation: if turned { item.rotation_rad } else { 0.0 },
                };
                let filter = match effect {
                    MosaicEffect::Blur => Filter::blur(sigma),
                    MosaicEffect::Pixelate => Filter::mosaic(block_size),
                };
                return Some((shape, filter));
            }
            AnnotationGeometry::GaussianBlur {
                strokes,
                brush_radius,
                sigma,
            } => (strokes, *brush_radius, Filter::blur(*sigma)),
            AnnotationGeometry::Mosaic {
                strokes,
                brush_radius,
                block_size,
            } => (strokes, *brush_radius, Filter::mosaic(*block_size)),
            _ => return None,
        };
        let radius = radius.max(2.0);
        let feather = match filter {
            Filter::Blur(_) => (radius * 0.22).clamp(1.2, 2.5),
            Filter::Mosaic(_) => 1.0,
        };
        let points = match item.pivot() {
            Some(pivot) if turned => strokes
                .iter()
                .map(|&p| near(rotate_vec2(p, pivot, item.rotation_rad)))
                .collect(),
            _ if strokes.iter().all(|&p| near(p) == p) => Cow::Borrowed(strokes.as_slice()),
            _ => strokes.iter().map(|&p| near(p)).collect(),
        };
        let edge = BrushEdge { radius, feather };
        Some((Self::Stroke { points, edge }, filter))
    }

    /// Dragging the selection moves the annotations against it, so the same place is rounded
    /// differently every time.
    fn is_same(&self, new: &Shape) -> bool {
        match (self, new) {
            (
                Self::Rect { a, b, rotation },
                Shape::Rect {
                    a: new_a,
                    b: new_b,
                    rotation: new_rotation,
                },
            ) => rotation == new_rotation && is_near(a, new_a) && is_near(b, new_b),
            (
                Self::Stroke { points, .. },
                Shape::Stroke {
                    points: new_points, ..
                },
            ) => points.len() == new_points.len() && self.starts(new),
            _ => false,
        }
    }

    /// Whether a mark can go from this shape to `new` without starting over.
    fn can_become(&self, new: &Shape) -> bool {
        match (self, new) {
            (Self::Rect { .. }, Shape::Rect { .. }) => true,
            (Self::Stroke { .. }, Shape::Stroke { .. }) => self.starts(new),
            _ => false,
        }
    }

    fn starts(&self, new: &Shape) -> bool {
        let (
            Self::Stroke { points, edge },
            Shape::Stroke {
                points: new,
                edge: new_edge,
            },
        ) = (self, new)
        else {
            return false;
        };
        edge == new_edge
            && points.len() <= new.len()
            && points.iter().zip(new.iter()).all(|(a, b)| is_near(a, b))
    }

    fn into_owned(self) -> Shape<'static> {
        match self {
            Self::Rect { a, b, rotation } => Shape::Rect { a, b, rotation },
            Self::Stroke { points, edge } => Shape::Stroke {
                points: Cow::Owned(points.into_owned()),
                edge,
            },
        }
    }
}

fn is_near(a: &Vec2, b: &Vec2) -> bool {
    (a.x - b.x).abs() < SLACK && (a.y - b.y).abs() < SLACK
}

/// One redaction and what it covers.
struct Mark {
    shape: Shape<'static>,
    filter: Filter,
    covers: Covers,
}

impl Mark {
    /// Covers nothing yet, but can become `shape`.
    fn new(shape: &Shape, filter: Filter) -> Self {
        let shape = match shape {
            Shape::Rect { .. } => Shape::Rect {
                a: Vec2::default(),
                b: Vec2::default(),
                rotation: 0.0,
            },
            Shape::Stroke { edge, .. } => Shape::Stroke {
                points: Cow::Owned(Vec::new()),
                edge: *edge,
            },
        };
        Self {
            shape,
            filter,
            covers: Covers::default(),
        }
    }

    fn become_shape(&mut self, new: Shape, crop: PhysicalRect, stamps: &mut u64) {
        match (&mut self.shape, new) {
            (Shape::Stroke { points, .. }, Shape::Stroke { points: new, edge }) => {
                let known = points.len();
                let from = known.saturating_sub(1);
                self.covers.add_stroke(crop, &new[from..], edge, stamps);
                points.to_mut().extend_from_slice(&new[known..]);
            }
            (shape, new) => {
                if let Shape::Rect { a, b, rotation } = new {
                    self.covers.set_rect(crop, a, b, rotation, stamps);
                }
                *shape = new.into_owned();
            }
        }
    }
}

/// The redacted tiles of a picture, kept up to date while redactions come, go and change.
///
/// Once settled the tiles are the same to the byte as those of a new canvas, so what is exported
/// is what was on the screen. Only tiles that look different are drawn again.
#[derive(Default)]
pub struct RedactionCanvas {
    source: Option<BgraFrame>,
    crop: PhysicalRect,
    ui_scale: f32,
    /// All redactions want the colors of what they cover.
    from_original: bool,
    marks: Vec<Mark>,
    backdrop: Backdrop,
    /// Tiles of the source for `from_original`.
    filtered: HashMap<TileKey, Box<[u8]>>,
    tiles: HashMap<TileCoord, RedactionTile>,
    stamps: u64,
    generation: u64,
}

impl RedactionCanvas {
    /// Everything that is not redacted is missing.
    pub fn tiles(&self) -> &HashMap<TileCoord, RedactionTile> {
        &self.tiles
    }

    /// Every tile, to take the pixels out of those that changed. They are only needed again for
    /// `region`.
    pub fn tiles_mut(&mut self) -> impl Iterator<Item = (TileCoord, &mut RedactionTile)> {
        self.tiles.iter_mut().map(|(&coord, tile)| (coord, tile))
    }

    /// The highest generation of any tile so far.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn clear(&mut self) {
        *self = Self {
            stamps: self.stamps,
            generation: self.generation,
            ..Self::default()
        };
    }

    /// Show the redactions among `items`, which are in pixels of the `crop` of `source`.
    /// `ui_scale` is the number of pixels per point of the screen.
    pub fn update(
        &mut self,
        source: &BgraFrame,
        crop: PhysicalRect,
        ui_scale: f32,
        items: &[AnnotationItem],
        pace: Pace,
    ) -> Progress {
        let (from_original, shapes): (Vec<bool>, Vec<_>) = items
            .iter()
            .filter_map(|item| Some((item.style.mosaic_from_original, Shape::of(item)?)))
            .unzip();
        // One redaction that hides what is under it needs the others to stay clear of the colors
        // it must not show.
        let from_original = from_original.into_iter().all(|wanted| wanted);

        let same_picture = self.source.as_ref().is_some_and(|old| {
            Arc::ptr_eq(&old.pixels, &source.pixels) && old.stride == source.stride
        }) && self.crop == crop
            && self.ui_scale == ui_scale
            && self.from_original == from_original;
        let mut changed = false;
        if !same_picture || shapes.is_empty() {
            changed = !self.tiles.is_empty();
            self.clear();
        }
        if shapes.is_empty() || crop.is_empty() {
            return Progress {
                changed,
                settled: true,
            };
        }
        if !same_picture {
            self.source = Some(source.clone());
            self.crop = crop;
            self.ui_scale = ui_scale;
            self.from_original = from_original;
            if !from_original {
                self.backdrop = Backdrop::new(crop, ui_scale);
            }
        }

        if self.place(shapes) {
            changed |= self.stack();
            if !from_original && self.backdrop.refresh(source) {
                self.tiles.values_mut().for_each(|tile| tile.behind = true);
            }
        } else if !self.tiles.values().any(|tile| tile.behind) {
            return Progress {
                changed,
                settled: true,
            };
        }
        let progress = self.draw(source, pace);
        Progress {
            changed: changed || progress.changed,
            ..progress
        }
    }

    /// Give every shape a mark, if possible one that covers much of the same already.
    /// Returns whether anything is different.
    fn place(&mut self, shapes: Vec<(Shape, Filter)>) -> bool {
        let same = |(mark, (shape, filter)): (&Mark, &(Shape, Filter))| {
            mark.filter == *filter && mark.shape.is_same(shape)
        };
        if self.marks.len() == shapes.len() && self.marks.iter().zip(&shapes).all(same) {
            return false;
        }

        let mut old: Vec<Option<Mark>> = std::mem::take(&mut self.marks)
            .into_iter()
            .map(Some)
            .collect();
        let mut marks: Vec<Option<Mark>> = shapes.iter().map(|_| None).collect();
        for fits in [Shape::is_same, Shape::can_become] {
            for (mark, (shape, _)) in marks.iter_mut().zip(&shapes) {
                if mark.is_none() {
                    *mark = old
                        .iter_mut()
                        .find(|old| old.as_ref().is_some_and(|old| fits(&old.shape, shape)))
                        .and_then(Option::take);
                }
            }
        }
        for (mark, (shape, filter)) in marks.into_iter().zip(shapes) {
            let mut mark = mark.unwrap_or_else(|| Mark::new(&shape, filter));
            mark.filter = filter;
            if !mark.shape.is_same(&shape) {
                mark.become_shape(shape, self.crop, &mut self.stamps);
            }
            self.marks.push(mark);
        }
        true
    }

    /// Tell the tiles what lies on them, and the backdrop what is covered.
    /// Returns whether any tile is gone.
    fn stack(&mut self) -> bool {
        let mut layers: Vec<(TileCoord, Layer)> = Vec::new();
        for (index, mark) in self.marks.iter().enumerate() {
            layers.extend(mark.covers.tiles.iter().map(|(&coord, cover)| {
                let layer = Layer {
                    mark: index,
                    stamp: cover.stamp,
                    filter: mark.filter,
                };
                (coord, layer)
            }));
        }
        layers.sort_unstable_by_key(|(coord, layer)| (*coord, layer.mark));

        let mut recovered: Vec<TileCoord> = Vec::new();
        for layers in layers.chunk_by(|a, b| a.0 == b.0) {
            let coord = layers[0].0;
            let tile = self
                .tiles
                .entry(coord)
                .or_insert_with(|| RedactionTile::new(tile_bounds(self.crop, coord)));
            let same = |same: fn(&Layer, &Layer) -> bool| {
                tile.layers.len() == layers.len()
                    && tile.layers.iter().zip(layers).all(|(a, (_, b))| same(a, b))
            };
            if !same(|a, b| a.stamp == b.stamp) {
                recovered.push(coord);
            }
            tile.due |= !same(Layer::looks_like);
            tile.layers.clear();
            tile.layers.extend(layers.iter().map(|(_, layer)| layer));
        }
        let before = self.tiles.len();
        self.tiles.retain(|&coord, _| {
            let covered = layers.binary_search_by_key(&coord, |(coord, _)| *coord);
            if covered.is_err() {
                recovered.push(coord);
            }
            covered.is_ok()
        });

        if !self.from_original {
            let hidden = |coord: &TileCoord| {
                let mut bits: TileBits = [[0; _]; SIDE];
                if let Some(tile) = self.tiles.get(coord) {
                    for layer in &tile.layers {
                        area(&self.marks, layer, coord).hide(tile.rect, &mut bits);
                    }
                }
                bits
            };
            let hidden: Vec<TileBits> = if recovered.len() >= PARALLEL_MIN_TILES {
                recovered.par_iter().map(hidden).collect()
            } else {
                recovered.iter().map(hidden).collect()
            };
            for (coord, hidden) in recovered.iter().zip(&hidden) {
                self.backdrop.set_hidden(*coord, hidden);
                if let Some(tile) = self.tiles.get_mut(coord) {
                    tile.part = around(hidden, tile.rect);
                }
            }
        }
        self.tiles.len() != before
    }

    /// Draw the tiles that are due, and as many of those that only follow the backdrop as the pace
    /// allows.
    fn draw(&mut self, source: &BgraFrame, pace: Pace) -> Progress {
        let mut due = Vec::new();
        let mut behind = Vec::new();
        for (&coord, tile) in &mut self.tiles {
            if tile.due {
                due.push((coord, tile));
            } else if tile.behind {
                behind.push((coord, tile, 0));
            }
        }

        let backdrop = &self.backdrop;
        let busy = pace == Pace::Live && !due.is_empty();
        let worst_first = |behind: &mut [(TileCoord, &mut RedactionTile, u8)]| {
            behind.sort_unstable_by_key(|&(coord, _, far)| (Reverse(far), coord));
        };
        for (coord, tile, far) in &mut behind {
            *far = distance(&tile.shade, &backdrop.shade(*coord));
        }
        worst_first(&mut behind);
        // That was a guess, which is enough to choose from. Whether a tile is done takes a closer
        // look.
        let (compared, room, least) = match pace {
            Pace::Finish => (behind.len(), usize::MAX, 1),
            Pace::Live if busy => (0, FOLLOW_BUSY, VISIBLE),
            Pace::Live => (behind.len().min(COMPARE_IDLE), FOLLOW_IDLE, 1),
        };
        for_each(
            &mut behind[..compared],
            PARALLEL_MIN_TILES,
            |(_, tile, far)| {
                let views = tile.views.iter().map(|(filter, view)| {
                    let new = filter.view(backdrop, tile.part);
                    view.distance(&new)
                });
                *far = views.max().unwrap_or(0);
            },
        );
        worst_first(&mut behind[..compared]);
        let mut settled = true;
        for (i, (coord, tile, far)) in behind.into_iter().enumerate() {
            if far >= least && i < room {
                due.push((coord, tile));
            } else {
                tile.behind = i >= compared || far > 0;
                settled &= !tile.behind;
            }
        }

        if self.from_original {
            filter_tiles(&mut self.filtered, source, self.crop, &self.marks, &due);
        }
        let canvas = Drawing {
            source,
            crop: self.crop,
            marks: &self.marks,
            backdrop: (!self.from_original).then_some(&self.backdrop),
            filtered: &self.filtered,
        };
        for_each(&mut due, PARALLEL_MIN_DRAWN, |(coord, tile)| {
            canvas.draw(*coord, tile);
        });
        self.generation += u64::from(!due.is_empty());
        for (_, tile) in &mut due {
            tile.generation = self.generation;
            tile.due = false;
            tile.behind = false;
        }
        Progress {
            changed: !due.is_empty(),
            settled,
        }
    }

    /// The redacted part of the picture in one piece, for where the edges of tiles would show.
    pub fn region(&self) -> Option<(PhysicalRect, BgraFrame)> {
        let source = self.source.as_ref()?;
        let [x0, y0, x1, y1] = self
            .marks
            .iter()
            .filter_map(|mark| mark.covers.bounds)
            .reduce(|a, b| {
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ]
            })?;
        let (width, height) = (self.crop.width as i32, self.crop.height as i32);
        let (x0, x1) = (x0.clamp(0, width), x1.clamp(0, width));
        let (y0, y1) = (y0.clamp(0, height), y1.clamp(0, height));
        if x0 >= x1 || y0 >= y1 || self.tiles.is_empty() {
            return None;
        }
        let rect = PhysicalRect::new(x0, y0, (x1 - x0) as u32, (y1 - y0) as u32);
        let mut pixels = Vec::new();
        copy_from(source, self.crop, rect, &mut pixels);
        let stride = rect.width as usize * 4;
        for tile in self.tiles.values() {
            let RedactionTile {
                rect: tile,
                pixels: from,
                ..
            } = tile;
            let (left, right) = (tile.x.max(x0), (tile.x + tile.width as i32).min(x1));
            let (top, bottom) = (tile.y.max(y0), (tile.y + tile.height as i32).min(y1));
            if left >= right {
                continue;
            }
            let bytes = (right - left) as usize * 4;
            for y in top..bottom {
                let to = (y - y0) as usize * stride + (left - x0) as usize * 4;
                let from_start =
                    ((y - tile.y) as usize * tile.width as usize + (left - tile.x) as usize) * 4;
                pixels[to..to + bytes].copy_from_slice(&from[from_start..from_start + bytes]);
            }
        }
        let frame = BgraFrame {
            width: rect.width,
            height: rect.height,
            stride: rect.width * 4,
            pixels: pixels.into(),
        };
        Some((rect, frame))
    }
}

impl RedactionTile {
    fn new(rect: PhysicalRect) -> Self {
        Self {
            rect,
            pixels: Vec::new(),
            generation: 0,
            layers: Vec::new(),
            part: rect,
            views: Vec::new(),
            shade: [0; 4],
            due: true,
            behind: false,
        }
    }
}

/// The part of the tile at `coord` that `layer` covers.
fn area<'a>(marks: &'a [Mark], layer: &Layer, coord: &TileCoord) -> &'a Area {
    &marks[layer.mark].covers.tiles[coord].area
}

/// The layers that show in the tile at `coord`: the last one that covers all of it if there is
/// one, and those above.
fn visible<'a>(
    marks: &[Mark],
    layers: &'a [Layer],
    coord: &TileCoord,
    rect: PhysicalRect,
) -> (bool, &'a [Layer]) {
    let whole = layers
        .iter()
        .rposition(|layer| area(marks, layer, coord).is_whole(rect));
    (whole.is_some(), &layers[whole.unwrap_or(0)..])
}

/// Spread the work over the cores if there are at least `many` items.
fn for_each<T: Send>(items: &mut [T], many: usize, work: impl Fn(&mut T) + Sync + Send) {
    if items.len() >= many {
        items.par_iter_mut().for_each(work);
    } else {
        items.iter_mut().for_each(work);
    }
}

/// Everything it takes to draw a tile.
struct Drawing<'a> {
    source: &'a BgraFrame,
    crop: PhysicalRect,
    marks: &'a [Mark],
    /// Missing if redactions take the colors of what they cover, which are in `filtered` then.
    backdrop: Option<&'a Backdrop>,
    filtered: &'a HashMap<TileKey, Box<[u8]>>,
}

impl Drawing<'_> {
    fn draw(&self, coord: TileCoord, tile: &mut RedactionTile) {
        let RedactionTile {
            rect,
            part,
            ref mut pixels,
            ref layers,
            ref mut views,
            ref mut shade,
            ..
        } = *tile;
        let (whole, layers) = visible(self.marks, layers, &coord, rect);
        views.clear();
        pixels.clear();
        if whole {
            pixels.resize((rect.width * rect.height * 4) as usize, 0);
        } else {
            copy_from(self.source, self.crop, rect, pixels);
        }
        let out = pixels.as_chunks_mut::<4>().0;
        if let Some(backdrop) = self.backdrop {
            *shade = backdrop.shade(coord);
        }

        let mut paint: Vec<[u8; 4]> = Vec::new();
        let mut painted = None;
        // The filter that every pixel of the tile shows.
        let mut all_over = None;
        for (i, layer) in layers.iter().enumerate() {
            if all_over == Some(layer.filter) {
                continue;
            }
            all_over = (whole && i == 0).then_some(layer.filter);
            let area = area(self.marks, layer, &coord);
            let Some(backdrop) = self.backdrop else {
                let paint = &self.filtered[&(layer.filter, coord)];
                area.blend(rect, out, rect, paint.as_chunks::<4>().0);
                continue;
            };
            if painted != Some(layer.filter) {
                painted = Some(layer.filter);
                let known = views.iter().position(|(filter, _)| *filter == layer.filter);
                let index = known.unwrap_or_else(|| {
                    views.push((layer.filter, layer.filter.view(backdrop, part)));
                    views.len() - 1
                });
                let view = &views[index].1;
                if all_over.is_some() {
                    // All of the tile is covered, so `part` is all of it.
                    layer.filter.paint(view, part, out);
                    painted = None;
                    continue;
                }
                paint.resize((part.width * part.height) as usize, [0; 4]);
                layer.filter.paint(view, part, &mut paint);
            }
            area.blend(rect, out, part, &paint);
        }
    }
}

/// Replace `out` by the pixels of `rect`, which is within the crop.
fn copy_from(source: &BgraFrame, crop: PhysicalRect, rect: PhysicalRect, out: &mut Vec<u8>) {
    let left = (crop.x + rect.x) as usize * 4;
    let bytes = rect.width as usize * 4;
    out.clear();
    out.reserve_exact(bytes * rect.height as usize);
    for y in 0..rect.height as usize {
        let row = ((crop.y + rect.y) as usize + y) * source.stride as usize + left;
        out.extend_from_slice(&source.pixels[row..row + bytes]);
    }
}

type TileKey = (Filter, TileCoord);

/// Columns and rows of neighboring tiles filtered in one go. They share the pixels a blur reads
/// around them. Larger blocks share more, smaller ones spread better over the cores.
const FILTER_BLOCK_TILES: (u16, u16) = (3, 3);

/// Average or blur the pixels of the source for the tiles to be drawn, unless that is done already,
/// and forget about filters that no redaction has now.
fn filter_tiles(
    filtered: &mut HashMap<TileKey, Box<[u8]>>,
    source: &BgraFrame,
    crop: PhysicalRect,
    marks: &[Mark],
    due: &[(TileCoord, &mut RedactionTile)],
) {
    filtered.retain(|(filter, _), _| marks.iter().any(|mark| mark.filter == *filter));
    let block = |&(filter, (tx, ty)): &TileKey| {
        (filter, ty / FILTER_BLOCK_TILES.1, tx / FILTER_BLOCK_TILES.0)
    };
    let mut missing: Vec<TileKey> = due
        .iter()
        .flat_map(|(coord, tile)| {
            let (_, layers) = visible(marks, &tile.layers, coord, tile.rect);
            layers.iter().map(|layer| (layer.filter, *coord))
        })
        .filter(|key| !filtered.contains_key(key))
        .collect();
    missing.sort_unstable_by_key(|key| (block(key), *key));
    missing.dedup();
    let blocks: Vec<&[TileKey]> = missing.chunk_by(|a, b| block(a) == block(b)).collect();

    let render = |keys: &&[TileKey]| -> Vec<(TileKey, Box<[u8]>)> {
        let rects = keys.iter().map(|(_, coord)| tile_bounds(crop, *coord));
        let around = rects.clone().reduce(|a, b| {
            let (x, y) = (a.x.min(b.x), a.y.min(b.y));
            let right = (a.x + a.width as i32).max(b.x + b.width as i32);
            let bottom = (a.y + a.height as i32).max(b.y + b.height as i32);
            PhysicalRect::new(x, y, (right - x) as u32, (bottom - y) as u32)
        });
        let around = around.unwrap();
        let pixels = match keys[0].0 {
            Filter::Blur(tenths) => {
                generate_gaussian_blur_subregion(source, crop, around, tenths as f32 / 10.0)
            }
            Filter::Mosaic(block) => generate_mosaic_subregion(source, crop, around, block),
        };
        let cut = |rect: PhysicalRect| -> Box<[u8]> {
            let left = (rect.x - around.x) as usize * 4;
            pixels
                .chunks_exact(around.width as usize * 4)
                .skip((rect.y - around.y) as usize)
                .take(rect.height as usize)
                .flat_map(|row| &row[left..left + rect.width as usize * 4])
                .copied()
                .collect()
        };
        keys.iter().copied().zip(rects.map(cut)).collect()
    };
    if blocks.len() > 1 {
        let rendered: Vec<_> = blocks.par_iter().map(render).collect();
        filtered.extend(rendered.into_iter().flatten());
    } else {
        filtered.extend(blocks.iter().flat_map(render));
    }
}

#[cfg(test)]
mod tests;
