//! Inno Setup installations only. WinSparkle runs its UI on its own thread.
//! Keep the application's scheduler, activity gate and signed installer handoff.
use super::*;
use async_channel::{Receiver, Sender};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use libloading::os::windows::{
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library,
};
use std::{
    ffi::{CString, OsString},
    fs::File,
    os::windows::ffi::OsStringExt,
    sync::OnceLock,
};

type Action = unsafe extern "C" fn();
type Installer = extern "C" fn(*const u16) -> i32;
struct Api {
    _library: Library,
    check: Action,
    install: Action,
    cleanup: Action,
    files: Sender<File>,
}
static API: OnceLock<Api> = OnceLock::new();

extern "C" fn downloaded(path: *const u16) -> i32 {
    fn copy(path: *const u16) -> Result<()> {
        use std::io::{Seek, SeekFrom};
        ensure!(!path.is_null(), "missing WinSparkle download");
        // SAFETY: WinSparkle passes a NUL-terminated UTF-16 path valid during this callback.
        let path = unsafe {
            let len = (0..32768)
                .find(|&n| *path.add(n) == 0)
                .context("invalid installer path")?;
            OsString::from_wide(std::slice::from_raw_parts(path, len))
        };
        let mut source = File::open(path)?.take(MAX_SIZE + 1);
        // WinSparkle owns the original file and can delete it immediately upon return.
        let mut staged = tempfile::tempfile()?;
        ensure!(
            (1..=MAX_SIZE).contains(&std::io::copy(&mut source, &mut staged)?),
            "invalid installer size"
        );
        staged.seek(SeekFrom::Start(0))?;
        API.get()
            .context("missing WinSparkle")?
            .files
            .try_send(staged)?;
        Ok(())
    }
    // Never return 0, which asks WinSparkle to launch the installer itself.
    match std::panic::catch_unwind(|| copy(path)) {
        Ok(Ok(())) => 1,
        _ => -1,
    }
}

pub fn start() -> Result<Receiver<File>> {
    ensure!(
        Channel::detect() == Channel::WindowsInstaller,
        "not an installer build"
    );
    let dll = std::env::current_exe()?.with_file_name("WinSparkle.dll");
    let cpu = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x64"
    };
    let feed = CString::new(format!(
        "https://github.com/leaker/pinpaste/releases/latest/download/appcast-windows-{cpu}.xml"
    ))?;
    let key =
        CString::new(STANDARD.encode(hex::decode(include_str!("../update-public.hex").trim())?))?;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let name = wide("PinPaste");
    let version = wide(env!("CARGO_PKG_VERSION"));
    let (files, rx) = async_channel::bounded(1);
    // SAFETY: Resolve the v0.9.4 C ABI from the pinned installer DLL only. Its
    // configuration functions copy their inputs. The library lives until exit.
    unsafe {
        let lib = Library::load_with_flags(
            dll,
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )?;
        let init = *lib.get::<Action>(b"win_sparkle_init")?;
        let check = *lib.get::<Action>(b"win_sparkle_check_update_with_ui")?;
        let install = *lib.get::<Action>(b"win_sparkle_check_update_with_ui_and_install")?;
        let cleanup = *lib.get::<Action>(b"win_sparkle_cleanup")?;
        let details = *lib.get::<unsafe extern "C" fn(*const u16, *const u16, *const u16)>(
            b"win_sparkle_set_app_details",
        )?;
        let set_key = *lib.get::<unsafe extern "C" fn(*const std::ffi::c_char) -> i32>(
            b"win_sparkle_set_eddsa_public_key",
        )?;
        let url = *lib
            .get::<unsafe extern "C" fn(*const std::ffi::c_char)>(b"win_sparkle_set_appcast_url")?;
        let automatic =
            *lib.get::<unsafe extern "C" fn(i32)>(b"win_sparkle_set_automatic_check_for_updates")?;
        let handler = *lib.get::<unsafe extern "C" fn(Installer)>(
            b"win_sparkle_set_user_run_installer_callback",
        )?;
        details(name.as_ptr(), name.as_ptr(), version.as_ptr());
        ensure!(
            set_key(key.as_ptr()) == 1,
            "WinSparkle rejected the public key"
        );
        url(feed.as_ptr());
        automatic(0);
        handler(downloaded);
        ensure!(
            API.set(Api {
                _library: lib,
                check,
                install,
                cleanup,
                files
            })
            .is_ok(),
            "already initialized"
        );
        init();
    }
    Ok(rx)
}

pub fn show(install: bool) -> bool {
    let Some(api) = API.get() else { return false };
    // SAFETY: The module remains loaded and is called from the application thread.
    unsafe {
        if install {
            (api.install)()
        } else {
            (api.check)()
        }
    }
    true
}

pub fn cleanup() {
    if let Some(api) = API.get() {
        // SAFETY: Called once by the GPUI quit observer before process shutdown.
        unsafe { (api.cleanup)() }
    }
}
