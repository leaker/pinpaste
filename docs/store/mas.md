# Mac App Store (`--features mas`) Build & Sandbox Notes

This document summarizes how PinPaste's dedicated Mac App Store build (`--features mas`) differs from the direct macOS build, how `packaging/store/mac-local.sh` produces ad-hoc rehearsal artifacts, and what remains before App Store Connect submission.

## 1. Compile-Time Isolation (`mas` Cargo Feature)

Passing `--features mas` to `-p pinpaste` propagates `mas` through `pinpaste-ui`, `pinpaste-platform`, and `pinpaste-core` while leaving default direct builds (`cargo build -p pinpaste`) unchanged:

- **Accessibility API (`AXUIElement`) Excluded**:
  - `crates/pinpaste-platform/src/macos.rs` omits `ApplicationServices` `AXIsProcessTrusted` / `AXUIElement*` FFI bindings and UI-control hit-testing under `#[cfg(feature = "mas")]`.
  - Top-level window detection via `CGWindowListCopyWindowInfo` remains active (requires no Accessibility permission).
  - Preferences hides the **Accessibility** permission row (`General` tab) and the **Auto-detect UI controls** toggle (`Snip` tab), and forces `snip.auto_detect_ui_elements = false`.
- **Login Item via `SMAppService.mainApp`**:
  - Under `#[cfg(all(target_os = "macos", feature = "mas"))]`, `autostart.rs` uses `ServiceManagement.framework` (`SMAppService.mainAppService`, macOS 13.0+) instead of writing `~/Library/LaunchAgents/*.plist`.
  - Preferences syncs the toggle state with `SMAppService.mainAppService.status` when opened.
- **System Settings Deep Links via `NSWorkspace`**:
  - Opening `Privacy & Security > Screen Recording` uses `NSWorkspace.sharedWorkspace.openURL:` rather than spawning `/usr/bin/open`.
- **App-Sandboxed Saving & Security-Scoped Bookmarks**:
  - `packaging/store/sandbox.entitlements` requests only:
    - `com.apple.security.app-sandbox`
    - `com.apple.security.files.user-selected.read-write`
    - `com.apple.security.files.bookmarks.app-scope`
  - **Save As (`Shift+Cmd+S`)**: Uses Powerbox `NSSavePanel` (`user-selected.read-write`).
  - **Quick Save (`Cmd+S`) & Quick Save Folder (`Preferences > Output`)**: Persists an app-scoped Security-Scoped Bookmark (`NSURLBookmarkCreationWithSecurityScope`, stored hex-encoded in `output.quick_save_bookmark` inside `config.toml`) and balances `startAccessingSecurityScopedResource` / `stopAccessingSecurityScopedResource` on every write or Finder reveal. When running inside App Sandbox without an authorized bookmark yet, the first `Cmd+S` (or `Open Folder`) prompts once via `NSOpenPanel` so screenshots are saved to the user's real chosen folder rather than hidden inside `~/Library/Containers/...`.
- **Sandboxed Clipboard File Pinning & Pin Backups (`F3`)**:
  - Reads copied Finder file URLs via `[NSPasteboard readObjectsForClasses:@[NSURL.class]]` so Powerbox grants read access, and caches `PinContent::ImageFile` frames inside the container's `cache_dir/pins/` during `pins_backup.toml` persistence so pinned local image files restore cleanly after restart.
- **Store-Managed Updates & Zero Network Entitlements**:
  - The macOS `mas` feature forces `Channel::Store` even if the marker and sandbox environment variables are absent; no `com.apple.security.network.*` entitlement is requested and direct updater helpers are excluded from the MAS bundle.

## 2. Rehearsal Packaging (`packaging/store/mac-local.sh`)

`bash packaging/store/mac-local.sh` produces both candidate tracks in `target/candidates/`:

1. **Direct macOS zips** (`PinPaste-<version>-macOS-arm64.zip`, `PinPaste-<version>-macOS-x64.zip`) built with default features and bundled with direct update helpers.
2. **Dedicated MAS Universal 2 rehearsal** (`target/candidates/universal/PinPaste.app` and `PinPaste-<version>-MAS-rehearsal.pkg`):
   - Compiles `aarch64-apple-darwin` and `x86_64-apple-darwin` separately with `--features mas` (never reuses direct binaries) and verifies `_AXIsProcessTrusted` is absent across all slices via `nm -arch all -u`.
   - Strips `NSAccessibilityUsageDescription`, leaves the export compliance response for review, optionally overrides `CFBundleIdentifier` when `MAS_BUNDLE_ID` is set, and embeds `Contents/Resources/PrivacyInfo.xcprivacy`.
   - Ad-hoc signs with `packaging/store/sandbox.entitlements` (no Apple Developer credentials or uploads).

## 3. Remaining Pre-Submission Items

- **Apple signing** — Use the registered identifier `top.pinpaste.app` and run `bash packaging/store/sign-mas.sh` with the matching provisioning profile. Confirm the signed package in App Store Connect before submission.
- **Live Public URLs & Store Media**: Recheck `https://pinpaste.top/en/privacy/` and `https://pinpaste.top/en/support/` over HTTPS (HTTP 200) and verify 16:10 non-alpha macOS screenshots (`en-US`, `zh-Hans`).
- **ScreenCaptureKit Follow-Up**: `capture_display_bgra` currently retains `CGWindowListCreateImage` (`LSMinimumSystemVersion = 13.0`); migrate to `ScreenCaptureKit` before adopting the macOS 15 SDK exclusively.

## App Store Connect 1.0.0

Run Fastlane with `LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8` and the API key configured
in the ignored `fastlane/.env`. The initial release lane is `fastlane mac release`.
For the first submission, enter the review contact in App Store Connect or set
`ASC_REVIEW_SOURCE` to an authorized iOS bundle identifier on the same team
to copy only the contact fields. No demo credentials are needed.

- Require a readable embedded provisioning profile inside the installed app.
  A private source profile copied with mode 0600 caused Apple validation error
  90255. Keep the source private and check the expanded signed payload.
- Use `fastlane mac upload_state` while Apple processes a delivered PKG.
  Do not upload the same build again during processing.
- Use `fastlane mac audit` to read back the price, regions and screenshot counts.
- Complete and publish App Privacy answers and any pending compliance forms
  in the web console. After a blocked submission, run `fastlane mac submit`
  without rebuilding or replacing metadata. Use `fastlane mac check_record`
  to verify the associated build, review state and automatic release setting.
