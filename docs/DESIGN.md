# PinPaste Architecture

PinPaste is a lightweight, fully local, cross-platform screenshot, annotation, and always-on-top pin utility written in **Rust** and **GPUI (`0.3.x`)**.

---

## 1. Design Goals & Key Decisions

- **Performance**: `< 50 MB` idle RSS with zero open windows; `< 100 ms` from global hotkey trigger to interactive frozen capture overlay.
- **Platform Priority**: First-class Windows and macOS support; best-effort Linux (X11 / Wayland).
- **Architectural Choices**:
  1. **Per-Display Frozen Overlays**: Each connected monitor receives its own frameless fullscreen overlay window sharing a single reactive `Entity<SnipSession>`. This avoids macOS Spaces clipping and mixed-DPI scaling artifacts on Windows.
  2. **Hybrid Live + Offscreen Rendering**: GPUI GPU canvases (`canvas` / `PathBuilder`) handle 60/120fps live annotation previews, while `pinpaste-render` (`tiny-skia` + `resvg` + `image`) performs pixel-accurate 1:1 HiDPI offscreen compositing, mosaic/blur filtering, and encoding.
  3. **Zero-Polling Event Bridge**: Global hotkeys (`global-hotkey`) and system tray callbacks (`tray-icon`) forward OS events from dedicated lightweight threads through an unbounded `async_channel` directly into GPUI's foreground executor.
  4. **Lightweight Rich HTML Pins**: Clipboard HTML is parsed into a compact rich-text AST and rendered natively in GPUI without embedding a WebView.
  5. **Memory Discipline**: Raw fullscreen BGRA frames drop immediately on snip exit; history entries compress to PNG on disk behind an LRU index; pin state and per-tool annotation presets persist atomically to TOML.

---

## 2. Cargo Workspace Layout

```text
apps/pinpaste
  ├── pinpaste-ui ──► pinpaste-core
  │       ├──► pinpaste-render ──► pinpaste-core
  │       └──► pinpaste-platform ──► pinpaste-core
  └── pinpaste-platform / pinpaste-render / pinpaste-core
```

- `crates/pinpaste-core`: Pure Rust domain models (logical/physical geometry, snip state machine, vector annotations & undo/redo command stack, pin transforms & backup manifest, lightweight HTML AST, config, and extensible BCP-47 i18n with English fallback). Zero GUI or OS FFI dependencies.
- `crates/pinpaste-platform`: Platform traits (`ScreenCapturer`, `WindowInspector`, `WindowExtender`, `GlobalHotkeyService`, `SystemTrayService`, `ClipboardService`, `PermissionManager`, `OcrEngine`, `autostart`) with native macOS, Windows, and Linux implementations.
- `crates/pinpaste-render`: 1:1 HiDPI offscreen compositor (`OffscreenCompositor`), mosaic & Gaussian blur filters, magnifier sampling, and PNG/JPEG/WebP codecs.
- `crates/pinpaste-ui`: The sole crate depending on `gpui` / `gpui_platform`, isolating pre-1.0 GPUI APIs in `gpui_compat.rs` and organizing `AppServices`/`AppStore` globals, snip overlays, floating pins, Photoshop-style numeric scrubbers, context menus, toasts, and Preferences.
- `apps/pinpaste`: Thin binary entrypoint handling single-instance locking, tracing initialization, and app bootstrap.

---

## 3. Platform Mapping

| Capability | Windows | macOS | Linux |
| :--- | :--- | :--- | :--- |
| Screen Capture | DXGI / WGC / `xcap` | ScreenCaptureKit / `xcap` | X11 (`xcap`) / Wayland Portal |
| Window & UI Inspection | `EnumWindows` + `DwmGetWindowAttribute` + UIA | `CGWindowListCopyWindowInfo` + async `AXUIElement` | X11 EWMH / Wayland fallback |
| Overlays & Floating Pins | `WS_EX_TOPMOST \| WS_EX_TOOLWINDOW` + Per-Monitor V2 | `NSScreenSaverWindowLevel` + `FullScreenAuxiliary` | X11 `_NET_WM_STATE_ABOVE` / Wayland LayerShell |
| Click-Through & Opacity | `WS_EX_LAYERED \| WS_EX_TRANSPARENT` | `setIgnoresMouseEvents` + `setAlphaValue` | X11 `XShape` / compositor-dependent |
| Background Tray Agent | Hidden owner window | `LSUIElement=true` + `NSApplicationActivationPolicy::Accessory` | StatusNotifierItem |
| Offline OCR | Extensible `OcrEngine` trait | Native Apple Vision (`VNRecognizeTextRequest`) | Extensible `OcrEngine` trait |
