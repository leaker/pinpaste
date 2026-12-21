#!/bin/bash
# Run on macOS with librsvg and ImageMagick.
set -euo pipefail
cd "$(dirname "$0")/../assets/icons"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p linux windows light
for theme in dark light; do
    src=pinpaste.svg
    dir=linux
    stem=pinpaste
    icns=PinPaste.icns
    if [[ $theme == light ]]; then
        src=pinpaste-light.svg
        dir=light
        stem=pinpaste-light
        icns=PinPaste-light.icns
    fi
    rsvg-convert "$src" -o "$stem.png"
    for s in 16 24 32 48 64 96 128 256 512; do
        rsvg-convert -w "$s" "$src" -o "$dir/$s.png"
    done
    magick "$dir"/{16,24,32,48,64,128,256}.png "$stem.ico"
    mkdir -p "$tmp/AppIcon.iconset"
    for s in 16 32 128 256 512; do
        for scale in 1 2; do
            n=$((s*scale))
            suffix=""
            if [[ $scale == 2 ]]; then suffix="@2x"; fi
            rsvg-convert -w $((n*84/100)) "$src" | magick - -background none -gravity center -extent "${n}x${n}" "PNG32:$tmp/AppIcon.iconset/icon_${s}x${s}${suffix}.png"
        done
    done
    iconutil -c icns "$tmp/AppIcon.iconset" -o "$icns"
done
for s in 44 50 71 88 150 176 300 310 400 620 1080; do
    rsvg-convert -w "$s" pinpaste.svg -o "windows/$s.png"
done
rsvg-convert -w 44 tray.svg | magick - -depth 8 rgba:tray-mac.rgba
rsvg-convert -w 32 tray-color.svg | magick - -depth 8 rgba:tray.rgba
