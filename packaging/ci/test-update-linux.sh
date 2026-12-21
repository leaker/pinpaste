#!/usr/bin/env bash
# Verify Linux release artifacts (.tar.gz, .AppImage, .deb), exercise the native Rust
# update helper (startup confirmation, crash/timeout/mismatch rollback, and path safety),
# and validate offline signed APT repository generation.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

run_timed() {
  local secs="$1"
  shift
  if command -v timeout >/dev/null 2>&1; then
    timeout "$secs" "$@"
  else
    python3 - "$secs" "$@" <<'PY'
import subprocess, sys
secs = float(sys.argv[1])
res = subprocess.run(sys.argv[2:], timeout=secs)
sys.exit(res.returncode)
PY
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

verify_sidecar() {
  local file="$1"
  local sidecar="${file}.sha256"
  if [[ -f "$sidecar" ]]; then
    local actual expected_hash expected_name
    actual="$(sha256_of "$file")"
    expected_hash="$(awk '{print tolower($1)}' "$sidecar")"
    expected_name="$(awk '{print $NF}' "$sidecar")"
    [[ "$actual" == "$expected_hash" && "$expected_name" == "$(basename "$file")" ]] || {
      echo "error: sidecar checksum mismatch for $file" >&2
      exit 1
    }
  fi
}

WORK="$(mktemp -d)"
chmod 0700 "$WORK"
trap 'rm -rf "$WORK"' EXIT

ARCHIVE=""
APPIMAGE=""
DEB=""

if [[ $# -ge 1 && -d "$1" ]]; then
  DIST_DIR="$1"
  for f in "$DIST_DIR"/*.tar.gz; do [[ -f "$f" ]] && ARCHIVE="$f" && break; done
  for f in "$DIST_DIR"/*.AppImage; do [[ -f "$f" ]] && APPIMAGE="$f" && break; done
  for f in "$DIST_DIR"/*.deb; do [[ -f "$f" ]] && DEB="$f" && break; done
else
  for arg in "$@"; do
    case "$arg" in
      *.tar.gz) ARCHIVE="$arg" ;;
      *.AppImage) APPIMAGE="$arg" ;;
      *.deb) DEB="$arg" ;;
    esac
  done
  if [[ -n "$ARCHIVE" ]]; then
    SIBLING_DIR="$(dirname "$ARCHIVE")"
    if [[ -z "$APPIMAGE" ]]; then
      for f in "$SIBLING_DIR"/PinPaste-*-linux-*.AppImage; do [[ -f "$f" ]] && APPIMAGE="$f" && break; done
    fi
    if [[ -z "$DEB" ]]; then
      for f in "$SIBLING_DIR"/pinpaste_*.deb; do [[ -f "$f" ]] && DEB="$f" && break; done
    fi
  fi
fi

if [[ -z "$ARCHIVE" || ! -f "$ARCHIVE" ]]; then
  echo "error: Linux .tar.gz archive not found (usage: $0 <archive.tar.gz|dist-dir>)" >&2
  exit 1
fi

# 1. Verify portable .tar.gz layout and sidecar
verify_sidecar "$ARCHIVE"
ROOT_NAME="$(basename "$ARCHIVE" .tar.gz)"
run_timed 30 tar -xzf "$ARCHIVE" -C "$WORK" \
  "$ROOT_NAME/bin/pinpaste" \
  "$ROOT_NAME/lib/pinpaste/pinpaste-update-helper"
test -x "$WORK/$ROOT_NAME/bin/pinpaste"
test -x "$WORK/$ROOT_NAME/lib/pinpaste/pinpaste-update-helper"

PACKAGED_HELPER="$WORK/$ROOT_NAME/lib/pinpaste/pinpaste-update-helper"

# 2. Verify Type 2 AppImage header, embedded SquashFS superblock, and AppDir layout
if [[ -n "$APPIMAGE" && -f "$APPIMAGE" ]]; then
  verify_sidecar "$APPIMAGE"
  SQFS_OFFSET="$(python3 - "$APPIMAGE" <<'PY'
import pathlib, struct, sys

path = pathlib.Path(sys.argv[1])
data = path.read_bytes()
if len(data) < 64 or data[:4] != b"\x7fELF" or data[8:11] != b"AI\x02":
    raise SystemExit(f"error: {path} lacks valid 64-bit ELF + Type 2 AppImage AI\\x02 header")
(_etype, e_machine, _ever, _eentry, _ephoff, e_shoff, _eflags, _eehsize, _ephentsize, _ephnum, e_shentsize, e_shnum, _eshstrndx) = struct.unpack("<HHIQQQIHHHHHH", data[16:64])
if e_machine not in (62, 183):
    raise SystemExit(f"error: unexpected AppImage ELF e_machine={e_machine}")
sht_end = e_shoff + e_shentsize * e_shnum
last_sh = data[e_shoff + (e_shnum - 1) * e_shentsize : e_shoff + e_shnum * e_shentsize]
sh_offset, sh_size = struct.unpack("<QQ", last_sh[24:40])
offset = max(sht_end, sh_offset + sh_size)
if data[offset : offset + 4] != b"hsqs":
    raise SystemExit(f"error: missing SquashFS superblock ('hsqs') at offset {offset} in {path}")
arch = "arm64" if e_machine == 183 else "x64"
info = f"zsync|https://github.com/leaker/pinpaste/releases/latest/download/PinPaste-linux-{arch}.AppImage.zsync"
if (info.encode() + b"\0") not in data[:offset]:
    raise SystemExit("missing or wrong-architecture AppImage update URL")
print(offset)
PY
)"
  if command -v unsquashfs >/dev/null 2>&1; then
    if [[ "$(uname -m)" == aarch64 && "$APPIMAGE" == *-arm64.AppImage ]] ||
       [[ "$(uname -m)" == x86_64 && "$APPIMAGE" == *-x64.AppImage ]]; then
      run_timed 30 unsquashfs -no-progress -o "$SQFS_OFFSET" -d "$WORK/native" "$APPIMAGE" usr/lib/pinpaste/update
      run_timed 15 "$WORK/native/usr/lib/pinpaste/update/usr/bin/appimageupdatetool" --describe "$APPIMAGE"
    fi
    SQFS_LIST="$(run_timed 30 unsquashfs -o "$SQFS_OFFSET" -l "$APPIMAGE")"
    for entry in \
      "squashfs-root/usr/lib/pinpaste/update/usr/bin/appimageupdatetool" \
      "squashfs-root/usr/lib/pinpaste/update/usr/lib/libappimageupdate.so" \
      "squashfs-root/AppRun" \
      "squashfs-root/pinpaste.desktop" \
      "squashfs-root/pinpaste.png" \
      "squashfs-root/.DirIcon" \
      "squashfs-root/usr/bin/pinpaste" \
      "squashfs-root/usr/lib/pinpaste/pinpaste-update-helper" \
      "squashfs-root/usr/share/metainfo/dev.pinpaste.PinPaste.metainfo.xml"; do
      grep -Fq "$entry" <<<"$SQFS_LIST" || {
        echo "error: AppImage missing expected entry: $entry" >&2
        exit 1
      }
    done
  fi
fi

# 3. Verify .deb metadata, contents, and offline signed APT repository generator
if [[ -n "$DEB" && -f "$DEB" ]] && command -v dpkg-deb >/dev/null 2>&1; then
  verify_sidecar "$DEB"
  test "$(run_timed 15 dpkg-deb --field "$DEB" Package)" = "pinpaste"
  DEB_CONTENTS="$(run_timed 15 dpkg-deb -c "$DEB")"
  grep -Fq "./usr/bin/pinpaste" <<<"$DEB_CONTENTS"
  grep -Fq "./usr/lib/pinpaste/pinpaste-update-helper" <<<"$DEB_CONTENTS"

  if command -v apt-ftparchive >/dev/null 2>&1 && command -v gpg >/dev/null 2>&1 && command -v gpgv >/dev/null 2>&1; then
    TEST_GNUPG="$WORK/gnupg"
    mkdir -p "$TEST_GNUPG"
    chmod 0700 "$TEST_GNUPG"
    run_timed 30 gpg --homedir "$TEST_GNUPG" --batch --passphrase '' \
      --quick-generate-key "PinPaste CI Test <ci@pinpaste.invalid>" ed25519 sign 1d
    TEST_KEY_FPR="$(run_timed 15 gpg --homedir "$TEST_GNUPG" --batch --with-colons --list-secret-keys \
      | awk -F: '$1 == "fpr" { print $10; exit }')"
    APT_OUT="$WORK/apt-repo"
    run_timed 60 bash "$REPO_ROOT/packaging/linux/build-apt-repo.sh" \
      --deb "$DEB" \
      --output-dir "$APT_OUT" \
      --gnupghome "$TEST_GNUPG" \
      --gpg-key "$TEST_KEY_FPR" \
      --base-url "https://apt.pinpaste.top"
    test -s "$APT_OUT/pinpaste-archive-keyring.gpg"
    test -s "$APT_OUT/dists/stable/InRelease"
    test -s "$APT_OUT/dists/stable/Release.gpg"
    test -s "$APT_OUT/pinpaste.sources"
    run_timed 15 gpgv --keyring "$APT_OUT/github/pinpaste-archive-keyring.gpg" "$APT_OUT/github/InRelease"
    grep -Fxq "Filename: $(basename "$DEB")" "$APT_OUT/github/Packages"
    gzip -dc "$APT_OUT/github/Packages.gz" | cmp - "$APT_OUT/github/Packages"
    run_timed 15 gpgv --keyring "$APT_OUT/pinpaste-archive-keyring.gpg" "$APT_OUT/dists/stable/InRelease" >/dev/null
    deb_arch=$(dpkg-deb --field "$DEB" Architecture)
    grep -qx "Package: pinpaste" "$APT_OUT/dists/stable/main/binary-$deb_arch/Packages"
    printf 'tampered\n' >> "$APT_OUT/dists/stable/Release"
    if gpgv --keyring "$APT_OUT/pinpaste-archive-keyring.gpg" "$APT_OUT/dists/stable/Release.gpg" "$APT_OUT/dists/stable/Release" 2>/dev/null; then
      echo 'tampered repository metadata accepted' >&2
      exit 1
    fi
    DEB_ARCH="$(run_timed 15 dpkg-deb --field "$DEB" Architecture)"
    grep -Fq "Package: pinpaste" "$APT_OUT/dists/stable/main/binary-${DEB_ARCH}/Packages"
  fi
fi

# 4. Select runnable native Rust helper binary (use packaged ELF on matching Linux host, else compile for host)
HELPER_EXEC="$PACKAGED_HELPER"
if ! run_timed 5 "$HELPER_EXEC" >/dev/null 2>&1; then
  # An invalid/no-arg invocation of a runnable helper returns exit code 1 with usage error on stderr;
  # exit code 126/127 indicates foreign architecture / OS format.
  set +e
  ERR_OUT="$("$HELPER_EXEC" 2>&1)"
  RC=$?
  set -e
  if [[ "$RC" -ne 1 || "$ERR_OUT" != *"pinpaste-update-helper:"* ]]; then
    HELPER_EXEC="$WORK/host-pinpaste-update-helper"
    run_timed 30 rustc --edition 2024 -O -C strip=symbols -C panic=abort \
      "$REPO_ROOT/packaging/linux/update-helper.rs" -o "$HELPER_EXEC"
  fi
fi

make_temp_update_dir() {
  local d
  d="$(mktemp -d "$WORK/pinpaste-update-XXXXXXXX")"
  chmod 0700 "$d"
  printf '%s\n' "$d"
}

write_old_probe() {
  local dest="$1"
  local record="$2"
  cat > "$dest" <<EOF
#!/usr/bin/env python3
import os, pathlib
info = "\\n".join([
    "ROLE=old",
    f"READY={os.environ.get('PINPASTE_UPDATE_READY', '')}",
    f"VERSION={os.environ.get('PINPASTE_UPDATE_VERSION', '')}",
    f"FAILED={os.environ.get('PINPASTE_UPDATE_FAILED', '')}",
    f"FAILED_VERSION={os.environ.get('PINPASTE_FAILED_VERSION', '')}",
    f"APPIMAGE={os.environ.get('APPIMAGE', '')}",
    f"APPDIR={os.environ.get('APPDIR', '')}",
])
pathlib.Path(${record@Q}).write_text(info + "\\n", encoding="utf-8")
EOF
  chmod 0755 "$dest"
}

# Scenario A: Startup confirmation succeeds (works with spaces in paths and cleans stale AppImage env)
for label in "old pinpaste" "PinPaste 1.0.0-linux.AppImage"; do
  LIVE_DIR="$WORK/live-${label// /_}"
  mkdir -p "$LIVE_DIR"
  TARGET="$LIVE_DIR/$label"
  STAGED="$LIVE_DIR/.pinpaste-stage-test.new"
  RECORD="$LIVE_DIR/probe.log"
  PRIV_TMP="$(make_temp_update_dir)"
  HELPER_COPY="$PRIV_TMP/pinpaste-update-helper"
  cp "$HELPER_EXEC" "$HELPER_COPY"
  chmod 0700 "$HELPER_COPY"

  write_old_probe "$TARGET" "$RECORD"
  cat > "$STAGED" <<EOF
#!/usr/bin/env python3
import os, pathlib, time
ready = os.environ["PINPASTE_UPDATE_READY"]
ver = os.environ["PINPASTE_UPDATE_VERSION"]
assert os.path.isabs(ready), "PINPASTE_UPDATE_READY must be absolute"
fd = os.open(ready, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
try:
    os.write(fd, ver.encode("utf-8"))
finally:
    os.close(fd)
info = "\\n".join([
    "ROLE=new",
    f"VERSION={ver}",
    f"FAILED={os.environ.get('PINPASTE_UPDATE_FAILED', '')}",
    f"FAILED_VERSION={os.environ.get('PINPASTE_FAILED_VERSION', '')}",
    f"APPIMAGE={os.environ.get('APPIMAGE', '')}",
    f"APPDIR={os.environ.get('APPDIR', '')}",
    f"PATH={os.environ.get('PATH', '')}",
])
pathlib.Path(${RECORD@Q}).write_text(info + "\\n", encoding="utf-8")
time.sleep(0.3)
EOF
  chmod 0755 "$STAGED"

  sleep 0.2 &
  OLD_PID=$!
  FAKE_APPDIR="$WORK/fake-mount"
  APPIMAGE="/stale/old.AppImage" \
  APPDIR="$FAKE_APPDIR" \
  OWD="/tmp" \
  ARGV0="old.AppImage" \
  PATH="$FAKE_APPDIR/usr/bin:$PATH" \
  run_timed 15 "$HELPER_COPY" \
    --mode replace \
    --old-pid "$OLD_PID" \
    --target "$TARGET" \
    --staged "$STAGED" \
    --temp-dir "$PRIV_TMP" \
    --version "1.2.3" \
    --old-appdir "$FAKE_APPDIR" \
    --self-cleanup "$HELPER_COPY" \
    --ready-timeout-ms 5000

  grep -Fxq "ROLE=new" "$RECORD"
  grep -Fxq "VERSION=1.2.3" "$RECORD"
  grep -Fxq "FAILED=" "$RECORD"
  grep -Fxq "FAILED_VERSION=" "$RECORD"
  grep -Fxq "APPIMAGE=" "$RECORD"
  grep -Fxq "APPDIR=" "$RECORD"
  if grep -Fq "$FAKE_APPDIR" "$RECORD"; then
    echo "error: stale APPDIR leaked into new process environment" >&2
    exit 1
  fi
  test ! -e "$STAGED"
  test ! -d "$PRIV_TMP"
done

# Scenario B, C, D: Rollback on immediate crash, startup hang timeout, and version mismatch
for failure_kind in crash timeout mismatch; do
  LIVE_DIR="$WORK/rollback-$failure_kind"
  mkdir -p "$LIVE_DIR"
  TARGET="$LIVE_DIR/old pinpaste"
  STAGED="$LIVE_DIR/.pinpaste-stage-$failure_kind.new"
  RECORD="$LIVE_DIR/rollback.log"
  PRIV_TMP="$(make_temp_update_dir)"

  write_old_probe "$TARGET" "$RECORD"
  case "$failure_kind" in
    crash)
      cat > "$STAGED" <<'EOF'
#!/bin/sh
exit 1
EOF
      ;;
    timeout)
      cat > "$STAGED" <<'EOF'
#!/bin/sh
sleep 30
EOF
      ;;
    mismatch)
      cat > "$STAGED" <<'EOF'
#!/usr/bin/env python3
import os, time
ready = os.environ["PINPASTE_UPDATE_READY"]
fd = os.open(ready, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
os.write(fd, b"9.9.9")
os.close(fd)
time.sleep(10)
EOF
      ;;
  esac
  chmod 0755 "$STAGED"

  PINPASTE_UPDATE_READY="/stale" \
  PINPASTE_UPDATE_VERSION="0.0.1" \
  run_timed 15 "$HELPER_EXEC" \
    --mode replace \
    --old-pid 2147483647 \
    --target "$TARGET" \
    --staged "$STAGED" \
    --temp-dir "$PRIV_TMP" \
    --version "1.2.3" \
    --ready-timeout-ms 700

  for _ in $(seq 1 40); do [[ -f "$RECORD" ]] && break; sleep 0.05; done
  test -f "$RECORD"
  grep -Fxq "ROLE=old" "$RECORD"
  grep -Fxq "READY=" "$RECORD"
  grep -Fxq "VERSION=" "$RECORD"
  grep -Fxq "FAILED=1" "$RECORD"
  grep -Fxq "FAILED_VERSION=1.2.3" "$RECORD"
  test ! -e "$STAGED"
  test ! -d "$PRIV_TMP"
  if compgen -G "$LIVE_DIR/.pinpaste-backup-*.bak" >/dev/null; then
    echo "error: backup file leaked after $failure_kind rollback" >&2
    exit 1
  fi
done

# Scenario E: Debian relaunch mode clears update env vars and cleans private temp dir
RELAUNCH_DIR="$WORK/relaunch-deb"
mkdir -p "$RELAUNCH_DIR"
RELAUNCH_TARGET="$RELAUNCH_DIR/pinpaste"
RELAUNCH_RECORD="$RELAUNCH_DIR/relaunch.log"
RELAUNCH_TMP="$(make_temp_update_dir)"
write_old_probe "$RELAUNCH_TARGET" "$RELAUNCH_RECORD"

PINPASTE_UPDATE_READY="/stale" \
PINPASTE_UPDATE_VERSION="1.2.3" \
PINPASTE_UPDATE_FAILED="1" \
PINPASTE_FAILED_VERSION="1.2.3" \
run_timed 10 "$HELPER_EXEC" \
  --mode relaunch \
  --old-pid 2147483647 \
  --target "$RELAUNCH_TARGET" \
  --temp-dir "$RELAUNCH_TMP" \
  --version "1.2.3"

for _ in $(seq 1 40); do [[ -f "$RELAUNCH_RECORD" ]] && break; sleep 0.05; done
test -f "$RELAUNCH_RECORD"
grep -Fxq "READY=" "$RELAUNCH_RECORD"
grep -Fxq "VERSION=" "$RELAUNCH_RECORD"
grep -Fxq "FAILED=" "$RELAUNCH_RECORD"
grep -Fxq "FAILED_VERSION=" "$RELAUNCH_RECORD"
test ! -d "$RELAUNCH_TMP"

# Scenario F: Anti-arbitrary-deletion guard refuses unprefixed or non-0700 directories
UNSAFE_DIR="$WORK/user-precious-dir"
mkdir -p "$UNSAFE_DIR"
chmod 0700 "$UNSAFE_DIR"
printf 'keep\n' > "$UNSAFE_DIR/keep.txt"
if run_timed 5 "$HELPER_EXEC" \
  --mode relaunch \
  --old-pid 2147483647 \
  --target "$RELAUNCH_TARGET" \
  --temp-dir "$UNSAFE_DIR" \
  --version "1.2.3" >/dev/null 2>&1; then
  echo "error: helper accepted an unprefixed --temp-dir" >&2
  exit 1
fi
test -f "$UNSAFE_DIR/keep.txt"

echo "Verified Linux package layouts, native update helper handshakes/rollbacks, and APT repository signing."
