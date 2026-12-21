#!/usr/bin/env bash
# Stage the official CLI inside the AppDir. Do not depend on a host installation.
set -euo pipefail
arch=$1
appdir=$2
version=2.0.0-alpha-1-20251018
case "$arch" in
  x64) cpu=x86_64; offset=944632; digest=d976cdac667b03dee8cb23fb95ef74b042c406c5cbab3ff294d2b16efeaff84f ;;
  arm64) cpu=aarch64; offset=936456; digest=7aaf89dd4cf66ebd940d416c67e1c240c57a139cee38d9c0ed3bb9387bc435b0 ;;
  *) exit 1 ;;
esac
cache="${XDG_CACHE_HOME:-$HOME/.cache}/pinpaste/appimageupdate-$version"
mkdir -p "$cache"
name="appimageupdatetool-$cpu.AppImage"
if ! echo "$digest  $cache/$name" | sha256sum --check --status 2>/dev/null; then
  tmp=$(mktemp "$cache/download.XXXXXXXX")
  trap 'rm -f "$tmp"' EXIT
  curl -fsSL --max-time 120 --retry 3 "https://github.com/AppImageCommunity/AppImageUpdate/releases/download/$version/$name" -o "$tmp"
  echo "$digest  $tmp" | sha256sum -c -
  mv "$tmp" "$cache/$name"
fi
# These SquashFS offsets belong to the exact pinned binaries above. Extract
# only the CLI and its linked libraries, without the GUI or a second FUSE mount.
dest="$appdir/usr/lib/pinpaste/update"
mkdir -p "$(dirname "$dest")"
unsquashfs -no-progress -o "$offset" -d "$dest" "$cache/$name" \
  usr/bin/appimageupdatetool usr/lib/libappimageupdate.so usr/lib/libssl.so.1.1 \
  usr/lib/libcrypto.so.1.1 usr/lib/libgcrypt.so.20 usr/lib/libgpgme.so.11 usr/lib/libassuan.so.0
if command -v strip >/dev/null && [[ "$(uname -m)" == "$cpu" ]]; then
  strip --strip-unneeded "$dest/usr/bin/appimageupdatetool" "$dest/usr/lib/libappimageupdate.so"
fi
install -m644 "$(dirname "$0")/AppImageUpdate-LICENSE.txt" "$appdir/usr/share/doc/pinpaste/"
