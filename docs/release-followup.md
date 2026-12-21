# Deferred validation after the 1.0 audit

- [ ] Decide whether history should offer old image pixels alongside editable selection replay.
- [ ] Verify mixed-DPI snapping and pin placement on Windows hardware. Automated tests cover snapping, pin placement and exported pixels in both display orders. Reproduce with a 1920px left display at 100% and a right display at 150%. A window spanning physical x=1800–2600 is assigned to the right display. The previous conversion mapped it to x=1200–1733 and missed the cursor at x=1850 on the left display. Check both sides of the seam, both display orders, the highlighted bounds and the exported pixels.
- [ ] Compare live text edges with export and test blur and mosaic across mixed-DPI boundaries.
- [ ] Measure physical mouse-to-display latency, idle RSS and F1 to interactive overlay.
- [ ] Exercise global shortcuts and native clipboard formats on clean machines.
- [ ] Smoke-test Windows, Linux and macOS on both x64 and ARM64. Verify permissions, multi-monitor capture, pin persistence and startup before offering each build.

## Repeating the macOS first-snip check

On a dual-display Mac with screen recording access, run the following command in a fresh process for each sample.

```sh
PINPASTE_E2E_ISOLATED_CLIPBOARD=1 PINPASTE_E2E_STARTUP_ONLY=1 cargo run --locked -p pinpaste-ui --example e2e_dual_screen
```

The first pass measures the first snip after startup preparation. The second pass repeats it in the same process. Both check overlay bounds and cancellation. Remove `PINPASTE_E2E_STARTUP_ONLY` for the full workflow.

On a 3840×2160 + 1920×1080 desktop, six fresh processes took 72–83 ms for startup preparation. After the snip command, WindowServer reported both overlays in 87–112 ms and the foreground task resumed in 109–133 ms. Three of six visibility samples exceeded 100 ms. These timings exclude global hotkey delivery and do not measure physical presentation or the first accepted input.

## Update validation before enabling production distribution

- [ ] Upgrade an installed, signed 1.0.0 to a separately signed newer build on each architecture. Verify both first-install full download and an upgrade from a cached base.
- [ ] Start a capture during download, draw, copy, export and run OCR. Keep a hidden pin with undo history. Confirm automatic restart waits until work has finished and all pins are closed.
- [ ] Verify tray cancellation, manual retry, skip and reminder after relaunch. Confirm the new version appears once on success and a failed version is never retried automatically.
- [ ] Check Developer ID and notarization, Windows Authenticode continuity and UAC, and Polkit cancellation on a desktop. Confirm an unwritable install only notifies.
- [ ] Exercise a bad delta, full-package fallback and startup failure on the installed builds. Check that the prior executable and user preferences survive. Inno rollback only restores application files, not all installer state. APT transactions belong to the package manager.
- [ ] Confirm the two store builds make no direct release requests. Publish the signed APT repository only after checking the distribution URL and signing key.
