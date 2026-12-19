use pinpaste_core::snip::BgraFrame;

/// Generate a crisp block-averaged pixelation mosaic of a BGRA frame (rounded half-up).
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
            let half = count / 2;
            let b = ((sum_b + half) / count) as u8;
            let g = ((sum_g + half) / count) as u8;
            let r = ((sum_r + half) / count) as u8;
            let a = ((sum_a + half) / count) as u8;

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

/// Generate a true smooth optical Gaussian blur of a BGRA frame for any continuous `sigma`.
///
/// - For `sigma <= 7.0`: exact 1D separable Gaussian convolution (`exp(-k^2 / (2 * sigma^2))`)
///   giving silky, artifact-free frosted glass blur matching Snipaste's default redaction look.
/// - For `sigma > 7.0`: Kovesi's optimal 3-pass separable box blur with half-up rounded division,
///   running in O(W*H) independent of `sigma` with <0.5% error and zero brightness drift.
pub fn generate_gaussian_blur_sigma(frame: &BgraFrame, sigma: f32) -> BgraFrame {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w == 0 || h == 0 {
        return frame.clone();
    }
    let sigma = sigma.clamp(0.5, 48.0);

    // Pack tight BGRA buffer first in case source has row padding.
    let mut buf = vec![0u8; w * h * 4];
    for y in 0..h {
        let src_start = y * frame.stride as usize;
        let dst_start = y * w * 4;
        buf[dst_start..dst_start + w * 4]
            .copy_from_slice(&frame.pixels[src_start..src_start + w * 4]);
    }
    let mut tmp = vec![0u8; w * h * 4];

    if sigma <= 7.0 {
        let kernel = build_gaussian_half_kernel(sigma);
        gaussian_horizontal(&buf, &mut tmp, w, h, &kernel);
        gaussian_vertical(&tmp, &mut buf, w, h, &kernel);
    } else {
        for box_w in boxes_for_gauss(sigma, 3) {
            let r = (box_w / 2).max(1);
            box_blur_horizontal(&buf, &mut tmp, w, h, r);
            box_blur_vertical(&tmp, &mut buf, w, h, r);
        }
    }

    BgraFrame {
        width: frame.width,
        height: frame.height,
        stride: frame.width * 4,
        pixels: buf.into(),
    }
}

/// Integer-radius convenience wrapper around `generate_gaussian_blur_sigma`.
pub fn generate_gaussian_blur(frame: &BgraFrame, radius: u32) -> BgraFrame {
    generate_gaussian_blur_sigma(frame, radius.max(1) as f32)
}

/// Build symmetric normalized half-kernel `[w(0), w(1), ..., w(radius)]`.
fn build_gaussian_half_kernel(sigma: f32) -> Vec<f32> {
    let radius = (sigma * 3.0).ceil().clamp(1.0, 24.0) as usize;
    let denom = 2.0 * sigma * sigma;
    let mut weights = Vec::with_capacity(radius + 1);
    let mut sum = 1.0_f32;
    weights.push(1.0_f32);
    for k in 1..=radius {
        let kf = k as f32;
        let w = (-kf * kf / denom).exp();
        weights.push(w);
        sum += 2.0 * w;
    }
    for w in &mut weights {
        *w /= sum;
    }
    weights
}

fn gaussian_horizontal(src: &[u8], dst: &mut [u8], w: usize, h: usize, kernel: &[f32]) {
    let r = kernel.len() - 1;
    let w0 = kernel[0];
    let max_x = (w - 1) as isize;
    for y in 0..h {
        let row = y * w * 4;
        for x in 0..w {
            let c_idx = row + x * 4;
            let mut acc = [
                src[c_idx] as f32 * w0,
                src[c_idx + 1] as f32 * w0,
                src[c_idx + 2] as f32 * w0,
                src[c_idx + 3] as f32 * w0,
            ];
            if x >= r && x + r < w {
                for (k, &wk) in kernel.iter().enumerate().skip(1) {
                    let l_idx = row + (x - k) * 4;
                    let r_idx = row + (x + k) * 4;
                    acc[0] += (src[l_idx] as f32 + src[r_idx] as f32) * wk;
                    acc[1] += (src[l_idx + 1] as f32 + src[r_idx + 1] as f32) * wk;
                    acc[2] += (src[l_idx + 2] as f32 + src[r_idx + 2] as f32) * wk;
                    acc[3] += (src[l_idx + 3] as f32 + src[r_idx + 3] as f32) * wk;
                }
            } else {
                let xi = x as isize;
                for (k, &wk) in kernel.iter().enumerate().skip(1) {
                    let ki = k as isize;
                    let lx = (xi - ki).clamp(0, max_x) as usize;
                    let rx = (xi + ki).clamp(0, max_x) as usize;
                    let l_idx = row + lx * 4;
                    let r_idx = row + rx * 4;
                    acc[0] += (src[l_idx] as f32 + src[r_idx] as f32) * wk;
                    acc[1] += (src[l_idx + 1] as f32 + src[r_idx + 1] as f32) * wk;
                    acc[2] += (src[l_idx + 2] as f32 + src[r_idx + 2] as f32) * wk;
                    acc[3] += (src[l_idx + 3] as f32 + src[r_idx + 3] as f32) * wk;
                }
            }
            dst[c_idx] = acc[0].round().clamp(0.0, 255.0) as u8;
            dst[c_idx + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
            dst[c_idx + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
            dst[c_idx + 3] = acc[3].round().clamp(0.0, 255.0) as u8;
        }
    }
}

fn gaussian_vertical(src: &[u8], dst: &mut [u8], w: usize, h: usize, kernel: &[f32]) {
    let r = kernel.len() - 1;
    let w0 = kernel[0];
    let stride = w * 4;
    let max_y = (h - 1) as isize;
    for y in 0..h {
        let dst_row = y * stride;
        let interior = y >= r && y + r < h;
        let yi = y as isize;
        for x in 0..w {
            let col = x * 4;
            let c_idx = dst_row + col;
            let mut acc = [
                src[c_idx] as f32 * w0,
                src[c_idx + 1] as f32 * w0,
                src[c_idx + 2] as f32 * w0,
                src[c_idx + 3] as f32 * w0,
            ];
            if interior {
                for (k, &wk) in kernel.iter().enumerate().skip(1) {
                    let u_idx = (y - k) * stride + col;
                    let d_idx = (y + k) * stride + col;
                    acc[0] += (src[u_idx] as f32 + src[d_idx] as f32) * wk;
                    acc[1] += (src[u_idx + 1] as f32 + src[d_idx + 1] as f32) * wk;
                    acc[2] += (src[u_idx + 2] as f32 + src[d_idx + 2] as f32) * wk;
                    acc[3] += (src[u_idx + 3] as f32 + src[d_idx + 3] as f32) * wk;
                }
            } else {
                for (k, &wk) in kernel.iter().enumerate().skip(1) {
                    let ki = k as isize;
                    let uy = (yi - ki).clamp(0, max_y) as usize;
                    let dy = (yi + ki).clamp(0, max_y) as usize;
                    let u_idx = uy * stride + col;
                    let d_idx = dy * stride + col;
                    acc[0] += (src[u_idx] as f32 + src[d_idx] as f32) * wk;
                    acc[1] += (src[u_idx + 1] as f32 + src[d_idx + 1] as f32) * wk;
                    acc[2] += (src[u_idx + 2] as f32 + src[d_idx + 2] as f32) * wk;
                    acc[3] += (src[u_idx + 3] as f32 + src[d_idx + 3] as f32) * wk;
                }
            }
            dst[c_idx] = acc[0].round().clamp(0.0, 255.0) as u8;
            dst[c_idx + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
            dst[c_idx + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
            dst[c_idx + 3] = acc[3].round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Kovesi's optimal box widths approximating a Gaussian of `sigma` in `n` separable passes.
fn boxes_for_gauss(sigma: f32, n: usize) -> Vec<usize> {
    let w_ideal = ((12.0 * sigma * sigma / n as f32) + 1.0).sqrt();
    let mut wl = w_ideal.floor() as usize;
    if wl.is_multiple_of(2) {
        wl = wl.saturating_sub(1);
    }
    let wl = wl.max(1);
    let wu = wl + 2;
    let m_ideal =
        (12.0 * sigma * sigma - (n * wl * wl) as f32 - (4 * n * wl) as f32 - (3 * n) as f32)
            / (-4.0 * wl as f32 - 4.0);
    let m = m_ideal.round().clamp(0.0, n as f32) as usize;
    (0..n).map(|i| if i < m { wl } else { wu }).collect()
}

fn box_blur_horizontal(src: &[u8], dst: &mut [u8], w: usize, h: usize, r: usize) {
    let diameter = (2 * r + 1) as u32;
    let half = diameter / 2;
    for y in 0..h {
        let row = y * w * 4;
        let mut sum = [0u32; 4];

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
                dst[out_idx + c] = ((sum[c] + half) / diameter) as u8;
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
    let half = diameter / 2;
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
                dst[out_idx + c] = ((sum[c] + half) / diameter) as u8;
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
    fn mosaic_and_blur_preserve_solid_color_without_drift() {
        let solid = BgraFrame::from_rgba(32, 32, &[40, 120, 200, 255].repeat(32 * 32));
        let m = generate_mosaic(&solid, 5);
        assert_eq!(m.pixel_at(7, 7), Some(Rgba8::rgb(40, 120, 200)));

        // Both exact Gaussian (sigma <= 7) and 3-pass Kovesi box blur (sigma > 7) must have zero drift
        let b_small = generate_gaussian_blur_sigma(&solid, 4.0);
        assert_eq!(b_small.pixel_at(0, 0), Some(Rgba8::rgb(40, 120, 200)));
        assert_eq!(b_small.pixel_at(16, 16), Some(Rgba8::rgb(40, 120, 200)));

        let b_large = generate_gaussian_blur_sigma(&solid, 12.0);
        assert_eq!(b_large.pixel_at(0, 0), Some(Rgba8::rgb(40, 120, 200)));
        assert_eq!(b_large.pixel_at(16, 16), Some(Rgba8::rgb(40, 120, 200)));
    }

    #[test]
    fn optical_gaussian_produces_monotonic_smooth_edge_falloff() {
        // Left half black, right half white -> blurred row must transition smoothly & monotonically
        let mut rgba = Vec::with_capacity(64 * 16 * 4);
        for _y in 0..16 {
            for x in 0..64 {
                let v = if x < 32 { 0u8 } else { 255u8 };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let step = BgraFrame::from_rgba(64, 16, &rgba);
        let blurred = generate_gaussian_blur_sigma(&step, 4.0);
        let mut prev = 0u8;
        for x in 0..64 {
            let v = blurred.pixel_at(x, 8).unwrap().r;
            assert!(
                v >= prev,
                "Gaussian step response must be monotonic at x={x}: {v} < {prev}"
            );
            prev = v;
        }
        let mid = blurred.pixel_at(32, 8).unwrap().r;
        assert!(
            mid > 110 && mid < 170,
            "expected smooth midpoint around ~128, got {mid}"
        );
    }
}
