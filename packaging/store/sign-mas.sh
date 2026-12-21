#!/bin/bash
# Local distribution signing only. Never uploads or changes the source candidate.
set -euo pipefail
cd "$(dirname "$0")/../.."
profile=${PINPASTE_MAS_PROFILE:-"$HOME/.local/share/pinpaste-signing/PinPaste.provisionprofile"}
src=target/candidates/universal/PinPaste.app
[[ -f "$src/Contents/Resources/store-managed" && ! -d "$src/Contents/Helpers" ]]
[[ ! -e "$src/Contents/Frameworks/Sparkle.framework" && ! -e "$src/Contents/Frameworks/PinPasteUpdater.dylib" ]]
if plutil -extract SUFeedURL raw "$src/Contents/Info.plist" >/dev/null 2>&1; then exit 1; fi
codesign --verify --deep --strict "$src"
archs=$(lipo -archs "$src/Contents/MacOS/pinpaste")
[[ "$archs" == "x86_64 arm64" || "$archs" == "arm64 x86_64" ]]
version=$(python3 packaging/ci/read-metadata.py --field version)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
app="$tmp/PinPaste.app"
ditto "$src" "$app"
bash packaging/macos/bundle-identity.sh "$app" distribution
install -m 0644 "$profile" "$app/Contents/embedded.provisionprofile"
security cms -D -i "$app/Contents/embedded.provisionprofile" > "$tmp/profile.plist"
python3 - "$tmp" "$version" <<'PY'
from pathlib import Path
import datetime, hashlib, plistlib, re, subprocess, sys
tmp = Path(sys.argv[1])
profile = plistlib.loads((tmp/'profile.plist').read_bytes())
info = plistlib.loads((tmp/'PinPaste.app/Contents/Info.plist').read_bytes())
team, = profile['TeamIdentifier']
identifier = info['CFBundleIdentifier']
app_id = profile['Entitlements']['com.apple.application-identifier']
if (identifier != 'top.pinpaste.app' or info['CFBundleShortVersionString'] != sys.argv[2]
        or 'NSAccessibilityUsageDescription' in info
        or app_id != team + '.' + identifier or 'OSX' not in profile['Platform']
        or profile.get('ProvisionedDevices') or profile.get('ProvisionsAllDevices')
        or profile['Entitlements'].get('com.apple.security.get-task-allow')
        or profile['ExpirationDate'] <= datetime.datetime.now(datetime.timezone.utc).replace(tzinfo=None)):
    sys.exit('Invalid Store profile or app metadata. Rebuild the MAS-specific target.')
ids = subprocess.check_output(['security','find-identity','-v','-p','basic'], text=True)
def identity(kind, allowed=None):
    matches = [h for h, name in re.findall(r'([A-F0-9]{40}) "([^"]+)"',ids)
               if name.startswith(kind+':') and name.endswith('('+team+')') and (allowed is None or h in allowed)]
    if len(matches) != 1:
        sys.exit('Expected exactly one matching '+kind+' identity')
    return matches[0]
certs = {hashlib.sha1(c).hexdigest().upper() for c in profile['DeveloperCertificates']}
(tmp/'distribution').write_text(identity('Apple Distribution',certs))
(tmp/'installer').write_text(identity('3rd Party Mac Developer Installer'))
ent = plistlib.loads(Path('packaging/store/sandbox.entitlements').read_bytes())
if not ent.get('com.apple.security.app-sandbox') or ent.get('com.apple.security.get-task-allow'):
    sys.exit('Invalid sandbox configuration')
ent['com.apple.application-identifier'] = app_id
ent['com.apple.developer.team-identifier'] = team
(tmp/'entitlements.plist').write_bytes(plistlib.dumps(ent))
PY
codesign --force --sign "$(cat "$tmp/distribution")" --entitlements "$tmp/entitlements.plist" "$app"
codesign --verify --deep --strict "$app"
pkg="PinPaste-$version-Mac-App-Store.pkg"
productbuild --component "$app" /Applications --sign "$(cat "$tmp/installer")" "$tmp/$pkg"
pkgutil --check-signature "$tmp/$pkg"
pkgutil --expand-full "$tmp/$pkg" "$tmp/expanded"
extracted=$(find "$tmp/expanded" -name PinPaste.app -type d -print -quit)
[[ -n "$extracted" ]]
codesign --verify --deep --strict "$extracted"
# App Store validation 90255: the installed payload is owned by root.
unreadable=$(find "$extracted" \( -type f ! -perm -004 -o -type d ! -perm -005 \) -print -quit)
if [[ -n "$unreadable" ]]; then
    echo "Installed bundle not readable by standard users: $unreadable" >&2
    exit 1
fi
cmp "$profile" "$extracted/Contents/embedded.provisionprofile"
cmp "$app/Contents/MacOS/pinpaste" "$extracted/Contents/MacOS/pinpaste"
mkdir -p target/store
mv "$tmp/$pkg" "target/store/$pkg"
echo "Verified local Store package target/store/$pkg"
