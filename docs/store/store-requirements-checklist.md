# PinPaste 1.0.0 Store Submission Requirements Checklist (macOS App Store & Microsoft Store)

> **Scope:** Code-verified pre-submission audit for **free** PinPaste `1.0.0` targeting **macOS App Store** and **Microsoft Store**, including sandbox/entitlements, OS permissions, packaging, privacy/support URLs (`https://pinpaste.top`), and verified official documentation links.
> **Audit Date:** 2026-12-21
> **Status Legend:** `[x]` Present in code · `[!]` **Release blocker / code change required before submission** · `[ ]` Pending operational/asset step

---

## 0. Cross-Platform Pre-Submission Audit (Code vs. Store Requirements)

| Status | Item | Code Evidence / Gap | Required Action |
| :--- | :--- | :--- | :--- |
| `[x]` | **Offline Core / Zero Telemetry / Store-Managed Updates** | Core capture/annotation/pin/OCR workflow is offline with zero telemetry. Direct builds check GitHub Releases by default and can auto-install verified updates when idle. Store builds never contact GitHub. | Keep store updates isolated. |
| `[x]` | **Version Number Alignment (`1.0.0`)** | `Cargo.toml` (`workspace.package.version = "1.0.0"`), `assets/platform/macos/Info.plist` (`CFBundleShortVersionString = 1.0.0`, `CFBundleVersion = 1`), and `assets/platform/windows/pinpaste.manifest` (`version="1.0.0.0"`) are aligned. | Increment CFBundleVersion for uploads. Keep the Microsoft Store MSIX revision at zero. |
| `[x]` | **Icons** | MSIX includes unplated variants. macOS uses an asset catalog when available plus an ICNS fallback. | Verify both themes and small icons on installed builds. |
| `[x]` | **Live HTTPS Privacy** | Localized privacy and support pages are online. | Recheck the published URLs before review. |
| `[ ]` | **Store Screenshots** | Two locales and four scenes per locale are in `assets/store/mac/`. Windows layouts use the same Mac captures. | Replace Windows previews with native captures before submission. |
| `[x]` | **Project and font licenses** | Both `packaging/mac-icons.sh` and `packaging/store/msix.ps1` copy LICENSE and LICENSE-OFL.txt. | Check any additional dependency notices before distribution. |

---

## 1. macOS App Store Checklist

### 1.1 App Sandbox & Entitlements (CRITICAL — Guideline 2.4.5(i))

The dedicated `mas` feature selects the sandbox implementation. See [Mac build notes](mas.md). The following runtime checks remain open until performed on an installed build.

| Status | Area | Implementation | Remaining test |
| :--- | :--- | :--- | :--- |
| `[ ]` | App Sandbox | The signed profile is checked against the bundle identifier and signing certificate. | Exercise first launch, relaunch and permissions on a clean Mac. |
| `[ ]` | Accessibility | The Store target excludes AX hit testing, the permission row and the usage description. | Verify top-level window selection without Accessibility access. |
| `[ ]` | Login item | Store builds use SMAppService. | Test registration, user approval and removal in System Settings. |
| `[ ]` | Screen capture | The existing capture implementation remains. | Test mixed DPI and permission renewal on supported systems. Track the ScreenCaptureKit migration. |
| `[ ]` | Files | User-selected directories use security-scoped bookmarks. Local image pins use cached pixels. | Test cancelled and revoked access, renamed folders, Finder copies and restore after restart. |
| `[ ]` | System settings | NSWorkspace opens the privacy settings. | Confirm the screen recording pane opens on supported systems. |
| `[ ]` | Hotkeys | Registration uses global-hotkey. | Exercise F1/F3 and conflicts in the installed app. |
| `[ ]` | Updates | The MAS target forces the Store channel, has no network entitlement and excludes direct-update helpers. | Confirm no release requests in a running signed build. |

### 1.2 macOS `Info.plist`, Privacy Manifest, Signing & Packaging

| Status | Requirement | Current State | Required Action |
| :--- | :--- | :--- | :--- |
| `[x]` | **Bundle identifier** | The registered identifier and Mac App Store profile use `top.pinpaste.app`. | Use the same identifier for the app record. |
| `[x]` | **LSApplicationCategoryType** | Utilities in Info.plist. | Check the App Store category. |
| `[ ]` | **ITSAppUsesNonExemptEncryption** | No export compliance response is embedded. | Confirm the response against the final binary and dependencies in App Store Connect. |
| `[x]` | **App Icon Key (`CFBundleIconFile`)** | `Info.plist` sets `<key>CFBundleIconFile</key><string>PinPaste.icns</string>` and `assets/icons/PinPaste.icns` exists. | Verify `just bundle` copies `PinPaste.icns` into `Contents/Resources/` and optionally compile `Assets.car` (`CFBundleIconName`) for modern macOS icon validation. |
| `[x]` | **CFBundleLocalizations** | All 11 UI locales declared with localized permission descriptions. | Check each localization on first launch. |
| `[ ]` | **Privacy manifest** | The MAS script stages PrivacyInfo.xcprivacy. | Review the declared reasons against the final app and linked dependencies before submission. |
| `[x]` | **`LSUIElement` & Background Accessory Policy** | `Info.plist` has `<key>LSUIElement</key><true/>` and `macos.rs` sets `NSApplicationActivationPolicy::Accessory`. | Verify menu bar icon renders crisply on both light and dark macOS menu bars and clearly document menu-bar-only behavior in App Review Notes. |
| `[x]` | **Screen Recording Permission UX** | `permission_dialog.rs` opens System Settings, supports dragging the app into the permission list, and closes automatically when access takes effect; `Info.plist` includes `NSScreenCaptureUsageDescription`. | Verify behavior on a clean macOS user account without prior TCC grant (including graceful degradation when denied). |
| `[x]` | **Architecture and signing** | Signed Universal 2 installer passed local signature and extracted payload checks. | Validate the signed installer in App Store Connect. |

---

### 1.3 App Store Connect Metadata & Media Requirements

| Status | Requirement | Spec | Notes |
| :--- | :--- | :--- | :--- |
| `[x]` | **Localized Copy (`en-US`, `zh-Hans`)** | Name ≤30 chars, Subtitle ≤30 chars, Promo ≤170 chars, Keywords ≤100 UTF-8 bytes, Description/What's New ≤4,000 chars. | Ready in `docs/store/listing-copy.md` (all counts verified). |
| `[x]` | **macOS Screenshots** | Four RGB PNGs per locale at 2560 × 1600 pass listing-bundle.py. | Review the final crops and locale order before upload. |
| `[ ]` | **App Privacy Questionnaire** | Select **"No, we do not collect data from this app."** | Matches offline core workflow, zero telemetry, Store-managed updates (no GitHub requests in MAS build), and `https://pinpaste.top/en/privacy/`. |
| `[x]` | **Required URLs** | Privacy Policy URL (`https://pinpaste.top/en/privacy/`) & Support URL (`https://pinpaste.top/en/support/`). | Must return HTTP 200 over HTTPS before submitting for review. |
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
| `[ ]` | **MSIX login** | The packaged app hides the registry option and blocks Run-key writes. | Verify after install. A packaged startup task is deferred. |
| `[x]` | **Windows feature availability** | The Windows and Linux builds omit OCR buttons and key bindings, macOS permission rows and child control detection. | Check the installed toolbar, pin menu and settings on Windows. |
| `[x]` | **Win32 GUI Subsystem & DPI Awareness** | `apps/pinpaste/src/main.rs` sets `#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]`; `windows.rs` calls `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` + `pinpaste.manifest` declares `PerMonitorV2`. | Verify no console flash on launch and crisp scaling across mixed-DPI monitors (e.g., 100% + 150%/200%). |
| `[x]` | **Local Config / Cache / Single-Instance Lock** | `directories::ProjectDirs` resolves to `%APPDATA%\pinpaste\PinPaste\config\config.toml` and `%LOCALAPPDATA%\pinpaste\PinPaste\cache\`; `main.rs` uses per-user mutex `dev.pinpaste.single-instance.{user}`. | Inside MSIX, `%APPDATA%` / `%LOCALAPPDATA%` writes redirect cleanly into the package's per-user VFS and are removed cleanly on uninstall. Verify `quick_save_dir` (`Pictures\PinPaste`) writes cleanly under `runFullTrust`. |
| `[ ]` | **MSIX visual assets** | MakeAppx validated the manifest logo names and the two package architectures. | Check high DPI and taskbar appearance after installation. |
| `[ ]` | **Windows certification** | Both architectures passed packaging, temporary signing, unpacking and executable comparison. | Repeat with Partner Center identity values and run WACK. |

---

### 2.3 Microsoft Partner Center Policy, Privacy & Listing Requirements

| Status | Requirement | Policy / Spec | Notes |
| :--- | :--- | :--- | :--- |
| `[x]` | **Mandatory Privacy Policy URL for `runFullTrust` / Win32** | **Microsoft Store Policy 10.5.1** | Partner Center automatically enforces a Privacy Policy URL for Desktop Bridge (`runFullTrust`) and Win32 apps even when zero data is collected. Set to `https://pinpaste.top/en/privacy/`. |
| `[ ]` | **Support Info & Contact** | Public issue tracker linked from the support page. | Confirm a private contact channel for store review. |
| `[x]` | **Localized Copy (`en-US`, `zh-Hans`)** | Short Description ≤1,000 chars, Description ≤10,000 chars, Features ≤20 × 200 chars, Search Terms ≤7 × 30 chars, What's New ≤1,500 chars, Captions ≤200 chars. | Ready in `docs/store/listing-copy.md` (all counts verified). |
| `[ ]` | **Desktop Screenshots** | **PNG only**, ≤50 MB each, **1–10 images** (recommended ≥4), min **`1366×768`** (1920×1080 or 3840×2160 recommended). | Keep key visuals/text in upper two-thirds to avoid Store UI overlay. |
| `[ ]` | **Age Ratings (IARC)** | Complete Partner Center Age Ratings questionnaire. | Free utility with offline core workflow, Store-managed updates, no UGC, no violence → All Ages / Everyone. |
| `[ ]` | **Notes for Certification** | Explain tray-only UX, `F1`/`F3`/`Shift+F4` hotkeys, and `runFullTrust` justification. | Ready in `docs/store/listing-copy.md` §2.3. |

---

## 3. Verified Official Documentation Source Links

Recheck current requirements on the submission date.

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
