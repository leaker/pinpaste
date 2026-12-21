#!/bin/bash
# Use Icon Composer on recent Xcode, with a dark ICNS for legacy Launch Services.
set -euo pipefail
cd "$(dirname "$0")/.."
app="$1"
resources="$app/Contents/Resources"
mkdir -p "$resources"
if xcrun --find ictool >/dev/null 2>&1; then
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    xcrun actool "$PWD/assets/icons/PinPaste.icon" --compile "$tmp" --app-icon PinPaste \
        --output-partial-info-plist "$tmp/icons.plist" --platform macosx \
        --minimum-deployment-target 13.0 --target-device mac --output-format human-readable-text
    cp "$tmp/Assets.car" "$resources/"
    plutil -replace CFBundleIconName -string PinPaste "$app/Contents/Info.plist"
else
    rm -f "$resources/Assets.car"
fi
cp assets/icons/PinPaste.icns LICENSE assets/fonts/LICENSE-OFL.txt "$resources/"

python3 packaging/macos/localize.py "$app/Contents"
