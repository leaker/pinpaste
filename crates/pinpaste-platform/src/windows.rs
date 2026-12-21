use pinpaste_core::geometry::{LogicalPoint, LogicalRect, MonitorInfo};
use raw_window_handle::RawWindowHandle;
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetCursorPos, GetWindowLongPtrW, GetWindowRect, HWND_NOTOPMOST, HWND_TOPMOST,
    IsIconic, LWA_ALPHA, SW_HIDE, SW_RESTORE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_SHOWWINDOW, SetForegroundWindow, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WS_EX_APPWINDOW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
};

use crate::{PlatformError, PlatformResult};

// DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = (DPI_AWARENESS_CONTEXT)-4
const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;

#[link(name = "user32")]
unsafe extern "system" {
    fn SetProcessDpiAwarenessContext(value: isize) -> i32;
    fn GetDpiForWindow(hwnd: HWND) -> u32;
    fn GetDpiForSystem() -> u32;
}

pub fn configure_dpi_awareness() {
    // SAFETY: Standard Win32 DPI awareness initialization before window creation.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn system_dpi_scale() -> f32 {
    // SAFETY: Read-only system DPI query.
    let dpi = unsafe { GetDpiForSystem() };
    if dpi > 0 {
        (dpi as f32 / 96.0).max(0.25)
    } else {
        1.0
    }
}

fn window_dpi_scale(hwnd: HWND) -> f32 {
    // SAFETY: Read-only per-window DPI query.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi > 0 {
        (dpi as f32 / 96.0).max(0.25)
    } else {
        system_dpi_scale()
    }
}

pub fn local_utc_offset_secs() -> i64 {
    let mut tzi: TIME_ZONE_INFORMATION = unsafe { std::mem::zeroed() };
    let state = unsafe { GetTimeZoneInformation(&mut tzi) };
    let bias_mins = match state {
        2 => tzi.Bias + tzi.DaylightBias,
        1 => tzi.Bias + tzi.StandardBias,
        _ => tzi.Bias,
    };
    -(bias_mins as i64) * 60
}

pub fn system_prefers_dark_mode() -> bool {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};

    let subkey: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let value: Vec<u16> = "AppsUseLightTheme"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut light_theme: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: valid null-terminated UTF-16 keys and stack u32 output buffer.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut light_theme as *mut u32).cast(),
            &mut size,
        )
    };
    if status == 0 { light_theme == 0 } else { true }
}

/// GPUI's Windows display ID is the HMONITOR, independent of monitor DPI.
pub fn display_under_cursor() -> Option<u64> {
    let mut cursor = POINT { x: 0, y: 0 };
    // SAFETY: GetCursorPos fills a local POINT in screen coordinates.
    unsafe {
        if GetCursorPos(&mut cursor) == 0 {
            return None;
        }
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
        (!monitor.is_null()).then_some(monitor as u64)
    }
}

pub fn snip_cursor_position(scale: f32) -> Option<LogicalPoint> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: the output POINT is valid for the duration of the call.
    (unsafe { GetCursorPos(&mut pt) } != 0)
        .then(|| LogicalPoint::new(pt.x as f32 / scale, pt.y as f32 / scale))
}

pub fn cursor_position() -> Option<LogicalPoint> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: valid stack POINT passed to Win32 GetCursorPos.
    if unsafe { GetCursorPos(&mut pt) } != 0 {
        // Match the per-monitor scale used by the captured frame and window bounds.
        let (mut dpi_x, mut dpi_y) = (0, 0);
        // SAFETY: the monitor comes from the same cursor sample and both outputs are valid.
        let has_dpi = unsafe {
            let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            !monitor.is_null()
                && GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) == 0
        };
        let scale = if has_dpi && dpi_x > 0 {
            dpi_x as f32 / 96.0
        } else {
            system_dpi_scale()
        };
        Some(LogicalPoint::new(pt.x as f32 / scale, pt.y as f32 / scale))
    } else {
        None
    }
}

fn hwnd_from_handle(handle: RawWindowHandle) -> PlatformResult<HWND> {
    match handle {
        RawWindowHandle::Win32(win32) => Ok(win32.hwnd.get() as HWND),
        _ => Err(PlatformError::WindowHandle(
            "expected Win32 RawWindowHandle on Windows".into(),
        )),
    }
}

pub fn configure_snip_overlay(
    handle: RawWindowHandle,
    monitor: &MonitorInfo,
    make_key: bool,
) -> PlatformResult<()> {
    let hwnd = hwnd_from_handle(handle)?;
    let flags = if make_key {
        SWP_SHOWWINDOW
    } else {
        SWP_NOACTIVATE | SWP_SHOWWINDOW
    };
    // SAFETY: hwnd comes from an open GPUI window on the UI thread.
    unsafe {
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        ex &= !(WS_EX_APPWINDOW as isize);
        ex |= (WS_EX_TOPMOST | WS_EX_TOOLWINDOW) as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            monitor.physical_bounds.x,
            monitor.physical_bounds.y,
            monitor.physical_bounds.width as i32,
            monitor.physical_bounds.height as i32,
            flags,
        );
        if make_key {
            SetForegroundWindow(hwnd);
        }
    }
    let _ = set_ime_enabled(handle, false);
    Ok(())
}

pub fn configure_pin_window(handle: RawWindowHandle, bounds: LogicalRect) -> PlatformResult<()> {
    let hwnd = hwnd_from_handle(handle)?;
    let scale = window_dpi_scale(hwnd);
    // SAFETY: hwnd comes from an open GPUI window on the UI thread.
    // Omit WS_EX_NOACTIVATE so clicking a pin focuses it for keyboard shortcuts, while
    // SWP_NOACTIVATE prevents initial spawn from stealing foreground focus.
    unsafe {
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        ex &= !((WS_EX_APPWINDOW | WS_EX_NOACTIVATE) as isize);
        ex |= (WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED) as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            (bounds.x * scale).round() as i32,
            (bounds.y * scale).round() as i32,
            (bounds.width * scale).round().max(1.0) as i32,
            (bounds.height * scale).round().max(1.0) as i32,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    let _ = set_ime_enabled(handle, false);
    Ok(())
}

pub fn configure_toast_window(handle: RawWindowHandle, bounds: LogicalRect) -> PlatformResult<()> {
    let hwnd = hwnd_from_handle(handle)?;
    let scale = window_dpi_scale(hwnd);
    // SAFETY: hwnd comes from an open GPUI window on the UI thread.
    unsafe {
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        ex &= !(WS_EX_APPWINDOW as isize);
        ex |= (WS_EX_TOPMOST
            | WS_EX_TOOLWINDOW
            | WS_EX_NOACTIVATE
            | WS_EX_LAYERED
            | WS_EX_TRANSPARENT) as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
        SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            (bounds.x * scale).round() as i32,
            (bounds.y * scale).round() as i32,
            (bounds.width * scale).round().max(1.0) as i32,
            (bounds.height * scale).round().max(1.0) as i32,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    let _ = set_excluded_from_capture(handle, true);
    let _ = set_ime_enabled(handle, false);
    Ok(())
}

pub fn hide_toast_window(handle: RawWindowHandle) -> PlatformResult<()> {
    let hwnd = hwnd_from_handle(handle)?;
    // SAFETY: hwnd comes from an open GPUI window on the UI thread.
    unsafe {
        ShowWindow(hwnd, SW_HIDE);
    }
    Ok(())
}

pub fn prepare_close(handle: RawWindowHandle) -> PlatformResult<()> {
    hide_toast_window(handle)
}

pub fn focus_window(handle: RawWindowHandle) -> PlatformResult<()> {
    let hwnd = hwnd_from_handle(handle)?;
    // SAFETY: hwnd comes from an open GPUI window on the UI thread.
    unsafe {
        if IsIconic(hwnd) != 0 {
            ShowWindow(hwnd, SW_RESTORE);
        }
        SetForegroundWindow(hwnd);
    }
    Ok(())
}

pub fn window_frame_global(handle: RawWindowHandle) -> PlatformResult<LogicalRect> {
    let hwnd = hwnd_from_handle(handle)?;
    let scale = window_dpi_scale(hwnd);
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: valid stack RECT passed to GetWindowRect.
    if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
        return Err(PlatformError::WindowHandle("GetWindowRect failed".into()));
    }
    Ok(LogicalRect::new(
        rect.left as f32 / scale,
        rect.top as f32 / scale,
        (rect.right - rect.left) as f32 / scale,
        (rect.bottom - rect.top) as f32 / scale,
    ))
}

pub fn set_window_frame_global(handle: RawWindowHandle, bounds: LogicalRect) -> PlatformResult<()> {
    let hwnd = hwnd_from_handle(handle)?;
    let scale = window_dpi_scale(hwnd);
    // SAFETY: hwnd comes from an open GPUI window on the UI thread.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let z_order = if (ex & (WS_EX_TOPMOST as isize)) != 0 {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        SetWindowPos(
            hwnd,
            z_order,
            (bounds.x * scale).round() as i32,
            (bounds.y * scale).round() as i32,
            (bounds.width * scale).round().max(1.0) as i32,
            (bounds.height * scale).round().max(1.0) as i32,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    Ok(())
}

pub fn set_always_on_top(handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
    let hwnd = hwnd_from_handle(handle)?;
    // SAFETY: hwnd comes from an open GPUI window on the UI thread.
    unsafe {
        SetWindowPos(
            hwnd,
            if enabled {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            },
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    Ok(())
}

pub fn set_click_through(handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
    let hwnd = hwnd_from_handle(handle)?;
    // SAFETY: hwnd comes from an open GPUI window on the UI thread.
    unsafe {
        let mut ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        ex |= WS_EX_LAYERED as isize;
        if enabled {
            ex |= WS_EX_TRANSPARENT as isize;
        } else {
            ex &= !(WS_EX_TRANSPARENT as isize);
        }
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex);
    }
    Ok(())
}

pub fn set_window_opacity(handle: RawWindowHandle, opacity: f32) -> PlatformResult<()> {
    let hwnd = hwnd_from_handle(handle)?;
    let alpha = (opacity.clamp(0.1, 1.0) * 255.0).round() as u8;
    // SAFETY: hwnd comes from an open GPUI window on the UI thread.
    unsafe {
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
        SetLayeredWindowAttributes(hwnd, 0, alpha, LWA_ALPHA);
    }
    Ok(())
}

pub fn set_excluded_from_capture(handle: RawWindowHandle, excluded: bool) -> PlatformResult<()> {
    let hwnd = hwnd_from_handle(handle)?;
    // SAFETY: hwnd comes from an open GPUI window on the UI thread.
    unsafe {
        SetWindowDisplayAffinity(
            hwnd,
            if excluded {
                WDA_EXCLUDEFROMCAPTURE
            } else {
                WDA_NONE
            },
        );
    }
    Ok(())
}

pub fn set_ime_enabled(handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
    use windows_sys::Win32::UI::Input::Ime::{IACE_DEFAULT, ImmAssociateContextEx};

    let hwnd = hwnd_from_handle(handle)?;
    // SAFETY: hwnd comes from an open GPUI window on the UI thread; flags 0 disables IME, IACE_DEFAULT restores it.
    unsafe {
        let flags = if enabled { IACE_DEFAULT } else { 0 };
        let _ = ImmAssociateContextEx(hwnd, std::ptr::null_mut(), flags);
    }
    Ok(())
}

pub fn set_window_shadow(_handle: RawWindowHandle, _enabled: bool) -> PlatformResult<()> {
    Ok(())
}
