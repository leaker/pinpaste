# PinPaste

English | [简体中文](README.zh-CN.md)

Need to see an error message while you fix the code? Press **F1** to capture the relevant lines, then **⌘+T** or **Ctrl+T** to pin them beside your editor. Already copied the error? Press **F3** to pin the text.

PinPaste is a free, open-source screenshot tool built with Rust and GPUI. Capture, annotation and pinning run on your device.

## Installation

### Prerequisites

- [Rust](https://rustup.rs/) (toolchain version is automatically picked up from `rust-toolchain.toml`)
- Optional: [`just`](https://github.com/casey/just) command runner

### Build & Run from Source

```bash
git clone https://github.com/leaker/pinpaste.git
cd pinpaste
```

**Using `just` (recommended — auto-selects macOS / Windows / Linux launch flow):**

```bash
just run-release          # Build and run in foreground
just run-bg release       # Launch detached in background
just stop                 # Stop background process
```

**Using `cargo` directly:**

- **macOS** (package as `.app` so Screen Recording permission and menu bar behavior persist cleanly):
  ```bash
  just bundle release
  open target/bundle/PinPaste.app
  # Optionally copy to /Applications:
  cp -R target/bundle/PinPaste.app /Applications/
  ```
- **Windows / Linux**:
  ```bash
  cargo build --release -p pinpaste
  ./target/release/pinpaste   # Windows: .\target\release\pinpaste.exe
  ```

PinPaste runs quietly in the system tray / menu bar with no Dock or taskbar clutter. Click the tray icon → **Preferences...** to configure language, theme, launch at login, output directory, hotkeys, and optional update checks (direct / portable builds).

## Usage

### Core Workflow

1. **Snip (`F1`)**: Freezes all monitors, auto-snaps to windows and UI elements on hover, or drag to select any region.
2. **Annotate**: Pick a tool from the floating toolbar (`1`–`8`, `H`, `N`, `0`, `V`).
   - Hold `Shift` while dragging for squares, circles, or 45° lines/arrows.
   - All numeric pills (stroke width, font size, opacity, corner radius, mosaic/blur strength, step counter, and Preferences numeric fields) support **quick presets**, **drag up/down or left/right to scrub**, **mouse wheel**, and **click to type exact digits**.
   - Every tool remembers its own style independently across restarts.
3. **Output**: `Enter` / double-click to copy, `Cmd/Ctrl+S` to quick-save, `Shift+Cmd/Ctrl+S` for Save As, `O` for offline OCR, or `Cmd/Ctrl+T` / middle-click to pin directly to the screen.
4. **Pin Clipboard (`F3`)**: Turns clipboard images, image file paths (single or multiple), plain text, HTML, or color codes (`#RRGGBB` / `rgb(...)`) into always-on-top floating windows.

### Default Shortcuts

| Context | Shortcut | Action |
| :--- | :--- | :--- |
| Global | `F1` | Start snip |
| Global | `F3` | Pin clipboard content |
| Global | `Shift+F3` | Show / hide all pins in active group |
| Global | `Shift+F4` | Disable click-through on all pins |
| Snipping | `Enter` / `Cmd/Ctrl+C` / Double-click | Copy selection to clipboard |
| Snipping | `Cmd/Ctrl+S` / `Shift+Cmd/Ctrl+S` | Quick save / Save As |
| Snipping | `Cmd/Ctrl+T` / Middle-click | Pin selection to screen |
| Snipping | `O` | Offline OCR text to clipboard |
| Snipping | `Cmd/Ctrl+A` | Select full current monitor |
| Snipping | `C` / `Shift` | Copy pixel color / cycle HEX, RGB, HSL |
| Snipping | `WASD` or Arrow keys (`+Shift`) | Nudge selection by 1px (10px with `Shift`) |
| Snipping | `,` / `.` | Previous / next screenshot history |
| Snipping | `V` / `1`–`9` / `H` / `N` / `0` | Select / Rect..Blur / Spotlight (`H`) / Step (`N`) / Eraser |
| Snipping | `Cmd/Ctrl+Z` / `Shift+Cmd/Ctrl+Z` / `Del` | Undo / Redo / Delete selected annotation |
| Snipping | `Esc` / Right-click | Cancel snip (`Esc`), or step back / re-select (Right-click) |
| Pin Window | Scroll / `Cmd/Ctrl+Scroll` / `-` `=` | Zoom around cursor / adjust opacity |
| Pin Window | Drag / Arrow keys (`+Shift`) | Move pin (1px / 10px nudge) |
| Pin Window | `Space` | Toggle in-place pin annotation mode |
| Pin Window | Right-click | Open pin context menu |
| Pin Window | `R` / `Shift+R` / `1` / `2` / `0` | Rotate 90° CW/CCW / Flip H/V / Reset 100% |
| Pin Window | `T` / `O` / `Alt+C` / `C` | Thumbnail mode / OCR / Color picker / Copy color |
| Pin Window | `Cmd/Ctrl+C` / `Cmd/Ctrl+S` / `Esc` / `Del` | Copy / Save / Hide / Destroy pin |

## FAQ

**Q: Why does macOS show a blank desktop or ask for permissions when snipping?**  
Open **System Settings → Privacy & Security → Screen Recording** and enable **PinPaste**, then restart the app. For hovering to snap onto individual UI controls inside windows, also enable PinPaste under **Accessibility**. Make sure you launch the bundled `PinPaste.app` (not the bare binary) so macOS keeps the permission grant stable.

**Q: `F1` or `F3` does not trigger anything.**  
Another app or the OS may already own that global shortcut. Open the tray icon → **Preferences... → Hotkeys** to pick a preset or click **Record** to bind any custom key combination.

**Q: I enabled Click-Through on a pin — how do I interact with it again?**  
Press the global escape shortcut `Shift+F4`, or open the tray menu and select **Disable All Click-Through**.

**Q: Where are configuration files, pin backups, and screenshots stored?**
- **Config (`config.toml`)**:
  - macOS: `~/Library/Application Support/dev.pinpaste.PinPaste/config.toml`
  - Windows: `%APPDATA%\pinpaste\PinPaste\config\config.toml`
  - Linux: `${XDG_CONFIG_HOME:-~/.config}/pinpaste/config.toml`
- **Quick Save Folder**: Defaults to `Pictures/PinPaste` (customizable in **Preferences → Output**).

**Q: How do I change the UI language or contribute a new translation?**  
Open **Preferences → General → Language** to follow the system or select one of 11 languages (Simplified Chinese, Traditional Chinese, English, Japanese, Korean, German, Spanish, French, Italian, Brazilian Portuguese and Russian). To add a new language, drop a translation file at `assets/locales/<bcp47>.toml` (missing keys fall back to English automatically) and register it in `AVAILABLE_LOCALES` inside `crates/pinpaste-core/src/i18n.rs`.

**Q: Does PinPaste connect to the network, auto-update, or upload any data?**
PinPaste remains completely free, and its core workflow (snipping, annotation, pinning, and local Apple Vision OCR on macOS) runs 100% offline with zero telemetry, no accounts, and no cloud uploads.

- Direct and portable builds check GitHub Releases over HTTPS at startup and roughly daily by default. Eligible installations download updates and restart when idle. Captures, annotations and open pins defer automatic restarts. Installations requiring authorization only notify you. Disable automatic checks or installation in Preferences → General, or check and install from the tray. PinPaste verifies the Ed25519 manifest signature and SHA-256 hashes and prefers available deltas. Requests expose the IP address, generic User-Agent and resource path (possibly versions, platform and architecture) to GitHub. Screenshots, clipboard contents and device IDs are never sent.
- **Mac App Store / Microsoft Store builds**: Updates are handled by the respective store; these builds do not contact GitHub.

## License

Apache-2.0
