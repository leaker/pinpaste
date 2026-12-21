#!/bin/bash
# Run locally only after approving the exact final builds. Requires OpenSSL 3.
set -euo pipefail
cd "$(dirname "$0")/.."
key="${PINPASTE_UPDATE_KEY:-$HOME/.local/share/pinpaste-signing/update.pem}"
manifest="${1:?provide the path to the final build-manifest.json}"
pub=$(openssl pkey -in "$key" -pubout -outform DER | tail -c 32 | xxd -p -c 64)
[[ "$pub" == "$(cat crates/pinpaste-platform/src/update-public.hex)" ]] || { echo 'Wrong signing key' >&2; exit 1; }
python3 - "$manifest" <<'PY'
import hashlib, json, pathlib, re, sys
path = pathlib.Path(sys.argv[1])
data = json.loads(path.read_bytes())
v = data['version']
if not re.fullmatch(r'[0-9]+[.][0-9]+[.][0-9]+', v):
    sys.exit('Expected a stable release version')
expected = set()
for cpu, deb in [('x64','amd64'), ('arm64','arm64')]:
    expected.update([f'PinPaste-{v}-macos-{cpu}.app.zip', f'PinPaste-{v}-macos-{cpu}.dmg',
                     f'PinPaste-{v}-windows-{cpu}-setup.exe', f'PinPaste-{v}-windows-{cpu}-portable.zip',
                     f'PinPaste-{v}-linux-{cpu}.AppImage', f'pinpaste-{v}-linux-{cpu}.tar.gz',
                     f'pinpaste_{v}_{deb}.deb'])
if data['name'] != 'PinPaste' or {a['filename'] for a in data['artifacts']} != expected or len(data['artifacts']) != 14:
    sys.exit('Expected all 14 PinPaste packages for this version')
assets = data['artifacts'] + data.get('deltas', []) + data.get('sparkle', [])
if len({a['filename'] for a in assets}) != len(assets):
    sys.exit('Duplicate release asset')
for asset in assets:
    file = path.parent / asset['filename']
    if file.parent != path.parent or file.is_symlink() or file.stat().st_size != asset['size_bytes'] or hashlib.sha256(file.read_bytes()).hexdigest() != asset['sha256']:
        sys.exit(f'Invalid package {file}')
PY
openssl pkeyutl -sign -rawin -inkey "$key" -in "$manifest" -out "$manifest.sig"
openssl pkeyutl -verify -rawin -pubin -inkey <(openssl pkey -in "$key" -pubout) -sigfile "$manifest.sig" -in "$manifest"
python3 -B packaging/site/stage_latest.py "$manifest"
PINPASTE_UPDATE_KEY="$key" python3 -B packaging/macos/appcast.py "$manifest"
bash packaging/linux/stage-zsync.sh "$manifest"
# The release Mac owns the APT archive key. Include the repository metadata
# in the same draft release as the .debs without changing the signed manifest.
if [[ "$(uname)" == Darwin ]]; then
  apt_tmp=$(mktemp -d)
  trap 'rm -rf "$apt_tmp"' EXIT
  bash packaging/linux/apt-macos.sh "$(dirname "$manifest")" "$apt_tmp/repo"
  cp "$apt_tmp/repo/github/"* "$(dirname "$manifest")/"
fi
