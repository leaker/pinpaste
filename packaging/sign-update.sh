#!/bin/bash
# Run locally only after approving the exact final builds. Requires OpenSSL 3.
set -euo pipefail
cd "$(dirname "$0")/.."
key="${PINPASTE_UPDATE_KEY:-$HOME/.local/share/pinpaste-signing/update.pem}"
manifest="${1:?provide the path to the final build-manifest.json}"
pub=$(openssl pkey -in "$key" -pubout -outform DER | tail -c 32 | xxd -p -c 64)
[[ "$pub" == "$(cat crates/pinpaste-platform/src/update-public.hex)" ]] || { echo 'Wrong signing key' >&2; exit 1; }
python3 - "$manifest" <<'PY'
import hashlib, json, pathlib, sys
path = pathlib.Path(sys.argv[1])
data = json.loads(path.read_bytes())
if data['name'] != 'PinPaste' or len({a['filename'] for a in data['artifacts']}) != 14:
    sys.exit('Expected all 14 PinPaste packages')
for asset in data['artifacts'] + data.get('deltas', []) + data.get('sparkle', []):
    file = path.parent / asset['filename']
    if file.parent != path.parent or file.is_symlink() or file.stat().st_size != asset['size_bytes'] or hashlib.sha256(file.read_bytes()).hexdigest() != asset['sha256']:
        sys.exit(f'Invalid package {file}')
PY
openssl pkeyutl -sign -rawin -inkey "$key" -in "$manifest" -out "$manifest.sig"
openssl pkeyutl -verify -rawin -pubin -inkey <(openssl pkey -in "$key" -pubout) -sigfile "$manifest.sig" -in "$manifest"
