# PinPaste 1.0.0 Store Submission Requirements Checklist (macOS App Store & Microsoft Store)

> **Scope:** Code-verified pre-submission audit for **free** PinPaste `1.0.0` targeting **macOS App Store** and **Microsoft Store**, including sandbox/entitlements, OS permissions, packaging, privacy/support URLs (`https://pinpaste.top`), and verified official documentation links.
> **Audit Date:** 2026-12-21
> **Status Legend:** `[x]` Present in code · `[!]` **Release blocker / code change required before submission** · `[ ]` Pending operational/asset step

---

## 0. Cross-Platform Pre-Submission Audit (Code vs. Store Requirements)

| Status | Item | Code Evidence / Gap | Required Action |
| :--- | :--- | :--- | :--- |
| `[x]` | **Offline Core / Zero Telemetry / Store-Managed Updates** | Core capture/annotation/pin/OCR workflow is offline with zero telemetry. Direct/portable builds add optional GitHub Releases HTTPS checks for the latest stable release (auto-check off by default; manual or General Settings opt-in; clicking Install Update automatically downloads the package, verifies the Ed25519-signed manifest and file SHA256, and upgrades/restarts in place without manual download or a second installer step, requiring system authorization or a writable directory when needed); Mac App Store & Microsoft Store builds update exclusively via their stores and do not contact GitHub. | Keep Store builds free of GitHub update requests; declare **Data Not Collected** on Apple App Privacy and publish `https://pinpaste.top/privacy/` (covering both Store and direct/portable builds). |
| `[x]` | **Version Number Alignment (`1.0.0`)** | `Cargo.toml` (`workspace.package.version = "1.0.0"`), `assets/platform/macos/Info.plist` (`CFBundleShortVersionString = 1.0.0`, `CFBundleVersion = 1`), and `assets/platform/windows/pinpaste.manifest` (`version="1.0.0.0"`) are aligned. | Increment `CFBundleVersion` / MSIX 4th version segment on subsequent builds. |
| `[x]` | **App Icon Assets Generated** | `assets/icons/` now ships `pinpaste.svg`, `PinPaste.icns` (referenced by `Info.plist` `CFBundleIconFile`), `pinpaste.ico`, and Windows Store sizes under `assets/icons/windows/` (`44`–`1080` px). | Wire `assets/icons/windows/` into `Package.appxmanifest` (and add unplated `targetsize` variants if needed); verify macOS Tahoe/Sequoia icon appearance and compile Asset Catalog (`Assets.car`) if targeting `CFBundleIconName`. |
| `[ ]` | **Live HTTPS Privacy** | The two pages in site/ are local drafts. | Verify the support channel, deploy and check both public URLs before review. |
| `[ ]` | **Store Screenshots** | Two locales and four scenes per locale are in `assets/store/mac/`. Windows layouts use the same Mac captures. | Replace Windows previews with native captures before submission. |
| `[ ]` | **Third-Party License Attribution** | Root `LICENSE` (Apache-2.0) and `assets/fonts/LICENSE-OFL.txt` (`PinPasteDigits-Bold.ttf`, derived from Maple Mono Bold, SIL OFL 1.1) exist in repo. | Include `LICENSE` and `LICENSE-OFL.txt` inside packaged app resources (`.app/Contents/Resources/` and MSIX payload). |

---

## 1. macOS App Store Checklist

### 1.1 App Sandbox & Entitlements (CRITICAL — Guideline 2.4.5(i))

Mac App Store distribution **mandates App Sandbox** (`com.apple.security.app-sandbox = true`). Auditing the current codebase reveals **5 concrete sandbox/MAS blockers** that must be resolved before uploading to App Store Connect:

| Status | Area | Current Code Finding | Required Action for Mac App Store |
| :--- | :--- | :--- | :--- |
| `[ ]` | **App Sandbox Entitlements File** | `packaging/store/sandbox.entitlements` requests sandboxing and user-selected files. | Verify sandbox behavior and provision the distribution build. |
| `[!]` | **BLOCKER: Accessibility API (`AXUIElement`)** | `crates/pinpaste-platform/src/macos.rs` links `ApplicationServices` and calls `AXIsProcessTrusted`, `AXUIElementCreateApplication`, `AXUIElementCreateSystemWide`, `AXUIElementCopyElementAtPosition`. `Info.plist` also contains non-standard `NSAccessibilityUsageDescription`. | Under Mac App Store App Sandbox and Guideline 2.4.5, non-assistive utilities using Accessibility permissions to inspect other apps are incompatible / rejected. **Action:** Compile-gate `AXUIElement` UI-control hit-testing and the Accessibility preference row/toggle behind a non-MAS build feature (e.g. `#[cfg(not(feature = "mas"))]`), remove `NSAccessibilityUsageDescription` from MAS `Info.plist`, and keep `CGWindowListCopyWindowInfo` window detection (which does not require Accessibility). |
| `[!]` | **BLOCKER: Launch-at-Login via `~/Library/LaunchAgents`** | `crates/pinpaste-platform/src/autostart.rs` writes `~/Library/LaunchAgents/dev.pinpaste.PinPaste.plist` directly. | Writing to `~/Library/LaunchAgents` is blocked by App Sandbox and rejected under Guideline 2.4.5(i)/(iii). **Action:** Replace with Apple's `SMAppService.mainApp` (`ServiceManagement.framework`, macOS 13+ — already matches `LSMinimumSystemVersion = 13.0`). Keep default `launch_at_login = false` (already compliant with Guideline 2.4.5(iii) user-consent rule). |
| `[!]` | **Review deprecated `CGWindowListCreateImage` Screen Capture** | `crates/pinpaste-platform/src/macos.rs:483` uses `#[allow(deprecated)] CGWindowListCreateImage`. | `CGWindowListCreateImage` was deprecated in macOS 14 and marked unavailable in the macOS 15 SDK; Sequoia raises recurring TCC warnings and review risk. **Action:** Migrate screen capture to **ScreenCaptureKit** (`SCShareableContent` + `SCScreenshotManager` on macOS 14+, or single-frame `SCStream` if retaining macOS 13.0 minimum). Note: if adopting `SCScreenshotManager` exclusively, bump `LSMinimumSystemVersion` to `14.0`. |
| `[!]` | **BLOCKER: Sandboxed File Access & Security-Scoped Bookmarks** | `crates/pinpaste-core/src/config.rs:478` defaults `quick_save_dir` to `~/Pictures/PinPaste`; `settings_window.rs:556` saves a raw `PathBuf`; `pin.rs` persists external `ImageFile` paths in `pins_backup.toml`. | Under App Sandbox, arbitrary filesystem paths outside the app container fail with `EPERM` after restart. **Action:**<br>1. Add `com.apple.security.files.user-selected.read-write = true` (covers `NSOpenPanel`/`NSSavePanel` via GPUI `prompt_for_paths`/`prompt_for_new_path`).<br>2. Add `com.apple.security.files.bookmarks.app-scope = true` and persist `NSURL` Security-Scoped Bookmarks (`bookmarkDataWithOptions:NSURLBookmarkCreationWithSecurityScope`) for user-chosen `quick_save_dir` (calling `startAccessingSecurityScopedResource` / `stopAccessingSecurityScopedResource`).<br>3. For the default `~/Pictures/PinPaste` path, either add `com.apple.security.assets.pictures.read-write = true` (justify in Review Notes) or prompt the user on first quick-save.<br>4. For `PinContent::ImageFile` backups in `pins_backup.toml`, cache a copy inside `cache_dir` (inside container) or store a security-scoped bookmark. |
| `[!]` | **Subprocess `Command::new("open")` for System Settings** | `crates/pinpaste-platform/src/macos.rs:792` spawns `Command::new("open").arg("x-apple.systempreferences:...")`. | Spawning `/usr/bin/open` is discouraged/fragile in App Sandbox. **Action:** Open `x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture` via `NSWorkspace.sharedWorkspace.openURL(...)`. |
| `[x]` | **Global Hotkeys in App Sandbox** | `crates/pinpaste-platform/src/hotkey.rs` uses `global-hotkey 0.11`. | `global-hotkey` uses Carbon `RegisterEventHotKey` on macOS (not `CGEventTap`), which works inside App Sandbox without Accessibility permission. Verify runtime registration inside a signed sandboxed `.app` during QA. |
| `[x]` | **App Config / Cache / Single-Instance Lock Paths** | `directories::ProjectDirs` (`config.rs`) and `std::env::temp_dir()` (`main.rs`). | Inside App Sandbox, `HOME` and `TMPDIR` automatically resolve inside `~/Library/Containers/<bundle-id>/Data/`. Verify `flock` lock file creation inside sandbox container during QA. |
| `[x]` | **Network Entitlements (MAS Build)** | Optional GitHub Releases update checks apply only to direct/portable builds; Mac App Store builds update via the Store and do not contact GitHub. | Ensure GitHub update checks stay disabled/excluded in MAS builds and **do NOT** include `com.apple.security.network.client` or `com.apple.security.network.server`. |

#### Recommended Mac App Store Entitlements (`PinPaste.mas.entitlements`)

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>com.apple.security.app-sandbox</key>
    <true/>
    <key>com.apple.security.files.user-selected.read-write</key>
    <true/>
    <key>com.apple.security.files.bookmarks.app-scope</key>
    <true/>
    <!-- Optional: only include if retaining automatic default saves to ~/Pictures/PinPaste without first-run folder prompt -->
    <key>com.apple.security.assets.pictures.read-write</key>
    <true/>
</dict>
</plist>
```

---

### 1.2 macOS `Info.plist`, Privacy Manifest, Signing & Packaging

| Status | Requirement | Current State | Required Action |
| :--- | :--- | :--- | :--- |
| `[!]` | **`CFBundleIdentifier` Consistency** | `Info.plist` uses `dev.pinpaste.app`; `config.rs` (`ProjectDirs::from("dev", "pinpaste", "PinPaste")`) and `autostart.rs` use `dev.pinpaste.PinPaste`. | Confirm final App Store Connect Bundle ID (`dev.pinpaste.app` or `top.pinpaste.app`) and align `Info.plist`, provisioning profile, and `SMAppService`/label references. |
| `[x]` | **LSApplicationCategoryType** | Utilities in Info.plist. | Check the App Store category. |
| `[ ]` | **ITSAppUsesNonExemptEncryption** | No export compliance response is embedded. | Confirm the response against the final binary and dependencies in App Store Connect. |
| `[x]` | **App Icon Key (`CFBundleIconFile`)** | `Info.plist` sets `<key>CFBundleIconFile</key><string>PinPaste.icns</string>` and `assets/icons/PinPaste.icns` exists. | Verify `just bundle` copies `PinPaste.icns` into `Contents/Resources/` and optionally compile `Assets.car` (`CFBundleIconName`) for modern macOS icon validation. |
| `[x]` | **CFBundleLocalizations** | English, Simplified and Traditional Chinese, and Japanese declared. | Check each localization on first launch. |
| `[!]` | **Privacy Manifest (`Contents/Resources/PrivacyInfo.xcprivacy`)** | Missing. | Add `PrivacyInfo.xcprivacy` with `NSPrivacyTracking = false`, `NSPrivacyCollectedDataTypes = []`, and audit binary symbols/dependencies (`gpui`, `directories`, `tracing`, Rust std) for Required Reason APIs (`NSPrivacyAccessedAPICategoryFileTimestamp`, `NSPrivacyAccessedAPICategorySystemBootTime`, `NSPrivacyAccessedAPICategoryDiskSpace`, `NSPrivacyAccessedAPICategoryUserDefaults`) to prevent `ITMS-91053` / `ITMS-91056`. |
| `[x]` | **`LSUIElement` & Background Accessory Policy** | `Info.plist` has `<key>LSUIElement</key><true/>` and `macos.rs` sets `NSApplicationActivationPolicy::Accessory`. | Verify menu bar icon renders crisply on both light and dark macOS menu bars and clearly document menu-bar-only behavior in App Review Notes. |
| `[x]` | **Screen Recording Permission UX** | `permission_dialog.rs` shows bilingual onboarding dialog with Open System Settings + Re-check; `Info.plist` includes `NSScreenCaptureUsageDescription`. | Verify behavior on a clean macOS user account without prior TCC grant (including graceful degradation when denied). |
| `[ ]` | **Architecture, Code Signing** | `packaging/store/mac-local.sh` creates a Universal 2 ad hoc rehearsal. | Sign the app and installer with the correct store identities and profile, then validate in App Store Connect. |

---

### 1.3 App Store Connect Metadata & Media Requirements

| Status | Requirement | Spec | Notes |
| :--- | :--- | :--- | :--- |
| `[x]` | **Localized Copy (`en-US`, `zh-Hans`)** | Name ≤30 chars, Subtitle ≤30 chars, Promo ≤170 chars, Keywords ≤100 UTF-8 bytes, Description/What's New ≤4,000 chars. | Ready in `docs/store/listing-copy.md` (all counts verified). |
| `[ ]` | **macOS Screenshots** | 1–10 images per locale, **16:10 landscape**, PNG/JPEG, **no alpha channel**. Accepted: `2880×1800` *(recommended)*, `2560×1600`, `1440×900`, `1280×800`. | Capture on clean desktop for both `en-US` and `zh-Hans`. |
| `[ ]` | **App Privacy Questionnaire** | Select **"No, we do not collect data from this app."** | Matches offline core workflow, zero telemetry, Store-managed updates (no GitHub requests in MAS build), and `https://pinpaste.top/privacy/`. |
| `[ ]` | **Required URLs** | Privacy Policy URL (`https://pinpaste.top/privacy/`) & Support URL (`https://pinpaste.top/support/`). | Must return HTTP 200 over HTTPS before submitting for review. |
| `[ ]` | **Pricing & Availability** | Free (0.00), worldwide (or target regions). | Confirm no Paid Apps Agreement needed for free apps without IAP. |

---

## 2. Microsoft Store Checklist

### 2.1 Packaging Path Decision: MSIX (Recommended) vs. Win32 EXE/MSI

| Criterion | **MSIX (Recommended)** | **Unpackaged Win32 Installer (EXE / MSI)** |
| :--- | :--- | :--- |
| **Hosting & CDN** | **Free** — hosted and distributed by Microsoft Store | Publisher must host an immutable HTTPS direct download URL |
| **Code Signing Cost** | **Free** — Microsoft signs the Store package upon certification | Publisher must purchase a **Trusted Root CA** code-signing cert (self-signed rejected) |
| **Auto-Updates** | Handled natively by Microsoft Store (no GitHub update requests in Store build) | Publisher must implement/maintain updates or upload versioned URLs |
| **Install Experience** | Native Store install, clean uninstall (virtualized registry & AppData) | Installer must support **silent/unattended install** (no setup wizard UI; UAC allowed) |
| **Key Code Adaptation** | Requires `Package.appxmanifest`, `runFullTrust`, and `StartupTask` API for launch-at-login | Current `HKCU\...\Run` works as-is, but requires creating a silent MSI/EXE installer + paid cert |

**Recommendation for free PinPaste 1.0.0:** Ship **MSIX** to avoid paid code-signing certificates and CDN hosting overhead while gaining native Store updates and clean uninstall.

---

### 2.2 Windows Technical, Capability & Packaging Audit

| Status | Area | Current Code Finding | Required Action for Microsoft Store |
| :--- | :--- | :--- | :--- |
| `[ ]` | **MSIX Manifest** | `packaging/store/AppxManifest.xml` contains the full-trust desktop entry point. | Run `msix.ps1` with reserved Partner Center identity fields and verify on Windows. |
| `[!]` | **Launch-at-Login under MSIX (`StartupTask`)** | `crates/pinpaste-platform/src/autostart.rs` writes directly to `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`. | In MSIX, direct `HKCU\...\Run` writes are virtualized per-package and do not reliably auto-start at Windows login. **Action:** Declare `<uap5:Extension Category="windows.startupTask">` (or `desktop:StartupTask`, `Enabled="false"` by default so user opts in) in `Package.appxmanifest`, and in `autostart.rs` detect package identity (`GetCurrentPackageFullName`) to toggle via `Windows.ApplicationModel.StartupTask` when packaged (keeping `HKCU\...\Run` fallback for unpackaged builds). |
| `[!]` | **Windows Feature Parity: OCR (`ocr.rs`) & UI-Element Snap (`inspector.rs`)** | `crates/pinpaste-platform/src/ocr.rs` returns `Unsupported` on Windows (`offline OCR is currently implemented on macOS Vision`). `inspector.rs` returns `None` for `hit_test_ui_element` on Windows. | **Listing compliance (Policy 10.1.1):** Microsoft Store listing copy in `docs/store/listing-copy.md` intentionally omits OCR and child UI-control snapping. **Code QA:** Ensure Windows UI either hides/disables the OCR toolbar/menu action or implements `Windows.Media.Ocr` before 1.0.0 submission so reviewers do not hit an "Unsupported" error button (Policy 10.2 / Quality & crash/dead-button checks). Same for the `auto_detect_ui_elements` Preferences toggle on Windows. |
| `[x]` | **Win32 GUI Subsystem & DPI Awareness** | `apps/pinpaste/src/main.rs` sets `#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]`; `windows.rs` calls `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` + `pinpaste.manifest` declares `PerMonitorV2`. | Verify no console flash on launch and crisp scaling across mixed-DPI monitors (e.g., 100% + 150%/200%). |
| `[x]` | **Local Config / Cache / Single-Instance Lock** | `directories::ProjectDirs` resolves to `%APPDATA%\pinpaste\PinPaste\config\config.toml` and `%LOCALAPPDATA%\pinpaste\PinPaste\cache\`; `main.rs` uses per-user mutex `dev.pinpaste.single-instance.{user}`. | Inside MSIX, `%APPDATA%` / `%LOCALAPPDATA%` writes redirect cleanly into the package's per-user VFS and are removed cleanly on uninstall. Verify `quick_save_dir` (`Pictures\PinPaste`) writes cleanly under `runFullTrust`. |
| `[ ]` | **MSIX Visual Assets** | The pack script maps the three base logos and unplated variants. | Check high DPI and taskbar rendering on Windows. |
| `[!]` | **Architectures & WACK Testing** | Rust binary currently built per host target. | Build `x86_64-pc-windows-msvc` (and `aarch64-pc-windows-msvc` into `.msixbundle`), then run **Windows App Certification Kit (WACK)** locally and resolve all errors before uploading `.msixupload`. |

---

### 2.3 Microsoft Partner Center Policy, Privacy & Listing Requirements

| Status | Requirement | Policy / Spec | Notes |
| :--- | :--- | :--- | :--- |
| `[!]` | **Mandatory Privacy Policy URL for `runFullTrust` / Win32** | **Microsoft Store Policy 10.5.1** | Partner Center automatically enforces a Privacy Policy URL for Desktop Bridge (`runFullTrust`) and Win32 apps even when zero data is collected. Set to `https://pinpaste.top/privacy/`. |
| `[ ]` | **Support Info & Contact** | Public issue tracker linked from the support page. | Confirm a private contact channel for store review. |
| `[x]` | **Localized Copy (`en-US`, `zh-Hans`)** | Short Description ≤1,000 chars, Description ≤10,000 chars, Features ≤20 × 200 chars, Search Terms ≤7 × 30 chars, What's New ≤1,500 chars, Captions ≤200 chars. | Ready in `docs/store/listing-copy.md` (all counts verified). |
| `[ ]` | **Desktop Screenshots** | **PNG only**, ≤50 MB each, **1–10 images** (recommended ≥4), min **`1366×768`** (1920×1080 or 3840×2160 recommended). | Keep key visuals/text in upper two-thirds to avoid Store UI overlay. |
| `[ ]` | **Age Ratings (IARC)** | Complete Partner Center Age Ratings questionnaire. | Free utility with offline core workflow, Store-managed updates, no UGC, no violence → All Ages / Everyone. |
| `[ ]` | **Notes for Certification** | Explain tray-only UX, `F1`/`F3`/`Shift+F4` hotkeys, and `runFullTrust` justification. | Ready in `docs/store/listing-copy.md` §2.3. |

---

## 3. Verified Official Documentation Source Links

All official documentation URLs below were verified live (HTTP 200) on 2026-12-21:

### Apple (macOS App Store)
- **App Review Guidelines (incl. 2.4.5 Mac Apps, 5.1 Privacy):** https://developer.apple.com/app-store/review/guidelines/
- **App Sandbox Overview:** https://developer.apple.com/documentation/security/app-sandbox
- **Accessing Files from the macOS App Sandbox (Security-Scoped Bookmarks & Powerbox):** https://developer.apple.com/documentation/security/accessing-files-from-the-macos-app-sandbox
- **Entitlement — `com.apple.security.app-sandbox`:** https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.app-sandbox
- **Entitlement — `com.apple.security.files.user-selected.read-write`:** https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.files.user-selected.read-write
- **Entitlement — `com.apple.security.assets.pictures.read-write`:** https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.assets.pictures.read-write
- **Security-Scoped Bookmark Creation Option (`withSecurityScope`):** https://developer.apple.com/documentation/foundation/nsurl/bookmarkcreationoptions/withsecurityscope
- **All Entitlements Reference:** https://developer.apple.com/documentation/bundleresources/entitlements
- **Login Items & Launch Agents Replacement (`SMAppService`):** https://developer.apple.com/documentation/servicemanagement/smappservice
- **ScreenCaptureKit Framework:** https://developer.apple.com/documentation/screencapturekit
- **ScreenCaptureKit Still Image Capture (`SCScreenshotManager`):** https://developer.apple.com/documentation/screencapturekit/scscreenshotmanager
- **Info.plist — `LSApplicationCategoryType`:** https://developer.apple.com/documentation/bundleresources/information-property-list/lsapplicationcategorytype
- **Info.plist — `ITSAppUsesNonExemptEncryption`:** https://developer.apple.com/documentation/bundleresources/information-property-list/itsappusesnonexemptencryption
- **Privacy Manifest Files (`PrivacyInfo.xcprivacy`):** https://developer.apple.com/documentation/bundleresources/privacy-manifest-files
- **Describing Use of Required Reason APIs:** https://developer.apple.com/documentation/bundleresources/describing-use-of-required-reason-api
- **App Privacy Details on the App Store:** https://developer.apple.com/app-store/app-privacy-details/
- **App Store Connect — Manage App Privacy:** https://developer.apple.com/help/app-store-connect/manage-app-privacy/
- **App Store Connect — macOS App Information Reference:** https://developer.apple.com/help/app-store-connect/reference/app-information/macos-app-information/
- **App Store Connect — Platform Version Information:** https://developer.apple.com/help/app-store-connect/reference/platform-version-information/
- **App Store Connect — Screenshot Specifications:** https://developer.apple.com/help/app-store-connect/reference/app-information/screenshot-specifications/
- **Apple Human Interface Guidelines — App Icons:** https://developer.apple.com/design/human-interface-guidelines/app-icons

### Microsoft (Microsoft Store)
- **Microsoft Store Policies (incl. 10.1 Accurate Representation, 10.2 Security/Quality, 10.5 Privacy):** https://learn.microsoft.com/en-us/windows/apps/publish/store-policies
- **Publish Your App in Microsoft Store (Overview):** https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/overview
- **MSIX Overview:** https://learn.microsoft.com/en-us/windows/msix/overview
- **MSIX — Create App Submission:** https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/create-app-submission
- **MSIX — Enter App Properties:** https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/enter-app-properties
- **MSIX — Age Ratings:** https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/age-ratings
- **MSIX — Screenshots and Images:** https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/screenshots-and-images
- **MSIX — Support Info & Privacy Policy URL:** https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msix/support-info
- **Win32 EXE / MSI Submission Overview:** https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msi/overview
- **Win32 EXE / MSI — Create App Submission:** https://learn.microsoft.com/en-us/windows/apps/publish/publish-your-app/msi/create-app-submission
- **App Capability Declarations (`runFullTrust`):** https://learn.microsoft.com/en-us/windows/uwp/packaging/app-capability-declarations
- **MSIX Manifest — `uap5:StartupTask`:** https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-uap5-startuptask
- **MSIX Manifest — `desktop:StartupTask`:** https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-desktop-startuptask
- **Windows App Icon Construction:** https://learn.microsoft.com/en-us/windows/apps/design/style/iconography/app-icon-construction
