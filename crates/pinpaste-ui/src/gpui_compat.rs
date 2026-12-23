//! Anti-corruption adapter isolating pre-1.0 GPUI API surface from the rest of PinPaste.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, DisplayId as GpuiDisplayId, RenderImage,
    Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, point, px, size,
};
use image::{Frame, RgbaImage};
use pinpaste_core::geometry::{LogicalRect, MonitorInfo};
use pinpaste_core::snip::BgraFrame;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub fn run_application(on_ready: impl FnOnce(&mut App) + 'static) {
    // Closing the last overlay or dialog must not stop hotkeys and the tray.
    let app = gpui_platform::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        .with_assets(crate::icons::PinPasteAssets);
    // On macOS this selects Accessory before launch. Never use Headless on Linux.
    #[cfg(target_os = "macos")]
    let app = app.with_windowing(gpui::WindowingRequest::Headless);
    #[cfg(target_os = "macos")]
    app.on_reopen(reopen);
    app.run(move |cx| {
        cx.on_window_closed(crate::state::AppStore::on_window_closed)
            .detach();
        on_ready(cx);
    });
}

pub fn reopen(cx: &mut App) {
    let Some(store) = cx.try_global::<crate::state::AppStore>() else {
        return;
    };
    if crate::state::AppStore::permission_open_pending(cx) {
        return;
    }
    if let Some(handle) = store.permission_window
        && let Ok(view) = handle.read(cx)
    {
        crate::state::AppStore::show_permission_guide(view.guide.kind, cx);
    } else if !store.snip.read(cx).is_active() {
        crate::state::AppStore::open_or_focus_settings(cx);
    }
}

/// Build display-local GPUI `WindowOptions` targeting a specific physical monitor.
/// Created hidden (`show: false`) so native borderless fullscreen style & exact monitor frame
/// are applied outside any GPUI `App` RefCell borrow before revealing—eliminating flicker and
/// reentrant `RefCell already borrowed` errors on macOS.
pub fn snip_overlay_window_options(monitor: &MonitorInfo, focus: bool) -> WindowOptions {
    let local_bounds = Bounds::new(
        point(px(0.0), px(0.0)),
        size(
            px(monitor.logical_bounds.width.max(1.0)),
            px(monitor.logical_bounds.height.max(1.0)),
        ),
    );
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(local_bounds)),
        display_id: Some(GpuiDisplayId::new(monitor.id.0)),
        titlebar: None,
        focus,
        show: false,
        // Use WindowKind::Normal so macOS GPUI registers an ActiveAlways NSTrackingArea,
        // ensuring mouse-move hover tracking works seamlessly across all monitors.
        kind: WindowKind::Normal,
        is_movable: false,
        // Mark the entire borderless view as app-owned interactive content on macOS so AppKit
        // never delays `LeftMouseDown` while disambiguating window-drag/titlebar gestures (macOS 27+).
        app_owns_titlebar_drag: true,
        is_resizable: false,
        is_minimizable: false,
        inactive_frame_interval: None,
        low_power_frame_interval: None,
        thermal_frame_interval: None,
        // SnipOverlayView covers 100% of the monitor with an opaque frozen screenshot; marking
        // the Metal surface Opaque enables Direct-to-Display hardware scanout on 4K/Retina displays
        // instead of forcing WindowServer alpha-compositing over underlying desktop windows.
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("dev.pinpaste.snip".into()),
        ..Default::default()
    }
}

/// Build display-local GPUI `WindowOptions` for a floating pin window.
/// Created hidden (`show: false`) and revealed once borderless style & exact global frame
/// are applied outside any GPUI `App` borrow.
pub fn pin_window_options(bounds: LogicalRect, monitor: Option<&MonitorInfo>) -> WindowOptions {
    let (display_id, local_origin) = match monitor {
        Some(mon) => (
            Some(GpuiDisplayId::new(mon.id.0)),
            point(
                px(bounds.x - mon.logical_bounds.x),
                px(bounds.y - mon.logical_bounds.y),
            ),
        ),
        None => (None, point(px(bounds.x), px(bounds.y))),
    };
    let local_bounds = Bounds::new(
        local_origin,
        size(px(bounds.width.max(32.0)), px(bounds.height.max(32.0))),
    );
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(local_bounds)),
        display_id,
        titlebar: None,
        focus: false,
        show: false,
        // Use WindowKind::Normal so macOS installs ActiveAlways tracking areas for hover-scroll zoom.
        kind: WindowKind::Normal,
        is_movable: true,
        app_owns_titlebar_drag: true,
        inactive_frame_interval: Some(Duration::from_millis(250)),
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("dev.pinpaste.pin".into()),
        ..Default::default()
    }
}

fn centered_dialog(
    width: f32,
    height: f32,
    cx: &App,
) -> (Option<GpuiDisplayId>, Bounds<gpui::Pixels>) {
    #[cfg(target_os = "macos")]
    let display_id = Some(GpuiDisplayId::new(
        pinpaste_platform::macos::display_under_cursor() as u64,
    ));
    #[cfg(target_os = "windows")]
    let display_id = pinpaste_platform::windows::display_under_cursor().map(GpuiDisplayId::new);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let display_id = cx.active_display().map(|display| display.id());
    #[cfg(target_os = "macos")]
    let titlebar = px(pinpaste_platform::macos::settings_titlebar_height());
    #[cfg(not(target_os = "macos"))]
    let titlebar = px(0.);
    let mut bounds = Bounds::centered(display_id, size(px(width), px(height) + titlebar), cx);
    bounds.size.height -= titlebar;
    (display_id, bounds)
}

pub fn settings_window_options(title: String, cx: &App) -> WindowOptions {
    let (display_id, bounds) = centered_dialog(760., 580., cx);
    WindowOptions {
        display_id,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_movable: true,
        is_resizable: false,
        is_minimizable: true,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("dev.pinpaste.settings".into()),
        ..Default::default()
    }
}

pub fn permission_dialog_window_options(title: String, cx: &App) -> WindowOptions {
    let (display_id, bounds) = centered_dialog(520., 216., cx);
    WindowOptions {
        display_id,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some(title.into()),
            appears_transparent: false,
            traffic_light_position: None,
        }),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_movable: true,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("dev.pinpaste.permission".into()),
        ..Default::default()
    }
}

/// Stays hidden until it is placed below System Settings.
pub fn docked_guide_window_options() -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            size(px(500.), px(132.)),
        ))),
        titlebar: None,
        focus: false,
        show: false,
        // A non-activating panel keeps System Settings active during the drag.
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("dev.pinpaste.permission".into()),
        ..Default::default()
    }
}

pub fn toast_window_options(bounds: LogicalRect, monitor: Option<&MonitorInfo>) -> WindowOptions {
    let (display_id, local_origin) = match monitor {
        Some(mon) => (
            Some(GpuiDisplayId::new(mon.id.0)),
            point(
                px(bounds.x - mon.logical_bounds.x),
                px(bounds.y - mon.logical_bounds.y),
            ),
        ),
        None => (None, point(px(bounds.x), px(bounds.y))),
    };
    let local_bounds = Bounds::new(local_origin, size(px(bounds.width), px(bounds.height)));
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(local_bounds)),
        display_id,
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("dev.pinpaste.toast".into()),
        ..Default::default()
    }
}

pub fn raw_window_handle(window: &Window) -> Option<RawWindowHandle> {
    <Window as HasWindowHandle>::window_handle(window)
        .ok()
        .map(|h| h.as_raw())
}

/// Read a window's `RawWindowHandle` from an `AsyncApp` (releasing all borrows before returning),
/// then run `op` on the main thread with zero GPUI `RefCell` borrows held.
///
/// This prevents AppKit synchronous delegate callbacks (`setFrameSize:`, `windowDidMove:`,
/// `windowDidBecomeKey:`) from colliding with an active GPUI `App` borrow.
pub fn apply_native_window_op_async(
    handle: AnyWindowHandle,
    cx: &mut AsyncApp,
    op: impl FnOnce(RawWindowHandle),
) {
    let raw = cx
        .update_window(handle, |_, window, _| raw_window_handle(window))
        .ok()
        .flatten();
    if let Some(raw) = raw {
        op(raw);
    }
}

/// Schedule a native OS window operation on the next foreground turn (outside any active GPUI borrow).
pub fn schedule_native_window_op(
    handle: AnyWindowHandle,
    cx: &mut App,
    op: impl FnOnce(RawWindowHandle) + 'static,
) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        apply_native_window_op_async(handle, cx, op);
    })
    .detach();
}

/// Close one or more GPUI windows on the next foreground turn so none of them are currently
/// checked out by an active action/event handler. Detaches native OS mouse tracking & orders
/// the window out BEFORE `remove_window()` so late AppKit input events never hit a closed window.
pub fn close_windows_deferred(handles: Vec<AnyWindowHandle>, cx: &mut App) {
    if handles.is_empty() {
        return;
    }
    let ext = cx
        .try_global::<crate::state::AppServices>()
        .map(|s| Arc::clone(&s.platform.window_ext));
    cx.spawn(async move |cx: &mut AsyncApp| {
        for handle in handles {
            if let Some(ref ext) = ext {
                apply_native_window_op_async(handle, cx, |raw| {
                    let _ = ext.prepare_close(raw);
                });
            }
            if let Err(err) = cx.update_window(handle, |_, window, _| window.remove_window()) {
                tracing::debug!(?handle, %err, "window already closed during deferred close");
            }
        }
        cx.update(crate::state::AppStore::sync_high_rate_mouse_input);
    })
    .detach();
}

/// Convert a tightly packed `width * height * 4` BGRA byte slice directly into a GPUI `RenderImage`.
pub fn bgra_slice_to_render_image(
    width: u32,
    height: u32,
    bgra: &[u8],
) -> Option<Arc<RenderImage>> {
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if width == 0 || height == 0 || bgra.len() != expected {
        return None;
    }
    let img = RgbaImage::from_raw(width, height, bgra.to_vec())?;
    Some(bgra_image_to_render_image(img))
}

/// Hand an image that already holds BGRA bytes to GPUI without copying it.
pub fn bgra_image_to_render_image(bgra: RgbaImage) -> Arc<RenderImage> {
    Arc::new(RenderImage::new(vec![Frame::new(bgra)]))
}

/// Convert a BGRA pixel buffer directly into a GPUI `RenderImage` (which expects BGRA bytes).
pub fn bgra_frame_to_render_image(frame: &BgraFrame) -> Option<Arc<RenderImage>> {
    if frame.width == 0 || frame.height == 0 {
        return None;
    }
    let row_len = (frame.width * 4) as usize;
    if frame.stride as usize == row_len {
        return bgra_slice_to_render_image(frame.width, frame.height, &frame.pixels);
    }
    let mut out = Vec::with_capacity(row_len * frame.height as usize);
    for y in 0..frame.height as usize {
        let start = y * frame.stride as usize;
        out.extend_from_slice(&frame.pixels[start..start + row_len]);
    }
    let img = RgbaImage::from_raw(frame.width, frame.height, out)?;
    Some(bgra_image_to_render_image(img))
}
