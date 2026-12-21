# Linux Packaging and Update Architecture

PinPaste targets 64-bit Linux desktops on `x64` (`x86_64`) and `arm64` (`aarch64`) across three direct distribution formats:

| Channel | Artifact naming | Installation scope | In-app update mechanism |
| :--- | :--- | :--- | :--- |
| `Channel::AppImage` | `PinPaste-{version}-linux-{cpu}.AppImage` (`cpu` = `x64` \| `arm64`) | Single-file user executable (`$APPIMAGE`) | AppImageUpdate zsync reconstruction and verified helper replacement |
| `Channel::LinuxArchive` | `pinpaste-{version}-linux-{cpu}.tar.gz` (`cpu` = `x64` \| `arm64`) | User-writable directory or `~/.local` prefix | Native Rust update helper with startup confirmation and automatic rollback |
| `Channel::Debian` | `pinpaste_{version}_{arch}.deb` (`arch` = `amd64` \| `arm64`) | System package (`/usr/bin/pinpaste`) | Polkit-gated (`pkexec`) system `apt-get install` using the Ed25519-verified `.deb` |

## 1. Build and Packaging (`packaging/ci/package-linux.sh`)

`packaging/ci/package-linux.sh --arch <x64|arm64>` produces all three Linux deliverables and their `.sha256` sidecars in a single run:

1. **Standalone native update helper (`pinpaste-update-helper`)**:
   - Compiled directly from `packaging/linux/update-helper.rs` with standalone `rustc --edition 2024 -O -C strip=symbols -C panic=abort`.
   - Uses only Rust `std` (no external crates, no `build.rs`, and no pre-generated files required during `cargo build` or `cargo test`).
   - Bundled inside every package format so it carries zero GUI or FUSE shared-library dependencies:
     - Portable tarball: `pinpaste-{version}-linux-{cpu}/lib/pinpaste/pinpaste-update-helper`
     - AppImage: `usr/lib/pinpaste/pinpaste-update-helper`
     - Debian package: `/usr/lib/pinpaste/pinpaste-update-helper`
2. **Type 2 AppImage (`PinPaste-{version}-linux-{cpu}.AppImage`)**:
   - Built with `mksquashfs` (`squashfs-tools`) and the pinned `AppImage/type2-runtime` release (`20251108`), verified against immutable SHA-256 digests (`runtime-x86_64` and `runtime-aarch64`).
   - Pass `--appimage-runtime <path>` (or `PINPASTE_APPIMAGE_RUNTIME`) for an offline runtime. Prepopulate the pinned CLI archive in
     `$XDG_CACHE_HOME/pinpaste/appimageupdate-2.0.0-alpha-1-20251018/` for fully offline builds.
   - `packaging/linux/appimage-update.sh` extracts the CLI and required libraries
     from the pinned AppImageUpdate archive. `appimage-info.py` writes a per-CPU
     zsync URL into the reserved ELF section before hashing the final image.
   - Uses `packaging/linux/AppRun` as entrypoint, keeping host `glibc`, Wayland/X11, GTK 3, and Vulkan/Mesa drivers native while optionally appending Ayatana AppIndicator libraries as a low-priority `LD_LIBRARY_PATH` fallback.
3. **Portable `.tar.gz` and Debian `.deb`**:
   - Retained with FreeDesktop `.desktop`, AppStream metainfo (`dev.pinpaste.PinPaste.metainfo.xml`), and `hicolor` icon hierarchy.

Install Ubuntu 24.04 packaging dependencies with:

```sh
bash packaging/ci/install-linux-deps.sh
```

## 2. In-App Update Verification and Installation (`updates/linux.rs`)

Before `updates::install` invokes `linux::apply`, PinPaste has already verified:

1. `build-manifest.json` against the embedded Ed25519 publisher public key (`update-public.hex`).
2. Exact artifact filename, byte length, and SHA-256 digest inside a private `0700` temporary directory (`pinpaste-update-*`).

The client runs the bundled AppImageUpdate CLI against a temporary copy of
the live AppImage. Its zsync control file uses the stable GitHub Latest URL
and references a versioned release. APT users with current package lists
first fetch the exact version via `apt-get download`. Missing tools, unavailable
sources or invalid results fall back to PinPaste's signed release download.
Cancellation stops the native downloader and its workers. Every candidate must
match the signed manifest before installation.

### AppImage and Portable Tarball Updates

1. `linux::apply` validates ELF headers, CPU architecture (`e_machine`), non-symlink target ownership, and (for AppImage) the Type 2 `AI\x02` signature at byte offset `8` and `$APPIMAGE` target path.
2. The candidate binary or `.AppImage` is staged atomically in the target's parent directory as `.pinpaste-stage-*.new` (verifying write permissions and free disk space before the running UI exits).
3. `pinpaste-update-helper` is copied into the private `0700` temporary directory (falling back to `.pinpaste-helper-*` next to the target if `/tmp` is mounted `noexec`) and acknowledges initialization via `helper-ack`.
4. After the old process exits (and any previous `$APPDIR` FUSE mount detaches), the helper creates a same-directory backup (`.pinpaste-backup-*.bak` via hard link with copy fallback for exFAT/FAT32 drives) and atomically renames the staged file over the target.

### Startup Confirmation and Rollback Protocol

- **Candidate launch**:
  - `PINPASTE_UPDATE_READY=<abs-path-in-private-0700-temp-dir>` (file does not exist prior to launch)
  - `PINPASTE_UPDATE_VERSION=<pure-semver>` (for example `1.0.1`, without a `v` prefix)
  - `PINPASTE_UPDATE_FAILED` and `PINPASTE_FAILED_VERSION` are unset; stale AppImage runtime variables (`APPIMAGE`, `APPDIR`, `ARGV0`, `OWD`, and `$APPDIR`-prefixed `PATH` / `LD_LIBRARY_PATH` / `XDG_DATA_DIRS` entries) are stripped.
  - Once initialized, the main application opens `PINPASTE_UPDATE_READY` with `create_new` (`O_CREAT | O_EXCL`) and writes the pure version string.
- **Timeout or crash rollback**:
  - If the candidate exits early, writes an unexpected version, or fails to create `PINPASTE_UPDATE_READY` within the confirmation timeout (default 30 seconds), the helper terminates the candidate (`SIGTERM` then `SIGKILL` + `wait` so the single-instance lock is released), atomically renames the backup back over the target, and relaunches the previous version with:
    - `PINPASTE_UPDATE_FAILED=1`
    - `PINPASTE_FAILED_VERSION=<failed-pure-semver>` (prevents automatic re-install loops for the failing release)
    - `PINPASTE_UPDATE_READY` and `PINPASTE_UPDATE_VERSION` unset.
- **Arbitrary-deletion prevention**:
  - `pinpaste-update-helper` never calls recursive directory deletion (`remove_dir_all`). It validates `0700` ownership and the `pinpaste-update-` directory prefix, unlinks only its fixed owned regular files (`ready`, `helper-ack`, `pinpaste-update-helper`), and calls non-recursive `rmdir`.

### Debian / Ubuntu Package Updates (`Channel::Debian`)

1. `linux::apply` verifies the downloaded `.deb` archive header and inspects `Package`, `Version`, and `Architecture` via `dpkg-deb --field` with a 15-second command timeout.
2. Installation runs through Polkit and system APT (300-second timeout, keeping the system's default `_apt` sandbox for remote dependency fetches):
   ```sh
   /usr/bin/pkexec /usr/bin/env DEBIAN_FRONTEND=noninteractive /usr/bin/apt-get \
     -o DPkg::Lock::Timeout=60 \
     -o Acquire::Retries=2 \
     -o Acquire::http::Timeout=30 \
     -o Acquire::https::Timeout=30 \
     -o Dpkg::Options::=--force-confdef \
     -o Dpkg::Options::=--force-confold \
     install -y -- /path/to/pinpaste_<version>_<arch>.deb
   ```
3. Dismissing or cancelling the authorization prompt (`pkexec` exit codes `126` / `127`) aborts cleanly without altering `/usr/bin/pinpaste` or quitting the running session.
4. Once APT completes, `/usr/lib/pinpaste/pinpaste-update-helper --mode relaunch` waits for the previous process to exit, removes the temporary directory, and starts `/usr/bin/pinpaste`.

## 3. Offline Signed APT Repository Generation (`packaging/linux/build-apt-repo.sh`)

To generate a local, GPG-signed multi-architecture (`amd64` and `arm64`) APT repository layout without deploying or uploading anything:

```sh
bash packaging/linux/build-apt-repo.sh \
  --input-dir release-bundle \
  --output-dir target/apt-repo \
  --gpg-key "<KEY_FINGERPRINT>" \
  --base-url "https://apt.pinpaste.top"
```

Or using an isolated key file imported into an ephemeral temporary keyring:

```sh
bash packaging/linux/build-apt-repo.sh \
  --input-dir release-bundle \
  --output-dir target/apt-repo \
  --gpg-private-key-file /path/to/apt-signing-key.asc \
  --passphrase-file /path/to/passphrase.txt
```

Generated layout under `--output-dir`:

- `pool/main/p/pinpaste/pinpaste_<version>_{amd64,arm64}.deb`
- `dists/stable/main/binary-{amd64,arm64}/{Packages,Packages.gz}`
- `dists/stable/{Release,InRelease,Release.gpg}` (signed with `SHA512` and self-verified via `gpgv`)
- `pinpaste-archive-keyring.gpg` (binary keyring for `/usr/share/keyrings/`) and `pinpaste-archive-keyring.asc`
- `pinpaste.sources` (DEB822 `Signed-By` client snippet) and `pinpaste.list` (when `--base-url` is provided)

## 4. CI Verification (`packaging/ci/test-update-linux.sh`)

```sh
bash packaging/ci/test-update-linux.sh dist/linux-x64/*.tar.gz
```

Exercises `.tar.gz`, `.AppImage`, and `.deb` layouts, SHA-256 sidecars, startup confirmation, crash/timeout/version-mismatch rollbacks (`PINPASTE_UPDATE_FAILED=1` and `PINPASTE_FAILED_VERSION`), Debian relaunch cleanup, path-deletion guards, and offline APT repository signing under per-command timeouts.

## 5. Build on the release Mac

Use `bash packaging/linux/apt-macos.sh target/manifest target/apt-1.0.0`
with a fresh output directory. Run `--init` only for a brand new signing
identity. Restore the original key on a replacement machine. The dedicated
GPG home is `~/.local/share/pinpaste-signing/apt`. Back it up offline along
with the recovery material for the local Keychain item
`dev.pinpaste.apt-signing` (account `PinPaste`). The signing key has a two-year
expiry. Extend it and distribute the refreshed public key before expiry.

The script checks both DEB hashes and builds an Ubuntu tools image if absent.
Only package and index data are mounted read-only in the isolated containers.
Signing runs on macOS. A separate offline APT client verifies the signed index,
downloads each architecture and compares the result byte for byte. The output
uses `https://apt.pinpaste.top` as its proposed public URL. No files are deployed.


## 6. GitHub Latest APT repository

The `github/` directory contains a flat signed index and a DEB822 source for
GitHub Releases Latest. Publish its five files alongside the two versioned
DEBs. This layout works independently of the optional apt.pinpaste.top host.
The release Mac tests both layouts in isolated APT clients before staging.
Keep the same APT signing identity across releases.

Enabling the source is optional. After authenticating the archive key against
a trusted fingerprint, install the keyring in `/usr/share/keyrings/` and
`pinpaste.sources` in `/etc/apt/sources.list.d/`, then run `apt-get update`.
The app never adds a trusted key or changes system sources automatically.
