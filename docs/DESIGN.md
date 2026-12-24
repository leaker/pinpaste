# PinPaste Architecture

PinPaste is a lightweight, fully local, cross-platform screenshot, annotation, and always-on-top pin utility written in **Rust** and **GPUI (`0.3.x`)**.

---

## 1. Design Goals & Key Decisions

- **Performance**: `< 50 MB` idle RSS with zero open windows; `< 100 ms` from global hotkey trigger to interactive frozen capture overlay.
- **Platform Priority**: First-class Windows and macOS support; best-effort Linux (X11 / Wayland).
- **Architectural Choices**:
  1. **Per-Display Frozen Overlays**: Each connected monitor receives its own frameless fullscreen overlay window sharing a single reactive `Entity<SnipSession>`. This avoids macOS Spaces clipping and mixed-DPI scaling artifacts on Windows.
  2. **Hybrid Live + Offscreen Rendering**: GPUI canvases draw live vector previews. The offscreen renderer composites at output scale and encodes the result. Text and path edges can differ between renderers. Mosaic and blur are drawn by the same code for both and match to the pixel.
  3. **Redactions That Cannot Be Undone**: Mosaic and blur never read the pixels they cover. Their colors spread inward from what is visible around the edge, and their pattern depends only on the position. Changing what lies underneath leaves the output the same byte for byte, which the tests check. Users can bring the old filters back for decoration. A redaction follows the setting of the moment in which it was drawn or replayed from the history. In a picture with both kinds, all of them hide what they cover.
  4. **Zero-Polling Event Bridge**: Global hotkeys (`global-hotkey`) and system tray callbacks (`tray-icon`) forward OS events from dedicated lightweight threads through an unbounded `async_channel` directly into GPUI's foreground executor.
  5. **Lightweight Rich HTML Pins**: Clipboard HTML is parsed into a compact rich-text AST and rendered natively in GPUI without embedding a WebView.
  6. **Memory Discipline**: Export keeps the source frames alive until compositing finishes. A bounded chronological index references PNG files. History navigation reapplies the saved selection and editable annotations to the current capture. It does not restore the old desktop pixels.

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
- `crates/pinpaste-render`: 1:1 HiDPI offscreen compositor (`OffscreenCompositor`), mosaic and blur for exports and the live preview (`redaction`), magnifier sampling, and PNG/JPEG/WebP codecs.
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

---

## 4. Drawing and persistence regression checks

Run `just ci` first. It replaces what lies under every kind of redaction and expects the
same picture byte for byte, and it compares a canvas after hundreds of random edits with a
new one. To see how long a frame takes while drawing mosaic and blur on a 4K screen, run
`cargo test --release -p pinpaste-render redaction:: -- --nocapture`.

On macOS with screen recording access, run the following in a clean desktop session.

```sh
PINPASTE_E2E_ISOLATED_CLIPBOARD=1 PINPASTE_E2E_FRAME_TIMINGS=1 just e2e
just visual-audit
```

- The isolated clipboard keeps the system clipboard intact. GPUI receives injected events, bypassing system hotkey registration and hardware event delivery. Frame timings measure intervals between GPUI callbacks. Record display scale and refresh rate when comparing runs.
- On a primary display at least 3,100 logical pixels wide, the input check compares all 1,602 coordinates per stroke. It injects 100 extra hover events that must never become stroke points. Narrower displays allow distance-based point filtering.
- The visual audit captures desktop content under `/tmp/pinpaste_visual_audit/`. Inspect the two `18` images at the same scale and remove private captures after review. The automated comparison checks dimensions and one foreground overlap. Inspect text edges and filter boundaries separately, particularly across monitors with different scales.
- A valid index must be written before removing evicted images. Only delete files explicitly referenced by the preceding records. Avoid inferring ownership from filename patterns after a failed read. Keep backup writes ordered even when encoding takes longer than the debounce interval.
