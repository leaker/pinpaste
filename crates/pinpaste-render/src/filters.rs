use pinpaste_core::snip::BgraFrame;

/// Generate a block-averaged mosaic version of a BGRA frame.
pub fn generate_mosaic(frame: &BgraFrame, block_size: u32) -> BgraFrame {
    let bs = block_size.max(2);
    let w = frame.width;
    let h = frame.height;
    let mut out = vec![0u8; (w * h * 4) as usize];

    for by in (0..h).step_by(bs as usize) {
        let y_end = (by + bs).min(h);
        for bx in (0..w).step_by(bs as usize) {
            let x_end = (bx + bs).min(w);
            let mut sum_b = 0u64;
            let mut sum_g = 0u64;
            let mut sum_r = 0u64;
            let mut sum_a = 0u64;
            let mut count = 0u64;

            for y in by..y_end {
                let row = (y * frame.stride) as usize;
                for x in bx..x_end {
                    let idx = row + (x * 4) as usize;
                    sum_b += frame.pixels[idx] as u64;
                    sum_g += frame.pixels[idx + 1] as u64;
                    sum_r += frame.pixels[idx + 2] as u64;
                    sum_a += frame.pixels[idx + 3] as u64;
                    count += 1;
                }
            }

            if count == 0 {
                continue;
            }
            let b = (sum_b / count) as u8;
            let g = (sum_g / count) as u8;
            let r = (sum_r / count) as u8;
            let a = (sum_a / count) as u8;

            for y in by..y_end {
                let row = (y * w * 4) as usize;
                for x in bx..x_end {
                    let idx = row + (x * 4) as usize;
                    out[idx] = b;
                    out[idx + 1] = g;
                    out[idx + 2] = r;
                    out[idx + 3] = a;
                }
            }
        }
    }

    BgraFrame {
        width: w,
        height: h,
        stride: w * 4,
        pixels: out.into(),
    }
}

/// Fast O(W*H) separable 3-pass box blur approximating Gaussian blur.
pub fn generate_gaussian_blur(frame: &BgraFrame, radius: u32) -> BgraFrame {
    let w = frame.width as usize;
    let h = frame.height as usize;
    let r = radius.clamp(1, 64) as usize;
    if w == 0 || h == 0 {
        return frame.clone();
    }

    // Pack tight BGRA buffer first in case source has row padding.
    let mut buf = vec![0u8; w * h * 4];
    for y in 0..h {
        let src_start = y * frame.stride as usize;
        let dst_start = y * w * 4;
        buf[dst_start..dst_start + w * 4]
            .copy_from_slice(&frame.pixels[src_start..src_start + w * 4]);
    }
    let mut tmp = vec![0u8; w * h * 4];

    for _ in 0..3 {
        box_blur_horizontal(&buf, &mut tmp, w, h, r);
        box_blur_vertical(&tmp, &mut buf, w, h, r);
    }

    BgraFrame {
        width: frame.width,
        height: frame.height,
        stride: frame.width * 4,
        pixels: buf.into(),
    }
}

fn box_blur_horizontal(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let diameter = (2 * r + 1) as u32;
    for y in 0..h {
        let row = y * w * 4;
        let mut sum = [0u32; 4];

        // Prime sliding window at x = 0 with clamped left edge.
        for dx in -(r as isize)..=(r as isize) {
            let sx = dx.clamp(0, (w - 1) as isize) as usize;
            let idx = row + sx * 4;
            for c in 0..4 {
                sum[c] += src[idx + c] as u32;
            }
        }

        for x in 0..w {
            let out_idx = row + x * 4;
            for c in 0..4 {
                dst[out_idx + c] = (sum[c] / diameter) as u8;
            }
            let remove_x = x.saturating_sub(r);
            let add_x = (x + r + 1).min(w - 1);
            let rem_idx = row + remove_x * 4;
            let add_idx = row + add_x * 4;
            for c in 0..4 {
                sum[c] = sum[c] + src[add_idx + c] as u32 - src[rem_idx + c] as u32;
            }
        }
    }
}

fn box_blur_vertical(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let diameter = (2 * r + 1) as u32;
    for x in 0..w {
        let mut sum = [0u32; 4];

        for dy in -(r as isize)..=(r as isize) {
            let sy = dy.clamp(0, (h - 1) as isize) as usize;
            let idx = (sy * w + x) * 4;
            for c in 0..4 {
                sum[c] += src[idx + c] as u32;
            }
        }

        for y in 0..h {
            let out_idx = (y * w + x) * 4;
            for c in 0..4 {
                dst[out_idx + c] = (sum[c] / diameter) as u8;
            }
            let remove_y = y.saturating_sub(r);
            let add_y = (y + r + 1).min(h - 1);
            let rem_idx = (remove_y * w + x) * 4;
            let add_idx = (add_y * w + x) * 4;
            for c in 0..4 {
                sum[c] = sum[c] + src[add_idx + c] as u32 - src[rem_idx + c] as u32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pinpaste_core::color::Rgba8;

    #[test]
    fn mosaic_and_blur_preserve_solid_color() {
        let solid = BgraFrame::from_rgba(16, 16, &[40, 120, 200, 255].repeat(16 * 16));
        let m = generate_mosaic(&solid, 4);
        assert_eq!(m.pixel_at(7, 7), Some(Rgba8::rgb(40, 120, 200)));

        let b = generate_gaussian_blur(&solid, 3);
        assert_eq!(b.pixel_at(8, 8), Some(Rgba8::rgb(40, 120, 200)));
    }
}
