use async_trait::async_trait;
use pinpaste_core::geometry::{DisplayId, LogicalRect, MonitorInfo, PhysicalRect};
#[cfg(not(target_os = "macos"))]
use pinpaste_core::snip::BgraFrame;
use pinpaste_core::snip::CapturedDisplay;

use crate::{PlatformError, PlatformResult};

#[async_trait]
pub trait ScreenCapturer: Send + Sync {
    async fn warmup(&self) -> PlatformResult<()>;
    fn list_monitors(&self) -> PlatformResult<Vec<MonitorInfo>>;
    async fn capture_all_displays(&self) -> PlatformResult<Vec<CapturedDisplay>>;
}

/// Cross-platform capturer backed by `xcap` with concurrent multi-monitor capture.
pub struct XcapScreenCapturer;

impl XcapScreenCapturer {
    pub fn new() -> Self {
        Self
    }
}

impl Default for XcapScreenCapturer {
    fn default() -> Self {
        Self::new()
    }
}

fn monitor_to_info(m: &xcap::Monitor) -> PlatformResult<MonitorInfo> {
    let id = m.id().map_err(|e| PlatformError::Capture(e.to_string()))?;
    let name = m.name().unwrap_or_else(|_| format!("Display-{id}"));
    let is_primary = m.is_primary().unwrap_or(false);
    let x = m.x().map_err(|e| PlatformError::Capture(e.to_string()))?;
    let y = m.y().map_err(|e| PlatformError::Capture(e.to_string()))?;
    let width = m
        .width()
        .map_err(|e| PlatformError::Capture(e.to_string()))?;
    let height = m
        .height()
        .map_err(|e| PlatformError::Capture(e.to_string()))?;
    let scale = m.scale_factor().unwrap_or(1.0).max(0.25);

    #[cfg(not(target_os = "windows"))]
    let (logical_bounds, physical_bounds) = {
        // On macOS (CoreGraphics CGDisplayBounds) and Linux (RandR / Wayland), `xcap::Monitor`
        // reports monitor origin and size in global logical desktop points, while captured frames
        // use physical backing pixels.
        let logical = LogicalRect::new(x as f32, y as f32, width as f32, height as f32);
        let phys = PhysicalRect::new(
            (x as f32 * scale).round() as i32,
            (y as f32 * scale).round() as i32,
            (width as f32 * scale).round() as u32,
            (height as f32 * scale).round() as u32,
        );
        (logical, phys)
    };

    #[cfg(target_os = "windows")]
    let (logical_bounds, physical_bounds) = {
        // On Windows, `GetMonitorInfoW` returns physical pixels when Per-Monitor DPI aware.
        let phys = PhysicalRect::new(x, y, width, height);
        let logical = LogicalRect::new(
            x as f32 / scale,
            y as f32 / scale,
            width as f32 / scale,
            height as f32 / scale,
        );
        (logical, phys)
    };

    Ok(MonitorInfo {
        id: DisplayId(id as u64),
        name,
        is_primary,
        logical_bounds,
        physical_bounds,
        scale_factor: scale,
    })
}

fn capture_one_monitor(monitor: &xcap::Monitor) -> PlatformResult<CapturedDisplay> {
    let mut info = monitor_to_info(monitor)?;

    #[cfg(target_os = "macos")]
    let frame = crate::macos::capture_display_bgra(info.id.0 as u32)?;

    #[cfg(not(target_os = "macos"))]
    let frame = {
        let rgba = monitor
            .capture_image()
            .map_err(|e| PlatformError::Capture(e.to_string()))?;
        let (w, h) = rgba.dimensions();
        BgraFrame::from_rgba(w, h, rgba.as_raw())
    };

    info.physical_bounds.width = frame.width;
    info.physical_bounds.height = frame.height;

    // Reconcile actual captured backing scale against logical width so HiDPI/scaled modes
    // (including non-integer macOS Retina modes) always map 1:1 when cropping.
    if info.logical_bounds.width > 0.0 && frame.width > 0 {
        info.scale_factor = (frame.width as f32 / info.logical_bounds.width).max(0.25);
    }

    Ok(CapturedDisplay {
        monitor: info,
        frame,
        mosaic_cache: None,
        blur_cache: None,
    })
}

#[async_trait]
impl ScreenCapturer for XcapScreenCapturer {
    async fn warmup(&self) -> PlatformResult<()> {
        let _ = self.list_monitors()?;
        Ok(())
    }

    fn list_monitors(&self) -> PlatformResult<Vec<MonitorInfo>> {
        let monitors = xcap::Monitor::all().map_err(|e| PlatformError::Capture(e.to_string()))?;
        monitors.iter().map(monitor_to_info).collect()
    }

    async fn capture_all_displays(&self) -> PlatformResult<Vec<CapturedDisplay>> {
        #[cfg(target_os = "macos")]
        if !crate::macos::ensure_screen_capture_access() {
            return Err(PlatformError::Permission(
                "screen capture access required".into(),
            ));
        }
        let monitors = xcap::Monitor::all().map_err(|e| PlatformError::Capture(e.to_string()))?;
        if monitors.len() <= 1 {
            return monitors.iter().map(capture_one_monitor).collect();
        }

        // Capture all displays concurrently so dual/triple-monitor F1 stays under latency budget.
        let mut results = Vec::with_capacity(monitors.len());
        std::thread::scope(|scope| {
            // HMONITOR is not Sync. Only move stable IDs between threads and
            // resolve each native handle in the worker that uses it.
            #[cfg(target_os = "windows")]
            let handles: Vec<_> =
                monitors
                    .iter()
                    .map(|monitor| {
                        let id = monitor
                            .id()
                            .map_err(|e| PlatformError::Capture(e.to_string()));
                        scope.spawn(move || {
                            let id = id?;
                            let local = xcap::Monitor::all()
                                .map_err(|e| PlatformError::Capture(e.to_string()))?;
                            let monitor =
                                local.iter().find(|m| m.id().ok() == Some(id)).ok_or_else(
                                    || PlatformError::Capture(format!("display {id} disconnected")),
                                )?;
                            capture_one_monitor(monitor)
                        })
                    })
                    .collect();
            #[cfg(not(target_os = "windows"))]
            let handles: Vec<_> = monitors
                .iter()
                .map(|m| scope.spawn(move || capture_one_monitor(m)))
                .collect();
            for handle in handles {
                match handle.join() {
                    Ok(Ok(captured)) => results.push(captured),
                    Ok(Err(err)) => {
                        tracing::warn!(%err, "failed to capture one display");
                    }
                    Err(_) => {
                        tracing::warn!("display capture worker panicked");
                    }
                }
            }
        });

        if results.is_empty() {
            return Err(PlatformError::Capture(
                "failed to capture any display".into(),
            ));
        }
        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "live hardware diagnostic for multi-monitor geometry and capture latency"]
    fn diagnose_live_displays() {
        let capturer = XcapScreenCapturer::new();
        let monitors = capturer.list_monitors().unwrap();
        println!("=== Monitors ({}) ===", monitors.len());
        for m in &monitors {
            println!("  {m:?}");
        }
        let start = std::time::Instant::now();
        let captured = std::thread::scope(|_| monitors.iter().map(|m| m.id).collect::<Vec<_>>());
        let _ = captured;
        let xcap_monitors = xcap::Monitor::all().unwrap();
        let frames: Vec<_> = std::thread::scope(|s| {
            let hs: Vec<_> = xcap_monitors
                .iter()
                .map(|m| s.spawn(move || capture_one_monitor(m)))
                .collect();
            hs.into_iter().map(|h| h.join().unwrap().unwrap()).collect()
        });
        println!(
            "=== Captured {} displays in {:?} ===",
            frames.len(),
            start.elapsed()
        );
        for d in &frames {
            println!(
                "  id={:?} primary={} logical={:?} phys={}x{} scale={}",
                d.monitor.id,
                d.monitor.is_primary,
                d.monitor.logical_bounds,
                d.frame.width,
                d.frame.height,
                d.monitor.scale_factor
            );
        }
        #[cfg(target_os = "macos")]
        {
            println!("=== Cursor: {:?} ===", crate::macos::cursor_position());
            let wins = crate::macos::list_visible_windows(std::process::id()).unwrap();
            println!("=== Visible windows: {} ===", wins.len());
            for w in wins.iter().take(8) {
                println!(
                    "  z={} display={:?} bounds={:?} kind={:?}",
                    w.z_order, w.display_id, w.bounds_logical, w.kind
                );
            }
        }
    }
}
