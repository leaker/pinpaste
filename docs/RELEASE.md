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
