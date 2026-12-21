#!/bin/bash
# Ad hoc signatures bind TCC grants to one binary hash. Never let a local
# build claim the shipping identity, even when compiled with --release.
set -euo pipefail
plist="${1:?app}/Contents/Info.plist"
current=$(plutil -extract CFBundleIdentifier raw "$plist")
case "${2:?identity}" in
  dev)
    [[ "$current" == top.pinpaste.app || "$current" == top.pinpaste.app.dev ]]
    identifier=top.pinpaste.app.dev
    name='PinPaste Dev'
    ;;
  distribution)
    [[ "$current" == top.pinpaste.app.dev ]] || { echo "Expected a local candidate. Rebuild before signing." >&2; exit 1; }
    identifier=top.pinpaste.app
    name=PinPaste
    ;;
  *) exit 2 ;;
esac
plutil -replace CFBundleIdentifier -string "$identifier" "$plist"
plutil -replace CFBundleName -string "$name" "$plist"
plutil -replace CFBundleDisplayName -string "$name" "$plist"
