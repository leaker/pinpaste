//! Main-thread bridge for Developer ID bundles. The signed bridge and Sparkle
//! framework live next to each other in Contents/Frameworks, never in the MAS app.
use anyhow::{Context, Result, ensure};
use async_channel::{Receiver, Sender};
use objc2_foundation::MainThreadMarker;
use std::{
    cell::OnceCell,
    ffi::{CStr, CString, c_char},
};

type Notify = extern "C" fn(i32, *const c_char);
type Bridge = unsafe extern "C" fn(i32, i32, Notify) -> i32;
thread_local! {
    static EVENTS: OnceCell<Sender<Event>> = const { OnceCell::new() };
    static API: OnceCell<Bridge> = const { OnceCell::new() };
}

pub enum Event {
    Available(String),
    Ready(String),
    Manual,
    Clear,
    Installed,
    Failed,
}

extern "C" fn notify(code: i32, version: *const c_char) {
    let text = || {
        if version.is_null() {
            return String::new();
        }
        // SAFETY: The bridge supplies a borrowed UTF-8 string valid for this call.
        unsafe { CStr::from_ptr(version) }
            .to_string_lossy()
            .into_owned()
    };
    let event = match code {
        1 => Event::Available(text()),
        2 => Event::Ready(text()),
        3 => Event::Manual,
        4 => Event::Clear,
        5 => Event::Installed,
        _ => Event::Failed,
    };
    // Never re-enter GPUI from an AppKit callback.
    let _ = EVENTS.try_with(|slot| {
        if let Some(tx) = slot.get() {
            let _ = tx.try_send(event);
        }
    });
}

pub fn start(check: bool, install: bool) -> Result<Receiver<Event>> {
    ensure!(
        MainThreadMarker::new().is_some(),
        "Sparkle requires the main thread"
    );
    let exe = std::env::current_exe()?;
    let app = exe
        .ancestors()
        .nth(3)
        .context("missing application bundle")?;
    ensure!(
        app.extension().is_some_and(|x| x == "app")
            && exe == app.join("Contents/MacOS/pinpaste")
            && !app.join("Contents/Resources/store-managed").exists(),
        "not a direct app"
    );
    let path = CString::new(
        app.join("Contents/Frameworks/PinPasteUpdater.dylib")
            .as_os_str()
            .as_encoded_bytes(),
    )?;
    // SAFETY: Load only the app's own bridge. The handle intentionally lives for
    // the process lifetime because AppKit retains its Objective-C classes.
    let api: Bridge = unsafe {
        let handle = libc::dlopen(path.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        ensure!(!handle.is_null(), "could not load bundled Sparkle bridge");
        let entry = libc::dlsym(handle, c"pinpaste_sparkle".as_ptr());
        ensure!(!entry.is_null(), "missing Sparkle entry point");
        std::mem::transmute::<*mut libc::c_void, Bridge>(entry)
    };
    let (tx, rx) = async_channel::unbounded();
    ensure!(
        EVENTS.with(|slot| slot.set(tx).is_ok()),
        "updater already started"
    );
    // SAFETY: The function signature matches packaging/macos/sparkle.m.
    ensure!(
        unsafe { api(0, flags(check, install), notify) } != 0,
        "Sparkle failed to start"
    );
    API.with(|slot| {
        let _ = slot.set(api);
    });
    Ok(rx)
}

fn flags(check: bool, install: bool) -> i32 {
    i32::from(check) | (i32::from(install) << 1)
}
fn invoke(command: i32, flags: i32) -> bool {
    API.with(|slot| {
        slot.get().is_some_and(|api| {
            // SAFETY: Only the initializing main thread has a live bridge.
            unsafe { api(command, flags, notify) != 0 }
        })
    })
}
pub fn configure(check: bool, install: bool) {
    invoke(1, flags(check, install));
}
pub fn check() {
    invoke(2, 0);
}
pub fn resume() -> bool {
    invoke(3, 0)
}
