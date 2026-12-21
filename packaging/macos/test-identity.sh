#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/../.."
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
app="$tmp/PinPaste.app"
plist="$app/Contents/Info.plist"
mkdir -p "$app/Contents"
cp assets/platform/macos/Info.plist "$plist"
check() {
  [[ $(plutil -extract CFBundleIdentifier raw "$plist") == "$1" ]]
  [[ $(plutil -extract CFBundleDisplayName raw "$plist") == "$2" ]]
  [[ $(plutil -extract CFBundleName raw "$plist") == "$2" ]]
}
check top.pinpaste.app PinPaste
bash packaging/macos/bundle-identity.sh "$app" dev
check top.pinpaste.app.dev 'PinPaste Dev'
bash packaging/macos/bundle-identity.sh "$app" distribution
check top.pinpaste.app PinPaste
plutil -replace CFBundleIdentifier -string org.example.other "$plist"
if bash packaging/macos/bundle-identity.sh "$app" distribution 2>/dev/null; then exit 1; fi
