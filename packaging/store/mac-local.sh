#!/bin/bash
# Local ad hoc candidates only. No signing credentials, uploads or notarization.
set -euo pipefail
cd "$(dirname "$0")/../.."
version=$(plutil -extract CFBundleShortVersionString raw assets/platform/macos/Info.plist)
mkdir -p target/candidates
mas_tmp=$(mktemp -d "$PWD/target/.mac-build-XXXXXXXX")
dst="$mas_tmp/candidates"
mkdir -p "$dst"
trap 'rm -rf "$mas_tmp"' EXIT

# 1. Direct macOS candidates (arm64 & x64, default features, with direct updater helpers).
for pair in "aarch64:arm64" "x86_64:x64"; do
    cpu="${pair%%:*}"
    arch="${pair##*:}"
    cargo build --locked --release --target "$cpu-apple-darwin" -p pinpaste

    app="$dst/$arch/PinPaste.app"
    mkdir -p "$app/Contents/"{MacOS,Resources}
    cp assets/platform/macos/Info.plist "$app/Contents/"
    bash packaging/macos/bundle-identity.sh "$app" dev
    bash packaging/mac-icons.sh "$app"
    cp "target/$cpu-apple-darwin/release/pinpaste" "$app/Contents/MacOS/pinpaste"
    bash packaging/macos/update-tools.sh "$app" "${cpu/aarch64/arm64}"
    codesign --force --sign - "$app"
    codesign --verify --deep --strict "$app"
    ditto -c -k --keepParent "$app" "$dst/PinPaste-$version-macOS-$arch.zip"
done

# 2. Dedicated Mac App Store Universal 2 rehearsal build (`--features mas`).
# Compiled separately per architecture — never reuses direct binaries.
for cpu in aarch64 x86_64; do
    cargo build --locked --release --target "$cpu-apple-darwin" -p pinpaste --features mas
    cp "target/$cpu-apple-darwin/release/pinpaste" "$mas_tmp/pinpaste-$cpu-mas"
done

mas_app="$dst/universal/PinPaste.app"
mas_bin="$mas_app/Contents/MacOS/pinpaste"
mkdir -p "$mas_app/Contents/"{MacOS,Resources}
cp assets/platform/macos/Info.plist "$mas_app/Contents/"
build_number=$(cat packaging/store/mac-build-number)
[[ "$build_number" =~ ^[1-9][0-9]*$ ]]
plutil -replace CFBundleVersion -string "$build_number" "$mas_app/Contents/Info.plist"
plutil -remove NSAccessibilityUsageDescription "$mas_app/Contents/Info.plist"
# Export compliance must be decided on the final binary in App Store Connect.
bash packaging/macos/bundle-identity.sh "$mas_app" dev
if [[ -n "${MAS_BUNDLE_ID:-}" ]]; then
    [[ "$MAS_BUNDLE_ID" != top.pinpaste.app ]] || { echo "Reserved distribution identifier" >&2; exit 1; }
    plutil -replace CFBundleIdentifier -string "$MAS_BUNDLE_ID" "$mas_app/Contents/Info.plist"
fi
plutil -lint "$mas_app/Contents/Info.plist" >/dev/null

bash packaging/mac-icons.sh "$mas_app"
touch "$mas_app/Contents/Resources/store-managed"

cat > "$mas_app/Contents/Resources/PrivacyInfo.xcprivacy" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>NSPrivacyTracking</key>
	<false/>
	<key>NSPrivacyTrackingDomains</key>
	<array/>
	<key>NSPrivacyCollectedDataTypes</key>
	<array/>
	<key>NSPrivacyAccessedAPITypes</key>
	<array>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategoryFileTimestamp</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>C617.1</string>
				<string>DDA9.1</string>
			</array>
		</dict>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategorySystemBootTime</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>35F9.1</string>
			</array>
		</dict>
		<dict>
			<key>NSPrivacyAccessedAPIType</key>
			<string>NSPrivacyAccessedAPICategoryUserDefaults</string>
			<key>NSPrivacyAccessedAPITypeReasons</key>
			<array>
				<string>CA92.1</string>
			</array>
		</dict>
	</array>
</dict>
</plist>
EOF
plutil -lint "$mas_app/Contents/Resources/PrivacyInfo.xcprivacy" >/dev/null

lipo -create "$mas_tmp/pinpaste-aarch64-mas" "$mas_tmp/pinpaste-x86_64-mas" -output "$mas_bin"
archs=$(lipo -archs "$mas_bin")
[[ " $archs " == *" arm64 "* && " $archs " == *" x86_64 "* ]]
nm -arch all -u "$mas_bin" > "$mas_tmp/imports"
if grep -q '_AXIsProcessTrusted' "$mas_tmp/imports"; then
    echo "error: MAS universal binary must not link AXIsProcessTrusted" >&2
    exit 1
fi

codesign --force --sign - --entitlements packaging/store/sandbox.entitlements "$mas_app"
codesign --verify --deep --strict "$mas_app"
productbuild --component "$mas_app" /Applications "$dst/PinPaste-$version-MAS-rehearsal.pkg"

(cd "$dst" && shasum -a 256 "PinPaste-$version-"* > SHA256SUMS)


# Promote only outputs owned by this build. Preserve MSIX and other candidates.
for arch in arm64 x64 universal; do
    mkdir -p "target/candidates/$arch"
    if [[ -e "target/candidates/$arch/PinPaste.app" ]]; then
        mv "target/candidates/$arch/PinPaste.app" "$mas_tmp/old-$arch.app"
    fi
    mv "$dst/$arch/PinPaste.app" "target/candidates/$arch/"
done
mv "$dst/PinPaste-$version-"* "$dst/SHA256SUMS" target/candidates/
