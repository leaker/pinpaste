#!/bin/bash
# Run on macOS with librsvg and ImageMagick.
set -euo pipefail
cd "$(dirname "$0")/../assets/icons"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/AppIcon.iconset" linux windows
rsvg-convert pinpaste.svg -o pinpaste.png
for s in 16 24 32 48 64 96 128 256 512; do
    src=pinpaste.svg
    if ((s <= 32)); then src=tray-color.svg; fi
    rsvg-convert -w "$s" "$src" -o "linux/$s.png"
done
for s in 16 32 128 256 512; do
    for scale in 1 2; do
        n=$((s*scale))
        suffix=""
        if [[ $scale == 2 ]]; then suffix="@2x"; fi
        rsvg-convert -w $((n*84/100)) pinpaste.svg | magick - -background none -gravity center -extent "${n}x${n}" "PNG32:$tmp/AppIcon.iconset/icon_${s}x${s}${suffix}.png"
    done
done
iconutil -c icns "$tmp/AppIcon.iconset" -o PinPaste.icns
magick linux/{16,24,32,48,64,128,256}.png pinpaste.ico
for s in 44 50 71 88 150 176 300 310 400 620 1080; do
    rsvg-convert -w "$s" pinpaste.svg -o "windows/$s.png"
done
rsvg-convert -w 44 tray.svg | magick - -depth 8 rgba:tray-mac.rgba
magick linux/32.png -depth 8 rgba:tray.rgba
