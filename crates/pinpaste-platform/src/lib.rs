pub mod autostart;
pub mod capture;
pub mod clipboard;
pub mod hotkey;
pub mod inspector;
pub mod ocr;
pub mod permission;
pub mod tray;
pub mod updates;
pub mod window_ext;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(target_os = "windows")]
pub mod windows;

#[cfg(target_os = "linux")]
pub mod linux;

use std::sync::Arc;

use pinpaste_core::geometry::LogicalPoint;
use thiserror::Error;

use crate::capture::{ScreenCapturer, XcapScreenCapturer};
use crate::clipboard::{ClipboardRsService, ClipboardService};
use crate::hotkey::HotkeyAction;
use crate::inspector::{NativeWindowInspector, WindowInspector};
use crate::ocr::{NativeOcrService, OcrService};
use crate::permission::{DefaultPermissionManager, PermissionManager};
use crate::tray::TrayAction;
use crate::window_ext::{DefaultWindowExtender, WindowExtender};

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("screen capture failed: {0}")]
    Capture(String),
    #[error("window inspection failed: {0}")]
    Inspector(String),
    #[error("window handle operation failed: {0}")]
    WindowHandle(String),
    #[error("clipboard operation failed: {0}")]
    Clipboard(String),
    #[error("hotkey error: {0}")]
    Hotkey(String),
    #[error("tray error: {0}")]
    Tray(String),
    #[error("permission error: {0}")]
    Permission(String),
    #[error("unsupported on this platform: {0}")]
    Unsupported(&'static str),
}

pub type PlatformResult<T> = Result<T, PlatformError>;

/// Unified low-latency system events bridged from OS callbacks directly into GPUI's async loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemEvent {
    Hotkey(HotkeyAction),
    Tray(TrayAction),
}

/// Collection of thread-safe platform services injected into GPUI's global AppServices.
pub struct PlatformBundle {
    pub capturer: Arc<dyn ScreenCapturer>,
    pub inspector: Arc<dyn WindowInspector>,
    pub window_ext: Arc<dyn WindowExtender>,
    pub clipboard: Arc<dyn ClipboardService>,
    pub permissions: Arc<dyn PermissionManager>,
    pub ocr: Arc<dyn OcrService>,
}

impl PlatformBundle {
    pub fn default_native() -> Self {
        Self {
            capturer: Arc::new(XcapScreenCapturer::new()),
            inspector: Arc::new(NativeWindowInspector::new()),
            window_ext: Arc::new(DefaultWindowExtender),
            clipboard: Arc::new(ClipboardRsService::new()),
            permissions: Arc::new(DefaultPermissionManager),
            ocr: Arc::new(NativeOcrService::new()),
        }
    }

    /// Return the live global cursor position in logical top-left desktop coordinates.
    pub fn cursor_position(&self) -> Option<LogicalPoint> {
        #[cfg(target_os = "macos")]
        {
            macos::cursor_position()
        }
        #[cfg(target_os = "windows")]
        {
            windows::cursor_position()
        }
        #[cfg(target_os = "linux")]
        {
            linux::cursor_position()
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            None
        }
    }
}

/// Return the local timezone offset in seconds east of UTC (e.g. `+28800` for UTC+8).
pub fn local_utc_offset_secs() -> i64 {
    #[cfg(target_os = "macos")]
    {
        macos::local_utc_offset_secs()
    }
    #[cfg(target_os = "windows")]
    {
        windows::local_utc_offset_secs()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        0
    }
}

/// Detect whether the host operating system is currently using a dark appearance.
pub fn system_prefers_dark_mode() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::system_prefers_dark_mode()
    }
    #[cfg(target_os = "windows")]
    {
        windows::system_prefers_dark_mode()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        true
    }
}

/// Return the host OS preferred UI locale tag (e.g. `"zh-Hans-CN"`, `"ja-JP"`, `"en-US"`),
/// falling back to `LC_ALL` / `LANG` when unavailable.
pub fn preferred_system_locale() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(tag) = macos::preferred_system_locale() {
            return Some(tag);
        }
    }
    std::env::var("LC_ALL")
        .or_else(|_| std::env::var("LANG"))
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// Configure OS-level background/tray agent policy early during application startup.
pub fn configure_background_agent_policy() {
    #[cfg(target_os = "macos")]
    macos::configure_accessory_policy();

    #[cfg(target_os = "windows")]
    windows::configure_dpi_awareness();
}

/// Apply sandbox policy to every Mac App Store build, even without launch environment hints.
pub fn is_mas_sandbox() -> bool {
    cfg!(all(target_os = "macos", feature = "mas"))
}

/// Create a persistent security-scoped bookmark (hex-encoded) for a user-selected directory
/// in Mac App Store builds. Returns `None` on non-MAS builds.
pub fn create_directory_bookmark(dir: &std::path::Path) -> Option<String> {
    #[cfg(all(target_os = "macos", feature = "mas"))]
    {
        macos::create_security_scoped_bookmark(dir)
    }
    #[cfg(not(all(target_os = "macos", feature = "mas")))]
    {
        let _ = dir;
        None
    }
}

/// RAII guard keeping a resolved macOS Security-Scoped Bookmark active while reading/writing
/// inside a user-authorized directory.
pub struct ScopedDirectoryAccess {
    path: std::path::PathBuf,
    refreshed_bookmark: Option<String>,
    #[cfg(all(target_os = "macos", feature = "mas"))]
    _inner: macos::MacScopedDirectoryAccess,
}

impl ScopedDirectoryAccess {
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub fn refreshed_bookmark(&self) -> Option<&str> {
        self.refreshed_bookmark.as_deref()
    }
}

/// Resolve and activate a previously persisted security-scoped directory bookmark.
pub fn access_bookmarked_directory(
    fallback_dir: &std::path::Path,
    bookmark_hex: &str,
) -> Option<ScopedDirectoryAccess> {
    #[cfg(all(target_os = "macos", feature = "mas"))]
    {
        let inner = macos::access_security_scoped_bookmark(fallback_dir, bookmark_hex)?;
        Some(ScopedDirectoryAccess {
            path: inner.path.clone(),
            refreshed_bookmark: inner.refreshed_bookmark.clone(),
            _inner: inner,
        })
    }
    #[cfg(not(all(target_os = "macos", feature = "mas")))]
    {
        let _ = (fallback_dir, bookmark_hex);
        None
    }
}
