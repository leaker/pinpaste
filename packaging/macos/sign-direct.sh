#!/bin/bash
# Sign copies only. No notarization submission or publication.
set -euo pipefail
cd "$(dirname "$0")/../.."
profile=${PINPASTE_NOTARY_PROFILE:-pinpaste-notary}
identity=${PINPASTE_SIGN_IDENTITY:-}
if [[ -z "$identity" ]]; then
    identities=$(security find-identity -v -p codesigning | awk '/"Developer ID Application: / {print $2}')
    if [[ -z "$identities" || "$identities" == *$'\n'* ]]; then
        echo 'Set PINPASTE_SIGN_IDENTITY to a single Developer ID Application identity.' >&2
        exit 1
    fi
    identity=$identities
fi
xcrun notarytool history --keychain-profile "$profile" --output-format json >/dev/null
version=$(python3 packaging/ci/read-metadata.py --field version)
mkdir -p target/notary
out=$(mktemp -d "$PWD/target/notary/PinPaste-$version-XXXXXXXX")
for arch in arm64 x64; do
    app="$out/$arch/PinPaste.app"
    mkdir "$out/$arch"
    ditto "target/candidates/$arch/PinPaste.app" "$app"
    plist="$app/Contents/Info.plist"
    [[ $(plutil -extract CFBundleIdentifier raw "$plist") == top.pinpaste.app ]]
    [[ $(plutil -extract CFBundleShortVersionString raw "$plist") == "$version" ]]
    [[ ! -e "$app/Contents/Resources/store-managed" ]]
    codesign --verify --deep --strict "$app"
    cpu=$arch
    if [[ "$cpu" == x64 ]]; then cpu=x86_64; fi
    for path in MacOS/pinpaste Frameworks/PinPasteUpdater.dylib Helpers/BinaryDelta Helpers/PinPasteRelaunch; do
        [[ $(lipo -archs "$app/Contents/$path") == "$cpu" ]]
    done
    frameworks="$app/Contents/Frameworks"
    sparkle="$frameworks/Sparkle.framework/Versions/B"
    for item in "$sparkle"/XPCServices/{Downloader,Installer}.xpc "$sparkle/Autoupdate" \
        "$sparkle/Updater.app" "$frameworks/Sparkle.framework" "$frameworks/PinPasteUpdater.dylib" \
        "$app/Contents/Helpers/BinaryDelta" "$app/Contents/Helpers/PinPasteRelaunch" "$app"; do
        codesign --force --options runtime --timestamp --sign "$identity" "$item"
        codesign --verify --strict -R '=anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists' "$item"
    done
    codesign --verify --deep --strict "$app"
    team=$(codesign -dv --verbose=4 "$app" 2>&1 | sed -n 's/^TeamIdentifier=//p')
    [[ "$team" =~ ^[A-Z0-9]{10}$ ]]
    requirement='=anchor apple generic and identifier "top.pinpaste.app" and certificate leaf[subject.OU] = "'"$team"'" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists'
    codesign --verify --deep --strict -R "$requirement" "$app"
    if codesign --verify --deep --strict -R "${requirement/$team/0000000000}" "$app" 2>/dev/null; then
        echo 'Unexpected acceptance of a different team identifier.' >&2
        exit 1
    fi
    ditto -c -k --keepParent "$app" "$out/PinPaste-$version-$arch-for-notary.zip"
done
echo "Signed copies ready for notarization in $out"
