# Deferred validation after the 1.0 audit

- [ ] Decide whether history should offer old image pixels alongside editable selection replay.
- [ ] Fix and verify Windows window snapping across different display scales. Reproduce with a 1920px left display at 100% and a right display at 150%. A window spanning physical x=1800–2600 is assigned to the right display. The current conversion maps it to x=1200–1733 and misses the cursor at x=1850 on the left display. Check both sides of the seam, both display orders, the highlighted bounds and the exported pixels.
- [ ] Compare live text edges with export and test blur and mosaic across mixed-DPI boundaries.
- [ ] Measure physical mouse-to-display latency, idle RSS and F1 to interactive overlay.
- [ ] Exercise global shortcuts and native clipboard formats on clean machines.
- [ ] Smoke-test Windows, Linux and macOS on both x64 and ARM64. Verify permissions, multi-monitor capture, pin persistence and startup before offering each build.

## Update validation before enabling production distribution

- [ ] Upgrade an installed, signed 1.0.0 to a separately signed newer build on each architecture. Verify both first-install full download and an upgrade from a cached base.
- [ ] Start a capture during download, draw, copy, export and run OCR. Keep a hidden pin with undo history. Confirm automatic restart waits until work has finished and all pins are closed.
- [ ] Verify tray cancellation, manual retry, skip and reminder after relaunch. Confirm the new version appears once on success and a failed version is never retried automatically.
- [ ] Check Developer ID and notarization, Windows Authenticode continuity and UAC, and Polkit cancellation on a desktop. Confirm an unwritable install only notifies.
- [ ] Exercise a bad delta, full-package fallback and startup failure on the installed builds. Check that the prior executable and user preferences survive. Inno rollback only restores application files, not all installer state. APT transactions belong to the package manager.
- [ ] Confirm the two store builds make no direct release requests. Publish the signed APT repository only after checking the distribution URL and signing key.
