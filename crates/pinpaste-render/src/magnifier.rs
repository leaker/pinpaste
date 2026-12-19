use pinpaste_core::color::Rgba8;
use pinpaste_core::snip::BgraFrame;

#[derive(Debug, Clone)]
pub struct MagnifierSample {
    pub grid_size: u32,
    pub center_color: Rgba8,
    pub pixels: Vec<Rgba8>,
}

/// Sample a square pixel grid `(2 * radius + 1)` centered on `(cx, cy)` for the snip magnifier.
pub fn sample_magnifier(frame: &BgraFrame, cx: i32, cy: i32, radius: i32) -> MagnifierSample {
    let r = radius.clamp(1, 16);
    let side = (r * 2 + 1) as u32;
    let mut pixels = Vec::with_capacity((side * side) as usize);

    for dy in -r..=r {
        for dx in -r..=r {
            let sx = (cx + dx).clamp(0, frame.width.saturating_sub(1) as i32) as u32;
            let sy = (cy + dy).clamp(0, frame.height.saturating_sub(1) as i32) as u32;
            let color = frame.pixel_at(sx, sy).unwrap_or(Rgba8::new(0, 0, 0, 255));
            pixels.push(color);
        }
    }

    let center_idx = (r * side as i32 + r) as usize;
    let center_color = pixels[center_idx];
    MagnifierSample {
        grid_size: side,
        center_color,
        pixels,
    }
}
