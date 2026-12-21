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

## Local Apple signing

After regenerating the candidates with `bash packaging/store/mac-local.sh`,
run `bash packaging/macos/sign-direct.sh`. The script selects the only
Developer ID Application identity or accepts `PINPASTE_SIGN_IDENTITY` if there
are several. It checks access to the notarization service using the local
`pinpaste-notary` Keychain profile (override with `PINPASTE_NOTARY_PROFILE`).
Keep credentials in Keychain. The script signs and timestamps both direct
applications and their helpers in a new directory under `target/notary`.
It never submits a bundle. These ZIPs are for notarization only.

Verify the runtime signature policy with the directory printed by that script.

```sh
PINPASTE_SIGNED_DIR="$signed_dir" PINPASTE_CANDIDATES_DIR="$PWD/target/candidates" \
  cargo test -p pinpaste-platform developer_id_update_policy -- --ignored
```

Before distribution, obtain notarization approval, staple the ticket to each
app, validate it with Gatekeeper, then package the stapled applications as
described below. The Mac App Store uses its own application record, provisioning
profile, Apple Distribution identity and Mac installer identity.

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
Collect all fourteen final artifacts in a single directory. Verify platform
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
   system authorization. New direct installations check by default. Existing disabled preferences are preserved.

macOS uses the signed app ZIP and swaps the entire app on a writable volume.
Install outside disk images. Windows uses the Inno Setup installer in silent
mode or exchanges the portable executable. Keep the installer marker directory
`.pinpaste-installed`. Linux archives update the executable in a writable
directory. Debian uses `pkexec` and APT, which require a graphical
authorization agent. Keep the package name and /usr/bin/pinpaste stable.
MSIX must keep AppxManifest.xml beside pinpaste.exe. Include
`Contents/Resources/store-managed` in Mac App Store bundles before signing.
Confirm both store variants hide direct checks and make no update requests.

Run the local archive and replacement rehearsals with the following command.
It also queries the public GitHub Releases endpoint without installing anything.

```sh
PINPASTE_RELEASE_DIR="$PWD/target/manifest" cargo test -p pinpaste-platform updates:: -- --include-ignored --skip developer_id_update_policy --nocapture
```

## Update rehearsal and deltas

The direct Mac bundle includes Sparkle 2.11 BinaryDelta and the native
PinPasteRelaunch helper. Install both before signing the parent app using
`PINPASTE_SIGN_IDENTITY` and `bash packaging/macos/update-tools.sh APP arm64`
(or x86_64). Keep both out of the Mac App Store bundle. Run
`bash packaging/macos/test-relaunch.sh` on a logged-in Mac to test successful
launch and recovery when the new application exits before acknowledging.

For Windows and Linux follow [the delta guide](delta-updates.md) before
signing the combined manifest. Run the generic generator first and keep
the full archives. See [Linux distribution](linux-updates.md) for AppImage,
portable archives and a separately signed APT repository.

For macOS before signing the manifest run
`python3 packaging/macos/make-delta.py OLD.app.zip NEW.app.zip target/manifest/build-manifest.json`
once per architecture and base version. Upload every referenced patch beside
the full packages and detached signature. Never change the manifest afterwards.
A missing or incompatible patch falls back to the verified full archive.
Do a final upgrade on an installed, notarized app in /Applications.

New direct builds default to background checks. Only writable, replaceable
layouts may install automatically. The Windows installer and DEB require an
explicit click. Never promise that authentication dialogs will be suppressed.
Test cancellation during transfer, deferring while capturing, retry after
a bad patch, wrong-version acknowledgement, and launching the backup.

## Store preparation without submission

1. Run `python3 packaging/store/listing-bundle.py` to package the reviewed
   English and Simplified Chinese fields, reviewer notes and native Mac
   screenshots into `target/review`. The exporter checks field lengths and
   screenshot dimensions. Capture native Windows screenshots separately.
2. For the Mac App Store, rebuild with `bash packaging/store/mac-local.sh`.
   Set `PINPASTE_MAS_PROFILE` to the Mac App Store provisioning profile for
   `dev.pinpaste.app` or use `~/.local/share/pinpaste-signing/PinPaste.provisionprofile`.
   Run `bash packaging/store/sign-mas.sh`. Only a matching distribution identity
   and a Mac installer identity for the same team can be used. This produces a
   local signed installer in `target/store`, checks the embedded profile and
   the installed payload, and never contacts App Store Connect to submit a build.
3. For Microsoft Store, the Windows packaging workflow exercises MakeAppx,
   SignTool and extraction with a temporary test identity and certificate.
   No rehearsal certificate is added to trusted roots or published.
   Reserve the product in Partner Center before building actual store packages.
   Test those packages with Windows App Certification Kit before submission.

## Static website checks

The checked-in homepage intentionally has no binary links. Run these offline
checks before staging a preview. The screenshots are local assets.

```sh
python3 -B -m unittest discover -s packaging/site
python3 -B packaging/site/verify_site.py
```

After approval, use the signed manifest for the exact released files. Generate
a separate site directory so the source homepage stays in pre-release mode.
Use a fresh directory each time to avoid carrying over stale assets.

```sh
set -eu
manifest=target/manifest/build-manifest.json
stage=$(mktemp -d "$PWD/target/site-release-XXXXXXXX")
cp -R site/. "$stage/"
python3 -B packaging/site/build_site.py --mode release --manifest "$manifest" \
  --require-signature --verify-files --output "$stage/index.html"
python3 -B packaging/site/verify_site.py "$stage" --mode release --manifest "$manifest"
```

These commands do not deploy anything. Before enabling the site, verify
the public release URLs serve the approved files. Keep the store installer,
provisioning profile, signing keys and rehearsal packages out of the site.

### Publishing an individual store listing

Once a product page is publicly accessible and belongs to PinPaste, enter
its product ID in `MAC_STORE_ID` or `MICROSOFT_STORE_ID` in
`packaging/site/build_site.py`. Leave unpublished channels empty. Run
`python3 -B packaging/site/build_site.py` while direct downloads are pending.
After direct downloads launch, use the signed release procedure above instead.
Both modes retain published store links.

Run the website tests and verifier above. Preview the deployment plan with
`cf deploy site --dry-run` and check the exact static files before publishing
with `cf deploy site`. For a separate release stage use its directory instead
of `site`. Verify the public homepage, both store links as applicable,
`/privacy/` and `/support/` after deployment.
