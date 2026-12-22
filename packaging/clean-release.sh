#!/bin/bash
# Remove local packages once the current version is public. Keeps the files of
# that release because the next one builds its deltas from them.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(python3 packaging/ci/read-metadata.py --field version)
keep="target/release-v$version/files"
[[ -d "$keep" ]] || { echo "Missing $keep" >&2; exit 1; }
latest=$(gh release view --json tagName,isDraft --jq 'select(.isDraft | not) | .tagName')
[[ "$latest" == "v$version" ]] || { echo "v$version is not the public Latest release" >&2; exit 1; }

# Every local file must exist on GitHub with the same digest.
published() {
    gh release view "$1" --json assets,isDraft | python3 -c '
import hashlib, json, pathlib, sys
release = json.load(sys.stdin)
remote = {a["name"]: a["digest"] for a in release["assets"]}
files = [p for p in pathlib.Path(sys.argv[1]).iterdir()]
bad = [p.name for p in files if not p.is_file()
       or remote.get(p.name) != "sha256:" + hashlib.sha256(p.read_bytes()).hexdigest()]
if release["isDraft"] or not files or bad:
    sys.exit(f"Not published: {sys.argv[1]} {bad}")
' "$2"
}

published "v$version" "$keep"
shopt -s nullglob
remove=(
    target/notary
    target/candidates/{arm64,x64,universal,SHA256SUMS}
    target/candidates/PinPaste-*-macOS-*.zip
    target/candidates/PinPaste-*-MAS-rehearsal.pkg
    target/release-v*/input
)
for files in target/release-v*/files; do
    [[ "$files" == "$keep" ]] && continue
    tag=${files#target/release-}
    if published "${tag%/files}" "$files"; then
        remove+=("$files")
    else
        echo "Keeping $files" >&2
    fi
done
for pkg in target/store/PinPaste-*-Mac-App-Store.pkg; do
    [[ "$pkg" == "target/store/PinPaste-$version-Mac-App-Store.pkg" ]] || remove+=("$pkg")
done

for path in "${remove[@]}"; do
    [[ -e "$path" ]] || continue
    if [[ "${1:-}" == --dry-run ]]; then
        du -sh "$path"
    else
        rm -rf "$path"
        echo "Removed $path"
    fi
done
