use pinpaste_core::geometry::LogicalPoint;
use pinpaste_core::snip::DetectedElement;

use crate::PlatformResult;

pub const PIN_MENU_TITLE: &str = "PinPaste — Pin Menu";
pub const TOAST_WINDOW_TITLE: &str = "PinPaste — Toast";

pub(crate) fn is_transient_window(pid: u32, own_pid: u32, title: &str) -> bool {
    pid == own_pid && matches!(title, TOAST_WINDOW_TITLE | PIN_MENU_TITLE)
}

pub trait WindowInspector: Send + Sync {
    /// Snapshot visible top-level windows in front-to-back Z-order (`0` = topmost),
    /// before the capture overlay opens. Backends use the PID to identify app windows.
    fn list_visible_windows(
        &self,
        _own_pid: u32,
        _controls: bool,
    ) -> PlatformResult<Vec<DetectedElement>>;

    /// Optional on-demand hit test for child UI elements (Win32 UIA / macOS AXUIElement).
    /// When `target_pid` is provided (`Some(pid)` of the topmost window under `pos`), the
    /// platform inspector queries that application directly so PinPaste's own fullscreen
    /// snip overlay never occludes the hit test.
    fn hit_test_ui_element(
        &self,
        _pos: LogicalPoint,
        _target_pid: Option<u32>,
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
    fn list_visible_windows(
        &self,
        _own_pid: u32,
        _controls: bool,
    ) -> PlatformResult<Vec<DetectedElement>> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::snapshot_windows(_own_pid, _controls)
        }

        #[cfg(not(target_os = "macos"))]
        {
            list_windows_via_xcap(_own_pid)
        }
    }

    fn hit_test_ui_element(
        &self,
        pos: LogicalPoint,
        target_pid: Option<u32>,
        exclude_pid: u32,
    ) -> Option<DetectedElement> {
        #[cfg(target_os = "macos")]
        {
            crate::macos::hit_test_ui_element(pos, target_pid, exclude_pid)
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = (pos, target_pid, exclude_pid);
            None
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn list_windows_via_xcap(own_pid: u32) -> PlatformResult<Vec<DetectedElement>> {
    use pinpaste_core::geometry::{DisplayId, LogicalRect};
    use pinpaste_core::snip::DetectedKind;

    let windows =
        xcap::Window::all().map_err(|e| crate::PlatformError::Inspector(e.to_string()))?;
    let mut out = Vec::with_capacity(windows.len());

    // `xcap::Window::all()` returns windows ordered front-to-back; normalize z_order
    // so `0` is always the topmost window across all platforms.
    for win in windows {
        let Ok(pid) = win.pid() else { continue };
        if win.is_minimized().unwrap_or(false) {
            continue;
        }
        let (Ok(x), Ok(y), Ok(w), Ok(h)) = (win.x(), win.y(), win.width(), win.height()) else {
            continue;
        };
        if w < 16 || h < 16 {
            continue;
        }
        let current_mon = win.current_monitor().ok();
        let display_id = current_mon
            .as_ref()
            .and_then(|m| m.id().ok())
            .map(|id| DisplayId(id as u64))
            .unwrap_or(DisplayId(0));
        #[cfg(target_os = "windows")]
        let bounds_logical = {
            let scale = current_mon
                .as_ref()
                .and_then(|m| m.scale_factor().ok())
                .unwrap_or(1.0)
                .max(0.25);
            LogicalRect::new(
                x as f32 / scale,
                y as f32 / scale,
                w as f32 / scale,
                h as f32 / scale,
            )
        };
        #[cfg(not(target_os = "windows"))]
        let bounds_logical = LogicalRect::new(x as f32, y as f32, w as f32, h as f32);

        let title = win.title().unwrap_or_default();
        if is_transient_window(pid, own_pid, &title) {
            continue;
        }
        let z_order = out.len() as i32;

        out.push(DetectedElement {
            bounds_logical,
            display_id,
            z_order,
            kind: DetectedKind::Window { pid, title },
        });
    }

    Ok(out)
}
