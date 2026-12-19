use pinpaste_core::geometry::LogicalPoint;
use pinpaste_core::snip::DetectedElement;

use crate::PlatformResult;

pub trait WindowInspector: Send + Sync {
    /// Snapshot visible top-level windows in front-to-back Z-order (`0` = topmost),
    /// excluding our own process.
    fn list_visible_windows(&self, exclude_pid: u32) -> PlatformResult<Vec<DetectedElement>>;

    /// Optional on-demand background hit test for child UI elements (Win32 UIA / macOS AXUIElement).
    fn hit_test_ui_element(
        &self,
        _pos: LogicalPoint,
        _exclude_pid: u32,
    ) -> Option<DetectedElement> {
        None
    }
}

pub struct NativeWindowInspector;

impl NativeWindowInspector {
    pub fn new() -> Self {
        Self
    }
}

impl Default for NativeWindowInspector {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowInspector for NativeWindowInspector {
    fn list_visible_windows(&self, exclude_pid: u32) -> PlatformResult<Vec<DetectedElement>> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::list_visible_windows(exclude_pid)
        }

        #[cfg(not(target_os = "macos"))]
        {
            list_windows_via_xcap(exclude_pid)
        }
    }

    fn hit_test_ui_element(&self, pos: LogicalPoint, exclude_pid: u32) -> Option<DetectedElement> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::hit_test_ui_element(pos, exclude_pid)
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = (pos, exclude_pid);
            None
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn list_windows_via_xcap(exclude_pid: u32) -> PlatformResult<Vec<DetectedElement>> {
    use pinpaste_core::geometry::{DisplayId, LogicalRect};
    use pinpaste_core::snip::DetectedKind;

    let windows =
        xcap::Window::all().map_err(|e| crate::PlatformError::Inspector(e.to_string()))?;
    let mut out = Vec::with_capacity(windows.len());

    // `xcap::Window::all()` returns windows ordered front-to-back; normalize z_order
    // so `0` is always the topmost window across all platforms.
    for win in windows {
        let Ok(pid) = win.pid() else { continue };
        if pid == exclude_pid {
            continue;
        }
        if win.is_minimized().unwrap_or(false) {
            continue;
        }
        let (Ok(x), Ok(y), Ok(w), Ok(h)) = (win.x(), win.y(), win.width(), win.height()) else {
            continue;
        };
        if w < 16 || h < 16 {
            continue;
        }
        let display_id = win
            .current_monitor()
            .ok()
            .and_then(|m| m.id().ok())
            .map(|id| DisplayId(id as u64))
            .unwrap_or(DisplayId(0));
        let title = win.title().unwrap_or_default();
        let z_order = out.len() as i32;

        out.push(DetectedElement {
            bounds_logical: LogicalRect::new(x as f32, y as f32, w as f32, h as f32),
            display_id,
            z_order,
            kind: DetectedKind::Window { pid, title },
        });
    }

    Ok(out)
}
