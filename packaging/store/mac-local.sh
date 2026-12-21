#!/bin/bash
# Local ad hoc candidates only. No signing credentials, uploads or notarization.
set -euo pipefail
cd "$(dirname "$0")/../.."
version=$(plutil -extract CFBundleShortVersionString raw assets/platform/macos/Info.plist)
mkdir -p target/candidates
dst="$PWD/target/candidates"
for arch in aarch64 x86_64; do
    cargo build --locked --release --target "$arch-apple-darwin" -p pinpaste
done
for arch in arm64 x64 universal; do
    app="$dst/$arch/PinPaste.app"
    mkdir -p "$app/Contents/"{MacOS,Resources}
    cp assets/platform/macos/Info.plist "$app/Contents/"
    bash packaging/mac-icons.sh "$app"
    bin="$app/Contents/MacOS/pinpaste"
    case $arch in
        x64) cp target/x86_64-apple-darwin/release/pinpaste "$bin";;
        arm64) cp target/aarch64-apple-darwin/release/pinpaste "$bin";;
        universal)
            touch "$app/Contents/Resources/store-managed"
            lipo -create "$dst/"{arm64,x64}"/PinPaste.app/Contents/MacOS/pinpaste" -output "$bin"
            archs=$(lipo -archs "$bin")
            [[ " $archs " == *" arm64 "* && " $archs " == *" x86_64 "* ]]
            codesign --force --sign - --entitlements packaging/store/sandbox.entitlements "$app"
            codesign --verify --deep --strict "$app"
            productbuild --component "$app" /Applications "$dst/PinPaste-$version-MAS-rehearsal.pkg"
            continue;;
    esac
    cpu=$arch
    if [[ "$cpu" = x64 ]]; then cpu=x86_64; fi
    bash packaging/macos/update-tools.sh "$app" "$cpu"
    codesign --force --sign - "$app"
    codesign --verify --deep --strict "$app"
    ditto -c -k --keepParent "$app" "$dst/PinPaste-$version-macOS-$arch.zip"
done
(cd "$dst" && shasum -a 256 "PinPaste-$version-"* > SHA256SUMS)
