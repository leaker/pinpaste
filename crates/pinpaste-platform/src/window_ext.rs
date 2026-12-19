use pinpaste_core::geometry::{LogicalRect, MonitorInfo};
use raw_window_handle::RawWindowHandle;

use crate::PlatformResult;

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
}
