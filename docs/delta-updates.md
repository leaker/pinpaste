# Binary Delta Updates (Windows & Linux Direct Channels)

PinPaste supports publisher-signed binary delta updates to reduce download size
when upgrading from a previously retained release archive, with automatic
fallback to the full signed package whenever a delta is unavailable, skipped,
or fails verification.

---

## 1. Platform Scope

Each full release collects 14 artifacts across Windows, macOS, and Linux (`x64`
and `arm64`):

- **Generic Binary Deltas (`packaging/delta/generate-deltas.py` -> `deltas`)**
  cover the **10 Windows and Linux direct-update packages**:
  - `PinPaste-{version}-windows-{x64|arm64}-setup.exe`
  - `PinPaste-{version}-windows-{x64|arm64}-portable.zip`
  - `PinPaste-{version}-linux-{x64|arm64}.AppImage`
  - `pinpaste-{version}-linux-{x64|arm64}.tar.gz`
  - `pinpaste_{version}_{amd64|arm64}.deb`
- **Skipped macOS Artifacts (4 files)**:
  - `PinPaste-{version}-macos-{x64|arm64}.app.zip` uses Sparkle 2 `BinaryDelta`
    via `packaging/macos/make-delta.py` (recorded under `sparkle` in
    `build-manifest.json`).
  - `PinPaste-{version}-macos-{x64|arm64}.dmg` is manual first-install media
    and is never fetched by the updater.
- **Store Channels** (Microsoft Store MSIX, Mac App Store) disable direct
  update checks and never fetch manifests or delta patches.

---

## 2. Naming & Signed `build-manifest.json` Contract

Delta filenames follow a fixed deterministic convention:

```text
{target_filename}.from-{old_pure_semver}.delta
```

- `{target_filename}` is the exact target full-package filename in
  `build-manifest.json` `artifacts`.
- `{old_pure_semver}` is the pure stable SemVer `MAJOR.MINOR.PATCH` without a
  leading `v` prefix (for example,
  `PinPaste-1.0.1-windows-x64-portable.zip.from-1.0.0.delta`).

When one or more effective deltas are produced, `generate-deltas.py` writes the
optional `deltas` array into `build-manifest.json` (sorted by `filename`) while
preserving `artifacts` and any existing `sparkle` entries:

```json
{
  "name": "PinPaste",
  "version": "1.0.1",
  "artifacts": [
    {
      "filename": "PinPaste-1.0.1-windows-x64-portable.zip",
      "size_bytes": 8421376,
      "sha256": "..."
    }
  ],
  "deltas": [
    {
      "filename": "PinPaste-1.0.1-windows-x64-portable.zip.from-1.0.0.delta",
      "size_bytes": 1642110,
      "sha256": "<64-char lowercase hex sha256 of .delta file>",
      "base_sha256": "<64-char lowercase hex sha256 of v1.0.0 base archive>",
      "target": "PinPaste-1.0.1-windows-x64-portable.zip"
    }
  ]
}
```

If no candidate delta meets the savings threshold, `deltas` is omitted so older
and newer manifests remain clean.

---

## 3. Security & Fallback Model

1. **Publisher Authorization**: `packaging/sign-update.sh` verifies every file
   listed in `artifacts`, `deltas`, and `sparkle` on disk before signing the
   exact `build-manifest.json` bytes with the offline Ed25519 key. If
   `generate-deltas.py` modifies an already-signed manifest, any stale
   `build-manifest.json.sig` is deleted and must be regenerated.
2. **Untrusted Local Cache**: After a successful non-macOS update download or
   reconstruction, the client retains the verified archive under
   `<cache_root>/updates/`. That cached file is **never trusted on its own**;
   before applying a patch, both `transfer.rs` and `delta::apply` verify its
   size and SHA-256 against the signed `base_sha256`.
3. **Client API & Double Verification**:
   `crates/pinpaste-platform/src/updates/delta.rs` exposes:
   ```rust
   pub(super) fn apply(
       base: &std::path::Path,
       patch: &std::path::Path,
       output: &std::path::Path,
       expected_size: u64,
   ) -> anyhow::Result<()>
   ```
   `delta::apply` validates the `PPDLTA01` header, streams reconstruction into a
   sibling temporary file, verifies output length and target SHA-256 before
   atomically persisting `output`, and leaves no partial file on error. The
   caller (`updates::transfer`) re-verifies `output` against the signed full
   artifact's `size_bytes` and `sha256`, applies OS download markers
   (Mark-of-the-Web on Windows), and falls back to downloading the full archive
   if any step fails.

---

## 4. `PPDLTA01` Format & Resource Bounds

`crates/pinpaste-platform/src/updates/delta.rs` and
`packaging/delta/generate-deltas.py` implement a zero-extra-dependency
streaming block-reuse format (`PPDLTA01`):

- **Header (88 bytes, little-endian)**:
  - `0..8`: Magic `PPDLTA01`
  - `8..16`: `base_size: u64`
  - `16..24`: `target_size: u64`
  - `24..56`: `base_sha256: [u8; 32]`
  - `56..88`: `target_sha256: [u8; 32]`
- **Instruction Stream**:
  - `0x00` (`OP_END`): Must appear at exact EOF (trailing bytes are rejected).
  - `0x01` (`OP_COPY`): `offset: u64`, `len: u32` (`len >= 1`,
    `offset + len <= base_size`).
  - `0x02` (`OP_LITERAL`): `len: u32` (`len >= 1`), followed by `len` raw bytes.
- **Hard Resource Limits**:
  - Archive and patch ceiling: `256 MiB` (`MAX_ARCHIVE_SIZE` / `MAX_PATCH_SIZE`).
  - Maximum instruction count: `1,048,576` (`MAX_OPS`), with zero-length
    instructions forbidden to prevent CPU-amplification loops.
  - Client RAM footprint: Fixed `64 KiB` streaming buffer (`O(1)` memory).
  - Release-side encoder memory: Adaptive coprime `(stride, step)` anchor
    indexing with shift-hint probing keeps index size bounded up to `256 MiB`.
  - Filesystem safety: Symlinked `base`, `patch`, or `output` paths and in-place
    path aliasing are rejected.

---

## 5. Release & Verification Commands

### Generate and replay-verify release deltas (before signing)

```sh
# 1. Collect all 14 target artifacts and write unsigned build-manifest.json
python3 packaging/ci/collect-artifacts.py \
  --input-dir downloaded-artifacts \
  --output-dir target/manifest \
  --version 1.0.1

# 2. Generate Windows & Linux deltas from one or more verified previous releases
python3 packaging/delta/generate-deltas.py \
  --release-dir target/manifest \
  --base-dir prev-releases/1.0.0 \
  --max-ratio 0.90

# 3. (macOS) Add Sparkle BinaryDelta entries for arm64 and x64 .app.zip
# python3 packaging/macos/make-delta.py prev-releases/1.0.0/PinPaste-1.0.0-macos-arm64.app.zip \
#   target/manifest/PinPaste-1.0.1-macos-arm64.app.zip target/manifest/build-manifest.json

# 4. Sign the final manifest offline (verifies artifacts + deltas + sparkle)
packaging/sign-update.sh target/manifest/build-manifest.json
```

`generate-deltas.py` skips any delta whose size exceeds `--max-ratio` (default
`0.90`, strictly `< 1.0`) or equals/exceeds the full target package, replays
every emitted `.delta` against the on-disk base archive to confirm exact byte
and SHA-256 reconstruction, removes stale `.delta` files, and updates
`SHA256SUMS.txt` when present.

### Single-file diff and replay inspection

```sh
python3 packaging/delta/generate-deltas.py diff \
  --base old.pkg --target new.pkg --output new.pkg.from-1.0.0.delta --max-ratio 0.90

python3 packaging/delta/generate-deltas.py verify \
  --base old.pkg --patch new.pkg.from-1.0.0.delta --expected-size "$(wc -c < new.pkg | tr -d ' ')"
```

### Run automated replay and corruption test suites

```sh
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s packaging/delta -v
cargo test -p pinpaste-platform updates::delta
```
