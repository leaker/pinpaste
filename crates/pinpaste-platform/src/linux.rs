use pinpaste_core::geometry::{LogicalPoint, LogicalRect, MonitorInfo};
use raw_window_handle::RawWindowHandle;

use crate::{PlatformError, PlatformResult};

pub fn cursor_position() -> Option<LogicalPoint> {
    None
}

pub fn configure_snip_overlay(
    _handle: RawWindowHandle,
    _monitor: &MonitorInfo,
    _make_key: bool,
) -> PlatformResult<()> {
    tracing::debug!("linux snip overlay extension uses GPUI LayerShell / X11 WindowOptions");
    Ok(())
}

pub fn configure_pin_window(_handle: RawWindowHandle, _bounds: LogicalRect) -> PlatformResult<()> {
    Ok(())
}

pub fn configure_toast_window(
    _handle: RawWindowHandle,
    _bounds: LogicalRect,
) -> PlatformResult<()> {
    Ok(())
}

pub fn hide_toast_window(_handle: RawWindowHandle) -> PlatformResult<()> {
    Ok(())
}

pub fn prepare_close(_handle: RawWindowHandle) -> PlatformResult<()> {
    Ok(())
}

pub fn focus_window(_handle: RawWindowHandle) -> PlatformResult<()> {
    Ok(())
}

pub fn window_frame_global(_handle: RawWindowHandle) -> PlatformResult<LogicalRect> {
    Err(PlatformError::Unsupported("window_frame_global on Linux"))
}

pub fn set_window_frame_global(
    _handle: RawWindowHandle,
    _bounds: LogicalRect,
) -> PlatformResult<()> {
    Ok(())
}

pub fn set_always_on_top(_handle: RawWindowHandle, _enabled: bool) -> PlatformResult<()> {
    Ok(())
}

pub fn set_click_through(_handle: RawWindowHandle, _enabled: bool) -> PlatformResult<()> {
    tracing::warn!("click-through on Linux depends on XShape / compositor support");
    Ok(())
}

pub fn set_window_opacity(_handle: RawWindowHandle, _opacity: f32) -> PlatformResult<()> {
    Ok(())
}

pub fn set_excluded_from_capture(_handle: RawWindowHandle, _excluded: bool) -> PlatformResult<()> {
    Ok(())
}

pub fn set_ime_enabled(_handle: RawWindowHandle, _enabled: bool) -> PlatformResult<()> {
    Ok(())
}

pub fn set_window_shadow(_handle: RawWindowHandle, _enabled: bool) -> PlatformResult<()> {
    Ok(())
}
