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

frameworks="$app/Contents/Frameworks"
mkdir -p "$frameworks"
ditto "$tmp/Sparkle.framework" "$frameworks/Sparkle.framework"
clang -arch "$arch" -mmacosx-version-min=13.0 -fobjc-arc -dynamiclib \
  -F"$tmp" -framework Sparkle -framework AppKit -Wl,-rpath,@loader_path \
  -install_name @rpath/PinPasteUpdater.dylib packaging/macos/sparkle.m \
  -o "$frameworks/PinPasteUpdater.dylib"
codesign --force --options runtime --sign "${PINPASTE_SIGN_IDENTITY:--}" "$frameworks/PinPasteUpdater.dylib"
plist="$app/Contents/Info.plist"
cpu=$arch
if [[ "$cpu" == x86_64 ]]; then cpu=x64; fi
pub=$(xxd -r -p crates/pinpaste-platform/src/update-public.hex | base64)
plutil -replace SUPublicEDKey -string "$pub" "$plist"
plutil -replace SUFeedURL -string "https://github.com/leaker/pinpaste/releases/latest/download/appcast-$cpu.xml" "$plist"
plutil -replace SUEnableAutomaticChecks -bool NO "$plist"
plutil -replace SUScheduledCheckInterval -integer 86400 "$plist"
