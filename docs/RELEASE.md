# PinPaste 1.0.0 release preparation

The direct downloads target Windows, macOS and Linux on x64 and ARM64 only.
Keep both storefronts free. Publishing the site, a release or a store submission
requires a separate decision after reviewing the candidate builds.

## Rebuild and verify

- Run `just ci`, `just ci-linux` and `just ci-windows`. The last two check from a Mac what only
  fails on the other systems. Follow [the audit checks](DESIGN.md#4-drawing-and-persistence-regression-checks)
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

Local bundles, including `just bundle release` and unsigned distribution
rehearsals, use `top.pinpaste.app.dev` and display as PinPaste Dev. Only the
distribution signing scripts restore `top.pinpaste.app` on a verified copy.
Rebuild old candidates before signing. Do not grant screen capture to a
locally re-signed copy with the shipping identifier. macOS can bind an ad hoc
grant to one build's code hash, leaving the switch on for an incompatible build.

For local development, `just bundle` selects a unique Apple Development
identity or accepts `PINPASTE_DEV_SIGN_IDENTITY`. With no unambiguous identity
it uses ad hoc signing. A new ad hoc build may need permission again.
Check a clean launch with startup permission checks enabled, denial followed
by approval in System Settings, and F1 with startup checks disabled. Verify
that another app's window is visible in the screenshot.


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
previews pending native captures. The localized website is live at https://pinpaste.top/.
Verify the live privacy and support URLs after deployment to pinpaste.top.

## Updates after 1.0.0

Publish a stable tag such as `v1.0.1` on leaker/pinpaste only after approval.
Collect all fourteen final artifacts, their SHA256SUMS.txt and the manifest in a single directory. Verify platform
signatures and notarization first. Supply the notarized Developer ID app
to `package-macos.sh --app-bundle` for distribution. Never publish ad hoc builds.

1. Run `packaging/sign-update.sh target/manifest/build-manifest.json` locally
   on the release Mac with OpenSSL 3, the existing APT signing key and Docker
   after reviewing the final artifact hashes. The script uses local zsyncmake
   when available and otherwise runs it inside Docker. Preserve the
   signing key at `~/.local/share/pinpaste-signing/update.pem` in a secure
   offline backup. Never commit or upload the key. The script checks that
   the key matches the embedded public key. Rotation requires a transition
   release signed by the old key before switching to the new key.
2. Upload the original packages, unchanged `build-manifest.json` and detached
   `build-manifest.json.sig` to a draft release. Include all four `appcast-*.xml`
   files, both `PinPaste-linux-*.AppImage.zsync` files and the five APT assets
   (`InRelease`, `Packages`, `Packages.gz`, `pinpaste.sources` and
   `pinpaste-archive-keyring.gpg`). Keep the fixed-name website downloads too.
   Confirm GitHub's SHA-256 digests and sizes before marking the release Latest.
   Do not reformat JSON or change any package after generating its feed.
3. Test an installed older version. Click Install Update once. Verify that
   the new build opens from the same location with its settings and backed-up
   pins. Also test offline operation, failed signature checks and cancelled
   system authorization. New direct installations check by default. Existing disabled preferences are preserved.
4. Once the public release is verified, run `just clean-release`. It checks the
   local files against GitHub, then removes the signing copies, candidates,
   build inputs and older releases, which otherwise show up in Spotlight as
   extra copies of PinPaste. Only the current `target/release-vX.Y.Z/files`
   stays, because the next release builds its deltas from it.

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

The direct Mac app embeds Sparkle 2.11.0. Increment `CFBundleVersion` in
`assets/platform/macos/Info.plist` for every new build. Sparkle compares this
number, even when the marketing version changes. The store build number is
managed separately in `packaging/store/mac-build-number`.

Run `bash packaging/store/mac-local.sh` then `bash packaging/macos/sign-direct.sh`.
The first stages the framework and bridge, the second signs nested code before
the parent. The sandboxed Mac App Store build must contain neither the updater
nor its feed URL. Keep the signed JSON manifest and legacy helpers for users
upgrading from 1.0.1 and earlier. Sparkle reads the architecture-specific
appcast from GitHub Releases Latest. Always publish both feeds together with
their signed ZIPs and any referenced deltas before switching Latest.

On a logged-in Mac, run `bash packaging/macos/test-sparkle.sh` for a loopback
test with an ephemeral signing key and disposable app. It checks rejection of
a modified archive, silent installation, and one-click manual installation
through the native dialog, including relaunch acknowledgement. Run
`bash packaging/macos/test-relaunch.sh` for the legacy recovery path.
Also check the current-version alert and defer restart during a capture.
Sparkle may apply a staged update on normal quit even if an automatic restart
has been deferred.

Windows Inno Setup builds include WinSparkle 0.9.4 from the pinned SDK in
`packaging/ci/windows/winsparkle.json`. Use `-WinSparkleZipPath` for an offline
SDK. Keep the DLL out of the portable ZIP and Store builds. Manual checks use
WinSparkle's dialog. The tray's explicit install action uses its automatic
download and install command. Both pass the downloaded EXE to PinPaste for
signed manifest verification, activity checks and the existing Inno Setup helper.
Scheduled checks use PinPaste's timer to avoid a second background scheduler.
The Ed25519 release signature is independent of Windows Authenticode.
Exercise manual check, cancellation and install on both native Windows runners.
Run `python3 -B packaging/ci/test-update-feeds.py` for offline feed tests.
On the release Mac, `bash packaging/ci/local-updates.sh dist/linux-arm64 dist/linux-x64`
also checks package hashes, zsync URLs, PowerShell syntax and the local macOS
update rehearsals. It requires PowerShell 7 and a logged-in macOS session.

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
   `top.pinpaste.app` or use `~/.local/share/pinpaste-signing/PinPaste.provisionprofile`.
   Run `bash packaging/store/sign-mas.sh`. Only a matching distribution identity
   and a Mac installer identity for the same team can be used. This produces a
   local signed installer in `target/store`, checks the embedded profile and
   the installed payload, and never contacts App Store Connect to submit a build.
3. For Microsoft Store, the Windows packaging workflow exercises MakeAppx,
   SignTool and extraction with a temporary test identity and certificate.
   No rehearsal certificate is added to trusted roots or published.
   Reserve the product in Partner Center before building actual store packages.
   Test those packages with Windows App Certification Kit before submission.

## Localized website

Run `npm ci` from the repository root. Edit the translations in
`packaging/site/locales/`, the page template, and the shared rendering code.
The `site/` folder contains the original bilingual fixtures and media used by
the asset and release checks. Never deploy it directly. Only the generated
`dist/` tree and the language preference Worker are published.

The site serves its own fonts, cut down to the characters its pages show. When
a translation gains a character the build stops and names it. Run
`uv run --script packaging/site/fonts.py` and commit the new files.

`demo.py` and `demo.css` draw the demonstrations on the landing page. When its
headline or the first demonstration changes, build the site, run
`uv run --script packaging/site/share.py` to redraw the pictures that chats show
with a link and those of the READMEs, commit them and build again.

1. Run `npm run build`, `npm test` and `npx cf deploy --prebuilt --dry-run`.
2. After approval run `npx cf deploy --prebuilt` from the same checkout.
3. Run `python3 -B packaging/site/check_live.py` against the deployed build.
   Test a clean browser with a different locale, selecting and dismissing
   the hint, explicit language URLs and root navigation after a choice.

The root and bare help pages serve English. Only a deliberate language
preference can redirect the root. Keep all locale content static and use
language-prefixed support and privacy URLs in store listings.

Add each public store product ID independently to `published_stores` via
`MAC_STORE_ID` or `MICROSOFT_STORE_ID` in `packaging/site/build_site.py`.
Until a release is public, leave `PINPASTE_SITE_MANIFEST` unset.
For every deployment with public binaries, export `PINPASTE_SITE_MANIFEST`
pointing to the signed build-manifest.json beside its detached signature
and the 14 approved files. The build verifies them locally. Only links
and hashes go into the pages. The build stops when those files are older than
the version the texts describe (`DESCRIBED` in `packaging/site/render.py`), so
publish the release before the site.

## Permanent website download links

The site points directly to GitHub Releases using
`https://github.com/leaker/pinpaste/releases/latest/download/PinPaste-macos-arm64.dmg`.
The signing script also stages 14 fixed-name copies and
`SHA256SUMS-latest.txt` in the release directory. Keep the versioned files
for existing updaters. Upload **both sets** with the signed manifest and
checksums to the draft. Verify the GitHub digests before marking it Latest.

To regenerate the copies from a signed release, run
`python3 -B packaging/site/stage_latest.py path/to/build-manifest.json`.
Check the copies with `shasum -a 256 -c SHA256SUMS-latest.txt` in that directory.
Normal releases require no website deployment. The site build also generates
static redirects for the former `/download/` links.
