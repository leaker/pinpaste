# PinPaste 1.0.0 release preparation

The direct downloads target Windows, macOS and Linux on x64 and ARM64 only.
Keep both storefronts free. Publishing the site, a release or a store submission
requires a separate decision after reviewing the candidate builds.

## Rebuild and verify

- Run `just ci`. Follow [the audit checks](DESIGN.md#4-drawing-and-persistence-regression-checks)
  and [the outstanding checks](release-followup.md) on the target systems.
- Run **Package Release Artifacts** manually in GitHub Actions. Keep the lockfile
  enabled. Choose all targets, a platform, or a single target. Download the
  per-target artifacts and verify their sidecars before distributing anything.
  Linux builds on Ubuntu 24.04. Test X11 and Wayland separately. Linux native
  window controls including opacity and click-through are incomplete.
- On an Apple Silicon Mac with the Intel Rust target installed, run
  `packaging/store/mac-local.sh` to build both Mac ZIPs and the local Universal 2
  rehearsal installer. The installer has a sandboxed, ad hoc signed application.
  Keep it out of direct downloads. Use Developer ID signing and notarization
  for direct distribution and the separate App Store signing process for the store.
- Windows produces a portable ZIP and Inno Setup installer. To stage MSIX,
  run `packaging/store/msix.ps1` from a Windows SDK PowerShell with the actual
  Partner Center Name, Publisher, PublisherDisplayName, Arch and Exe parameters.
  The script validates the executable architecture. Complete Windows certification
  and signing checks before submission.

## Approved artwork

Use the frame and pointer in `assets/icons/`. The default is charcoal with a
bright blue mark. Light appearance uses white with a darker blue mark.
`packaging/icons.sh` generates the static resources. On macOS, Xcode with Icon
Composer support compiles `PinPaste.icon` into Assets.car during bundling.
Verify both appearances on the installed system. Legacy ICNS, classic Win32
and Linux desktop icons use the dark default. The MSIX template also stages
light unplated logos. The colored tray glyph and macOS monochrome template
are independent of the launcher tiles and have transparent backgrounds.

## Store review

Review [the copy](store/listing-copy.md), [submission checklist](store/store-requirements-checklist.md)
and [localized screenshots](../assets/store/README.md). The Windows layouts are
previews pending native captures. The static website in `site/` is a draft.
Verify the live privacy and support URLs after deployment to pinpaste.top.

## Updates after 1.0.0

Publish a stable tag such as `v1.0.1` on leaker/pinpaste only after approval.
Collect all twelve final artifacts in a single directory. Verify platform
signatures and notarization first. Supply the notarized Developer ID app
to `package-macos.sh --app-bundle` for distribution. Never publish ad hoc builds.

1. Run `packaging/sign-update.sh target/manifest/build-manifest.json` locally
   with OpenSSL 3 after reviewing the final artifact hashes. Preserve the
   signing key at `~/.local/share/pinpaste-signing/update.pem` in a secure
   offline backup. Never commit or upload the key. The script checks that
   the key matches the embedded public key. Rotation requires a transition
   release signed by the old key before switching to the new key.
2. Upload the original packages, unchanged `build-manifest.json` and detached
   `build-manifest.json.sig` to a draft release. Confirm GitHub's SHA-256
   digests and sizes before marking the release Latest. Do not reformat JSON.
3. Test an installed older version. Click Install Update once. Verify that
   the new build opens from the same location with its settings and backed-up
   pins. Also test offline operation, failed signature checks and cancelled
   system authorization. Automatic checks remain opt-in.

macOS uses the signed app ZIP and swaps the entire app on a writable volume.
Install outside disk images. Windows uses the Inno Setup installer in silent
mode or exchanges the portable executable. Keep the installer marker directory
`.pinpaste-installed`. Linux archives update the executable in a writable
directory. Debian uses `pkexec` and `dpkg`, which require a graphical
authorization agent. Keep the package name and /usr/bin/pinpaste stable.
MSIX must keep AppxManifest.xml beside pinpaste.exe. Include
`Contents/Resources/store-managed` in Mac App Store bundles before signing.
Confirm both store variants hide direct checks and make no update requests.

Run the local archive and replacement rehearsals with the following command.
It also queries the public GitHub Releases endpoint without installing anything.

```sh
PINPASTE_RELEASE_DIR="$PWD/target/manifest" cargo test -p pinpaste-platform updates:: -- --include-ignored --nocapture
```
