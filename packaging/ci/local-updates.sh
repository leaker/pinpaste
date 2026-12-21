#!/usr/bin/env bash
# Release Mac preflight. Pass one or more per-target CI artifact directories.
# These checks do not run Inno Setup, sign production binaries, or publish.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target
work=$(mktemp -d "$PWD/target/update-check.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
version=$(python3 packaging/ci/read-metadata.py --field version)
python3 packaging/ci/resolve-matrix.py --target all >/dev/null
for file in packaging/{linux,macos,ci}/*.sh packaging/sign-update.sh; do bash -n "$file"; done
python3 -B packaging/ci/test-update-feeds.py
pwsh -NoProfile -NonInteractive -Command '
  $ErrorActionPreference = "Stop"
  foreach ($file in Get-ChildItem packaging/ci/*.ps1) {
    $errors = $null
    [void][Management.Automation.Language.Parser]::ParseFile($file.FullName,[ref]$null,[ref]$errors)
    if ($errors) { throw $errors[0] }
  }'
if [[ $# -gt 0 ]]; then
  mkdir "$work/packages"
  for dir in "$@"; do cp -R "$dir" "$work/packages/"; done
  python3 packaging/ci/collect-artifacts.py --input-dir "$work/packages" \
    --output-dir "$work/verified" --version "$version"
  if [[ -f "$work/verified/PinPaste-$version-linux-arm64.AppImage" &&
        -f "$work/verified/PinPaste-$version-linux-x64.AppImage" ]]; then
    bash packaging/linux/stage-zsync.sh "$work/verified/build-manifest.json"
    for arch in x64 arm64; do
      name="PinPaste-$version-linux-$arch.AppImage"
      grep -aFxq "URL: https://github.com/leaker/pinpaste/releases/download/v$version/$name" \
        "$work/verified/PinPaste-linux-$arch.AppImage.zsync"
    done
  fi
fi
just ci
if [[ $(uname) == Darwin ]]; then
  cargo check --locked -p pinpaste-ui --features mas
  bash packaging/macos/test-relaunch.sh
  bash packaging/macos/test-sparkle.sh
fi
