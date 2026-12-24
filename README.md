<p align="center">
  <a href="https://pinpaste.top/en/"><img src="assets/icons/pinpaste.png" width="88" height="88" alt="PinPaste"></a>
</p>

<h1 align="center">PinPaste</h1>

<p align="center"><strong>Capture part of your screen. Mark it up or pin it above your other windows.</strong></p>
<p align="center">
  <a href="https://pinpaste.top/en/"><strong>Download at pinpaste.top</strong></a> ·
  <a href="https://github.com/leaker/pinpaste/releases/latest">All downloads</a> ·
  <a href="https://pinpaste.top/en/support/">Help</a> ·
  <a href="README.zh-CN.md">简体中文</a>
</p>

PinPaste is a free, open-source screenshot tool written in Rust for macOS, Windows, and Linux. Copying an address from an email into a form? Press **F1** to select the address, then **Ctrl+T** (**⌘T** on Mac) to pin it. It stays in view while you fill in the form.

<p align="center">
  <img src="packaging/site/share/readme-en.png" width="640" alt="An address pinned on top of a shipping form while its fields are filled in"><br>
  <sub>Illustration</sub>
</p>

| <kbd>F1</kbd> Capture and annotate | <kbd>F3</kbd> Pin from the clipboard |
| :--- | :--- |
| ![A chart selection with a red circle and arrow marking the peak](packaging/site/features/snip.svg) | ![A reference image pinned over a code editor](packaging/site/features/pin.svg) |
| Click a window or drag over a region. Press `3` to draw an arrow, then `Enter` to copy. Paste it into your chat. | Copy an image, text, or a color code, then press `F3`. Drag the pin to move it. Scroll to zoom around the pointer. |

## Install

[Download PinPaste](https://pinpaste.top/en/) for the computer you're using. Installing on another machine? [Choose a platform and processor](https://pinpaste.top/en/#downloads). All three platforms have x64 and ARM64 builds.

| System | Getting started |
| :--- | :--- |
| macOS 13 or later | Open the notarized DMG and drag PinPaste to Applications. Allow Screen Recording when prompted, then quit and reopen PinPaste. |
| Windows | Run the installer or extract the portable ZIP and open `pinpaste.exe`. **Both builds are currently unsigned.** Windows may show an unknown publisher warning. |
| Linux | Make the AppImage executable and run it, or choose the DEB or tar.gz archive. On Wayland, screen capture, global shortcuts, and always-on-top behavior depend on your desktop environment. |

Look for PinPaste in the menu bar or system tray. Click its icon to capture, pin, or open **Preferences**. If your keyboard uses the function keys for media controls, try holding `Fn`. You can reassign shortcuts in **Preferences → Hotkeys**.

## Mark up a screenshot

Select a region to open the toolbar. Here's what you'll see with the arrow tool selected.

<p align="center">
  <img src="packaging/site/toolbar/primary.png" width="636" alt="Capture toolbar with the arrow tool selected"><br>
  <img src="packaging/site/toolbar/en-US.png" width="544" alt="Arrow style, color, stroke width, and opacity controls">
</p>

- **Show a sequence.** Press `N` and click each step in order. PinPaste numbers them as you go. Press `H` to spotlight one area.
- **Adjust a shape.** Hold `Shift` to draw squares, circles, or arrows at 45° intervals. Scroll over the stroke width or click to type a value. Each tool remembers its own style.
- **Cover private details.** Press `7` for mosaic or `9` for blur. From version 1.0.6, both take their colors from around the covered area and never from what is under them, so the covered text is not in the image you share. Check that the strokes cover all of it. Earlier versions average what is underneath, and that can be undone. There, cover passwords and account numbers with a solid, opaque shape instead. If you only want decoration, **Preferences → Snip** can bring the old look back.
- **Copy text from an image on macOS.** Press `O` on a selection or pin. Apple Vision recognizes English, Japanese, and Simplified and Traditional Chinese on your Mac and copies the text to the clipboard.

## Work with pins

Copy multiple image files and press `F3` to compare them side by side. You can also pin HTML or a color such as `#007ACC`. To interact with a window underneath a pin, right-click the pin and enable click-through.

| Action | Default shortcut |
| :--- | :--- |
| Start or finish annotating a pin | `Space` |
| Adjust opacity / toggle thumbnail mode | `-`, `=` / `T` |
| Hide / close the current pin | `Esc` / `Delete` |
| Show or hide all pins in the active group | `Shift+F3` |
| Turn off click-through for all pins | `Shift+F4` |

<details>
<summary><strong>More keyboard shortcuts</strong></summary>

On macOS, use `⌘` in place of `Ctrl` below.

| Context | Keys | Action |
| :--- | :--- | :--- |
| Capture | `Ctrl+A` / `Esc` | Select the current display / cancel |
| Capture | Arrow keys or `WASD` | Nudge by 1 pixel, or 10 with `Shift` |
| Capture | `,` / `.` | Revisit the previous / next selection |
| Capture | `C` / `Shift` | Copy the pixel color / cycle HEX, RGB, HSL |
| Annotate | `1` `2` `3` `4` | Rectangle, ellipse, arrow, polyline |
| Annotate | `5` `6` `7` `8` `9` | Brush, highlighter, mosaic, text, blur |
| Annotate | `V` / `0` / `Delete` | Select, erase, delete selected annotation |
| Annotate | `Ctrl+Z` / `Ctrl+Shift+Z` | Undo / redo |
| Output | `Enter`, double-click, or `Ctrl+C` | Copy the screenshot |
| Output | `Ctrl+S` / `Ctrl+Shift+S` | Quick Save / Save As |
| Output | `Ctrl+T` or middle-click | Pin the selection directly |
| Pin | Arrow keys / `Shift` + arrow keys | Move by 1 / 10 pixels |
| Pin | `R` / `Shift+R` | Rotate 90° clockwise / counterclockwise |
| Pin | `1` / `2` / `0` | Flip horizontally, flip vertically, reset zoom to 100% |
| Pin | `Alt+C` / `C` | Toggle the color picker / copy the color |
| Pin | `Ctrl+C` / `Ctrl+S` | Copy / save the pin |

</details>

## Privacy and updates

Capture, annotation, and pinning run locally. You don’t need an account. PinPaste has no ads or telemetry. Quick Save defaults to the `PinPaste` folder inside Pictures. Change it in **Preferences → Output**.

Direct and portable builds check GitHub Releases at startup and roughly once a day. Eligible installations update when idle. An active capture, an annotation session, or an open pin delays the restart. You can turn off automatic checks or installation in **Preferences → General** and check manually from the tray.

GitHub receives your IP address, a generic user agent, and a request path that may include the version, platform, and architecture. PinPaste never uploads screenshots, clipboard contents, or device IDs. Store builds use their respective stores for updates. PinPaste verifies update signatures and SHA-256 checksums before installation. [Privacy policy](https://pinpaste.top/en/privacy/)

<details>
<summary><strong>Settings, languages, and permissions</strong></summary>

- Choose one of 11 languages or follow the system in **Preferences → General → Language**.
- On macOS, the direct build can detect individual controls inside windows if you grant Accessibility access in **System Settings → Privacy & Security**. The store build doesn't request this permission.
- If you enable pin backups, PinPaste keeps backup information in `pins_backup.toml` in the app cache directory.

| System | Default configuration file for direct builds |
| :--- | :--- |
| macOS | `~/Library/Application Support/dev.pinpaste.PinPaste/config.toml` |
| Windows | `%APPDATA%\pinpaste\PinPaste\config\config.toml` |
| Linux | `${XDG_CONFIG_HOME:-~/.config}/pinpaste/config.toml` |

</details>

## Build from source

Install [Rust](https://rustup.rs/) and [just](https://github.com/casey/just). The repository pins the toolchain in [rust-toolchain.toml](https://github.com/leaker/pinpaste/blob/main/rust-toolchain.toml). On macOS, install Xcode. On Ubuntu 24.04, see the [native dependency list](https://github.com/leaker/pinpaste/blob/main/packaging/ci/install-linux-deps.sh).

```sh
git clone https://github.com/leaker/pinpaste.git
cd pinpaste
just run-release
```

On macOS, this builds and launches `target/bundle.noindex/PinPaste.app`. On Windows and Linux, you can also use `cargo run --locked --release -p pinpaste`. Run `just ci` for formatting checks, Clippy, and tests.

[Architecture](https://github.com/leaker/pinpaste/blob/main/docs/DESIGN.md) · [Translations](https://github.com/leaker/pinpaste/tree/main/assets/locales) · [Report an issue](https://github.com/leaker/pinpaste/issues) · [Apache-2.0 license](LICENSE)
