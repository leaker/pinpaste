#!/usr/bin/env bash
# Build and package PinPaste for macOS (x64 and arm64) using `just bundle release`.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

ARCH=""
OUT_DIR=""
LOCKED="true"
APP_BUNDLE_OVERRIDE=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --arch)
      ARCH="${2:-}"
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
    --app-bundle)
      APP_BUNDLE_OVERRIDE="${2:-}"
      shift 2
      ;;
    -h|--help)
      cat <<'EOF'
Usage: package-macos.sh --arch <x64|arm64> [options]

Options:
  --arch <x64|arm64>          Target macOS architecture (required; x64 or arm64 only)
  --out-dir <dir>             Output directory (default: dist/macos-<arch>)
  --locked <true|false>       Verify Cargo.lock before building (default: true)
  --app-bundle <path>         Package an existing PinPaste.app bundle (skips cargo/just build)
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
    EXPECTED_MACHO_ARCH="x86_64"
    ;;
  arm64)
    EXPECTED_MACHO_ARCH="arm64"
    ;;
  *)
    echo "error: --arch must be 'x64' or 'arm64' (got: '${ARCH}')" >&2
    exit 1
    ;;
esac

OUT_DIR="${OUT_DIR:-$REPO_ROOT/dist/macos-$ARCH}"
VERSION="$(python3 "$SCRIPT_DIR/read-metadata.py" --field version)"
MASTER_PNG="$REPO_ROOT/assets/icons/pinpaste.png"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: package-macos.sh must run on macOS" >&2
  exit 1
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

generate_icns_from_png() {
  local src_png="$1"
  local dest_icns="$2"
  local iconset_dir="$WORK_DIR/AppIcon.iconset"
  rm -rf "$iconset_dir"
  mkdir -p "$iconset_dir"
  local size doubled
  for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$src_png" --out "$iconset_dir/icon_${size}x${size}.png" >/dev/null
    doubled=$((size * 2))
    sips -z "$doubled" "$doubled" "$src_png" --out "$iconset_dir/icon_${size}x${size}@2x.png" >/dev/null
  done
  iconutil -c icns "$iconset_dir" -o "$dest_icns"
}

if [[ -n "$APP_BUNDLE_OVERRIDE" ]]; then
  APP_SRC="$APP_BUNDLE_OVERRIDE"
else
  HOST_ARCH="$(uname -m)"
  if [[ "$HOST_ARCH" != "$EXPECTED_MACHO_ARCH" ]]; then
    echo "error: native macOS runner arch '$HOST_ARCH' does not match requested '$EXPECTED_MACHO_ARCH' for 'just bundle release'" >&2
    exit 1
  fi
  export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-13.0}"
  if [[ "$LOCKED" == "true" ]]; then
    (cd "$REPO_ROOT" && cargo fetch --locked)
  fi
  (cd "$REPO_ROOT" && just bundle release)
  APP_SRC="$REPO_ROOT/target/bundle.noindex/PinPaste.app"
fi

if [[ ! -d "$APP_SRC" ]]; then
  echo "error: PinPaste.app bundle not found at $APP_SRC" >&2
  exit 1
fi

STAGE_APP="$WORK_DIR/stage/PinPaste.app"
mkdir -p "$WORK_DIR/stage"
ditto "$APP_SRC" "$STAGE_APP"

APP_BIN="$STAGE_APP/Contents/MacOS/pinpaste"
APP_PLIST="$STAGE_APP/Contents/Info.plist"
APP_ICNS="$STAGE_APP/Contents/Resources/PinPaste.icns"

if [[ ! -f "$APP_BIN" ]]; then
  echo "error: executable missing inside app bundle: $APP_BIN" >&2
  exit 1
fi
if [[ ! -f "$APP_PLIST" ]]; then
  echo "error: Info.plist missing inside app bundle: $APP_PLIST" >&2
  exit 1
fi

mkdir -p "$STAGE_APP/Contents/Resources"
if [[ ! -f "$APP_ICNS" ]]; then
  if [[ -f "$REPO_ROOT/assets/icons/PinPaste.icns" ]]; then
    cp "$REPO_ROOT/assets/icons/PinPaste.icns" "$APP_ICNS"
  else
    generate_icns_from_png "$MASTER_PNG" "$APP_ICNS"
  fi
fi

# Preserve the seal and notarization of a supplied Developer ID application.
if codesign -dv --verbose=4 "$APP_SRC" 2>&1 | grep '^Authority=Developer ID Application:' >/dev/null; then
  [[ "$(plutil -extract CFBundleShortVersionString raw "$APP_PLIST")" == "$VERSION" ]]
  spctl --assess --type execute "$STAGE_APP"
else
  bash "$REPO_ROOT/packaging/macos/bundle-identity.sh" "$STAGE_APP" dev
  bash "$REPO_ROOT/packaging/macos/update-tools.sh" "$STAGE_APP" "$EXPECTED_MACHO_ARCH"
  # Synchronize bundle short version with workspace Cargo.toml version and validate Info.plist.
  /usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString $VERSION" "$APP_PLIST" 2>/dev/null \
    || /usr/libexec/PlistBuddy -c "Add :CFBundleShortVersionString string $VERSION" "$APP_PLIST"
  /usr/libexec/PlistBuddy -c "Set :CFBundleIconFile PinPaste.icns" "$APP_PLIST" 2>/dev/null \
    || /usr/libexec/PlistBuddy -c "Add :CFBundleIconFile string PinPaste.icns" "$APP_PLIST"
  codesign --force --deep --sign - "$STAGE_APP"
fi
plutil -lint "$APP_PLIST" >/dev/null

ACTUAL_ARCHS="$(lipo -archs "$APP_BIN")"
if [[ "$ACTUAL_ARCHS" != "$EXPECTED_MACHO_ARCH" ]]; then
  echo "error: expected Mach-O arch '$EXPECTED_MACHO_ARCH' in $APP_BIN, found '$ACTUAL_ARCHS'" >&2
  exit 1
fi

codesign --verify --deep --strict "$STAGE_APP"

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

write_sha256() {
  local artifact="$1"
  local dir base digest
  dir="$(dirname "$artifact")"
  base="$(basename "$artifact")"
  digest="$(shasum -a 256 "$artifact" | awk '{print $1}')"
  printf '%s  %s\n' "$digest" "$base" > "$dir/$base.sha256"
}

# 1. Attribute-preserving .app.zip archive
ZIP_PATH="$OUT_DIR/PinPaste-${VERSION}-macos-${ARCH}.app.zip"
ditto -c -k --sequesterRsrc --keepParent "$STAGE_APP" "$ZIP_PATH"
write_sha256 "$ZIP_PATH"

# 2. Compressed UDZO .dmg disk image with /Applications drag-and-drop symlink
DMG_ROOT="$WORK_DIR/dmg-root"
mkdir -p "$DMG_ROOT"
ditto "$STAGE_APP" "$DMG_ROOT/PinPaste.app"
ln -s /Applications "$DMG_ROOT/Applications"

DMG_PATH="$OUT_DIR/PinPaste-${VERSION}-macos-${ARCH}.dmg"
CREATED_DMG=0
USE_DISKUTIL_IMAGE=0
if diskutil image --help >/dev/null 2>&1; then
  USE_DISKUTIL_IMAGE=1
fi
for attempt in 1 2 3; do
  rm -f "$DMG_PATH"
  if [[ "$USE_DISKUTIL_IMAGE" -eq 1 ]]; then
    if diskutil image create from --format UDZO --volumeName "PinPaste" "$DMG_ROOT" "$DMG_PATH" >/dev/null 2>&1; then
      CREATED_DMG=1
      break
    fi
  elif hdiutil create -volname "PinPaste" -srcfolder "$DMG_ROOT" -ov -format UDZO "$DMG_PATH" >/dev/null; then
    CREATED_DMG=1
    break
  fi
  echo "warning: DMG creation attempt $attempt failed; retrying..." >&2
  sleep 2
done

if [[ "$CREATED_DMG" -ne 1 ]]; then
  echo "error: failed to create $DMG_PATH" >&2
  exit 1
fi

hdiutil verify "$DMG_PATH" >/dev/null
write_sha256 "$DMG_PATH"

echo "Packaged macOS ($ARCH) artifacts in $OUT_DIR:"
ls -lh "$OUT_DIR"
