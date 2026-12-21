#!/bin/bash
# Simulate both old Xcode and actool succeeding without a catalog.
set -euo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app="$work/PinPaste.app"
mkdir -p "$app/Contents" "$work/bin"
cp assets/platform/macos/Info.plist "$app/Contents/"
# Check the Mac App Store rendition before installing the mock toolchain.
if xcrun --find ictool >/dev/null 2>&1; then
    xcrun actool "$PWD/assets/icons/PinPaste.icon" --compile "$work" --app-icon PinPaste \
        --output-partial-info-plist "$work/icons.plist" --platform macosx \
        --minimum-deployment-target 13.0 --target-device mac --output-format human-readable-text
    if [[ -s "$work/Assets.car" && -s "$work/PinPaste.icns" ]]; then
        iconutil -c iconset "$work/PinPaste.icns" -o "$work/compiled.iconset"
        swift packaging/macos/check-icon-corners.swift "$work/compiled.iconset/icon_128x128.png"
    fi
fi
cat > "$work/bin/xcrun" <<'STUB'
#!/bin/bash
if [[ "$1" == --find ]]; then [[ "$MODE" != legacy ]]; exit; fi
[[ "$1" == actool && "$3" == --compile ]] || exit 2
case "$MODE" in
    modern) echo catalog > "$4/Assets.car" ;;
    missing) touch "$4/icons.plist" ;;
    error) exit 1 ;;
esac
STUB
chmod +x "$work/bin/xcrun"
export PATH="$work/bin:$PATH"
for mode in missing legacy; do
    MODE=modern bash packaging/mac-icons.sh "$app"
    test -s "$app/Contents/Resources/Assets.car"
    [[ $(plutil -extract CFBundleIconName raw "$app/Contents/Info.plist") == PinPaste ]]
    MODE="$mode" bash packaging/mac-icons.sh "$app"
    test ! -e "$app/Contents/Resources/Assets.car"
    if plutil -extract CFBundleIconName raw "$app/Contents/Info.plist" >/dev/null 2>&1; then exit 1; fi
    [[ $(plutil -extract CFBundleIconFile raw "$app/Contents/Info.plist") == PinPaste.icns ]]
    cmp assets/icons/PinPaste.icns "$app/Contents/Resources/PinPaste.icns"
done
if MODE=error bash packaging/mac-icons.sh "$app"; then exit 1; fi
