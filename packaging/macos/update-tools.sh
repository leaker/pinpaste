#!/bin/bash
# Direct releases only. Stage before Developer ID signing, never in the sandboxed app.
set -euo pipefail
cd "$(dirname "$0")/../.."
app=${1:?app}
arch=${2:?arch}
helpers="$app/Contents/Helpers"
mkdir -p "$helpers" "$app/Contents/Resources" target
archive=target/Sparkle-2.11.0.tar.xz
if [[ ! -f "$archive" ]]; then
  curl -fsSL --retry 3 --max-time 120 -o "$archive.tmp" "https://github.com/sparkle-project/Sparkle/releases/download/2.11.0/Sparkle-2.11.0.tar.xz"
  mv "$archive.tmp" "$archive"
fi
echo "34940e60a4f8a0b1c3bcbb8a6ecc15a0708b55d0b667e9a3bfc732df354bb89e  $archive" | shasum -a 256 -c -
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
tar -xf "$archive" -C "$tmp"
cp "$tmp/LICENSE" "$app/Contents/Resources/Sparkle-LICENSE"
lipo "$tmp/bin/BinaryDelta" -thin "$arch" -output "$helpers/BinaryDelta"
clang -arch "$arch" -mmacosx-version-min=13.0 -fobjc-arc -framework AppKit packaging/macos/relaunch.m -o "$helpers/PinPasteRelaunch"
for tool in BinaryDelta PinPasteRelaunch; do
  codesign --force --options runtime --sign "${PINPASTE_SIGN_IDENTITY:--}" "$helpers/$tool"
done
