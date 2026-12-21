#!/usr/bin/env bash
# Run after the signed manifest has been verified. The feed name is stable,
# but the data URL always points at the exact release used for these blocks.
set -euo pipefail
root=$(cd "$(dirname "$1")" && pwd)
version=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["version"])' "$1")
tmp=$(mktemp -d "$root/.zsync.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
if ! command -v zsyncmake >/dev/null; then
  docker image inspect pinpaste-zsync:local >/dev/null 2>&1 || docker build -t pinpaste-zsync:local - <<'DOCKER'
FROM ubuntu:24.04
RUN apt-get -o Acquire::Retries=2 update -qq && apt-get install -y --no-install-recommends zsync && rm -rf /var/lib/apt/lists/*
DOCKER
  zsyncmake() {
    docker run --rm --network none -v "$tmp:/work" -w /work pinpaste-zsync:local zsyncmake "$@"
  }
fi
cd "$tmp"
for arch in arm64 x64; do
  name="PinPaste-$version-linux-$arch.AppImage"
  cp "$root/$name" .
  zsyncmake -e -u "https://github.com/leaker/pinpaste/releases/download/v$version/$name" -o "PinPaste-linux-$arch.AppImage.zsync" "$name"
done
mv ./*.zsync "$root/"
