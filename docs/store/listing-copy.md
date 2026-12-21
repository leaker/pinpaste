# PinPaste 1.0.0 Store Listing Copy (zh-Hans / en-US)

> **Release:** PinPaste `1.0.0` (Free / 免费, no IAP, no ads, no account, offline core workflow, zero telemetry; Store builds update via Store and do not contact GitHub)
> **Domain:** `https://pinpaste.top` (`https://pinpaste.top/privacy/`, `https://pinpaste.top/support/`)
> **Codebase Verification Baseline:** Verified against `Cargo.toml`, `assets/platform/macos/Info.plist`, `assets/platform/windows/pinpaste.manifest`, `assets/locales/*.toml`, `crates/pinpaste-core/`, `crates/pinpaste-platform/`, and `crates/pinpaste-ui/`.
>
> **Important Platform Parity Notes (Accuracy Guardrails):**
> - **Offline OCR (`O`)** is implemented on **macOS** via native Apple Vision (`crates/pinpaste-platform/src/macos.rs`, `VNRecognizeTextRequest`, zh-Hans/zh-Hant/ja/en). On **Windows**, `crates/pinpaste-platform/src/ocr.rs` currently returns `Unsupported`. Therefore, **Microsoft Store copy intentionally omits OCR** so it complies with Microsoft Store Policy 10.1.1 (accurate representation).
> - **Child UI-Control Snapping (`AXUIElement`)** is implemented on macOS via Accessibility API (`crates/pinpaste-platform/src/macos.rs`), which is incompatible with Mac App Store App Sandbox (see `docs/store/store-requirements-checklist.md`). Therefore, **both store listings describe top-level window auto-detection** without promising Accessibility UI-control snapping.
> - **Update Channel Separation:** Direct/portable builds provide optional GitHub Releases HTTPS checks for the latest stable release (auto-check off by default; manual or General Settings opt-in; clicking **Install Update** automatically downloads the package, verifies the Ed25519-signed manifest and file SHA256, and upgrades/restarts in place with no manual download or separate installer step, requiring system authorization or a writable directory when needed). **Mac App Store and Microsoft Store builds are updated exclusively through their respective stores and do not contact GitHub.**

---

## 1. macOS App Store (App Store Connect)

### Shared App Store Connect Settings

| Field | Value |
| :--- | :--- |
| **Price** | Free (Tier 0) — No In-App Purchases, no subscriptions, no ads |
| **Primary Category** | Utilities (`public.app-category.utilities`) |
| **Secondary Category** | Productivity (`public.app-category.productivity`) |
| **Age Rating** | 4+ |
| **App Privacy Label** | Data Not Collected |
| **Privacy Policy URL** | `https://pinpaste.top/privacy/` |
| **Support URL** | `https://pinpaste.top/support/` |
| **Marketing URL** | `https://pinpaste.top/` |
| **Supported App UI Locales** | English (`en-US`), Simplified Chinese (`zh-CN`), Traditional Chinese (`zh-TW`), Japanese (`ja-JP`) |

---

### 1.1 macOS App Store — English (`en-US`)

- **App Name** *(limit: 30 chars)*
  `PinPaste`

- **Subtitle** *(limit: 30 chars)*
  `Fast Snip, Annotate & Pin`

- **Promotional Text** *(limit: 170 chars)*
  `Capture any monitor, mark up with precision tools, extract text offline via Apple Vision OCR, and pin images, text, HTML, or colors on top—100% local and free.`

- **Keywords** *(limit: 100 UTF-8 bytes; comma-separated, no spaces, no duplicate words from Name/Subtitle)*
  `screenshot,capture,screen,ocr,floating,overlay,markup,blur,mosaic,color,picker,clipboard,utility,mac`

- **Description** *(limit: 4,000 chars; plain text only)*

```text
PinPaste is a lightweight, local-first screenshot, annotation, and always-on-top pin utility for macOS. Built with native performance in mind, it lives quietly in your menu bar with zero Dock clutter, zero accounts, zero cloud uploads, and zero telemetry.

FAST MULTI-MONITOR SNIPPING (F1)
• Freezes every connected display simultaneously at native Retina resolution—no Spaces clipping or mixed-DPI blur.
• Hover to auto-detect visible windows, or drag freely to select any region.
• Pixel magnifier and live color picker: press C to copy the color under your cursor and Shift to cycle between HEX, RGB, and HSL.
• Fine-tune selections with WASD or Arrow keys (1 px, or 10 px with Shift), select the full monitor with Cmd+A, and step through screenshot history with , and .

PRECISION ANNOTATION STUDIO
• Full toolset: Select, Rectangle, Ellipse, Arrow (single, double, tapered), Polyline, Brush, Highlighter, Spotlight, Step Numbers, Mosaic (pixelate), Gaussian Blur, Text (with outline, shadow, glow, or 3D effects), and Eraser.
• Hold Shift for squares, circles, and 45° arrows; rotate and resize shapes cleanly after drawing.
• Studio numeric scrubbers let you adjust stroke width, font size, corner radius, opacity, mosaic/blur strength, and step numbers via presets, drag-scrubbing, scroll wheel, or direct typing.
• Each tool remembers its own style and recent custom colors independently across restarts.

ALWAYS-ON-TOP FLOATING PINS (F3 / Cmd+T)
• Pin any screenshot directly to your screen, or press F3 to turn clipboard images, image files (single or batch), plain text, rich HTML, or color codes (#HEX, rgb, hsl) into floating reference windows.
• Zoom smoothly around the cursor with the scroll wheel, adjust opacity with Cmd+Scroll or - / =, rotate (R / Shift+R), flip (1 / 2), collapse into a compact thumbnail (T), or reset to 100% (0).
• Press Space on any image pin to annotate it in place non-destructively.
• Organize pins into groups (Default, Work, Reference), toggle all pins with Shift+F3, and enable Click-Through when you want a reference image to stay visible without blocking clicks (disable all click-through anytime with Shift+F4).
• Optional automatic local pin backup restores your floating references after a restart.

OFFLINE APPLE VISION OCR (O)
• Extract text directly from any screenshot selection or pinned image using macOS built-in Apple Vision OCR.
• Supports Simplified Chinese, Traditional Chinese, Japanese, and English—100% offline on your Mac.

FLEXIBLE OUTPUT & PERSONALIZATION
• Copy with Enter or double-click, quick-save as PNG, JPEG, or WebP with Cmd+S, or Save As with Shift+Cmd+S.
• Customize filename templates, save folder, dark/light/system theme, UI language (English, Simplified Chinese, Traditional Chinese, Japanese), and every global shortcut.

100% FREE & PRIVACY-FIRST
PinPaste has no ads, no subscriptions, and zero telemetry. Mac App Store builds update exclusively through the App Store (never contacting GitHub), and everything—captures, annotations, pins, and OCR—stays strictly on your Mac.
```

- **What's New in 1.0.0** *(limit: 4,000 chars)*

```text
Welcome to PinPaste 1.0.0!

• Multi-monitor Retina screenshot capture with window auto-detection, pixel magnifier, and HEX/RGB/HSL color picker.
• Complete vector and privacy annotation toolkit: shapes, arrows, polylines, brush, highlighter, spotlight, auto-incrementing step numbers, mosaic, Gaussian blur, styled text, and eraser, with per-tool remembered styles.
• Always-on-top floating pins from screenshots or clipboard (images, image files, text, HTML, and color swatches) with zoom, opacity, rotate/flip, thumbnail mode, in-place annotation, click-through, pin groups, and local backup.
• 100% offline text recognition powered by Apple Vision OCR (Simplified/Traditional Chinese, Japanese, English).
• Native menu bar integration, dark/light themes, custom global hotkeys, and 4 built-in interface languages.
```

---

### 1.2 macOS App Store — Simplified Chinese (`zh-Hans`)

- **App 名称** *(limit: 30 chars)*
  `PinPaste`

- **副标题** *(limit: 30 chars)*
  `轻量离线截图、标注与置顶贴图`

- **宣传文本** *(limit: 170 chars)*
  `极速多屏截图、丰富矢量标注、Apple Vision 本地离线 OCR 识字，以及始终置顶的悬浮贴图窗口。免费无广告、零遥测，核心功能完全离线运行。`

- **关键词** *(limit: 100 UTF-8 bytes; 汉字每字 3 字节，严格控制在 100 字节内)*
  `截图,贴图,标注,取色,马赛克,模糊,识字,OCR,剪贴板,置顶,悬浮窗,效率`

- **描述** *(limit: 4,000 chars; 纯文本)*

```text
PinPaste 是一款轻量、本地优先的 macOS 截图、标注与置顶贴图工具。启动后安静常驻顶部菜单栏，不占 Dock 空间，免费无广告、无需账号、零云端上传、零遥测统计。

极速多屏截图（F1）
• 一键同时冻结全部外接显示器，原生 Retina 清晰度，无多空间裁切或缩放模糊。
• 悬停自动识别可见窗口边框，也可自由拖拽框选任意区域。
• 内置像素放大镜与实时取色器：按 C 复制当前色值，按 Shift 切换 HEX、RGB、HSL 格式。
• 支持 WASD 或方向键 1px 精调选区（按住 Shift 为 10px），⌘A 一键选中当前全屏，逗号/句号（, / .）快捷回溯历史截图选区与标注。

专业级标注工具箱
• 内置选择、矩形、椭圆、箭头（单向/双向/实心强调）、折线、画笔、荧光笔、聚光高亮、自动递增序号、像素马赛克、高斯模糊、文字（支持描边/投影/发光/立体特效）与橡皮擦。
• 按住 Shift 轻松绘制正方形、正圆或 45° 方向箭头；选中后支持二次缩放、改色与四角外侧旋转。
• 数值控件支持预设快选、拖拽滑动调节、鼠标滚轮与点击输入精确数字。
• 每个标注工具的样式与常用自定义颜色独立记忆，重启后自动保留。

始终置顶的悬浮贴图（F3 / ⌘T）
• 截图后一键贴在屏幕最上方，或按 F3 将剪贴板中的图片、本地图片文件（支持单张或多张批量）、纯文本、富文本 HTML、色值（#HEX / rgb / hsl）转为悬浮参考窗。
• 支持以光标为中心滚轮缩放、⌘+滚轮或 - / = 调节透明度、顺/逆时针旋转（R / ⇧R）、水平/垂直翻转（1 / 2）、缩略图模式（T）以及重置 100%（0）。
• 在图片贴图上按空格键（Space）即可开启无损二次标注。
• 支持贴图分组（默认/工作/参考）、⇧F3 一键显隐全部贴图，以及鼠标穿透模式（随时按 ⇧F4 或通过菜单栏一键解除全部穿透）。
• 可选开启本地自动备份，重启后自动恢复上次未关闭的贴图。

离线 Apple Vision 识字（O）
• 在截图选区或贴图上按 O，即可调用 macOS 原生 Apple Vision 离线识别文字并自动复制到剪贴板。
• 支持简体中文、繁体中文、日文与英文，全程在您的 Mac 本地完成，图片绝不上传服务器。

灵活输出与个性化设置
• Enter 或双击选区即可复制，⌘S 快速保存为 PNG / JPEG / WebP，⇧⌘S 另存为指定位置。
• 支持自定义文件名模板、快速保存目录、跟随系统/深色/浅色主题、界面语言（简体中文、繁體中文、English、日本語）与全部全局快捷键录制。

完全免费，隐私优先
PinPaste 无广告、无订阅、无遥测追踪，Mac App Store 版本交由商店更新（不请求 GitHub）。所有截图、标注、贴图与 OCR 识字均严格在本地离线处理。
```

- **1.0.0 版本新内容** *(limit: 4,000 chars)*

```text
欢迎使用 PinPaste 1.0.0！

• 多显示器 Retina 极速截图：支持窗口自动吸附、像素放大镜与 HEX/RGB/HSL 实时取色。
• 完整标注工作流：矩形、椭圆、箭头、折线、画笔、荧光笔、聚光高亮、自动序号、马赛克、高斯模糊、特效文字与橡皮擦，并独立记忆各工具样式。
• 置顶悬浮贴图：支持截图贴图与剪贴板贴图（图片、图片文件、纯文本、HTML、色值），具备缩放、透明度、旋转翻转、缩略图、贴图二次标注、鼠标穿透、分组管理与本地自动备份。
• 本地离线 OCR 识字：基于 macOS 原生 Apple Vision（支持简繁中文、日文、英文）。
• 常驻菜单栏、深浅色主题、自定义全局热键及四种内置界面语言。
```

---

### 1.3 App Store Connect — App Review Notes (Internal for Apple Reviewers)

```text
Thank you for reviewing PinPaste 1.0.0.

Key Testing Notes:
1. Menu Bar Accessory App: PinPaste runs as a menu bar utility (LSUIElement = true) with no Dock icon. After launching, look for the PinPaste frame icon in the top macOS menu bar to access Snip, Pin Clipboard, Preferences, and Quit.
2. No Account / Store-Managed Updates: PinPaste is completely free with an offline core workflow and zero telemetry. No login, demo account, or internet connection is required. The Mac App Store build is updated exclusively through the Mac App Store and does not contact GitHub.
3. Screen Recording Permission: Capturing desktop content requires macOS Screen Recording permission. On first launch (if not yet granted), PinPaste displays an onboarding dialog linking to System Settings > Privacy & Security > Screen Recording. Please grant Screen Recording permission and restart PinPaste to test F1 Snip.
4. Quick Test Flow:
   - Click the menu bar icon -> Snip (or press F1) to freeze displays, drag to select a region, draw annotations from the floating toolbar, press O for offline Apple Vision OCR, Enter to copy, Cmd+S to quick-save, or Cmd+T to pin to screen.
   - Copy any image, text, or hex color (e.g. #28A766) and press F3 (or menu bar -> Pin Clipboard) to create an always-on-top pin window. Scroll to zoom, right-click for the pin menu, or press Shift+F4 to disable click-through on all pins.
   - Open menu bar -> Preferences... to test theme, language, output directory, and custom hotkey recording.
```

---

## 2. Microsoft Store (Partner Center)

### Shared Partner Center Settings

| Field | Value |
| :--- | :--- |
| **Price** | Free — No In-App Purchases, no ads |
| **Category** | Utilities & tools (Subcategory: Productivity / Photo & video — choose primary `Utilities & tools`) |
| **Age Rating** | IARC questionnaire (expected: Everyone / 3+ / All Ages) |
| **Privacy Policy URL** | `https://pinpaste.top/privacy/` *(Mandatory for Win32 / `runFullTrust` apps under Store Policy 10.5.1)* |
| **Support Contact / URL** | `https://pinpaste.top/support/` |
| **Website** | `https://pinpaste.top/` |
| **Supported App UI Locales** | English (`en-US`), Simplified Chinese (`zh-CN`), Traditional Chinese (`zh-TW`), Japanese (`ja-JP`) |

---

### 2.1 Microsoft Store — English (`en-US`)

- **Product Name**
  `PinPaste`

- **Short Description** *(limit: 1,000 chars)*
  `PinPaste is a free, lightweight, local-first screenshot, annotation, and always-on-top pin tool for Windows. Freeze multi-monitor displays, mark up screenshots with precision vector and privacy tools, and pin images, text, HTML, or colors above any window—with an offline core workflow, no ads, no accounts, and zero telemetry.`

- **Description** *(limit: 10,000 chars)*

```text
PinPaste is a fast, local-first screenshot, annotation, and always-on-top pin utility for Windows. Designed to stay quietly in your system tray without cluttering the taskbar, PinPaste is completely free, runs its core workflow 100% offline, and never collects telemetry or uploads your data.

MULTI-MONITOR SCREENSHOT CAPTURE (F1)
• Captures all connected displays simultaneously with Per-Monitor V2 DPI awareness for crisp mixed-DPI screenshots.
• Hover to auto-detect visible application windows, or drag to select any custom area.
• Built-in pixel magnifier and live color picker: press C to copy pixel colors and Shift to switch between HEX, RGB, and HSL.
• Nudge your selection pixel-by-pixel with WASD or Arrow keys (+Shift for 10 px), select the entire monitor with Ctrl+A, and step through local screenshot history with , and .

PRECISION ANNOTATION & PRIVACY TOOLS
• Complete markup toolset: Select, Rectangle, Ellipse, Arrow (single, double, tapered), Polyline, Brush, Highlighter, Spotlight, Step Numbers, Mosaic (pixelate), Gaussian Blur, Text (with outline, shadow, glow, or 3D effects), and Eraser.
• Hold Shift for squares, circles, and 45° arrows; resize, recolor, or rotate annotations cleanly after placement.
• Interactive numeric scrubbers let you tune stroke width, font size, corner radius, opacity, mosaic/blur strength, and step numbers via quick presets, drag-scrubbing, mouse wheel, or typing exact values.
• Independent style memory remembers each tool's color, thickness, and custom swatches across restarts.

ALWAYS-ON-TOP FLOATING PINS (F3 / Ctrl+T)
• Pin any captured region directly above all windows, or press F3 to pin clipboard images, image files (single or multiple), plain text, rich HTML, or color codes (#HEX, rgb, hsl).
• Zoom smoothly around the cursor with the scroll wheel, adjust opacity with Ctrl+Scroll or - / =, rotate (R / Shift+R), flip (1 / 2), switch to Thumbnail mode (T), or reset to 100% (0).
• Press Space on an image pin to enter non-destructive in-place annotation mode.
• Organize pins into groups (Default, Work, Reference), toggle visibility with Shift+F3, and use Click-Through mode to keep visual references visible without blocking mouse clicks (press Shift+F4 or use the tray menu anytime to disable click-through).
• Optional local auto-backup restores open pins automatically after restarting.

OUTPUT & CUSTOMIZATION
• Copy with Enter or double-click, quick-save as PNG, JPEG, or WebP with Ctrl+S, or Save As with Shift+Ctrl+S.
• Customize filename templates, default save folder, dark/light/system theme, UI language (English, Simplified Chinese, Traditional Chinese, Japanese), and every global hotkey.

100% FREE & PRIVACY-FIRST
No accounts, no ads, no subscriptions, and zero telemetry. Microsoft Store builds update exclusively through the Microsoft Store (never contacting GitHub), and your screenshots, pins, and settings remain strictly on your PC.
```

- **Product Features** *(up to 20 items, limit: 200 chars each)*
  1. `Multi-monitor Per-Monitor V2 DPI screenshot capture with window auto-detection (F1)`
  2. `Pixel magnifier and instant color picker with HEX, RGB, and HSL copy (C / Shift)`
  3. `12 annotation tools: shapes, arrows, polyline, brush, highlighter, spotlight, step numbers, mosaic, blur, styled text, eraser`
  4. `Independent per-tool style memory and interactive numeric scrubbers (drag, scroll, or type)`
  5. `Always-on-top floating pins from screenshots or clipboard: images, image files, text, HTML, and color codes (F3)`
  6. `Pin controls: cursor-centered zoom, opacity, 90° rotate, flip, thumbnail mode, in-place annotation, and click-through (Shift+F4)`
  7. `Pin groups (Default, Work, Reference) and optional local auto-backup across restarts`
  8. `Quick save and Save As in PNG, JPEG, and WebP with customizable filename templates`
  9. `Customizable global hotkeys, dark/light themes, and 4 built-in languages (EN, zh-CN, zh-TW, JA)`
  10. `Free with an offline core workflow, zero ads, zero accounts, and zero telemetry (updates managed by Microsoft Store)`

- **Search Terms** *(up to 7 terms, limit: 30 chars each)*
  1. `screenshot`
  2. `screen capture`
  3. `pin to top`
  4. `image annotation`
  5. `color picker`
  6. `floating image`
  7. `blur mosaic`

- **What's New in 1.0.0** *(limit: 1,500 chars)*

```text
Initial 1.0.0 release of PinPaste for Windows:
• Fast multi-monitor screenshot capture with Per-Monitor V2 DPI support, window detection, pixel magnifier, and HEX/RGB/HSL color picker.
• Full annotation toolkit (shapes, arrows, polyline, brush, highlighter, spotlight, step numbers, mosaic, blur, styled text, eraser) with per-tool style memory.
• Always-on-top floating pins for screenshots and clipboard items (images, files, text, HTML, colors) with zoom, opacity, rotate/flip, thumbnail mode, in-place annotation, click-through, groups, and auto-backup.
• PNG/JPEG/WebP export, customizable global shortcuts, dark/light themes, and 4 UI languages—free with an offline core workflow and zero telemetry.
```

- **Suggested Screenshot Captions** *(limit: 200 chars each)*
  1. `Freeze multi-monitor displays with F1, auto-snap windows, and inspect pixels with the built-in magnifier and color picker.`
  2. `Mark up screenshots with arrows, spotlight, auto-incrementing step numbers, mosaic, Gaussian blur, and styled text.`
  3. `Pin screenshots, clipboard images, text, HTML, or color swatches on top of any window with zoom, opacity, and click-through.`
  4. `Annotate pinned images in place with Space and organize references into Default, Work, and Reference groups.`
  5. `Customize hotkeys, dark/light theme, output format (PNG/JPEG/WebP), and UI language directly from Preferences.`

---

### 2.2 Microsoft Store — Simplified Chinese (`zh-Hans`)

- **产品名称**
  `PinPaste`

- **简短说明** *(limit: 1,000 chars)*
  `PinPaste 是一款免费、轻量、本地优先的 Windows 截图、标注与置顶贴图工具。核心工作流完全离线运行，支持多显示器高分屏截图、丰富矢量与隐私打码标注，以及将图片、文本、HTML 或色值始终置顶贴在屏幕上方——无广告、无需账号、零遥测。`

- **说明** *(limit: 10,000 chars)*

```text
PinPaste 是一款轻量、本地优先的 Windows 截图、标注与置顶贴图工具。常驻系统托盘不占任务栏空间，完全免费、核心功能 100% 离线运行，无广告、无账号登录、零遥测且不上传任何数据。

多显示器极速截图（F1）
• 一键冻结全部显示器画面，原生支持 Per-Monitor V2 高分屏感知，多屏混搭缩放依然清晰锐利。
• 悬停自动识别可见应用窗口边框，也支持自由拖拽框选任意区域。
• 内置像素放大镜与实时取色器：按 C 复制光标处色值，按 Shift 切换 HEX、RGB、HSL 格式。
• 支持 WASD 或方向键 1px 精调选区（按住 Shift 为 10px），Ctrl+A 一键选中当前显示器全屏，逗号/句号（, / .）回溯历史截图选区与标注。

专业级标注与隐私打码
• 完整工具箱：选择、矩形、椭圆、箭头（单向/双向/实心强调）、折线、画笔、荧光笔、聚光高亮、自动递增序号、像素马赛克、高斯模糊、文字（支持描边/投影/发光/立体特效）与橡皮擦。
• 按住 Shift 绘制正方形、正圆或 45° 方向箭头；绘制后可随时选中调整大小、样式或旋转角度。
• 数值控件支持预设快选、拖拽滑动、鼠标滚轮调节及点击直接输入数字。
• 每个工具独立记忆颜色、粗细与自定义色盘，重启后自动保留。

始终置顶的悬浮贴图（F3 / Ctrl+T）
• 截图后一键贴图置顶，或按 F3 将剪贴板中的图片、本地图片文件（单张或多张批量）、纯文本、富文本 HTML、色值（#HEX / rgb / hsl）转为悬浮窗口。
• 支持以光标为中心滚轮缩放、Ctrl+滚轮或 - / = 调节透明度、旋转（R / Shift+R）、翻转（1 / 2）、缩略图模式（T）与重置 100%（0）。
• 在图片贴图上按空格键（Space）可进入无损二次标注模式。
• 支持贴图分组（默认/工作/参考）、Shift+F3 一键显隐全部贴图，以及鼠标穿透模式（随时按 Shift+F4 或通过系统托盘菜单解除全部穿透）。
• 可选开启本地自动备份，重启后自动恢复上次未关闭的贴图。

灵活导出与个性化设置
• Enter 或双击选区复制，Ctrl+S 快速保存为 PNG / JPEG / WebP，Shift+Ctrl+S 另存为指定路径。
• 支持自定义文件名模板、快速保存目录、深色/浅色/跟随系统主题、界面语言（简体中文、繁體中文、English、日本語）以及全部全局快捷键录制。

完全免费，隐私优先
无账号、无广告、无订阅、零遥测追踪。Microsoft Store 版本交由商店更新（不请求 GitHub），您的每一张截图、贴图与配置均仅保存在本机。
```

- **产品功能** *(up to 20 items, limit: 200 chars each)*
  1. `多显示器 Per-Monitor V2 高分屏截图，支持窗口边框自动识别（F1）`
  2. `内置像素放大镜与实时取色器，支持 HEX / RGB / HSL 一键复制（C / Shift）`
  3. `12 种标注工具：矩形、椭圆、箭头、折线、画笔、荧光笔、聚光高亮、序号、马赛克、高斯模糊、特效文字与橡皮擦`
  4. `各标注工具独立记忆样式，数值支持预设、拖拽滑动、滚轮与键入调节`
  5. `置顶悬浮贴图：支持截图贴图及剪贴板图片、图片文件、纯文本、HTML、色值贴图（F3）`
  6. `贴图支持滚轮缩放、透明度、90° 旋转、翻转、缩略图、空格二次标注与鼠标穿透（Shift+F4 解除）`
  7. `支持贴图分组管理（默认/工作/参考）及重启自动恢复本地备份`
  8. `支持 PNG / JPEG / WebP 快速保存与另存为，可自定义文件名模板`
  9. `自定义全局快捷键、深浅主题与四种内置语言（简体中文/繁體中文/English/日本語）`
  10. `完全免费，核心工作流离线运行，零广告、零账号、零遥测（商店版交由 Microsoft Store 更新）`

- **搜索词** *(up to 7 terms, limit: 30 chars each)*
  1. `截图`
  2. `贴图`
  3. `截图工具`
  4. `屏幕标注`
  5. `取色器`
  6. `马赛克打码`
  7. `置顶悬浮窗`

- **1.0.0 版本新内容** *(limit: 1,500 chars)*

```text
PinPaste 1.0.0 Windows 首发版本：
• 多显示器高分屏极速截图，支持窗口自动识别、像素放大镜与 HEX/RGB/HSL 取色。
• 完整标注工具箱（形状、箭头、折线、画笔、荧光笔、聚光高亮、序号、马赛克、高斯模糊、特效文字、橡皮擦）并独立记忆各工具样式。
• 始终置顶悬浮贴图，支持截图与剪贴板图片/文件/文本/HTML/色值，提供缩放、透明度、旋转翻转、缩略图、贴图二次标注、鼠标穿透、分组与本地自动备份。
• 支持 PNG/JPEG/WebP 导出、自定义全局热键、深浅主题及四种界面语言，完全免费、离线核心且零遥测。
```

- **建议截图说明** *(limit: 200 chars each)*
  1. `按 F1 冻结多屏画面，自动识别窗口边框，内置像素放大镜与实时取色器。`
  2. `使用箭头、聚光高亮、自动序号、马赛克、高斯模糊与特效文字快速完成截图标注。`
  3. `将截图、剪贴板图片、文本、HTML 或色值置顶贴在屏幕最上方，支持缩放、透明度与鼠标穿透。`
  4. `在贴图上按空格即可二次标注，并可通过默认、工作、参考分组有序管理。`
  5. `在偏好设置中自由配置全局快捷键、深浅色主题、输出格式（PNG/JPEG/WebP）与界面语言。`

---

### 2.3 Partner Center — Notes for Certification (Internal for Microsoft Reviewers)

```text
Thank you for reviewing PinPaste 1.0.0.

Key Testing Notes:
1. System Tray App: PinPaste launches quietly into the Windows system tray (notification area) without opening a persistent main window or taskbar button. Click the PinPaste tray icon to access Snip, Pin Clipboard, Preferences, and Quit.
2. No Account / Store-Managed Updates: PinPaste is completely free with an offline core workflow and zero telemetry. No account, license key, or internet access is needed. The Microsoft Store build is updated exclusively through the Microsoft Store and does not contact GitHub.
3. Full-Trust Capability Rationale (if MSIX): PinPaste requires runFullTrust strictly to perform local multi-monitor desktop capture, register OS-wide global hotkeys (F1 / F3 / Shift+F3 / Shift+F4), read/write the Windows clipboard on user action, and host borderless always-on-top floating pin windows. No personal data is collected or transmitted over any network (see https://pinpaste.top/privacy/).
4. Quick Test Flow:
   - Press F1 (or tray -> Snip) to capture the screen, drag a selection, try annotation tools, then press Enter to copy, Ctrl+S to quick-save, or Ctrl+T to pin.
   - Copy any image, plain text, or color string (e.g. #28A766) and press F3 (or tray -> Pin Clipboard) to display a floating pin window. Use scroll wheel to zoom, right-click for options, and press Shift+F4 to disable click-through.
   - Open tray -> Preferences... to test language, theme, save folder, and custom hotkey recording.
```
