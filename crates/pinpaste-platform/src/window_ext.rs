use pinpaste_core::geometry::{LogicalRect, MonitorInfo};
use raw_window_handle::RawWindowHandle;

use crate::PlatformResult;

/// Hardware-composited exact-diameter cursor reticle specification for radius-driven tools
/// (`Brush`, `Highlighter`, `Mosaic` brush, `GaussianBlur`, `Eraser`, `StepNumber`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CursorReticleSpec {
    /// Circle diameter in logical points (`6..=164`).
    pub diameter_px: u16,
    /// Crisp inner ring RGB color (`0xRRGGBB`).
    pub ring_rgb: u32,
    /// Optional translucent interior fill (`0xRRGGBBAA`; `0` = fully transparent).
    pub fill_rgba: u32,
    /// Render a crisp 1pt precision center crosshair inside the ring when diameter >= 14pt.
    pub show_center_cross: bool,
}

/// Rasterize an anti-aliased premultiplied RGBA8 bitmap for `spec` at integer backing `scale`
/// (e.g. `scale = 2` for Retina 2x hardware `NSCursor`). Returns `(logical_side_px, phys_side_px, rgba)`.
pub fn render_reticle_rgba(spec: CursorReticleSpec, scale: u32) -> (u32, u32, Vec<u8>) {
    let sc = scale.clamp(1, 3);
    let d = (spec.diameter_px as u32).clamp(6, 164);
    // Keep logical side even so `(side / 2.0, side / 2.0)` lands exactly on a pixel boundary.
    let mut logical_side = (d + 8).max(18);
    if !logical_side.is_multiple_of(2) {
        logical_side += 1;
    }
    let phys_side = logical_side * sc;
    let mut buf = vec![0u8; (phys_side * phys_side * 4) as usize];

    let sf = sc as f32;
    let cx = phys_side as f32 * 0.5;
    let cy = phys_side as f32 * 0.5;
    let r_inner = d as f32 * 0.5 * sf;

    let ring_r = ((spec.ring_rgb >> 16) & 0xFF) as f32 / 255.0;
    let ring_g = ((spec.ring_rgb >> 8) & 0xFF) as f32 / 255.0;
    let ring_b = (spec.ring_rgb & 0xFF) as f32 / 255.0;

    let fill_r = ((spec.fill_rgba >> 24) & 0xFF) as f32 / 255.0;
    let fill_g = ((spec.fill_rgba >> 16) & 0xFF) as f32 / 255.0;
    let fill_b = ((spec.fill_rgba >> 8) & 0xFF) as f32 / 255.0;
    let fill_a = (spec.fill_rgba & 0xFF) as f32 / 255.0;

    // Outer dark halo [r_inner + 0.45*sc .. r_inner + 1.55*sc], crisp colored ring [r_inner - 0.65*sc .. r_inner + 0.65*sc].
    let halo_in = r_inner + 0.45 * sf;
    let halo_out = r_inner + 1.55 * sf;
    let ring_in = (r_inner - 0.65 * sf).max(0.0);
    let ring_out = r_inner + 0.65 * sf;
    let cross_arm = 3.5 * sf;
    let show_cross = spec.show_center_cross && d >= 14;

    let blend_over = |dst: &mut [f32; 4], sr: f32, sg: f32, sb: f32, sa: f32| {
        if sa <= 1e-4 {
            return;
        }
        let inv = 1.0 - sa;
        dst[0] = sr * sa + dst[0] * inv;
        dst[1] = sg * sa + dst[1] * inv;
        dst[2] = sb * sa + dst[2] * inv;
        dst[3] = sa + dst[3] * inv;
    };

    for y in 0..phys_side {
        let py = y as f32 + 0.5 - cy;
        let row_off = (y * phys_side * 4) as usize;
        for x in 0..phys_side {
            let px = x as f32 + 0.5 - cx;
            let dist = px.hypot(py);
            let mut acc = [0.0_f32; 4];

            // 1. Soft translucent interior fill
            if fill_a > 1e-4 && dist < ring_in + 1.0 {
                let cov = (ring_in + 0.5 - dist).clamp(0.0, 1.0);
                blend_over(&mut acc, fill_r, fill_g, fill_b, fill_a * cov);
            }

            // 2. Dark outer contrast halo for legibility over pure white & pure black backgrounds
            if dist > halo_in - 1.0 && dist < halo_out + 1.0 {
                let cov_in = (dist - (halo_in - 0.5)).clamp(0.0, 1.0);
                let cov_out = ((halo_out + 0.5) - dist).clamp(0.0, 1.0);
                let cov = cov_in.min(cov_out);
                blend_over(&mut acc, 0.035, 0.035, 0.043, 0.78 * cov);
            }

            // 3. Crisp colored inner ring
            if dist > ring_in - 1.0 && dist < ring_out + 1.0 {
                let cov_in = (dist - (ring_in - 0.5)).clamp(0.0, 1.0);
                let cov_out = ((ring_out + 0.5) - dist).clamp(0.0, 1.0);
                let cov = cov_in.min(cov_out);
                blend_over(&mut acc, ring_r, ring_g, ring_b, cov);
            }

            // 4. Precision center crosshair (dark 1.5pt casing + crisp 0.75pt white core)
            if show_cross {
                let ax = px.abs();
                let ay = py.abs();
                let on_h_halo = ay <= 1.25 * sf && ax <= cross_arm + 0.75 * sf;
                let on_v_halo = ax <= 1.25 * sf && ay <= cross_arm + 0.75 * sf;
                if on_h_halo || on_v_halo {
                    let h_cov = ((1.25 * sf + 0.5 - ay).clamp(0.0, 1.0))
                        .min((cross_arm + 0.75 * sf + 0.5 - ax).clamp(0.0, 1.0));
                    let v_cov = ((1.25 * sf + 0.5 - ax).clamp(0.0, 1.0))
                        .min((cross_arm + 0.75 * sf + 0.5 - ay).clamp(0.0, 1.0));
                    let cov = h_cov.max(v_cov);
                    blend_over(&mut acc, 0.035, 0.035, 0.043, 0.70 * cov);
                }
                let on_h_core = ay <= 0.65 * sf && ax <= cross_arm;
                let on_v_core = ax <= 0.65 * sf && ay <= cross_arm;
                if on_h_core || on_v_core {
                    let h_cov = ((0.65 * sf + 0.5 - ay).clamp(0.0, 1.0))
                        .min((cross_arm + 0.5 - ax).clamp(0.0, 1.0));
                    let v_cov = ((0.65 * sf + 0.5 - ax).clamp(0.0, 1.0))
                        .min((cross_arm + 0.5 - ay).clamp(0.0, 1.0));
                    let cov = h_cov.max(v_cov);
                    blend_over(&mut acc, 1.0, 1.0, 1.0, 0.96 * cov);
                }
            }

            if acc[3] > 1e-4 {
                let off = row_off + (x * 4) as usize;
                buf[off] = (acc[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                buf[off + 1] = (acc[1].clamp(0.0, 1.0) * 255.0).round() as u8;
                buf[off + 2] = (acc[2].clamp(0.0, 1.0) * 255.0).round() as u8;
                buf[off + 3] = (acc[3].clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
    }

    (logical_side, phys_side, buf)
}

/// Extends GPUI windows with OS-specific borderless fullscreen overlay, always-on-top,
/// global multi-monitor frame placement, click-through, opacity, and capture-exclusion flags.
pub trait WindowExtender: Send + Sync {
    fn configure_snip_overlay(
        &self,
        handle: RawWindowHandle,
        monitor: &MonitorInfo,
        make_key: bool,
    ) -> PlatformResult<()>;

    fn configure_pin_window(
        &self,
        handle: RawWindowHandle,
        bounds: LogicalRect,
    ) -> PlatformResult<()>;

    fn configure_toast_window(
        &self,
        handle: RawWindowHandle,
        bounds: LogicalRect,
    ) -> PlatformResult<()>;

    fn hide_toast_window(&self, handle: RawWindowHandle) -> PlatformResult<()>;
    fn prepare_close(&self, handle: RawWindowHandle) -> PlatformResult<()>;

    fn focus_window(&self, handle: RawWindowHandle) -> PlatformResult<()>;
    fn window_frame_global(&self, handle: RawWindowHandle) -> PlatformResult<LogicalRect>;
    fn set_window_frame_global(
        &self,
        handle: RawWindowHandle,
        bounds: LogicalRect,
    ) -> PlatformResult<()>;

    fn set_always_on_top(&self, handle: RawWindowHandle, enabled: bool) -> PlatformResult<()>;
    fn set_click_through(&self, handle: RawWindowHandle, enabled: bool) -> PlatformResult<()>;
    fn set_window_opacity(&self, handle: RawWindowHandle, opacity: f32) -> PlatformResult<()>;
    fn set_excluded_from_capture(
        &self,
        handle: RawWindowHandle,
        excluded: bool,
    ) -> PlatformResult<()>;

    /// Enable or suppress the OS Input Method Editor (IME) for this window.
    /// Kept disabled everywhere except while actively editing inline `Text` annotations.
    fn set_ime_enabled(&self, handle: RawWindowHandle, enabled: bool) -> PlatformResult<()>;

    /// Enable or disable the OS native drop shadow on floating pin windows.
    fn set_window_shadow(&self, handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
        let _ = (handle, enabled);
        Ok(())
    }

    /// Whether this platform supports hardware-composited custom cursor reticles (`NSCursor` on macOS)
    /// so pointer-following circles move at native display refresh rate with zero UI re-renders.
    fn supports_native_reticle_cursor(&self) -> bool {
        false
    }

    /// Toggle uncoalesced high-frequency hardware pointer sampling (`125Hz–1000Hz`) while
    /// actively capturing or annotating so fast brush/mosaic strokes never collapse into
    /// 60Hz VSync-coalesced straight lines on macOS (`+[NSEvent setMouseCoalescingEnabled:]`).
    fn set_high_rate_mouse_input(&self, enabled: bool) {
        let _ = enabled;
    }

    /// Install or clear a hardware-composited cursor reticle over `handle`.
    /// When `spec` is `None`, `fallback_crosshair` selects whether an active pointer inside
    /// `handle` should immediately revert to the system crosshair or arrow cursor.
    /// Returns `Ok(true)` when handled natively by the OS cursor compositor, or `Ok(false)` to
    /// fall back to software reticle rendering.
    fn set_custom_reticle_cursor(
        &self,
        handle: RawWindowHandle,
        spec: Option<CursorReticleSpec>,
        fallback_crosshair: bool,
    ) -> PlatformResult<bool> {
        let _ = (handle, spec, fallback_crosshair);
        Ok(false)
    }
}

pub struct DefaultWindowExtender;

impl WindowExtender for DefaultWindowExtender {
    fn configure_snip_overlay(
        &self,
        handle: RawWindowHandle,
        monitor: &MonitorInfo,
        make_key: bool,
    ) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::configure_snip_overlay(handle, monitor, make_key);

        #[cfg(target_os = "windows")]
        return crate::windows::configure_snip_overlay(handle, monitor, make_key);

        #[cfg(target_os = "linux")]
        return crate::linux::configure_snip_overlay(handle, monitor, make_key);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (handle, monitor, make_key);
            Ok(())
        }
    }

    fn configure_pin_window(
        &self,
        handle: RawWindowHandle,
        bounds: LogicalRect,
    ) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::configure_pin_window(handle, bounds);

        #[cfg(target_os = "windows")]
        return crate::windows::configure_pin_window(handle, bounds);

        #[cfg(target_os = "linux")]
        return crate::linux::configure_pin_window(handle, bounds);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (handle, bounds);
            Ok(())
        }
    }

    fn configure_toast_window(
        &self,
        handle: RawWindowHandle,
        bounds: LogicalRect,
    ) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::configure_toast_window(handle, bounds);

        #[cfg(target_os = "windows")]
        return crate::windows::configure_toast_window(handle, bounds);

        #[cfg(target_os = "linux")]
        return crate::linux::configure_toast_window(handle, bounds);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (handle, bounds);
            Ok(())
        }
    }

    fn hide_toast_window(&self, handle: RawWindowHandle) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::hide_toast_window(handle);

        #[cfg(target_os = "windows")]
        return crate::windows::hide_toast_window(handle);

        #[cfg(target_os = "linux")]
        return crate::linux::hide_toast_window(handle);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = handle;
            Ok(())
        }
    }

    fn prepare_close(&self, handle: RawWindowHandle) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::prepare_close(handle);

        #[cfg(target_os = "windows")]
        return crate::windows::prepare_close(handle);

        #[cfg(target_os = "linux")]
        return crate::linux::prepare_close(handle);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = handle;
            Ok(())
        }
    }

    fn focus_window(&self, handle: RawWindowHandle) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::focus_window(handle);

        #[cfg(target_os = "windows")]
        return crate::windows::focus_window(handle);

        #[cfg(target_os = "linux")]
        return crate::linux::focus_window(handle);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = handle;
            Ok(())
        }
    }

    fn window_frame_global(&self, handle: RawWindowHandle) -> PlatformResult<LogicalRect> {
        #[cfg(target_os = "macos")]
        return crate::macos::window_frame_global(handle);

        #[cfg(target_os = "windows")]
        return crate::windows::window_frame_global(handle);

        #[cfg(target_os = "linux")]
        return crate::linux::window_frame_global(handle);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = handle;
            Err(crate::PlatformError::Unsupported("window_frame_global"))
        }
    }

    fn set_window_frame_global(
        &self,
        handle: RawWindowHandle,
        bounds: LogicalRect,
    ) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::set_window_frame_global(handle, bounds);

        #[cfg(target_os = "windows")]
        return crate::windows::set_window_frame_global(handle, bounds);

        #[cfg(target_os = "linux")]
        return crate::linux::set_window_frame_global(handle, bounds);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (handle, bounds);
            Ok(())
        }
    }

    fn set_always_on_top(&self, handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::set_always_on_top(handle, enabled);

        #[cfg(target_os = "windows")]
        return crate::windows::set_always_on_top(handle, enabled);

        #[cfg(target_os = "linux")]
        return crate::linux::set_always_on_top(handle, enabled);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (handle, enabled);
            Ok(())
        }
    }

    fn set_click_through(&self, handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::set_click_through(handle, enabled);

        #[cfg(target_os = "windows")]
        return crate::windows::set_click_through(handle, enabled);

        #[cfg(target_os = "linux")]
        return crate::linux::set_click_through(handle, enabled);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (handle, enabled);
            Ok(())
        }
    }

    fn set_window_opacity(&self, handle: RawWindowHandle, opacity: f32) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::set_window_opacity(handle, opacity);

        #[cfg(target_os = "windows")]
        return crate::windows::set_window_opacity(handle, opacity);

        #[cfg(target_os = "linux")]
        return crate::linux::set_window_opacity(handle, opacity);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (handle, opacity);
            Ok(())
        }
    }

    fn set_excluded_from_capture(
        &self,
        handle: RawWindowHandle,
        excluded: bool,
    ) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::set_excluded_from_capture(handle, excluded);

        #[cfg(target_os = "windows")]
        return crate::windows::set_excluded_from_capture(handle, excluded);

        #[cfg(target_os = "linux")]
        return crate::linux::set_excluded_from_capture(handle, excluded);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (handle, excluded);
            Ok(())
        }
    }

    fn set_ime_enabled(&self, handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::set_ime_enabled(handle, enabled);

        #[cfg(target_os = "windows")]
        return crate::windows::set_ime_enabled(handle, enabled);

        #[cfg(target_os = "linux")]
        return crate::linux::set_ime_enabled(handle, enabled);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (handle, enabled);
            Ok(())
        }
    }

    fn set_window_shadow(&self, handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
        #[cfg(target_os = "macos")]
        return crate::macos::set_window_shadow(handle, enabled);

        #[cfg(target_os = "windows")]
        return crate::windows::set_window_shadow(handle, enabled);

        #[cfg(target_os = "linux")]
        return crate::linux::set_window_shadow(handle, enabled);

        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            let _ = (handle, enabled);
            Ok(())
        }
    }

    fn supports_native_reticle_cursor(&self) -> bool {
        cfg!(target_os = "macos")
    }

    fn set_high_rate_mouse_input(&self, enabled: bool) {
        #[cfg(target_os = "macos")]
        crate::macos::set_high_rate_mouse_input(enabled);

        #[cfg(not(target_os = "macos"))]
        let _ = enabled;
    }

    fn set_custom_reticle_cursor(
        &self,
        handle: RawWindowHandle,
        spec: Option<CursorReticleSpec>,
        fallback_crosshair: bool,
    ) -> PlatformResult<bool> {
        #[cfg(target_os = "macos")]
        return crate::macos::set_custom_reticle_cursor(handle, spec, fallback_crosshair);

        #[cfg(not(target_os = "macos"))]
        {
            let _ = (handle, spec, fallback_crosshair);
            Ok(false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reticle_bitmap_is_centered_symmetric_and_anti_aliased() {
        let spec = CursorReticleSpec {
            diameter_px: 28,
            ring_rgb: 0xEF4444,
            fill_rgba: 0xEF444424,
            show_center_cross: true,
        };
        let (log_side, phys_side, rgba) = render_reticle_rgba(spec, 2);
        assert_eq!(log_side % 2, 0);
        assert_eq!(phys_side, log_side * 2);
        assert_eq!(rgba.len(), (phys_side * phys_side * 4) as usize);

        // Exact center must have opaque white crosshair ink
        let mid = (phys_side / 2) as usize;
        let center_off = (mid * phys_side as usize + mid) * 4;
        assert!(
            rgba[center_off + 3] > 200,
            "center crosshair must be visible"
        );

        // All 4 cardinal ring points at radius = 28px (in 2x physical space) must be symmetric red
        let r = 28usize;
        for (x, y) in [
            (mid + r, mid),
            (mid - r, mid),
            (mid, mid + r),
            (mid, mid - r),
        ] {
            let off = (y * phys_side as usize + x) * 4;
            assert!(
                rgba[off] > 180 && rgba[off + 3] > 200,
                "cardinal ring point ({x},{y}) must contain crisp red ring"
            );
        }

        // Corners far outside the circle must remain 100% transparent
        assert_eq!(rgba[3], 0);
    }
}
