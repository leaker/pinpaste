//! The colors around redactions, spread under them.
//!
//! Small cells take the middle color of the pixels that stay visible right next to a redaction.
//! Coarser and coarser copies of that picture fill what is missing, so a color comes from the
//! nearest edges, and far inside a large redaction from all of them. A covered pixel is never read.

use pinpaste_core::geometry::PhysicalRect;
use pinpaste_core::snip::BgraFrame;
use rayon::prelude::*;

use super::cover::{REDACTION_TILE_SIZE, SIDE, TileBits, TileCoord, nonzero_bytes};

/// Side of the smallest cell, in pixels. A row of a cell is a byte of the pixels in `hidden`.
const CELL: usize = 8;
/// Cells that lie next to each other in the pixels of one word of `hidden`.
const GROUP: usize = u64::BITS as usize / CELL;
/// The level with one cell for every tile.
const TILE_LEVEL: usize = (SIDE / CELL).ilog2() as usize;
/// One core has looked at this many groups of cells before others have woken up.
const PARALLEL_MIN_GROUPS: usize = 64;
/// How far from a redaction pixels count, in points of the screen.
const REACH: f32 = 4.0;
const MAX_REACH: usize = 16;
/// Where nothing at all stays visible.
const GRAY: [f32; 4] = [128.0; 4];

/// `x0, y0, x1, y1` in cells of one level.
type CellRect = [i32; 4];

struct Level {
    width: i32,
    height: i32,
    /// Blue, green and red times the weight, then the weight: 1 where the color is known.
    cells: Vec<[f32; 4]>,
}

impl Level {
    fn row(&self, y: i32, from: i32, to: i32) -> &[[f32; 4]] {
        let start = y * self.width;
        &self.cells[(start + from) as usize..(start + to) as usize]
    }

    fn knows(&self, [x0, y0, x1, y1]: CellRect) -> bool {
        (y0..y1).all(|y| self.row(y, x0, x1).iter().all(|cell| cell[3] >= 1.0))
    }
}

#[derive(Default)]
pub(super) struct Backdrop {
    crop: PhysicalRect,
    reach: usize,
    /// One bit per pixel of the crop, set where any redaction covers it.
    hidden: Vec<u64>,
    words: usize,
    /// Every level has cells twice as wide as the one before. The last is a single cell.
    levels: Vec<Level>,
    /// Groups of cells with changes in reach, and one bit for each such cell of every group.
    dirty: Vec<u32>,
    dirty_cells: Vec<u8>,
    /// The color in the middle of every tile, roughly.
    shades: Vec<[u8; 4]>,
}

impl Backdrop {
    /// `ui_scale` is the number of pixels per point of the screen.
    pub(super) fn new(crop: PhysicalRect, ui_scale: f32) -> Self {
        let words = (crop.width as usize).div_ceil(SIDE).max(1) * (SIDE / 64);
        let (mut width, mut height) = (
            (crop.width as usize).div_ceil(CELL).max(1),
            (crop.height as usize).div_ceil(CELL).max(1),
        );
        let groups = words * height;
        let mut levels = Vec::new();
        loop {
            levels.push(Level {
                width: width as i32,
                height: height as i32,
                cells: vec![[0.0; 4]; width * height],
            });
            if width == 1 && height == 1 {
                break;
            }
            (width, height) = (width.div_ceil(2), height.div_ceil(2));
        }
        let tiles = &levels[TILE_LEVEL.min(levels.len() - 1)];
        let shades = vec![to_bytes(GRAY); tiles.cells.len()];
        Self {
            crop,
            reach: (REACH * ui_scale).round().clamp(2.0, MAX_REACH as f32) as usize,
            hidden: vec![0; words * crop.height as usize],
            words,
            levels,
            dirty: Vec::new(),
            dirty_cells: vec![0; groups],
            shades,
        }
    }

    /// Say which pixels of a tile are covered now.
    pub(super) fn set_hidden(&mut self, (tx, ty): TileCoord, bits: &TileBits) {
        let left = tx as usize * SIDE / 64;
        let top = ty as usize * SIDE;
        let height = self.crop.height as usize;
        for (row, bits) in bits.chunks(CELL).enumerate() {
            let mut touched = [0u64; SIDE / 64];
            for (y, bits) in (top + row * CELL..height).zip(bits) {
                let old = &mut self.hidden[y * self.words + left..][..bits.len()];
                for ((old, &new), touched) in old.iter_mut().zip(bits).zip(&mut touched) {
                    *touched |= *old ^ new;
                    *old = new;
                }
            }
            for (i, touched) in touched.into_iter().enumerate() {
                let cells = nonzero_bytes(touched) as u8;
                if cells != 0 {
                    self.touch(left + i, top / CELL + row, cells);
                }
            }
        }
    }

    /// Look again at everything in reach of the given `cells` of a group.
    fn touch(&mut self, group: usize, y: usize, cells: u8) {
        let margin = self.reach.div_ceil(CELL);
        let mut around = (cells as u32) << GROUP;
        for _ in 0..margin {
            around |= around << 1 | around >> 1;
        }
        let [before, cells, after, _] = around.to_le_bytes();
        let height = self.levels[0].height as usize;
        for y in y.saturating_sub(margin)..(y + margin + 1).min(height) {
            for (group, cells) in [
                (group.wrapping_sub(1), before),
                (group, cells),
                (group + 1, after),
            ] {
                if cells == 0 || group >= self.words {
                    continue;
                }
                let i = y * self.words + group;
                if self.dirty_cells[i] == 0 {
                    self.dirty.push(i as u32);
                }
                self.dirty_cells[i] |= cells;
            }
        }
    }

    /// Take the colors again where the edges of redactions changed. Returns whether any is different.
    pub(super) fn refresh(&mut self, source: &BgraFrame) -> bool {
        let mut dirty = std::mem::take(&mut self.dirty);
        let sample = |&i: &u32| self.sample(source, i as usize, self.dirty_cells[i as usize]);
        let colors: Vec<[[f32; 4]; GROUP]> = dirty
            .par_iter()
            .with_min_len(PARALLEL_MIN_GROUPS)
            .map(sample)
            .collect();
        // Cells of a level that are different now.
        let mut changed = Vec::new();
        let level = &mut self.levels[0];
        for (&i, colors) in dirty.iter().zip(&colors) {
            let (y, group) = (i as usize / self.words, i as usize % self.words);
            let mut cells = std::mem::take(&mut self.dirty_cells[i as usize]);
            while cells != 0 {
                let x = cells.trailing_zeros() as usize;
                cells &= cells - 1;
                // The last tile can be wider than the picture.
                if group * GROUP + x < level.width as usize {
                    let cell = y * level.width as usize + group * GROUP + x;
                    if level.cells[cell] != colors[x] {
                        level.cells[cell] = colors[x];
                        changed.push(cell as u32);
                    }
                }
            }
        }
        dirty.clear();
        self.dirty = dirty;
        if changed.is_empty() {
            return false;
        }

        for level in 1..self.levels.len() {
            let below = self.levels[level - 1].width as u32;
            let width = self.levels[level].width as u32;
            for i in &mut changed {
                *i = *i / below / 2 * width + *i % below / 2;
            }
            changed.sort_unstable();
            changed.dedup();
            changed.retain(|&i| {
                let color = self.gather(level, i);
                let cell = &mut self.levels[level].cells[i as usize];
                std::mem::replace(cell, color) != color
            });
        }

        let level = TILE_LEVEL.min(self.levels.len() - 1);
        let whole = |level: &Level| [0, 0, level.width, level.height];
        let areas: Vec<CellRect> = self.levels[level..].iter().map(whole).collect();
        self.shades = self.spread(level, &areas);
        true
    }

    /// Roughly the color in the middle of a tile: enough to tell which tiles are the furthest from
    /// what they should look like.
    pub(super) fn shade(&self, (tx, ty): TileCoord) -> [u8; 4] {
        let width = (self.crop.width as usize).div_ceil(REDACTION_TILE_SIZE as usize);
        self.shades[ty as usize * width + tx as usize]
    }

    /// The pixels of row `y` in a group of cells that are in reach of a covered one of that row.
    fn near(&self, y: usize, group: usize) -> u64 {
        let word = |group: usize| self.hidden[y * self.words..][..self.words].get(group);
        let word = |group: usize| word(group).copied().unwrap_or(0);
        let (before, here, after) = (word(group.wrapping_sub(1)), word(group), word(group + 1));
        // Two words are wide enough for each direction.
        let mut right = (here as u128) << 64 | before as u128;
        let mut left = (after as u128) << 64 | here as u128;
        let mut spread = 0;
        while spread < self.reach {
            let step = (spread + 1).min(self.reach - spread);
            right |= right << step;
            left |= left >> step;
            spread += step;
        }
        (right >> 64) as u64 | left as u64
    }

    /// The middle color of the pixels in each of the given `cells` of a group that are visible and
    /// in reach of a covered one.
    fn sample(&self, source: &BgraFrame, group: usize, mut cells: u8) -> [[f32; 4]; GROUP] {
        let (top, group) = (group / self.words * CELL, group % self.words);
        let (width, height) = (self.crop.width as usize, self.crop.height as usize);
        let rows = CELL.min(height - top);
        let mut colors = [[0.0; 4]; GROUP];
        let inside = width.saturating_sub(group * 64).min(64);
        if inside == 0 {
            return colors;
        }

        // In every row of the group, the pixels to look at.
        let mut near = [0; CELL + 2 * MAX_REACH];
        for (i, near) in near[..rows + 2 * self.reach].iter_mut().enumerate() {
            let y = (top + i).wrapping_sub(self.reach);
            if y < height {
                *near = self.near(y, group);
            }
        }
        let mut rims = [[0; GROUP]; CELL];
        for (row, rim) in rims[..rows].iter_mut().enumerate() {
            let near = near[row..=row + 2 * self.reach]
                .iter()
                .fold(0, |a, b| a | b);
            let hidden = self.hidden[(top + row) * self.words + group];
            *rim = (near & !hidden & (u64::MAX >> (64 - inside))).to_le_bytes();
        }

        while cells != 0 {
            let cell = cells.trailing_zeros() as usize;
            cells &= cells - 1;
            let left = self.crop.x as usize + group * 64 + cell * CELL;
            let pixel = |row: usize, column: usize| -> [u8; 4] {
                let line = (self.crop.y as usize + top + row) * source.stride as usize;
                let start = line + (left + column) * 4;
                source.pixels[start..start + 4].try_into().unwrap()
            };
            let mut seen = [0u32; CELL * CELL];
            let mut count = 0;
            for (row, rim) in rims.iter().enumerate() {
                let mut rim = rim[cell];
                while rim != 0 {
                    let column = rim.trailing_zeros() as usize;
                    rim &= rim - 1;
                    let [b, g, r, a] = pixel(row, column);
                    if a < 128 {
                        continue;
                    }
                    let luma = (b as u32 * 29 + g as u32 * 150 + r as u32 * 77) >> 8;
                    seen[count] = luma << 8 | (row * CELL + column) as u32;
                    count += 1;
                }
            }
            if count > 0 {
                let middle = *seen[..count].select_nth_unstable(count / 2).1 as usize & 0xff;
                let [b, g, r, _] = pixel(middle / CELL, middle % CELL);
                let weight = count as f32 / (CELL * CELL) as f32;
                colors[cell] = [b, g, r, 1].map(|c| c as f32 * weight);
            }
        }
        colors
    }

    /// Cell `i` of `level` from the four below it.
    fn gather(&self, level: usize, i: u32) -> [f32; 4] {
        let below = &self.levels[level - 1];
        let width = self.levels[level].width;
        let (x, y) = (i as i32 % width * 2, i as i32 / width * 2);
        let mut sum = [0.0_f32; 4];
        for y in y..(y + 2).min(below.height) {
            for cell in below.row(y, x, (x + 2).min(below.width)) {
                for (sum, value) in sum.iter_mut().zip(cell) {
                    *sum += value;
                }
            }
        }
        if sum[3] > 1.0 {
            let share = 1.0 / sum[3];
            sum = [sum[0] * share, sum[1] * share, sum[2] * share, 1.0];
        }
        sum
    }

    /// The colors between two points, for samples that are `step` pixels apart.
    pub(super) fn view(&self, step: f32, from: [f32; 2], to: [f32; 2]) -> BackdropView {
        let finest = (step / CELL as f32).log2().floor().max(0.0) as usize;
        let finest = finest.min(self.levels.len() - 1);
        let size = (CELL << finest) as f32;
        let cell = |at: f32| (at / size - 0.5).floor() as i32;
        let [x0, y0] = from.map(cell);
        let [x1, y1] = to.map(|at| cell(at) + 2);
        let area = clamp([x0, y0, x1, y1], &self.levels[finest]);

        // Up, as long as something is missing.
        let mut areas = vec![area];
        for levels in self.levels[finest..].windows(2) {
            let area = areas[areas.len() - 1];
            if levels[0].knows(area) {
                break;
            }
            areas.push(clamp(parents(area), &levels[1]));
        }
        BackdropView {
            area,
            size,
            colors: self.spread(finest, &areas),
        }
    }

    /// The colors of the first of `areas`, which are one per level, from `finest` on. The coarser
    /// picture shows through wherever a cell is not fully known.
    fn spread(&self, finest: usize, areas: &[CellRect]) -> Vec<[u8; 4]> {
        let top = areas.len() - 1;
        let [x0, y0, x1, y1] = areas[top];
        let mut colors: Vec<[f32; 4]> = (y0..y1)
            .flat_map(|y| self.levels[finest + top].row(y, x0, x1))
            .map(|&cell| {
                if cell[3] > 0.0 {
                    cell.map(|c| c / cell[3])
                } else {
                    GRAY
                }
            })
            .collect();
        for i in (0..top).rev() {
            colors = self.fill(finest + i, areas[i], &colors, areas[i + 1]);
        }
        colors.into_iter().map(to_bytes).collect()
    }

    /// The colors of `area` on level `i`, over those of the `coarse_area` of the next level.
    fn fill(
        &self,
        i: usize,
        area: CellRect,
        coarse: &[[f32; 4]],
        coarse_area: CellRect,
    ) -> Vec<[f32; 4]> {
        let level = &self.levels[i];
        let next = &self.levels[i + 1];
        let [x0, y0, x1, y1] = area;
        let [cx0, cy0, cx1, _] = coarse_area;
        // A cell lies a quarter of a coarse cell from the center of the one around it.
        let near_far = |at: i32, size: i32| {
            let far = (at / 2 + (at % 2) * 2 - 1).clamp(0, size - 1);
            (at / 2, far)
        };
        let mix = |near: [f32; 4], far: [f32; 4]| -> [f32; 4] {
            std::array::from_fn(|c| near[c] * 0.75 + far[c] * 0.25)
        };
        let coarse_width = (cx1 - cx0) as usize;
        let coarse_row = |y: i32| &coarse[(y - cy0) as usize * coarse_width..][..coarse_width];
        let columns: Vec<(usize, usize)> = (x0..x1)
            .map(|x| {
                let (near, far) = near_far(x, next.width);
                ((near - cx0) as usize, (far - cx0) as usize)
            })
            .collect();
        let mut line = vec![[0.0; 4]; coarse_width];
        let mut out = Vec::with_capacity(columns.len() * (y1 - y0) as usize);
        for y in y0..y1 {
            let (near, far) = near_far(y, next.height);
            let rows = coarse_row(near).iter().zip(coarse_row(far));
            for (color, (&near, &far)) in line.iter_mut().zip(rows) {
                *color = mix(near, far);
            }
            let cells = columns.iter().zip(level.row(y, x0, x1));
            out.extend(cells.map(|(&(near, far), cell)| -> [f32; 4] {
                let coarse = mix(line[near], line[far]);
                let missing = 1.0 - cell[3];
                std::array::from_fn(|c| cell[c] + coarse[c] * missing)
            }));
        }
        out
    }
}

fn to_bytes([b, g, r, _]: [f32; 4]) -> [u8; 4] {
    [b, g, r, 0.0].map(|c| (c + 0.5) as u8)
}

fn clamp([x0, y0, x1, y1]: CellRect, level: &Level) -> CellRect {
    let x0 = x0.clamp(0, level.width - 1);
    let y0 = y0.clamp(0, level.height - 1);
    [
        x0,
        y0,
        x1.clamp(x0 + 1, level.width),
        y1.clamp(y0 + 1, level.height),
    ]
}

/// The cells of the next level whose color can show in `area`.
fn parents([x0, y0, x1, y1]: CellRect) -> CellRect {
    [(x0 - 1) >> 1, (y0 - 1) >> 1, (x1 >> 1) + 1, (y1 >> 1) + 1]
}

/// A piece of the backdrop, enough to draw one tile.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BackdropView {
    area: CellRect,
    /// Side of a cell, in pixels.
    size: f32,
    /// Blue, green, red and nothing.
    colors: Vec<[u8; 4]>,
}

impl BackdropView {
    /// The colors where `columns` and `rows` cross, in pixels and row by row.
    pub(super) fn grid(
        &self,
        columns: impl Iterator<Item = f32>,
        rows: impl Iterator<Item = f32>,
    ) -> Vec<[f32; 4]> {
        let [x0, y0, x1, y1] = self.area;
        // The cells before and after, and how much of the second.
        let between = |at: f32, lo: i32, hi: i32| {
            let last = (hi - lo - 1) as usize;
            let at = (at / self.size - 0.5 - lo as f32).clamp(0.0, last as f32);
            let first = at as usize;
            (first, (first + 1).min(last), at - first as f32)
        };
        let mix = |a: [f32; 4], b: [f32; 4], share: f32| -> [f32; 4] {
            std::array::from_fn(|c| a[c] + (b[c] - a[c]) * share)
        };
        let columns: Vec<(usize, usize, f32)> = columns.map(|x| between(x, x0, x1)).collect();
        let width = (x1 - x0) as usize;
        let mut line = vec![[0.0; 4]; width];
        let mut out = Vec::new();
        for y in rows {
            let (top, bottom, share) = between(y, y0, y1);
            let row = |y: usize| &self.colors[y * width..][..width];
            for ((color, a), b) in line.iter_mut().zip(row(top)).zip(row(bottom)) {
                *color = mix(a.map(f32::from), b.map(f32::from), share);
            }
            out.extend(
                columns
                    .iter()
                    .map(|&(left, right, share)| mix(line[left], line[right], share)),
            );
        }
        out
    }

    /// How far apart two views of the same place are, at most, in one color channel.
    pub(super) fn distance(&self, other: &Self) -> u8 {
        if self.colors.len() != other.colors.len() {
            return u8::MAX;
        }
        let pairs = self.colors.iter().zip(&other.colors);
        pairs.fold(0, |max, (a, b)| max.max(distance(a, b)))
    }
}

/// How far apart two colors are, at most, in one channel.
pub(super) fn distance(a: &[u8; 4], b: &[u8; 4]) -> u8 {
    let channels = a.iter().zip(b);
    channels.fold(0, |max, (a, b)| max.max(a.abs_diff(*b)))
}
