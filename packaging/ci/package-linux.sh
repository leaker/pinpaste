#!/usr/bin/env bash
# Build and package PinPaste for Linux (x64 and arm64 only): portable .tar.gz, Type 2 .AppImage, and .deb.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

ARCH=""
RUST_TARGET=""
OUT_DIR=""
LOCKED="true"
BINARY_OVERRIDE=""
HELPER_OVERRIDE=""
APPIMAGE_RUNTIME_OVERRIDE="${PINPASTE_APPIMAGE_RUNTIME:-}"
SKIP_DEB=0
SKIP_APPIMAGE=0

# Pinned immutable AppImage Type 2 runtime release and SHA-256 digests.
APPIMAGE_RUNTIME_TAG="20251108"
APPIMAGE_RUNTIME_SHA256_X64="2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
APPIMAGE_RUNTIME_SHA256_ARM64="00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444"

while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch)
      ARCH="${2:-}"
      shift 2
      ;;
    --target)
      RUST_TARGET="${2:-}"
      shift 2
      ;;
    --out-dir)
      OUT_DIR="${2:-}"
      shift 2
      ;;
    --locked)
      LOCKED="${2:-}"
      shift 2
      ;;
    --binary)
      BINARY_OVERRIDE="${2:-}"
      shift 2
      ;;
    --helper-binary)
      HELPER_OVERRIDE="${2:-}"
      shift 2
      ;;
    --appimage-runtime)
      APPIMAGE_RUNTIME_OVERRIDE="${2:-}"
      shift 2
      ;;
    --skip-deb)
      SKIP_DEB=1
      shift
      ;;
    --skip-appimage)
      SKIP_APPIMAGE=1
      shift
      ;;
    -h|--help)
      cat <<'EOF'
Usage: package-linux.sh --arch <x64|arm64> [options]

Options:
  --arch <x64|arm64>          Target Linux architecture (required; x64 or arm64 only)
  --target <rust-triple>      Override Rust target triple
  --out-dir <dir>             Output directory (default: dist/linux-<arch>)
  --locked <true|false>       Enforce Cargo.lock with --locked (default: true)
  --binary <path>             Package an existing ELF binary instead of running cargo build
  --helper-binary <path>      Package an existing update-helper ELF instead of invoking rustc
  --appimage-runtime <path>   Use a local Type 2 AppImage runtime instead of the cached release
  --skip-deb                  Skip .deb creation (for non-Debian validation hosts)
  --skip-appimage             Skip .AppImage creation (for hosts without squashfs-tools)
EOF
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

case "$ARCH" in
  x64)
    DEFAULT_TARGET="x86_64-unknown-linux-gnu"
    DEB_ARCH="amd64"
    MULTIARCH_TRIPLET="x86_64-linux-gnu"
    APPIMAGE_RUNTIME_NAME="runtime-x86_64"
    APPIMAGE_RUNTIME_SHA256="$APPIMAGE_RUNTIME_SHA256_X64"
    EXPECTED_ELF_MACHINE=62
    ;;
  arm64)
    DEFAULT_TARGET="aarch64-unknown-linux-gnu"
    DEB_ARCH="arm64"
    MULTIARCH_TRIPLET="aarch64-linux-gnu"
    APPIMAGE_RUNTIME_NAME="runtime-aarch64"
    APPIMAGE_RUNTIME_SHA256="$APPIMAGE_RUNTIME_SHA256_ARM64"
    EXPECTED_ELF_MACHINE=183
    ;;
  *)
    echo "error: --arch must be 'x64' or 'arm64' (got: '${ARCH}')" >&2
    exit 1
    ;;
esac

RUST_TARGET="${RUST_TARGET:-$DEFAULT_TARGET}"
OUT_DIR="${OUT_DIR:-$REPO_ROOT/dist/linux-$ARCH}"
VERSION="$(python3 "$SCRIPT_DIR/read-metadata.py" --field version)"

DESKTOP_SRC="$REPO_ROOT/assets/platform/linux/pinpaste.desktop"
METAINFO_SRC="$REPO_ROOT/assets/platform/linux/dev.pinpaste.PinPaste.metainfo.xml"
ICONS_DIR="$REPO_ROOT/assets/icons"
HELPER_SRC="$REPO_ROOT/packaging/linux/update-helper.rs"
APPRUN_SRC="$REPO_ROOT/packaging/linux/AppRun"

for required_file in "$DESKTOP_SRC" "$METAINFO_SRC" "$ICONS_DIR/pinpaste.png" "$HELPER_SRC" "$APPRUN_SRC"; do
  if [[ ! -f "$required_file" ]]; then
    echo "error: missing required packaging asset: $required_file" >&2
    exit 1
  fi
done

verify_elf_header() {
  local bin_path="$1"
  local require_appimage="${2:-0}"
  python3 - "$bin_path" "$EXPECTED_ELF_MACHINE" "$ARCH" "$require_appimage" <<'PY'
import pathlib, struct, sys

bin_path = pathlib.Path(sys.argv[1])
expected_machine = int(sys.argv[2])
arch_label = sys.argv[3]
require_appimage = sys.argv[4] == "1"
hdr = bin_path.read_bytes()[:20]
if len(hdr) < 20 or hdr[:4] != b"\x7fELF":
    raise SystemExit(f"error: {bin_path} is not a valid ELF binary")
ei_class = hdr[4]
ei_data = hdr[5]
if ei_class != 2 or ei_data != 1:
    raise SystemExit(f"error: expected 64-bit little-endian ELF in {bin_path}")
if require_appimage and hdr[8:11] != b"AI\x02":
    raise SystemExit(f"error: missing Type 2 AppImage magic AI\\x02 in {bin_path}")
(_etype, e_machine) = struct.unpack("<HH", hdr[16:20])
if e_machine != expected_machine:
    raise SystemExit(
        f"error: ELF e_machine={e_machine} does not match expected {expected_machine} for {arch_label}"
    )
PY
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

write_sha256() {
  local artifact="$1"
  local dir base digest
  dir="$(dirname "$artifact")"
  base="$(basename "$artifact")"
  digest="$(sha256_of "$artifact")"
  printf '%s  %s\n' "$digest" "$base" > "$dir/$base.sha256"
}

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

if [[ -n "$BINARY_OVERRIDE" ]]; then
  BIN_PATH="$BINARY_OVERRIDE"
else
  CARGO_ARGS=(build --release -p pinpaste --target "$RUST_TARGET")
  if [[ "$LOCKED" == "true" ]]; then
    CARGO_ARGS+=(--locked)
  fi
  (cd "$REPO_ROOT" && cargo "${CARGO_ARGS[@]}")
  BIN_PATH="$REPO_ROOT/target/$RUST_TARGET/release/pinpaste"
fi

if [[ ! -f "$BIN_PATH" ]]; then
  echo "error: compiled Linux binary not found at $BIN_PATH" >&2
  exit 1
fi
verify_elf_header "$BIN_PATH" 0

# Build or validate the standalone native Rust update helper (zero external crates).
if [[ -n "$HELPER_OVERRIDE" ]]; then
  HELPER_BIN="$HELPER_OVERRIDE"
else
  if ! command -v rustc >/dev/null 2>&1; then
    echo "error: rustc is required to build packaging/linux/update-helper.rs" >&2
    exit 1
  fi
  HELPER_BIN="$WORK_DIR/pinpaste-update-helper"
  HOST_TRIPLE="$(rustc -vV | awk '/^host:/ {print $2}')"
  RUSTC_ARGS=(
    --edition 2024
    -O
    -C strip=symbols
    -C panic=abort
    --target "$RUST_TARGET"
  )
  if [[ -n "$HOST_TRIPLE" && "$HOST_TRIPLE" != "$RUST_TARGET" ]]; then
    LINKER_VAR="CARGO_TARGET_$(printf '%s' "$RUST_TARGET" | tr '[:lower:]-' '[:upper:]_')_LINKER"
    CUSTOM_LINKER="${!LINKER_VAR:-}"
    if [[ -z "$CUSTOM_LINKER" ]] && command -v "${MULTIARCH_TRIPLET}-gcc" >/dev/null 2>&1; then
      CUSTOM_LINKER="${MULTIARCH_TRIPLET}-gcc"
    fi
    if [[ -n "$CUSTOM_LINKER" ]]; then
      RUSTC_ARGS+=(-C "linker=$CUSTOM_LINKER")
    fi
  fi
  rustc "${RUSTC_ARGS[@]}" "$HELPER_SRC" -o "$HELPER_BIN"
fi

if [[ ! -f "$HELPER_BIN" ]]; then
  echo "error: compiled Linux update helper not found at $HELPER_BIN" >&2
  exit 1
fi
verify_elf_header "$HELPER_BIN" 0

RENDERED_METAINFO="$WORK_DIR/dev.pinpaste.PinPaste.metainfo.xml"
RELEASE_DATE="${SOURCE_DATE_EPOCH:+$(python3 -c 'import datetime,os;print(datetime.datetime.fromtimestamp(int(os.environ["SOURCE_DATE_EPOCH"]),datetime.timezone.utc).strftime("%Y-%m-%d"))')}"
RELEASE_DATE="${RELEASE_DATE:-$(date -u +%Y-%m-%d)}"

python3 - "$METAINFO_SRC" "$RENDERED_METAINFO" "$VERSION" "$RELEASE_DATE" <<'PY'
import pathlib, sys, xml.etree.ElementTree as ET

src, dst, version, rel_date = sys.argv[1:5]
tree = ET.parse(src)
root = tree.getroot()
releases = root.find("releases")
if releases is None:
    releases = ET.SubElement(root, "releases")
for child in list(releases):
    releases.remove(child)
ET.SubElement(releases, "release", {"version": version, "date": rel_date})
ET.indent(tree, space="  ")
tree.write(dst, encoding="utf-8", xml_declaration=True)
pathlib.Path(dst).write_text(pathlib.Path(dst).read_text(encoding="utf-8") + "\n", encoding="utf-8")
PY

if command -v desktop-file-validate >/dev/null 2>&1; then
  desktop-file-validate "$DESKTOP_SRC"
fi
if command -v appstreamcli >/dev/null 2>&1; then
  appstreamcli validate --no-net "$RENDERED_METAINFO"
fi

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

# 1. Portable tarball bundle
BUNDLE_NAME="pinpaste-${VERSION}-linux-${ARCH}"
TAR_STAGE="$WORK_DIR/$BUNDLE_NAME"
mkdir -p \
  "$TAR_STAGE/bin" \
  "$TAR_STAGE/lib/pinpaste" \
  "$TAR_STAGE/share/applications" \
  "$TAR_STAGE/share/metainfo" \
  "$TAR_STAGE/share/doc/pinpaste"

install -m 0755 "$BIN_PATH" "$TAR_STAGE/bin/pinpaste"
install -m 0755 "$HELPER_BIN" "$TAR_STAGE/lib/pinpaste/pinpaste-update-helper"
install -m 0644 "$DESKTOP_SRC" "$TAR_STAGE/share/applications/pinpaste.desktop"
install -m 0644 "$RENDERED_METAINFO" "$TAR_STAGE/share/metainfo/dev.pinpaste.PinPaste.metainfo.xml"
install -m 0644 "$REPO_ROOT/README.md" "$TAR_STAGE/share/doc/pinpaste/README.md"
install -m 0644 "$REPO_ROOT/LICENSE" "$TAR_STAGE/share/doc/pinpaste/LICENSE"
if [[ -f "$REPO_ROOT/README.zh-CN.md" ]]; then
  install -m 0644 "$REPO_ROOT/README.zh-CN.md" "$TAR_STAGE/share/doc/pinpaste/README.zh-CN.md"
fi
if [[ -f "$REPO_ROOT/assets/fonts/LICENSE-OFL.txt" ]]; then
  install -m 0644 "$REPO_ROOT/assets/fonts/LICENSE-OFL.txt" "$TAR_STAGE/share/doc/pinpaste/LICENSE-OFL.txt"
fi

python3 "$SCRIPT_DIR/prepare-linux-icons.py" \
  --icons-dir "$ICONS_DIR" \
  --dest-hicolor "$TAR_STAGE/share/icons/hicolor"

cat > "$TAR_STAGE/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
install -d "$PREFIX/bin" "$PREFIX/lib/pinpaste" "$PREFIX/share/applications" "$PREFIX/share/metainfo"
install -m 0755 "$HERE/bin/pinpaste" "$PREFIX/bin/pinpaste"
install -m 0755 "$HERE/lib/pinpaste/pinpaste-update-helper" "$PREFIX/lib/pinpaste/pinpaste-update-helper"
install -m 0644 "$HERE/share/applications/pinpaste.desktop" "$PREFIX/share/applications/pinpaste.desktop"
install -m 0644 "$HERE/share/metainfo/dev.pinpaste.PinPaste.metainfo.xml" "$PREFIX/share/metainfo/dev.pinpaste.PinPaste.metainfo.xml"
cp -R "$HERE/share/icons" "$PREFIX/share/"
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$PREFIX/share/applications" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -f "$PREFIX/share/icons/hicolor/index.theme" ]]; then
  gtk-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" >/dev/null 2>&1 || true
fi
echo "Installed PinPaste to $PREFIX/bin/pinpaste"
EOF
chmod 0755 "$TAR_STAGE/install.sh"

cat > "$TAR_STAGE/uninstall.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
PREFIX="${PREFIX:-$HOME/.local}"
rm -f "$PREFIX/bin/pinpaste" \
      "$PREFIX/lib/pinpaste/pinpaste-update-helper" \
      "$PREFIX/share/applications/pinpaste.desktop" \
      "$PREFIX/share/metainfo/dev.pinpaste.PinPaste.metainfo.xml" \
      "$PREFIX/share/icons/hicolor/scalable/apps/pinpaste.svg"
rmdir "$PREFIX/lib/pinpaste" 2>/dev/null || true
for sz in 16 24 32 48 64 96 128 256 512 1024; do
  rm -f "$PREFIX/share/icons/hicolor/${sz}x${sz}/apps/pinpaste.png"
done
echo "Uninstalled PinPaste from $PREFIX"
EOF
chmod 0755 "$TAR_STAGE/uninstall.sh"

TARBALL_PATH="$OUT_DIR/${BUNDLE_NAME}.tar.gz"
if [[ "$(tar --version 2>/dev/null || true)" == *"GNU tar"* ]]; then
  (cd "$WORK_DIR" && GZIP=-n tar --sort=name --owner=0 --group=0 --numeric-owner -czf "$TARBALL_PATH" "$BUNDLE_NAME")
else
  (cd "$WORK_DIR" && COPYFILE_DISABLE=1 tar -czf "$TARBALL_PATH" "$BUNDLE_NAME")
fi
write_sha256 "$TARBALL_PATH"

# 2. Portable Type 2 AppImage (PinPaste-{version}-linux-{cpu}.AppImage)
if [[ "$SKIP_APPIMAGE" -eq 0 ]]; then
  if ! command -v mksquashfs >/dev/null 2>&1; then
    echo "error: mksquashfs (squashfs-tools) is required to build AppImages (pass --skip-appimage to skip)" >&2
    exit 1
  fi

  if [[ -n "$APPIMAGE_RUNTIME_OVERRIDE" ]]; then
    RUNTIME_PATH="$APPIMAGE_RUNTIME_OVERRIDE"
    if [[ ! -f "$RUNTIME_PATH" ]]; then
      echo "error: --appimage-runtime file not found: $RUNTIME_PATH" >&2
      exit 1
    fi
  else
    RUNTIME_CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/pinpaste/type2-runtime-${APPIMAGE_RUNTIME_TAG}"
    mkdir -p "$RUNTIME_CACHE_DIR"
    RUNTIME_PATH="$RUNTIME_CACHE_DIR/$APPIMAGE_RUNTIME_NAME"
    if [[ ! -f "$RUNTIME_PATH" || "$(sha256_of "$RUNTIME_PATH")" != "$APPIMAGE_RUNTIME_SHA256" ]]; then
      RUNTIME_URL="https://github.com/AppImage/type2-runtime/releases/download/${APPIMAGE_RUNTIME_TAG}/${APPIMAGE_RUNTIME_NAME}"
      RUNTIME_TMP="$WORK_DIR/${APPIMAGE_RUNTIME_NAME}.download"
      curl --fail --silent --show-error --location \
        --connect-timeout 15 --max-time 120 --retry 3 \
        "$RUNTIME_URL" -o "$RUNTIME_TMP"
      DOWNLOADED_SHA="$(sha256_of "$RUNTIME_TMP")"
      if [[ "$DOWNLOADED_SHA" != "$APPIMAGE_RUNTIME_SHA256" ]]; then
        echo "error: AppImage runtime SHA-256 mismatch for $APPIMAGE_RUNTIME_NAME (got $DOWNLOADED_SHA, expected $APPIMAGE_RUNTIME_SHA256)" >&2
        exit 1
      fi
      install -m 0755 "$RUNTIME_TMP" "$RUNTIME_PATH"
    fi
  fi
  verify_elf_header "$RUNTIME_PATH" 1

  APPDIR="$WORK_DIR/PinPaste.AppDir"
  mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/lib/pinpaste" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/metainfo" \
    "$APPDIR/usr/share/doc/pinpaste"

  install -m 0755 "$APPRUN_SRC" "$APPDIR/AppRun"
  install -m 0755 "$BIN_PATH" "$APPDIR/usr/bin/pinpaste"
  install -m 0755 "$HELPER_BIN" "$APPDIR/usr/lib/pinpaste/pinpaste-update-helper"
  install -m 0644 "$DESKTOP_SRC" "$APPDIR/pinpaste.desktop"
  install -m 0644 "$DESKTOP_SRC" "$APPDIR/usr/share/applications/pinpaste.desktop"
  install -m 0644 "$RENDERED_METAINFO" "$APPDIR/usr/share/metainfo/dev.pinpaste.PinPaste.metainfo.xml"
  install -m 0644 "$REPO_ROOT/README.md" "$APPDIR/usr/share/doc/pinpaste/README.md"
  install -m 0644 "$REPO_ROOT/LICENSE" "$APPDIR/usr/share/doc/pinpaste/LICENSE"
  if [[ -f "$REPO_ROOT/README.zh-CN.md" ]]; then
    install -m 0644 "$REPO_ROOT/README.zh-CN.md" "$APPDIR/usr/share/doc/pinpaste/README.zh-CN.md"
  fi
  if [[ -f "$REPO_ROOT/assets/fonts/LICENSE-OFL.txt" ]]; then
    install -m 0644 "$REPO_ROOT/assets/fonts/LICENSE-OFL.txt" "$APPDIR/usr/share/doc/pinpaste/LICENSE-OFL.txt"
  fi

  cp -R "$TAR_STAGE/share/icons" "$APPDIR/usr/share/"
  install -m 0644 "$APPDIR/usr/share/icons/hicolor/256x256/apps/pinpaste.png" "$APPDIR/pinpaste.png"
  ln -s pinpaste.png "$APPDIR/.DirIcon"

  # Bundle optional Ayatana AppIndicator shared libraries as a low-priority fallback for distros without them,
  # while keeping glibc, GTK, Wayland, X11, and Vulkan/Mesa GPU drivers purely host-provided.
  SYS_LIB_DIR="/usr/lib/$MULTIARCH_TRIPLET"
  if [[ -d "$SYS_LIB_DIR" ]]; then
    for pattern in \
      "libayatana-appindicator3.so.1*" \
      "libayatana-indicator3.so.7*" \
      "libayatana-ido3-0.4.so.0*" \
      "libdbusmenu-gtk3.so.4*" \
      "libdbusmenu-glib.so.4*"; do
      for candidate in "$SYS_LIB_DIR"/$pattern; do
        [[ -e "$candidate" ]] || continue
        mkdir -p "$APPDIR/usr/lib/pinpaste/libs"
        cp -a "$candidate" "$APPDIR/usr/lib/pinpaste/libs/"
      done
    done
  fi

  SQUASHFS_PAYLOAD="$WORK_DIR/pinpaste.squashfs"
  SQFS_COMP_ARGS=(-comp gzip -b 128K)
  if mksquashfs -help 2>&1 | grep -q 'zstd'; then
    SQFS_COMP_ARGS=(-comp zstd -b 128K)
  fi
  SQFS_TIME_ARGS=()
  if [[ -z "${SOURCE_DATE_EPOCH:-}" ]] && mksquashfs -help 2>&1 | grep -q -- '-mkfs-time'; then
    SQFS_TIME_ARGS=(-mkfs-time 0)
  fi
  mksquashfs "$APPDIR" "$SQUASHFS_PAYLOAD" \
    -root-owned -noappend "${SQFS_COMP_ARGS[@]}" "${SQFS_TIME_ARGS[@]}" >/dev/null

  APPIMAGE_PATH="$OUT_DIR/PinPaste-${VERSION}-linux-${ARCH}.AppImage"
  cat "$RUNTIME_PATH" "$SQUASHFS_PAYLOAD" > "$APPIMAGE_PATH"
  chmod 0755 "$APPIMAGE_PATH"
  verify_elf_header "$APPIMAGE_PATH" 1
  write_sha256 "$APPIMAGE_PATH"
fi

# 3. Debian / Ubuntu binary package (.deb)
if [[ "$SKIP_DEB" -eq 0 ]]; then
  if ! command -v dpkg-deb >/dev/null 2>&1; then
    echo "error: dpkg-deb is required to build .deb packages (pass --skip-deb on non-Debian hosts)" >&2
    exit 1
  fi

  DEB_ROOT="$WORK_DIR/deb-root"
  mkdir -p \
    "$DEB_ROOT/DEBIAN" \
    "$DEB_ROOT/usr/bin" \
    "$DEB_ROOT/usr/lib/pinpaste" \
    "$DEB_ROOT/usr/share/applications" \
    "$DEB_ROOT/usr/share/metainfo" \
    "$DEB_ROOT/usr/share/doc/pinpaste"

  install -m 0755 "$BIN_PATH" "$DEB_ROOT/usr/bin/pinpaste"
  install -m 0755 "$HELPER_BIN" "$DEB_ROOT/usr/lib/pinpaste/pinpaste-update-helper"
  install -m 0644 "$DESKTOP_SRC" "$DEB_ROOT/usr/share/applications/pinpaste.desktop"
  install -m 0644 "$RENDERED_METAINFO" "$DEB_ROOT/usr/share/metainfo/dev.pinpaste.PinPaste.metainfo.xml"
  install -m 0644 "$REPO_ROOT/README.md" "$DEB_ROOT/usr/share/doc/pinpaste/README.md"
  install -m 0644 "$REPO_ROOT/LICENSE" "$DEB_ROOT/usr/share/doc/pinpaste/LICENSE"
  if [[ -f "$REPO_ROOT/assets/fonts/LICENSE-OFL.txt" ]]; then
    install -m 0644 "$REPO_ROOT/assets/fonts/LICENSE-OFL.txt" "$DEB_ROOT/usr/share/doc/pinpaste/LICENSE-OFL.txt"
  fi

  cat > "$DEB_ROOT/usr/share/doc/pinpaste/copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: PinPaste
Source: https://github.com/leaker/pinpaste

Files: *
Copyright: PinPaste Contributors
License: Apache-2.0

Files: assets/fonts/*
Copyright: 2022 The Maple Mono Project Authors
License: OFL-1.1
EOF

  python3 "$SCRIPT_DIR/prepare-linux-icons.py" \
    --icons-dir "$ICONS_DIR" \
    --dest-hicolor "$DEB_ROOT/usr/share/icons/hicolor" \
    --dest-pixmaps "$DEB_ROOT/usr/share/pixmaps"

  SHLIB_DEPENDS="libc6"
  if command -v dpkg-shlibdeps >/dev/null 2>&1; then
    SHLIB_WORK="$WORK_DIR/shlibdeps"
    mkdir -p "$SHLIB_WORK/debian"
    cat > "$SHLIB_WORK/debian/control" <<EOF
Source: pinpaste
Section: utils
Priority: optional
Maintainer: PinPaste Contributors <leaker@users.noreply.github.com>

Package: pinpaste
Architecture: $DEB_ARCH
Description: Lightweight screenshot, annotation, and always-on-top pin tool
EOF
    if (cd "$SHLIB_WORK" && dpkg-shlibdeps -O \
      "$DEB_ROOT/usr/bin/pinpaste" \
      "$DEB_ROOT/usr/lib/pinpaste/pinpaste-update-helper" > "$SHLIB_WORK/substvars" 2>/dev/null); then
      PARSED_DEPS="$(sed -n 's/^shlibs:Depends=//p' "$SHLIB_WORK/substvars" | tr -d '\n')"
      if [[ -n "$PARSED_DEPS" ]]; then
        SHLIB_DEPENDS="$PARSED_DEPS"
      fi
    fi
  fi

  INSTALLED_KB="$(du -sk "$DEB_ROOT/usr" | awk '{print $1}')"
  cat > "$DEB_ROOT/DEBIAN/control" <<EOF
Package: pinpaste
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${DEB_ARCH}
Installed-Size: ${INSTALLED_KB}
Maintainer: PinPaste Contributors <leaker@users.noreply.github.com>
Homepage: https://github.com/leaker/pinpaste
Depends: ${SHLIB_DEPENDS}
Recommends: libayatana-appindicator3-1 | libappindicator3-1, xdg-desktop-portal
Description: Lightweight screenshot, annotation, and always-on-top pin tool
 PinPaste is a local-first screenshot, vector annotation, and floating pin
 utility built with Rust and GPUI.
EOF
  chmod 0755 "$DEB_ROOT/DEBIAN"
  chmod 0644 "$DEB_ROOT/DEBIAN/control"

  DEB_PATH="$OUT_DIR/pinpaste_${VERSION}_${DEB_ARCH}.deb"
  dpkg-deb --build --root-owner-group "$DEB_ROOT" "$DEB_PATH" >/dev/null
  write_sha256 "$DEB_PATH"
fi

echo "Packaged Linux ($ARCH) artifacts in $OUT_DIR:"
ls -lh "$OUT_DIR"
