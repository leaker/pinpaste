#!/bin/bash
# Use Icon Composer on recent Xcode, with a dark ICNS for legacy Launch Services.
set -euo pipefail
cd "$(dirname "$0")/.."
app="$1"
resources="$app/Contents/Resources"
mkdir -p "$resources"
tmp=""
if xcrun --find ictool >/dev/null 2>&1; then
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp"' EXIT
    xcrun actool "$PWD/assets/icons/PinPaste.icon" --compile "$tmp" --app-icon PinPaste \
        --output-partial-info-plist "$tmp/icons.plist" --platform macosx \
        --minimum-deployment-target 13.0 --target-device mac --output-format human-readable-text
fi
# Some Xcode versions report success and emit only the partial plist.
if [[ -n "$tmp" && -s "$tmp/Assets.car" ]]; then
    cp "$tmp/Assets.car" "$resources/"
    plutil -replace CFBundleIconName -string PinPaste "$app/Contents/Info.plist"
else
    echo "Icon Composer catalog unavailable, using PinPaste.icns" >&2
    rm -f "$resources/Assets.car"
    if plutil -extract CFBundleIconName raw "$app/Contents/Info.plist" >/dev/null 2>&1; then
        plutil -remove CFBundleIconName "$app/Contents/Info.plist"
    fi
fi
cp assets/icons/PinPaste.icns LICENSE assets/fonts/LICENSE-OFL.txt "$resources/"

python3 packaging/macos/localize.py "$app/Contents"
