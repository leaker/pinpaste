use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
#[cfg(feature = "mas")]
use std::path::{Path, PathBuf};
#[cfg(not(feature = "mas"))]
use std::process::Command;

use objc2::rc::{Retained, autoreleasepool};
#[cfg(feature = "mas")]
use objc2::runtime::Bool;
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{AnyThread, msg_send};
use objc2_app_kit::{
    NSAllRomanInputSourcesLocaleIdentifier, NSApplication, NSApplicationActivationPolicy, NSCursor,
    NSDraggingItem, NSEvent, NSEventType, NSImage, NSRunningApplication, NSScreen, NSView,
    NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior, NSWindowSharingType,
    NSWindowStyleMask,
};
#[cfg(not(feature = "mas"))]
use objc2_core_foundation::CGSize;
use objc2_core_foundation::{
    CFData, CFDictionary, CFNumber, CFNumberType, CFString, CGPoint, CGRect,
};
#[allow(deprecated)]
use objc2_core_graphics::CGWindowListCreateImage;
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGDirectDisplayID,
    CGDisplayBounds, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo, CGMainDisplayID,
    CGRectMakeWithDictionaryRepresentation, CGWindowImageOption, CGWindowListCopyWindowInfo,
    CGWindowListOption,
};
use objc2_foundation::{
    MainThreadMarker, NSArray, NSData, NSDictionary, NSNumber, NSPoint, NSRect, NSSize, NSString,
    NSURL,
};
use pinpaste_core::geometry::{DisplayId, LogicalPoint, LogicalRect, MonitorInfo};
use pinpaste_core::snip::{BgraFrame, DetectedElement, DetectedKind};
use raw_window_handle::RawWindowHandle;

use crate::permission::{PermissionKind, PermissionState, SettingsWindow};
use crate::window_ext::{CursorReticleSpec, render_reticle_rgba};
use crate::{PlatformError, PlatformResult};

// Use level 26 (just above NSStatusWindowLevel = 25) for always-on-top pins so AppKit's
// `constrainFrameRect:toScreen:` never teleports pins across stacked dual-monitor menu-bar
// seams when nudging or dragging, while remaining far below `NS_SCREEN_SAVER_WINDOW_LEVEL` (1000).
const NS_FLOATING_WINDOW_LEVEL: isize = 26;
pub const NS_TOAST_WINDOW_LEVEL: isize = 27;
const NS_NORMAL_WINDOW_LEVEL: isize = 0;
const NS_SCREEN_SAVER_WINDOW_LEVEL: isize = 1000;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFPreferencesAnyApplication: *const c_void;
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFTimeZoneCopySystem() -> *const c_void;
    fn CFTimeZoneGetSecondsFromGMT(tz: *const c_void, at: f64) -> f64;
    fn CFPreferencesCopyAppValue(
        key: *const c_void,
        application_id: *const c_void,
    ) -> *const c_void;
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[cfg(not(feature = "mas"))]
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateSystemWide() -> *const c_void;
    fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    fn AXUIElementCopyElementAtPosition(
        application: *const c_void,
        x: f32,
        y: f32,
        element: *mut *const c_void,
    ) -> i32;
    fn AXUIElementSetMessagingTimeout(element: *const c_void, timeout: f32) -> i32;
    fn AXUIElementGetPid(element: *const c_void, pid: *mut i32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> i32;
    fn AXValueGetValue(value: *const c_void, value_type: u32, value_ptr: *mut c_void) -> bool;
}

#[cfg(feature = "mas")]
#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

#[link(name = "Vision", kind = "framework")]
unsafe extern "C" {}

#[cfg(not(feature = "mas"))]
const K_AX_VALUE_CGPOINT_TYPE: u32 = 1;
#[cfg(not(feature = "mas"))]
const K_AX_VALUE_CGSIZE_TYPE: u32 = 2;

/// Return local timezone offset in seconds east of UTC (e.g. `+28800` for UTC+8, `+32400` for UTC+9).
pub fn local_utc_offset_secs() -> i64 {
    // SAFETY: CoreFoundation system timezone functions have no Rust preconditions and are thread-safe.
    unsafe {
        let tz = CFTimeZoneCopySystem();
        if tz.is_null() {
            return 0;
        }
        let now = CFAbsoluteTimeGetCurrent();
        let secs = CFTimeZoneGetSecondsFromGMT(tz, now).round() as i64;
        CFRelease(tz);
        secs
    }
}

/// Detect whether macOS is currently configured for Dark Mode (`AppleInterfaceStyle == "Dark"`).
pub fn system_prefers_dark_mode() -> bool {
    let key = CFString::from_str("AppleInterfaceStyle");
    // SAFETY: CoreFoundation preferences lookup is thread-safe and any returned object is released.
    unsafe {
        let val = CFPreferencesCopyAppValue(
            (&*key as *const CFString).cast(),
            kCFPreferencesAnyApplication,
        );
        if val.is_null() {
            return false;
        }
        let is_dark = if CFGetTypeID(val) == CFStringGetTypeID() {
            let cf_str = &*(val as *const CFString);
            cf_str.to_string().eq_ignore_ascii_case("Dark")
        } else {
            false
        };
        CFRelease(val);
        is_dark
    }
}

/// Set activation policy to Accessory so PinPaste runs cleanly in the menu bar without a Dock icon.
pub fn configure_accessory_policy() {
    let Some(mtm) = MainThreadMarker::new() else {
        tracing::warn!("configure_accessory_policy called off main thread");
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
}

fn primary_screen_height() -> f64 {
    CGDisplayBounds(CGMainDisplayID()).size.height
}

/// Convert a global CG top-left logical rectangle into AppKit bottom-left `NSRect`.
fn cg_rect_to_appkit_rect(rect: LogicalRect) -> NSRect {
    let primary_h = primary_screen_height();
    let x = rect.x as f64;
    let w = rect.width.max(1.0) as f64;
    let h = rect.height.max(1.0) as f64;
    let y = primary_h - rect.y as f64 - h;
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

/// Convert an AppKit bottom-left `NSRect` back to global CG top-left logical coordinates.
fn appkit_rect_to_cg_rect(rect: NSRect) -> LogicalRect {
    let primary_h = primary_screen_height();
    let x = rect.origin.x as f32;
    let w = rect.size.width as f32;
    let h = rect.size.height as f32;
    let y = (primary_h - rect.origin.y - rect.size.height) as f32;
    LogicalRect::new(x, y, w, h)
}

/// Read the live global cursor position in top-left CoreGraphics logical desktop coordinates.
pub fn cursor_position() -> Option<LogicalPoint> {
    let loc = NSEvent::mouseLocation();
    let primary_h = primary_screen_height();
    Some(LogicalPoint::new(loc.x as f32, (primary_h - loc.y) as f32))
}

fn find_nsscreen_frame(display_id: CGDirectDisplayID) -> Option<NSRect> {
    let mtm = MainThreadMarker::new()?;
    let key = NSString::from_str("NSScreenNumber");
    for screen in NSScreen::screens(mtm) {
        let desc = screen.deviceDescription();
        if let Some(num) = desc.objectForKey(&key)
            && let Ok(num) = num.downcast::<NSNumber>()
            && num.unsignedIntValue() == display_id
        {
            return Some(screen.frame());
        }
    }
    None
}

fn ns_view_and_window(
    handle: RawWindowHandle,
) -> PlatformResult<(&'static NSView, Retained<NSWindow>)> {
    match handle {
        RawWindowHandle::AppKit(appkit) => {
            let view_ptr = appkit.ns_view.as_ptr().cast::<NSView>();
            // SAFETY: GPUI provides a valid NSView pointer while the window is open on the main thread.
            let view = unsafe { &*view_ptr };
            let window = view.window().ok_or_else(|| {
                PlatformError::WindowHandle("AppKit NSView has no attached NSWindow".into())
            })?;
            Ok((view, window))
        }
        _ => Err(PlatformError::WindowHandle(
            "expected AppKit RawWindowHandle on macOS".into(),
        )),
    }
}

pub fn configure_snip_overlay(
    handle: RawWindowHandle,
    monitor: &MonitorInfo,
    make_key: bool,
) -> PlatformResult<()> {
    let (view, window) = ns_view_and_window(handle)?;
    let target_frame = find_nsscreen_frame(monitor.id.0 as CGDirectDisplayID)
        .unwrap_or_else(|| cg_rect_to_appkit_rect(monitor.logical_bounds));

    // Switch to true Borderless window so AppKit never constrains below the menu bar
    // or draws rounded chrome/hairline borders on our 1:1 frozen screen overlay.
    window.setStyleMask(NSWindowStyleMask::Borderless);
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setLevel(NS_SCREEN_SAVER_WINDOW_LEVEL);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary,
    );
    window.setOpaque(true);
    window.setHasShadow(false);
    window.setHidesOnDeactivate(false);
    window.setMovableByWindowBackground(false);
    window.setAcceptsMouseMovedEvents(true);
    window.setFrame_display(target_frame, true);

    // Suppress IME on non-text snip overlays before focusing so shortcut keys (WASD/C/V/1-8)
    // never pop up Chinese/Japanese IME outside active inline Text editing.
    let _ = set_ime_enabled(handle, false);

    // Changing styleMask resigns first responder; explicitly restore GPUI's view so
    // keyboard shortcuts (Esc/Enter/Cmd+C/Cmd+T/WASD) work immediately.
    let _ = window.makeFirstResponder(Some(view));
    if make_key {
        window.makeKeyAndOrderFront(None);
        // Publish both ordered overlays together before returning to the event loop.
        if let Some(transaction) = AnyClass::get(c"CATransaction") {
            // SAFETY: +flush is a parameterless class method invoked on the main thread.
            unsafe {
                let _: () = msg_send![transaction, flush];
            }
        }
    } else {
        window.orderFront(None);
    }
    Ok(())
}

pub fn configure_pin_window(handle: RawWindowHandle, bounds: LogicalRect) -> PlatformResult<()> {
    let (view, window) = ns_view_and_window(handle)?;
    let frame = cg_rect_to_appkit_rect(bounds);

    window.setStyleMask(NSWindowStyleMask::Borderless);
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setLevel(NS_FLOATING_WINDOW_LEVEL);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    window.setHasShadow(true);
    window.setHidesOnDeactivate(false);
    window.setAcceptsMouseMovedEvents(true);
    window.setFrame_display(frame, true);
    let _ = set_ime_enabled(handle, false);
    let _ = window.makeFirstResponder(Some(view));
    window.orderFront(None);
    Ok(())
}

/// Restrict this window's `NSTextInputContext` to Roman/ASCII input sources when `enabled == false`
/// (preventing macOS from invoking CJK IME outside inline text input without altering the user's
/// system-wide input source in other apps), or allow all input sources when `enabled == true`.
pub fn set_ime_enabled(handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
    let (view, window) = ns_view_and_window(handle)?;
    if let Some(ctx) = view.inputContext() {
        if enabled {
            ctx.setAllowedInputSourceLocales(None);
        } else {
            ctx.discardMarkedText();
            // SAFETY: AppKit global constant valid for process lifetime.
            let roman = unsafe { NSAllRomanInputSourcesLocaleIdentifier };
            let locales = NSArray::from_slice(&[roman]);
            ctx.setAllowedInputSourceLocales(Some(&locales));
        }
        // Re-apply TSM input source restriction immediately when this window is already key.
        if window.isKeyWindow() {
            ctx.deactivate();
            ctx.activate();
        }
    }
    Ok(())
}

/// Configure a non-activating, click-through, always-on-top floating feedback toast HUD window
/// (layer 27: above pins, below F1 snip overlays, never steals keyboard focus, excluded from capture).
pub fn configure_toast_window(handle: RawWindowHandle, bounds: LogicalRect) -> PlatformResult<()> {
    let (_, window) = ns_view_and_window(handle)?;
    let frame = cg_rect_to_appkit_rect(bounds);

    window.setStyleMask(NSWindowStyleMask::Borderless);
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setLevel(NS_TOAST_WINDOW_LEVEL);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Stationary,
    );
    window.setSharingType(NSWindowSharingType::None);
    window.setHasShadow(true);
    window.setHidesOnDeactivate(false);
    window.setIgnoresMouseEvents(true);
    window.setFrame_display(frame, true);
    window.orderFront(None);
    Ok(())
}

/// Hide the reusable floating toast window off-screen (`orderOut`) without destroying GPUI's
/// Metal swapchain or racing in-flight CVDisplayLink frame callbacks.
pub fn hide_toast_window(handle: RawWindowHandle) -> PlatformResult<()> {
    let (_, window) = ns_view_and_window(handle)?;
    window.orderOut(None);
    Ok(())
}

/// Detach mouse-moved tracking and ignore mouse input BEFORE GPUI removes its `WindowId`
/// so late AppKit `mouseExited:` / `mouseMoved:` events never hit a closed window.
/// Intentionally avoids `orderOut:` here so AppKit does not enqueue an async `windowDidResignKey:`
/// notification that arrives after GPUI drops the window handle.
pub fn prepare_close(handle: RawWindowHandle) -> PlatformResult<()> {
    let (view, window) = ns_view_and_window(handle)?;
    view.discardCursorRects();
    window.invalidateCursorRectsForView(view);
    window.disableCursorRects();
    NSCursor::arrowCursor().set();
    window.setAcceptsMouseMovedEvents(false);
    window.setIgnoresMouseEvents(true);
    Ok(())
}

thread_local! {
    static RETICLE_CURSOR_CACHE: RefCell<HashMap<CursorReticleSpec, Retained<NSCursor>>> =
        RefCell::new(HashMap::new());
}

fn build_retina_reticle_cursor(spec: CursorReticleSpec) -> Option<Retained<NSCursor>> {
    let (logical_side, phys_side, rgba) = render_reticle_rgba(spec, 2);
    let cf_data = CFData::from_bytes(&rgba);
    let provider = CGDataProvider::with_cf_data(Some(&cf_data))?;
    let color_space = CGColorSpace::new_device_rgb()?;
    let bitmap_info =
        CGBitmapInfo(CGImageByteOrderInfo::OrderDefault.0 | CGImageAlphaInfo::PremultipliedLast.0);
    // SAFETY: `rgba` is a valid tightly packed premultiplied RGBA8 buffer of `phys_side x phys_side`.
    let cg_image = unsafe {
        CGImage::new(
            phys_side as usize,
            phys_side as usize,
            8,
            32,
            (phys_side * 4) as usize,
            Some(&color_space),
            bitmap_info,
            Some(&provider),
            std::ptr::null(),
            true,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }?;
    let side_f = logical_side as f64;
    let ns_image =
        NSImage::initWithCGImage_size(NSImage::alloc(), &cg_image, NSSize::new(side_f, side_f));
    let hotspot = NSPoint::new(side_f * 0.5, side_f * 0.5);
    Some(NSCursor::initWithImage_hotSpot(
        NSCursor::alloc(),
        &ns_image,
        hotspot,
    ))
}

fn mouse_in_nswindow(window: &NSWindow) -> bool {
    let loc = NSEvent::mouseLocation();
    let frame = window.frame();
    loc.x >= frame.origin.x
        && loc.x < frame.origin.x + frame.size.width
        && loc.y >= frame.origin.y
        && loc.y < frame.origin.y + frame.size.height
}

/// Install or clear a hardware-composited Retina 2x `NSCursor` reticle on `handle`'s `NSView`.
/// Flushes any pending GPUI cursor-rect invalidation before attaching the custom cursor rect
/// so WindowServer tracks the reticle at native display refresh rate (60/120/240Hz) with 0ms lag.
pub fn set_custom_reticle_cursor(
    handle: RawWindowHandle,
    spec: Option<CursorReticleSpec>,
    fallback_crosshair: bool,
) -> PlatformResult<bool> {
    let (view, window) = ns_view_and_window(handle)?;
    if window.ignoresMouseEvents() {
        return Ok(false);
    }
    let pointer_inside = mouse_in_nswindow(&window);
    let Some(spec) = spec else {
        view.discardCursorRects();
        window.invalidateCursorRectsForView(view);
        window.resetCursorRects();
        if pointer_inside {
            if fallback_crosshair {
                NSCursor::crosshairCursor().set();
            } else {
                NSCursor::arrowCursor().set();
            }
        }
        return Ok(true);
    };

    let cursor = RETICLE_CURSOR_CACHE.with(|cache_cell| {
        let mut cache = cache_cell.borrow_mut();
        if let Some(existing) = cache.get(&spec) {
            return Some(existing.clone());
        }
        if cache.len() >= 64 {
            cache.clear();
        }
        let built = build_retina_reticle_cursor(spec)?;
        cache.insert(spec, built.clone());
        Some(built)
    });

    if let Some(cursor) = cursor {
        // Flush any queued GPUI `invalidateCursorRectsForView:` first so AppKit does not
        // overwrite our custom cursor rect on the subsequent runloop tick.
        window.resetCursorRects();
        view.discardCursorRects();
        view.addCursorRect_cursor(view.bounds(), &cursor);
        if pointer_inside {
            cursor.set();
        }
    }
    Ok(true)
}

/// Toggle uncoalesced high-frequency hardware mouse/trackpad event delivery on macOS.
/// When `enabled == true`, disables AppKit's VSync `mouseDragged:` coalescing so fast freehand
/// strokes receive every 125Hz–1000Hz HID sample instead of collapsing into 2-point straight lines.
pub fn set_high_rate_mouse_input(enabled: bool) {
    NSEvent::setMouseCoalescingEnabled(!enabled);
}

/// Identifies this window for a window-only screenshot in the visual audit.
pub fn native_window_number(handle: RawWindowHandle) -> PlatformResult<isize> {
    let (_, window) = ns_view_and_window(handle)?;
    Ok(window.windowNumber())
}

pub fn focus_window(handle: RawWindowHandle) -> PlatformResult<()> {
    let (view, window) = ns_view_and_window(handle)?;
    if window.isMiniaturized() {
        window.deminiaturize(None);
    }
    if !window.isKeyWindow() {
        let _ = window.makeFirstResponder(Some(view));
        window.makeKeyAndOrderFront(None);
    }
    Ok(())
}

pub fn window_frame_global(handle: RawWindowHandle) -> PlatformResult<LogicalRect> {
    let (_, window) = ns_view_and_window(handle)?;
    Ok(appkit_rect_to_cg_rect(window.frame()))
}

pub fn set_window_frame_global(handle: RawWindowHandle, bounds: LogicalRect) -> PlatformResult<()> {
    let (_, window) = ns_view_and_window(handle)?;
    let frame = cg_rect_to_appkit_rect(bounds);
    window.setFrame_display(frame, true);
    Ok(())
}

/// Move the permission guide with System Settings, or hide it. Never activates
/// PinPaste, so the list stays in front as a drop target.
pub fn place_permission_guide(
    handle: RawWindowHandle,
    frame: Option<LogicalRect>,
) -> PlatformResult<()> {
    // Above ordinary windows but below modal panels.
    const LEVEL: isize = 3;
    let (_, window) = ns_view_and_window(handle)?;
    let Some(frame) = frame else {
        window.orderOut(None);
        return Ok(());
    };
    if window.level() != LEVEL {
        window.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel);
        window.setAnimationBehavior(NSWindowAnimationBehavior::None);
        window.setLevel(LEVEL);
        window.setHidesOnDeactivate(false);
        window.setHasShadow(true);
    }
    window.setFrame_display(cg_rect_to_appkit_rect(frame), true);
    if !window.isVisible() {
        window.orderFrontRegardless();
    }
    Ok(())
}

/// Start dragging an app bundle out of `handle` during a mouse-drag event.
/// GPUI's own file drag shows a generic folder icon for bundles.
pub fn begin_app_drag(handle: RawWindowHandle, bundle: &std::path::Path) -> PlatformResult<()> {
    let (view, window) = ns_view_and_window(handle)?;
    let fail = |msg: &str| PlatformError::WindowHandle(msg.into());
    let mtm = MainThreadMarker::new().ok_or_else(|| fail("drag must start on the main thread"))?;
    let event = NSApplication::sharedApplication(mtm)
        .currentEvent()
        .filter(|e| e.r#type() == NSEventType::LeftMouseDragged)
        .ok_or_else(|| fail("no mouse drag in progress"))?;
    let path = NSString::from_str(bundle.to_str().ok_or_else(|| fail("bundle path"))?);
    let url = NSURL::fileURLWithPath_isDirectory(&path, true);
    let item = NSDraggingItem::initWithPasteboardWriter(
        NSDraggingItem::alloc(),
        ProtocolObject::from_ref(&*url),
    );
    const SIDE: f64 = 56.;
    let at = view.convertPoint_fromView(event.locationInWindow(), None);
    let frame = NSRect::new(
        NSPoint::new(at.x - SIDE / 2., at.y - SIDE / 2.),
        NSSize::new(SIDE, SIDE),
    );
    let icon = objc2_app_kit::NSWorkspace::sharedWorkspace().iconForFile(&path);
    // SAFETY: NSImage is a supported contents type. GPUI's window class implements
    // the NSDraggingSource methods and resets its own drag state when they fire.
    unsafe {
        item.setDraggingFrame_contents(frame, Some(&icon));
        let _: Retained<AnyObject> = msg_send![
            view,
            beginDraggingSessionWithItems: &*NSArray::from_retained_slice(&[item]),
            event: &*event,
            source: &*window
        ];
    }
    Ok(())
}

pub fn prefers_reduced_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// Locate System Settings. Window bounds need no permission.
pub fn system_settings_window() -> SettingsWindow {
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        "com.apple.systempreferences",
    ));
    let Some(pid) = apps.firstObject().map(|app| app.processIdentifier()) else {
        return SettingsWindow::Closed;
    };
    let Some(windows) = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    ) else {
        return SettingsWindow::Hidden;
    };
    let own_pid = std::process::id() as i32;
    let mut in_front = Vec::new();
    let mut best: Option<(CGRect, usize)> = None;
    for i in 0..windows.count() {
        // SAFETY: the index is in range and CoreGraphics stores CFDictionary values.
        let Some(dict) = (unsafe { windows.value_at_index(i).cast::<CFDictionary>().as_ref() })
        else {
            continue;
        };
        // Ordinary windows and modal panels. The Dock and menu bar span displays.
        if !matches!(cf_dict_i32(dict, "kCGWindowLayer"), Some(0 | 8))
            || cf_dict_f64(dict, "kCGWindowAlpha").is_some_and(|alpha| alpha <= 0.01)
        {
            continue;
        }
        let (Some(owner), Some(rect)) = (
            cf_dict_i32(dict, "kCGWindowOwnerPID"),
            cf_dict_rect(dict, "kCGWindowBounds"),
        ) else {
            continue;
        };
        if owner == pid {
            // Sheets and popovers are smaller than the window they belong to.
            let area = |r: &CGRect| r.size.width * r.size.height;
            if best.as_ref().is_none_or(|(b, _)| area(&rect) > area(b)) {
                best = Some((rect, in_front.len()));
            }
        } else if owner != own_pid {
            in_front.push(cg_rect_to_logical(rect));
        }
    }
    let Some((rect, count)) = best else {
        return SettingsWindow::Hidden;
    };
    in_front.truncate(count);
    let frame = cg_rect_to_logical(rect);
    let center = LogicalPoint::new(frame.x + frame.width / 2., frame.y + frame.height / 2.);
    let screen = MainThreadMarker::new()
        .and_then(|mtm| {
            NSScreen::screens(mtm)
                .iter()
                .find(|s| appkit_rect_to_cg_rect(s.frame()).contains(center))
                .map(|s| appkit_rect_to_cg_rect(s.visibleFrame()))
        })
        .unwrap_or(frame);
    SettingsWindow::Visible {
        frame,
        screen,
        above: in_front,
    }
}

fn cg_rect_to_logical(rect: CGRect) -> LogicalRect {
    LogicalRect::new(
        rect.origin.x as f32,
        rect.origin.y as f32,
        rect.size.width as f32,
        rect.size.height as f32,
    )
}

pub fn set_always_on_top(handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
    let (_, window) = ns_view_and_window(handle)?;
    window.setLevel(if enabled {
        NS_FLOATING_WINDOW_LEVEL
    } else {
        NS_NORMAL_WINDOW_LEVEL
    });
    Ok(())
}

pub fn set_click_through(handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
    let (_, window) = ns_view_and_window(handle)?;
    window.setIgnoresMouseEvents(enabled);
    Ok(())
}

pub fn set_window_opacity(handle: RawWindowHandle, opacity: f32) -> PlatformResult<()> {
    let (_, window) = ns_view_and_window(handle)?;
    window.setAlphaValue(opacity.clamp(0.1, 1.0) as f64);
    Ok(())
}

pub fn set_window_shadow(handle: RawWindowHandle, enabled: bool) -> PlatformResult<()> {
    let (_, window) = ns_view_and_window(handle)?;
    window.setHasShadow(enabled);
    Ok(())
}

pub fn set_excluded_from_capture(handle: RawWindowHandle, excluded: bool) -> PlatformResult<()> {
    let (_, window) = ns_view_and_window(handle)?;
    window.setSharingType(if excluded {
        NSWindowSharingType::None
    } else {
        NSWindowSharingType::ReadOnly
    });
    Ok(())
}

/// Initialize CoreGraphics image services with only our own hidden helper.
/// Never include any other window or retain the image.
#[allow(deprecated)]
pub fn warm_capture_window(id: u32) {
    if id != 0 {
        let _ = CGWindowListCreateImage(
            CGRect::new(CGPoint::new(0., 0.), NSSize::new(1., 1.)),
            CGWindowListOption::OptionIncludingWindow,
            id,
            CGWindowImageOption::Default,
        );
    }
}

/// Zero-swizzle macOS display capture returning native BGRA8888 directly from CoreGraphics,
/// eliminating the redundant BGRA -> RGBA -> BGRA full-frame loops that cost ~350ms on 4K displays.
#[allow(deprecated)]
pub fn capture_display_bgra(display_id: CGDirectDisplayID) -> PlatformResult<BgraFrame> {
    let cg_rect = CGDisplayBounds(display_id);
    let Some(cg_image) = CGWindowListCreateImage(
        cg_rect,
        CGWindowListOption::OptionAll,
        0,
        CGWindowImageOption::Default,
    ) else {
        return Err(PlatformError::Capture(format!(
            "CGWindowListCreateImage returned null for display {display_id}"
        )));
    };

    let width = CGImage::width(Some(&cg_image));
    let height = CGImage::height(Some(&cg_image));
    let bytes_per_row = CGImage::bytes_per_row(Some(&cg_image));
    if width == 0 || height == 0 {
        return Err(PlatformError::Capture(format!(
            "captured empty display image ({width}x{height}) for display {display_id}"
        )));
    }

    let data_provider = CGImage::data_provider(Some(&cg_image));
    let cf_data = CGDataProvider::data(data_provider.as_deref())
        .ok_or_else(|| PlatformError::Capture("CGDataProvider::data returned null".into()))?;
    // SAFETY: CGDataProviderCopyData returns an immutable copy. The retained
    // CFData stays alive through the single copy into the shared frame.
    let raw = unsafe { cf_data.as_bytes_unchecked() };
    let row_bytes = width * 4;
    if bytes_per_row < row_bytes {
        return Err(PlatformError::Capture(format!(
            "invalid CGImage bytes_per_row ({bytes_per_row} < {row_bytes}) for display {display_id}"
        )));
    }
    let min_required = (height - 1) * bytes_per_row + row_bytes;
    if raw.len() < min_required {
        return Err(PlatformError::Capture(format!(
            "truncated CGImage buffer ({} < {min_required}) for display {display_id}",
            raw.len()
        )));
    }

    let pixels: std::sync::Arc<[u8]> = if bytes_per_row == row_bytes {
        raw[..row_bytes * height].into()
    } else {
        let mut packed = Vec::with_capacity(row_bytes * height);
        for row_idx in 0..height {
            let start = row_idx * bytes_per_row;
            packed.extend_from_slice(&raw[start..start + row_bytes]);
        }
        packed.into()
    };

    Ok(BgraFrame {
        width: width as u32,
        height: height as u32,
        stride: row_bytes as u32,
        pixels,
    })
}

// The snapshot precedes overlay creation. Preferences and visible pins are
// part of the frozen desktop, even though they belong to the capture process.
fn selectable_window_layer(layer: i32, pid: u32, own_pid: u32) -> bool {
    // Include utility panels, the Dock, menu/status bars and pop-up menus
    // before resolving AX hits against the window underneath.
    if pid == own_pid {
        return matches!(layer, 0 | 3 | 8) || layer == NS_FLOATING_WINDOW_LEVEL as i32;
    }
    matches!(layer, 0 | 3 | 8 | 19 | 20 | 24..=26 | 101)
}

/// Fast single-call macOS window inspection (< 1ms) returning normal visible windows
/// strictly ordered front-to-back (`z_order = 0` is the frontmost window).
pub fn list_visible_windows(own_pid: u32) -> PlatformResult<Vec<DetectedElement>> {
    snapshot_windows(own_pid, false)
}

pub(crate) fn snapshot_windows(
    own_pid: u32,
    _controls: bool,
) -> PlatformResult<Vec<DetectedElement>> {
    let Some(cf_array) = CGWindowListCopyWindowInfo(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        0,
    ) else {
        return Ok(Vec::new());
    };

    let count = cf_array.count();
    let mut out = Vec::with_capacity(count as usize);

    for i in 0..count {
        // SAFETY: index is within `0..cf_array.count()`.
        let dict_ptr = unsafe { cf_array.value_at_index(i) } as *const CFDictionary;
        if dict_ptr.is_null() {
            continue;
        }
        // SAFETY: CoreGraphics returns an array of valid CFDictionary references.
        let dict = unsafe { &*dict_ptr };

        let Some(layer) = cf_dict_i32(dict, "kCGWindowLayer") else {
            continue;
        };
        let Some(pid) = cf_dict_i32(dict, "kCGWindowOwnerPID") else {
            continue;
        };
        if !selectable_window_layer(layer, pid as u32, own_pid) {
            continue;
        }

        if cf_dict_i32(dict, "kCGWindowSharingState").unwrap_or(0) == 0 {
            continue;
        }

        if let Some(alpha) = cf_dict_f64(dict, "kCGWindowAlpha")
            && alpha <= 0.01
        {
            continue;
        }

        let Some(bounds) = cf_dict_rect(dict, "kCGWindowBounds") else {
            continue;
        };
        if bounds.size.width < 16.0 || bounds.size.height < 16.0 {
            continue;
        }

        let title = cf_dict_string(dict, "kCGWindowName")
            .filter(|s| !s.is_empty())
            .or_else(|| cf_dict_string(dict, "kCGWindowOwnerName"))
            .unwrap_or_default();

        if crate::inspector::is_transient_window(pid as u32, own_pid, &title) {
            continue;
        }

        let center = CGPoint {
            x: bounds.origin.x + bounds.size.width * 0.5,
            y: bounds.origin.y + bounds.size.height * 0.5,
        };
        let display_id = display_id_at_cg_point(center);
        #[cfg(not(feature = "mas"))]
        let pid = if _controls && layer == 24 && title == "Menubar" {
            // The Window Server paints the strip, but the active app owns the menus.
            objc2_app_kit::NSWorkspace::sharedWorkspace()
                .menuBarOwningApplication()
                .map(|app| app.processIdentifier())
                .filter(|owner| *owner > 0)
                .unwrap_or(pid)
        } else {
            pid
        };
        // The Dock often owns a transparent display-sized surface with alpha 1.
        // Only its AX list is a valid snap target.
        let bounds = if matches!(layer, 20 | 24 | 25) && bounds == CGDisplayBounds(display_id) {
            #[cfg(not(feature = "mas"))]
            if _controls && layer == 20 && title == "Dock" {
                let Some(rect) = dock_list_bounds(pid, bounds) else {
                    continue;
                };
                rect
            } else {
                continue;
            }
            #[cfg(feature = "mas")]
            continue;
        } else {
            bounds
        };
        let z_order = out.len() as i32;

        out.push(DetectedElement {
            bounds_logical: LogicalRect::new(
                bounds.origin.x as f32,
                bounds.origin.y as f32,
                bounds.size.width as f32,
                bounds.size.height as f32,
            ),
            display_id: DisplayId(display_id as u64),
            z_order,
            kind: DetectedKind::Window {
                pid: pid as u32,
                title,
            },
        });
    }

    Ok(out)
}

/// GPUI positions the top of the frame but sizes the content below the title bar.
pub fn settings_titlebar_height() -> f32 {
    let Some(mtm) = MainThreadMarker::new() else {
        return 0.;
    };
    let content = NSRect::new(NSPoint::new(0., 0.), NSSize::new(1., 1.));
    let style =
        NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable;
    let frame = NSWindow::frameRectForContentRect_styleMask(content, style, mtm);
    (frame.size.height - content.size.height) as f32
}

pub fn display_under_cursor() -> CGDirectDisplayID {
    let cursor = NSEvent::mouseLocation();
    display_id_at_cg_point(CGPoint {
        x: cursor.x,
        y: primary_screen_height() - cursor.y,
    })
}

fn display_id_at_cg_point(point: CGPoint) -> CGDirectDisplayID {
    let mut ids = [0u32; 4];
    let mut count = 0u32;
    // SAFETY: valid stack buffers for CGGetDisplaysWithPoint.
    let err = unsafe {
        objc2_core_graphics::CGGetDisplaysWithPoint(point, 4, ids.as_mut_ptr(), &mut count)
    };
    if err == objc2_core_graphics::CGError::Success && count > 0 {
        ids[0]
    } else {
        CGMainDisplayID()
    }
}

fn cf_dict_value(dict: &CFDictionary, key: &str) -> Option<*const c_void> {
    let cf_key = CFString::from_str(key);
    let key_ptr: *const CFString = cf_key.as_ref();
    // SAFETY: key_ptr points to a live CFString for the duration of the lookup.
    let val = unsafe { dict.value(key_ptr.cast()) };
    if val.is_null() { None } else { Some(val) }
}

fn cf_dict_i32(dict: &CFDictionary, key: &str) -> Option<i32> {
    let ptr = cf_dict_value(dict, key)? as *const CFNumber;
    let mut value = 0i32;
    // SAFETY: CoreGraphics window metadata stores numeric fields as CFNumber.
    let ok = unsafe { (*ptr).value(CFNumberType::SInt32Type, (&mut value as *mut i32).cast()) };
    ok.then_some(value)
}

fn cf_dict_f64(dict: &CFDictionary, key: &str) -> Option<f64> {
    let ptr = cf_dict_value(dict, key)? as *const CFNumber;
    let mut value = 0f64;
    // SAFETY: CoreGraphics stores kCGWindowAlpha as CFNumber.
    let ok = unsafe { (*ptr).value(CFNumberType::Float64Type, (&mut value as *mut f64).cast()) };
    ok.then_some(value)
}

fn cf_dict_string(dict: &CFDictionary, key: &str) -> Option<String> {
    let ptr = cf_dict_value(dict, key)? as *const CFString;
    // SAFETY: CoreGraphics stores window name/owner fields as CFString.
    Some(unsafe { (*ptr).to_string() })
}

fn cf_dict_rect(dict: &CFDictionary, key: &str) -> Option<CGRect> {
    let ptr = cf_dict_value(dict, key)? as *const CFDictionary;
    let mut rect = CGRect::default();
    // SAFETY: kCGWindowBounds is a CFDictionary created by CGRectCreateDictionaryRepresentation.
    let ok = unsafe { CGRectMakeWithDictionaryRepresentation(Some(&*ptr), &mut rect) };
    ok.then_some(rect)
}

/// Query macOS WindowServer for all currently on-screen windows owned by `pid` together with
/// their `kCGWindowLayer` (skipping the 22x22 status bar icon on layer 25).
pub fn list_onscreen_windows_with_layer_for_pid(pid: u32) -> Vec<(LogicalRect, i32)> {
    let Some(cf_array) = CGWindowListCopyWindowInfo(CGWindowListOption::OptionOnScreenOnly, 0)
    else {
        return Vec::new();
    };
    let mut frames = Vec::new();
    for i in 0..cf_array.count() {
        // SAFETY: index is within `0..cf_array.count()`.
        let dict_ptr = unsafe { cf_array.value_at_index(i) } as *const CFDictionary;
        if dict_ptr.is_null() {
            continue;
        }
        // SAFETY: CoreGraphics returns valid CFDictionary pointers.
        let dict = unsafe { &*dict_ptr };
        if cf_dict_i32(dict, "kCGWindowOwnerPID") != Some(pid as i32) {
            continue;
        }
        let layer = cf_dict_i32(dict, "kCGWindowLayer").unwrap_or(0);
        if layer == 25 {
            continue;
        }
        if let Some(bounds) = cf_dict_rect(dict, "kCGWindowBounds")
            && bounds.size.width >= 32.0
            && bounds.size.height >= 32.0
        {
            frames.push((
                LogicalRect::new(
                    bounds.origin.x as f32,
                    bounds.origin.y as f32,
                    bounds.size.width as f32,
                    bounds.size.height as f32,
                ),
                layer,
            ));
        }
    }
    frames
}

/// Query macOS WindowServer for all currently on-screen non-toast app windows (overlays/pins/dialogs)
/// owned by `pid`. Toast HUD windows live on `NS_TOAST_WINDOW_LEVEL` (27) and can be inspected via
/// `list_onscreen_windows_with_layer_for_pid`.
pub fn list_onscreen_windows_for_pid(pid: u32) -> Vec<LogicalRect> {
    list_onscreen_windows_with_layer_for_pid(pid)
        .into_iter()
        .filter(|(_, layer)| *layer != NS_TOAST_WINDOW_LEVEL as i32)
        .map(|(rect, _)| rect)
        .collect()
}

/// Only request on startup or explicit capture, never from the status watcher.
/// CoreGraphics can return wallpaper without other apps' windows when denied.
pub fn ensure_screen_capture_access() -> bool {
    ensure_access(
        || check_permission(PermissionKind::ScreenRecording) == PermissionState::Granted,
        || {
            // SAFETY: This CoreGraphics request takes no arguments and captures no media.
            unsafe { CGRequestScreenCaptureAccess() }
        },
        &SCREEN_ACCESS_REQUESTED,
    )
}

static SCREEN_ACCESS_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn ensure_access(
    check: impl FnOnce() -> bool,
    request: impl FnOnce() -> bool,
    requested: &std::sync::atomic::AtomicBool,
) -> bool {
    check() || (!requested.swap(true, std::sync::atomic::Ordering::Relaxed) && request())
}

#[test]
fn screen_access_requests_once_but_keeps_checking_for_changes() {
    let requested = std::sync::atomic::AtomicBool::new(false);
    assert!(ensure_access(|| true, || panic!(), &requested));
    assert!(!ensure_access(|| false, || false, &requested));
    assert!(!ensure_access(|| false, || panic!(), &requested));
    assert!(ensure_access(|| true, || panic!(), &requested));
    let fresh = std::sync::atomic::AtomicBool::new(false);
    assert!(ensure_access(|| false, || true, &fresh));
}

pub fn check_permission(kind: PermissionKind) -> PermissionState {
    match kind {
        PermissionKind::ScreenRecording => {
            // SAFETY: CoreGraphics C query has no preconditions.
            if unsafe { CGPreflightScreenCaptureAccess() } {
                PermissionState::Granted
            } else {
                PermissionState::Denied
            }
        }
        PermissionKind::Accessibility => {
            #[cfg(feature = "mas")]
            {
                PermissionState::NotRequired
            }
            #[cfg(not(feature = "mas"))]
            {
                // SAFETY: ApplicationServices C query has no preconditions.
                if unsafe { AXIsProcessTrusted() } {
                    PermissionState::Granted
                } else {
                    PermissionState::Denied
                }
            }
        }
    }
}

fn open_system_url(url_str: &str) -> PlatformResult<()> {
    autoreleasepool(|_| {
        let url_cls = AnyClass::get(c"NSURL")
            .ok_or_else(|| PlatformError::Permission("NSURL class unavailable".into()))?;
        let ws_cls = AnyClass::get(c"NSWorkspace")
            .ok_or_else(|| PlatformError::Permission("NSWorkspace class unavailable".into()))?;
        let ns_str = NSString::from_str(url_str);
        // SAFETY: `URLWithString:`, `sharedWorkspace`, and `openURL:` are standard Foundation/AppKit selectors.
        unsafe {
            let ns_url: Option<Retained<AnyObject>> = msg_send![url_cls, URLWithString: &*ns_str];
            let ns_url = ns_url.ok_or_else(|| {
                PlatformError::Permission(format!("invalid system settings URL: {url_str}"))
            })?;
            let ws: Retained<AnyObject> = msg_send![ws_cls, sharedWorkspace];
            let ok: bool = msg_send![&ws, openURL: &*ns_url];
            if ok {
                Ok(())
            } else {
                Err(PlatformError::Permission(format!(
                    "NSWorkspace openURL failed for {url_str}"
                )))
            }
        }
    })
}

pub fn open_permission_settings(kind: PermissionKind) -> PlatformResult<()> {
    let url = match kind {
        PermissionKind::ScreenRecording => {
            if ensure_screen_capture_access() {
                return Ok(());
            }
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
        }
        PermissionKind::Accessibility => {
            #[cfg(feature = "mas")]
            {
                return Ok(());
            }
            #[cfg(not(feature = "mas"))]
            {
                // The docked guide lets people add the app themselves. The system
                // prompt would only cover it with a second dialog.
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
        }
    };
    #[cfg(feature = "mas")]
    {
        open_system_url(url)
    }
    #[cfg(not(feature = "mas"))]
    {
        if open_system_url(url).is_ok() {
            return Ok(());
        }
        Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|e| PlatformError::Permission(e.to_string()))?;
        Ok(())
    }
}

#[cfg(feature = "mas")]
pub fn set_smappservice_login_item(enabled: bool) -> PlatformResult<()> {
    autoreleasepool(|_| {
        let cls = AnyClass::get(c"SMAppService")
            .ok_or_else(|| PlatformError::Permission("SMAppService unavailable".into()))?;
        // SAFETY: `SMAppService.mainAppService` (`macos(13.0)`) matches `LSMinimumSystemVersion = 13.0`.
        unsafe {
            let svc: Retained<AnyObject> = msg_send![cls, mainAppService];
            let status: isize = msg_send![&svc, status];
            let mut err_ptr: *mut AnyObject = std::ptr::null_mut();
            let ok: bool = if enabled {
                // SMAppServiceStatusEnabled == 1
                if status == 1 {
                    return Ok(());
                }
                msg_send![&svc, registerAndReturnError: &mut err_ptr]
            } else {
                // SMAppServiceStatusNotRegistered == 0, SMAppServiceStatusNotFound == 3
                if status == 0 || status == 3 {
                    return Ok(());
                }
                msg_send![&svc, unregisterAndReturnError: &mut err_ptr]
            };
            if ok {
                Ok(())
            } else {
                let msg = if !err_ptr.is_null() {
                    let desc: Retained<NSString> = msg_send![err_ptr, localizedDescription];
                    desc.to_string()
                } else {
                    "SMAppService login item operation failed".into()
                };
                Err(PlatformError::Permission(msg))
            }
        }
    })
}

#[cfg(feature = "mas")]
pub fn is_smappservice_login_item_enabled() -> bool {
    autoreleasepool(|_| {
        let Some(cls) = AnyClass::get(c"SMAppService") else {
            return false;
        };
        // SAFETY: `mainAppService` and `status` are read-only macOS 13+ selectors on `SMAppService`.
        unsafe {
            let svc: Retained<AnyObject> = msg_send![cls, mainAppService];
            let status: isize = msg_send![&svc, status];
            // SMAppServiceStatusEnabled == 1
            status == 1
        }
    })
}

#[cfg(feature = "mas")]
const NSURL_BOOKMARK_CREATION_WITH_SECURITY_SCOPE: usize = 1 << 11;
#[cfg(feature = "mas")]
const NSURL_BOOKMARK_RESOLUTION_WITH_SECURITY_SCOPE: usize = 1 << 10;

#[cfg(feature = "mas")]
pub struct MacScopedDirectoryAccess {
    pub path: PathBuf,
    pub refreshed_bookmark: Option<String>,
    scoped_url: Retained<AnyObject>,
    accessing: bool,
}

#[cfg(feature = "mas")]
impl Drop for MacScopedDirectoryAccess {
    fn drop(&mut self) {
        if self.accessing {
            // SAFETY: Balances a `true` return from `startAccessingSecurityScopedResource`.
            unsafe {
                let _: () = msg_send![&self.scoped_url, stopAccessingSecurityScopedResource];
            }
            self.accessing = false;
        }
    }
}

#[cfg(feature = "mas")]
unsafe fn bookmark_hex_from_nsurl(url: &AnyObject) -> Option<String> {
    let mut err_ptr: *mut AnyObject = std::ptr::null_mut();
    let null_obj: *const AnyObject = std::ptr::null();
    // SAFETY: Caller supplies a valid `NSURL` instance; nil optional args are permitted by Foundation.
    let data: Option<Retained<NSData>> = unsafe {
        msg_send![
            url,
            bookmarkDataWithOptions: NSURL_BOOKMARK_CREATION_WITH_SECURITY_SCOPE,
            includingResourceValuesForKeys: null_obj,
            relativeToURL: null_obj,
            error: &mut err_ptr
        ]
    };
    let bytes = data?.to_vec();
    (!bytes.is_empty()).then(|| hex::encode(bytes))
}

#[cfg(feature = "mas")]
pub fn create_security_scoped_bookmark(dir: &Path) -> Option<String> {
    let path_str = dir.to_str()?;
    autoreleasepool(|_| {
        let url_cls = AnyClass::get(c"NSURL")?;
        let ns_path = NSString::from_str(path_str);
        // SAFETY: Standard Foundation `fileURLWithPath:isDirectory:` and security-scoped bookmark creation.
        unsafe {
            let url: Option<Retained<AnyObject>> =
                msg_send![url_cls, fileURLWithPath: &*ns_path, isDirectory: true];
            let url = url?;
            bookmark_hex_from_nsurl(&url)
        }
    })
}

#[cfg(feature = "mas")]
pub fn access_security_scoped_bookmark(
    fallback_dir: &Path,
    bookmark_hex: &str,
) -> Option<MacScopedDirectoryAccess> {
    let trimmed = bookmark_hex.trim();
    if trimmed.is_empty() {
        return None;
    }
    let raw = hex::decode(trimmed).ok()?;
    if raw.is_empty() {
        return None;
    }
    autoreleasepool(|_| {
        let url_cls = AnyClass::get(c"NSURL")?;
        let ns_data = NSData::with_bytes(&raw);
        let null_obj: *const AnyObject = std::ptr::null();
        let mut is_stale = Bool::NO;
        let mut err_ptr: *mut AnyObject = std::ptr::null_mut();
        // SAFETY: Standard Foundation `URLByResolvingBookmarkData:options:relativeToURL:bookmarkDataIsStale:error:`.
        unsafe {
            let url: Option<Retained<AnyObject>> = msg_send![
                url_cls,
                URLByResolvingBookmarkData: &*ns_data,
                options: NSURL_BOOKMARK_RESOLUTION_WITH_SECURITY_SCOPE,
                relativeToURL: null_obj,
                bookmarkDataIsStale: &mut is_stale,
                error: &mut err_ptr
            ];
            let url = url?;
            let accessing: bool = msg_send![&url, startAccessingSecurityScopedResource];
            let ns_path: Option<Retained<NSString>> = msg_send![&url, path];
            let resolved = PathBuf::from(ns_path?.to_string());
            let refreshed_bookmark = if is_stale.as_bool() && accessing {
                bookmark_hex_from_nsurl(&url)
            } else {
                None
            };
            let target = if fallback_dir.starts_with(&resolved) {
                fallback_dir.to_path_buf()
            } else {
                resolved
            };
            Some(MacScopedDirectoryAccess {
                path: target,
                refreshed_bookmark,
                scoped_url: url,
                accessing,
            })
        }
    })
}

#[cfg(feature = "mas")]
pub fn read_pasteboard_file_urls() -> Vec<PathBuf> {
    autoreleasepool(|_| {
        let (Some(pb_cls), Some(url_cls), Some(arr_cls)) = (
            AnyClass::get(c"NSPasteboard"),
            AnyClass::get(c"NSURL"),
            AnyClass::get(c"NSArray"),
        ) else {
            return Vec::new();
        };
        // SAFETY: Reading `NSURL` objects via `readObjectsForClasses:options:` instructs macOS
        // Powerbox (`pboard`) to extend sandbox read access for user-copied Finder files.
        unsafe {
            let pb: Retained<AnyObject> = msg_send![pb_cls, generalPasteboard];
            let url_cls_obj: *const AnyObject = (url_cls as *const AnyClass).cast();
            let classes: Retained<AnyObject> = msg_send![arr_cls, arrayWithObject: url_cls_obj];
            let null_opts: *const AnyObject = std::ptr::null();
            let objects: Option<Retained<NSArray<AnyObject>>> =
                msg_send![&pb, readObjectsForClasses: &*classes, options: null_opts];
            let Some(urls) = objects else {
                return Vec::new();
            };
            let mut paths = Vec::new();
            for obj in urls.iter() {
                let is_file: bool = msg_send![&*obj, isFileURL];
                if !is_file {
                    continue;
                }
                let ns_path: Option<Retained<NSString>> = msg_send![&*obj, path];
                if let Some(p) = ns_path {
                    let s = p.to_string();
                    if !s.is_empty() {
                        paths.push(PathBuf::from(s));
                    }
                }
            }
            paths
        }
    })
}

#[cfg(feature = "mas")]
pub fn hit_test_ui_element(
    _pos: LogicalPoint,
    _target_pid: Option<u32>,
    _exclude_pid: u32,
) -> Option<DetectedElement> {
    None
}

#[cfg(not(feature = "mas"))]
unsafe fn ax_geometry(element: *const c_void) -> Option<CGRect> {
    // SAFETY: caller keeps the AX element alive. Release both copied attributes.
    unsafe {
        let pos_key = CFString::from_str("AXPosition");
        let size_key = CFString::from_str("AXSize");

        let mut pos_val: *const c_void = std::ptr::null();
        let mut size_val: *const c_void = std::ptr::null();

        let pos_ok = AXUIElementCopyAttributeValue(
            element,
            (&*pos_key as *const CFString).cast(),
            &mut pos_val,
        ) == 0
            && !pos_val.is_null();
        let size_ok = AXUIElementCopyAttributeValue(
            element,
            (&*size_key as *const CFString).cast(),
            &mut size_val,
        ) == 0
            && !size_val.is_null();

        let mut cg_pt = CGPoint::new(0.0, 0.0);
        let mut cg_sz = CGSize::new(0.0, 0.0);
        let valid_geom = pos_ok
            && size_ok
            && AXValueGetValue(
                pos_val,
                K_AX_VALUE_CGPOINT_TYPE,
                (&mut cg_pt as *mut CGPoint).cast(),
            )
            && AXValueGetValue(
                size_val,
                K_AX_VALUE_CGSIZE_TYPE,
                (&mut cg_sz as *mut CGSize).cast(),
            );

        if !pos_val.is_null() {
            CFRelease(pos_val);
        }
        if !size_val.is_null() {
            CFRelease(size_val);
        }
        valid_geom.then_some(CGRect {
            origin: cg_pt,
            size: cg_sz,
        })
    }
}

#[cfg(not(feature = "mas"))]
fn dock_list_bounds(pid: i32, screen: CGRect) -> Option<CGRect> {
    // SAFETY: the array owns its first child until the geometry has been copied.
    // Limit IPC on the capture worker when the Dock isn't responding.
    unsafe {
        if !AXIsProcessTrusted() {
            return None;
        }
        let app = AXUIElementCreateApplication(pid);
        if app.is_null() {
            return None;
        }
        let mut children = std::ptr::null();
        let key = CFString::from_str("AXChildren");
        let ok = AXUIElementSetMessagingTimeout(app, 0.025) == 0
            && AXUIElementCopyAttributeValue(app, (&*key as *const CFString).cast(), &mut children)
                == 0;
        let children = children.cast::<objc2_core_foundation::CFArray>();
        CFRelease(app);
        if children.is_null() {
            return None;
        }
        let rect = if ok && (*children).count() > 0 {
            let list = (*children).value_at_index(0);
            if !list.is_null() && AXUIElementSetMessagingTimeout(list, 0.005) == 0 {
                ax_geometry(list)
            } else {
                None
            }
        } else {
            None
        };
        CFRelease(children.cast());
        rect.filter(|r| {
            r.size.width >= 16.
                && r.size.height >= 16.
                && r.size != screen.size
                && r.origin.x >= screen.origin.x
                && r.origin.y >= screen.origin.y
                && r.origin.x + r.size.width <= screen.origin.x + screen.size.width
                && r.origin.y + r.size.height <= screen.origin.y + screen.size.height
        })
    }
}

/// Hit-test the deepest UI control (button, text field, toolbar, card, etc.) under `pos`
/// using macOS Accessibility (`AXUIElementCopyElementAtPosition`).
/// Queries `target_pid` directly via `AXUIElementCreateApplication` when provided so PinPaste's
/// own fullscreen `NS_SCREEN_SAVER_WINDOW_LEVEL` snip overlay never intercepts the hit test.
/// Returns `None` instantly if Accessibility permission is not granted.
#[cfg(not(feature = "mas"))]
pub fn hit_test_ui_element(
    pos: LogicalPoint,
    target_pid: Option<u32>,
    exclude_pid: u32,
) -> Option<DetectedElement> {
    // SAFETY: AXIsProcessTrusted is a pure read-only permission query.
    if !unsafe { AXIsProcessTrusted() } {
        return None;
    }

    if let Some(pid) = target_pid
        && (pid == 0 || pid == exclude_pid)
    {
        return None;
    }

    // SAFETY: All CF/AX retained objects are released before returning.
    unsafe {
        let root_ax = match target_pid {
            Some(pid) => AXUIElementCreateApplication(pid as i32),
            None => AXUIElementCreateSystemWide(),
        };
        if root_ax.is_null() {
            return None;
        }

        let mut element: *const c_void = std::ptr::null();
        let err = AXUIElementCopyElementAtPosition(root_ax, pos.x, pos.y, &mut element);
        CFRelease(root_ax);
        if err != 0 || element.is_null() {
            return None;
        }

        let mut pid: i32 = 0;
        if AXUIElementGetPid(element, &mut pid) == 0 && pid as u32 == exclude_pid {
            CFRelease(element);
            return None;
        }

        let geometry = ax_geometry(element);
        let role_key = CFString::from_str("AXRole");
        let mut role_val: *const c_void = std::ptr::null();
        let role = if AXUIElementCopyAttributeValue(
            element,
            (&*role_key as *const CFString).cast(),
            &mut role_val,
        ) == 0
            && !role_val.is_null()
        {
            let s = (*(role_val as *const CFString)).to_string();
            CFRelease(role_val);
            s
        } else {
            "AXElement".to_string()
        };

        CFRelease(element);

        let CGRect {
            origin: cg_pt,
            size: cg_sz,
        } = geometry?;
        if cg_sz.width < 12.0
            || cg_sz.height < 12.0
            || matches!(role.as_str(), "AXApplication" | "AXMenuBar" | "AXWindow")
        {
            return None;
        }

        let center = CGPoint {
            x: cg_pt.x + cg_sz.width * 0.5,
            y: cg_pt.y + cg_sz.height * 0.5,
        };
        let display_id = display_id_at_cg_point(center);

        Some(DetectedElement {
            bounds_logical: LogicalRect::new(
                cg_pt.x as f32,
                cg_pt.y as f32,
                cg_sz.width as f32,
                cg_sz.height as f32,
            ),
            display_id: DisplayId(display_id as u64),
            z_order: -1,
            kind: DetectedKind::UiControl { role },
        })
    }
}

/// Offline Apple Vision OCR (`VNRecognizeTextRequest`) supporting Simplified/Traditional Chinese
/// and English with zero external models and Neural Engine acceleration.
pub fn recognize_text_png(png_bytes: &[u8]) -> PlatformResult<String> {
    if png_bytes.is_empty() {
        return Ok(String::new());
    }

    autoreleasepool(|_| {
        let req_cls = AnyClass::get(c"VNRecognizeTextRequest").ok_or_else(|| {
            PlatformError::Capture("Vision.framework VNRecognizeTextRequest unavailable".into())
        })?;
        let handler_cls = AnyClass::get(c"VNImageRequestHandler").ok_or_else(|| {
            PlatformError::Capture("Vision.framework VNImageRequestHandler unavailable".into())
        })?;

        let data = NSData::with_bytes(png_bytes);
        let options = NSDictionary::<NSString, AnyObject>::new();
        let langs = NSArray::from_retained_slice(&[
            NSString::from_str("zh-Hans"),
            NSString::from_str("zh-Hant"),
            NSString::from_str("ja-JP"),
            NSString::from_str("en-US"),
        ]);

        // SAFETY: All Vision Objective-C selectors match Apple SDK Vision.framework headers.
        unsafe {
            let req_alloc: *mut AnyObject = msg_send![req_cls, alloc];
            let req_raw: *mut AnyObject = msg_send![req_alloc, init];
            let req = Retained::from_raw(req_raw).ok_or_else(|| {
                PlatformError::Capture("VNRecognizeTextRequest init returned null".into())
            })?;
            // VNRequestTextRecognitionLevelAccurate = 0
            let _: () = msg_send![&req, setRecognitionLevel: 0isize];
            let _: () = msg_send![&req, setUsesLanguageCorrection: true];
            let _: () = msg_send![&req, setAutomaticallyDetectsLanguage: true];
            let _: () = msg_send![&req, setRecognitionLanguages: &*langs];

            let handler_alloc: *mut AnyObject = msg_send![handler_cls, alloc];
            let handler_raw: *mut AnyObject =
                msg_send![handler_alloc, initWithData: &*data, options: &*options];
            let handler = Retained::from_raw(handler_raw).ok_or_else(|| {
                PlatformError::Capture("VNImageRequestHandler initWithData returned null".into())
            })?;

            let requests = NSArray::from_retained_slice(std::slice::from_ref(&req));
            let mut err_ptr: *mut AnyObject = std::ptr::null_mut();
            let ok: bool = msg_send![&handler, performRequests: &*requests, error: &mut err_ptr];
            if !ok {
                let err_msg = if !err_ptr.is_null() {
                    let desc: Retained<NSString> = msg_send![err_ptr, localizedDescription];
                    desc.to_string()
                } else {
                    "Vision performRequests failed".into()
                };
                return Err(PlatformError::Capture(err_msg));
            }

            let results: Option<Retained<NSArray<AnyObject>>> = msg_send![&req, results];
            let Some(observations) = results else {
                return Ok(String::new());
            };

            let mut lines = Vec::new();
            for obs in observations.iter() {
                let candidates: Retained<NSArray<AnyObject>> =
                    msg_send![&*obs, topCandidates: 1usize];
                if let Some(best) = candidates.firstObject() {
                    let s: Retained<NSString> = msg_send![&*best, string];
                    let text = s.to_string();
                    if !text.trim().is_empty() {
                        lines.push(text);
                    }
                }
            }
            Ok(lines.join("\n"))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cg_and_appkit_rect_roundtrip_matches_stacked_displays() {
        let rect = LogicalRect::new(960.0, 2160.0, 320.0, 240.0);
        let appkit = cg_rect_to_appkit_rect(rect);
        let back = appkit_rect_to_cg_rect(appkit);
        assert!((back.x - rect.x).abs() < 1e-3);
        assert!((back.y - rect.y).abs() < 1e-3);
        assert!((back.width - rect.width).abs() < 1e-3);
        assert!((back.height - rect.height).abs() < 1e-3);
    }

    #[test]
    fn snapshot_keeps_preferences_and_pins_but_skips_capture_ui() {
        let own = 42;
        assert!(selectable_window_layer(0, own, own));
        assert!(selectable_window_layer(0, 101, own));
        assert!(selectable_window_layer(3, 101, own));
        assert!(selectable_window_layer(8, 101, own));
        assert!(selectable_window_layer(
            NS_FLOATING_WINDOW_LEVEL as i32,
            own,
            own
        ));
        assert!(!selectable_window_layer(
            NS_TOAST_WINDOW_LEVEL as i32,
            own,
            own
        ));
        assert!(!selectable_window_layer(
            NS_SCREEN_SAVER_WINDOW_LEVEL as i32,
            own,
            own
        ));
        for layer in [19, 20, 24, 25, 26, 101] {
            assert!(selectable_window_layer(layer, 101, own));
        }
        assert!(!selectable_window_layer(1000, 101, own));
    }

    #[cfg(not(feature = "mas"))]
    #[test]
    #[ignore = "requires Accessibility access and visible Dock and menu bar"]
    fn live_system_snap_targets() {
        let own = std::process::id();
        let mut samples = Vec::new();
        for _ in 0..10 {
            let start = std::time::Instant::now();
            let windows = snapshot_windows(own, true).unwrap();
            samples.push(start.elapsed());
            for (title, role) in [("Dock", "AXDockItem"), ("Menubar", "AXMenuBarItem")] {
                assert!(windows.iter().any(|w| {
                    let DetectedKind::Window {pid, title: name} = &w.kind else { return false };
                    if name != title {return false;}
                    let b = w.bounds_logical;
                    let point = LogicalPoint::new(b.x + 22., b.y + b.height/2.);
                    hit_test_ui_element(point, Some(*pid), own).is_some_and(|hit| {
                        matches!(hit.kind, DetectedKind::UiControl {role: ref actual} if actual == role)
                            && hit.bounds_logical.contains(point)
                    })
                }), "missing {role}");
            }
        }
        println!("window snapshot durations: {samples:?}");
    }

    #[test]
    fn lists_visible_windows_fast_and_sorted() {
        let start = std::time::Instant::now();
        let windows = list_visible_windows(std::process::id()).unwrap();
        let elapsed = start.elapsed();
        assert!(
            elapsed.as_millis() < 200,
            "window inspection too slow: {elapsed:?}"
        );
        for (idx, win) in windows.iter().enumerate() {
            assert_eq!(win.z_order, idx as i32);
        }
    }

    #[test]
    fn reads_valid_local_utc_offset() {
        let offset = local_utc_offset_secs();
        assert!(
            (-43_200..=50_400).contains(&offset),
            "unexpected timezone offset: {offset}"
        );
    }

    #[test]
    fn vision_ocr_handles_valid_png_without_error() {
        // Minimal valid 16x16 white PNG: Vision runs full inference and returns empty text cleanly.
        let png = [
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x00, 0x10, 0x08, 0x02, 0x00, 0x00,
            0x00, 0x90, 0x91, 0x68, 0x36, 0x00, 0x00, 0x00, 0x14, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0xF8, 0x4F, 0x22, 0x60, 0x18, 0xD5, 0x30, 0xAA, 0x61, 0xF8, 0x6A, 0x00,
            0x00, 0xAF, 0xAD, 0xFD, 0x1F, 0xBD, 0x3C, 0x47, 0xF1, 0x00, 0x00, 0x00, 0x00, 0x49,
            0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let res = recognize_text_png(&png).expect("Vision OCR should succeed on 16x16 PNG");
        assert!(res.is_empty());
    }

    #[cfg(feature = "mas")]
    #[test]
    fn mas_build_disables_accessibility_and_roundtrips_directory_bookmark() {
        assert_eq!(
            check_permission(PermissionKind::Accessibility),
            PermissionState::NotRequired
        );
        assert!(hit_test_ui_element(LogicalPoint::new(10.0, 10.0), None, 0).is_none());

        let tmp = std::env::temp_dir().join(format!("pinpaste_mas_bm_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        if let Some(bm) = create_security_scoped_bookmark(&tmp) {
            let access = access_security_scoped_bookmark(&tmp, &bm)
                .expect("valid directory bookmark should resolve");
            assert!(access.path.exists());
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
