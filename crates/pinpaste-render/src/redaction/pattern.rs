//! What a redaction shows: blocks or a blur of the backdrop, with a grain that depends on nothing
//! but the position.

use std::slice::ChunksExact;
use std::sync::LazyLock;

use pinpaste_core::geometry::PhysicalRect;

use super::backdrop::{Backdrop, BackdropView};

/// How the grain of a filter looks.
struct Grain {
    /// Strength of the lightest and darkest grains.
    amount: f32,
    /// Share of the noise that neighbors have in common.
    clump: f32,
    /// Bends the noise, so that strong grains are rarer than weak ones.
    curve: [f32; 256],
}

impl Grain {
    fn new(amount: f32, clump: f32, power: f32) -> Self {
        Self {
            amount,
            clump,
            curve: std::array::from_fn(|i| (i as f32 / 255.0).powf(power)),
        }
    }

    /// Grain `(column, row)` on top of a color. Darker on light, lighter on dark, and both ways in
    /// between.
    fn on(&self, [b, g, r, _]: [f32; 4], column: i32, row: i32) -> [u8; 4] {
        let own = noise(column, row, 1);
        let shared = noise(column.div_euclid(3), row.div_euclid(2), 2);
        let n = ((own * (1.0 - self.clump) + shared * self.clump) * 255.0) as usize & 0xff;
        let luma = (b * 0.114 + g * 0.587 + r * 0.299) / 255.0;
        let light = ((luma - 0.5) * 1.5 + 0.5).clamp(0.0, 1.0);
        // How far to go towards black, or towards white if negative.
        let depth = (light * self.curve[n] - (1.0 - light) * self.curve[255 - n]) * self.amount;
        let end = if depth > 0.0 { 0.0 } else { 255.0 };
        let [b, g, r] = [b, g, r].map(|c| (c + (end - c) * depth.abs() + 0.5) as u8);
        [b, g, r, 255]
    }
}

static BLOCKS: LazyLock<Grain> = LazyLock::new(|| Grain::new(0.42, 0.35, 1.6));
static CLOUDS: LazyLock<Grain> = LazyLock::new(|| Grain::new(0.6, 0.3, 1.2));

/// Evenly spread over 0..=1, the same for the same position every time.
fn noise(x: i32, y: i32, salt: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1)
        ^ (y as u32).wrapping_mul(0x85EB_CA77)
        ^ salt.wrapping_mul(0x1656_67B1);
    h ^= h >> 15;
    h = h.wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 13;
    h = h.wrapping_mul(0x27D4_EB2F);
    h ^= h >> 16;
    h as f32 / u32::MAX as f32
}

/// What one redaction shows, rounded so that equal settings compare equal.
///
/// Its grains lie in the middle of the cells of a grid that starts at the corner of the crop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Filter {
    /// Colors that run into each other. Sigma in tenths of a pixel.
    Blur(u32),
    /// Every cell in one color. Side of a cell in pixels.
    Mosaic(u32),
}

impl Filter {
    pub(super) fn blur(sigma: f32) -> Self {
        Self::Blur((sigma.clamp(0.5, 48.0) * 10.0).round() as u32)
    }

    pub(super) fn mosaic(block_size: u32) -> Self {
        Self::Mosaic(block_size.max(2))
    }

    /// Side of a cell. A Gaussian blur of `sigma` leaves spots about twice as wide.
    fn step(self) -> f32 {
        match self {
            Self::Blur(tenths) => (tenths as f32 / 5.0).max(3.0),
            Self::Mosaic(side) => side as f32,
        }
    }

    fn center(self, cell: i32) -> f32 {
        (cell as f32 + 0.5) * self.step()
    }

    /// First and last cell of the grid that the pixels `from..from + size` show.
    fn cells(self, from: i32, size: u32) -> (i32, i32) {
        let last = from + size as i32 - 1;
        match self {
            Self::Blur(_) => {
                let first = |at: i32| spline(at, self.step()).0;
                (first(from), first(last) + 3)
            }
            Self::Mosaic(side) => (from / side as i32, last / side as i32),
        }
    }

    /// The part of the backdrop that `paint` needs for `tile`.
    pub(super) fn view(self, backdrop: &Backdrop, tile: PhysicalRect) -> BackdropView {
        let (left, right) = self.cells(tile.x, tile.width);
        let (top, bottom) = self.cells(tile.y, tile.height);
        backdrop.view(
            self.step(),
            [self.center(left), self.center(top)],
            [self.center(right), self.center(bottom)],
        )
    }

    /// Fill `out`, the pixels of `tile`.
    pub(super) fn paint(self, view: &BackdropView, tile: PhysicalRect, out: &mut [[u8; 4]]) {
        let (left, right) = self.cells(tile.x, tile.width);
        let (top, bottom) = self.cells(tile.y, tile.height);
        let grain: &Grain = match self {
            Self::Blur(_) => &CLOUDS,
            Self::Mosaic(_) => &BLOCKS,
        };
        let colors = view.grid(
            (left..=right).map(|x| self.center(x)),
            (top..=bottom).map(|y| self.center(y)),
        );
        let columns = (right - left + 1) as usize;
        let mut grains = Vec::with_capacity(colors.len());
        for (row, colors) in (top..).zip(colors.chunks_exact(columns)) {
            let colors = (left..).zip(colors);
            grains.extend(colors.map(|(column, &color)| grain.on(color, column, row)));
        }
        let rows = grains.chunks_exact(columns);
        match self {
            Self::Blur(_) => self.paint_clouds(tile, left, rows, out),
            Self::Mosaic(side) => paint_blocks(side as i32, tile, rows, out),
        }
    }

    /// Spread every row of grains over the width of the tile first. Then a line of pixels is four
    /// of those rows added up, a whole line at a time so it compiles to vector instructions.
    fn paint_clouds(
        self,
        tile: PhysicalRect,
        left: i32,
        rows: ChunksExact<[u8; 4]>,
        out: &mut [[u8; 4]],
    ) {
        let width = tile.width as usize;
        let step = self.step();
        let columns: Vec<(usize, [f32; 4])> = (tile.x..tile.x + tile.width as i32)
            .map(|x| {
                let (first, shares) = spline(x, step);
                ((first - left) as usize, shares)
            })
            .collect();
        let mut wide = vec![[0.0_f32; 4]; rows.len() * width];
        for (row, line) in rows.zip(wide.chunks_exact_mut(width)) {
            for (pixel, &(first, [a, b, c, d])) in line.iter_mut().zip(&columns) {
                let near: &[[u8; 4]; 4] = row[first..first + 4].try_into().unwrap();
                let [p, q, r, s] = near.map(|color| color.map(f32::from));
                *pixel = std::array::from_fn(|i| p[i] * a + q[i] * b + r[i] * c + s[i] * d);
            }
        }
        let top = spline(tile.y, step).0;
        for (y, line) in (tile.y..).zip(out.chunks_exact_mut(width)) {
            let (first, [a, b, c, d]) = spline(y, step);
            let start = (first - top) as usize * width;
            let mut rows = wide[start..start + 4 * width].chunks_exact(width);
            let [p, q, r, s] = std::array::from_fn(|_| rows.next().unwrap().as_flattened());
            for (i, out) in line.as_flattened_mut().iter_mut().enumerate() {
                *out = (p[i] * a + q[i] * b + r[i] * c + s[i] * d + 0.5) as i32 as u8;
            }
        }
    }
}

fn paint_blocks(side: i32, tile: PhysicalRect, rows: ChunksExact<[u8; 4]>, out: &mut [[u8; 4]]) {
    let width = tile.width as usize;
    // The first cell can begin before the tile.
    let ends = |from: i32, size: usize| {
        let first = (side - from % side) as usize;
        std::iter::successors(Some(first), move |end| Some(end + side as usize))
            .map(move |end| end.min(size))
    };
    let mut y = 0;
    for (row, end) in rows.zip(ends(tile.y, tile.height as usize)) {
        let (first, others) = out[y * width..end * width].split_at_mut(width);
        y = end;
        let mut x = 0;
        for (&color, end) in row.iter().zip(ends(tile.x, width)) {
            first[x..end].fill(color);
            x = end;
        }
        for line in others.chunks_exact_mut(width) {
            line.copy_from_slice(first);
        }
    }
}

/// The four grains around pixel `at` and their shares in it: the first one, and a cubic B-spline,
/// which is close to a Gaussian but ends after two steps.
fn spline(at: i32, step: f32) -> (i32, [f32; 4]) {
    let position = (at as f32 + 0.5) / step - 0.5;
    let t = position - position.floor();
    let s = 1.0 - t;
    (
        position.floor() as i32 - 1,
        [
            s * s * s / 6.0,
            (4.0 - 6.0 * t * t + 3.0 * t * t * t) / 6.0,
            (4.0 - 6.0 * s * s + 3.0 * s * s * s) / 6.0,
            t * t * t / 6.0,
        ],
    )
}
