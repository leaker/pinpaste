#!/bin/bash
# Run Debian tools in a network-isolated container. Sign only on the Mac.
set -euo pipefail
cd "$(dirname "$0")/../.."
[[ $(uname) == Darwin ]]
keyhome="$HOME/.local/share/pinpaste-signing/apt"
service=dev.pinpaste.apt-signing
account=PinPaste
if [[ ${1:-} == --init ]]; then
    [[ ! -e "$keyhome" ]] || { echo "APT key directory already exists" >&2; exit 1; }
    if security find-generic-password -s "$service" -a "$account" >/dev/null 2>&1; then
        echo "APT passphrase already exists" >&2; exit 1
    fi
    (umask 077; mkdir -p "$keyhome")
    # Keep random passphrase out of argv, environment, shell history and files.
    python3 - "$service" "$account" <<'PY'
import secrets,subprocess,sys
service, account=sys.argv[1:]
password=secrets.token_hex(32)
subprocess.run(['security','-i'],input=f'add-generic-password -s {service} -a {account} -w {password}\n'.encode(),capture_output=True,check=True)
if subprocess.check_output(['security','find-generic-password','-s',service,'-a',account,'-w']).decode().strip()!=password:
    sys.exit('Keychain validation failed')
PY
    security find-generic-password -s "$service" -a "$account" -w |
        gpg --homedir "$keyhome" --batch --pinentry-mode loopback --passphrase-fd 0 \
            --quick-gen-key 'PinPaste APT Archive <apt@pinpaste.top>' ed25519 sign 2y
    exit
fi
[[ $# == 2 ]] || { echo "Usage: $0 --init | <manifest directory> <new output directory>" >&2; exit 1; }
src=$(cd "$1" && pwd)
out=$2
key=$(gpg --homedir "$keyhome" --batch --with-colons --list-secret-keys | awk -F: '$1=="fpr" && !seen++ {print $10}')
[[ -n "$key" ]]
version=$(python3 packaging/ci/read-metadata.py --field version)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/debs" "$tmp/bin"
for arch in amd64 arm64; do
    file="pinpaste_${version}_${arch}.deb"
    cp "$src/$file" "$tmp/debs/"
    (cd "$tmp/debs" && awk -v file="$file" '$2==file {print}' "$src/SHA256SUMS.txt" | shasum -a 256 -c -)
done
PINPASTE_GPG_BIN=$(command -v gpg)
export PINPASTE_GPG_BIN
cat > "$tmp/bin/gpg" <<'WRAP'
#!/bin/bash
set -eo pipefail
case " $* " in
  *" --local-user "*) security find-generic-password -s dev.pinpaste.apt-signing -a PinPaste -w |
    "$PINPASTE_GPG_BIN" --pinentry-mode loopback --passphrase-fd 0 "$@" ;;
  *) exec "$PINPASTE_GPG_BIN" "$@" ;;
esac
WRAP
cat > "$tmp/bin/dpkg-deb" <<'WRAP'
#!/bin/bash
set -eu
[[ "$1" == --field ]]
exec docker run --rm --network none --platform linux/amd64 -v "$PINPASTE_DEBS:/debs:ro" pinpaste-apt-tools:local dpkg-deb --field "/debs/$(basename "$2")" "$3"
WRAP
cat > "$tmp/bin/apt-ftparchive" <<'WRAP'
#!/bin/bash
set -eu
exec docker run --rm --network none --platform linux/amd64 -v "$PWD:/repo:ro" -w /repo pinpaste-apt-tools:local apt-ftparchive "$@"
WRAP
chmod 700 "$tmp/bin/"*
docker image inspect pinpaste-apt-tools:local >/dev/null 2>&1 || docker build --platform linux/amd64 -t pinpaste-apt-tools:local - <<'DOCKER'
FROM ubuntu:24.04
RUN apt-get -o Acquire::Retries=2 update -qq && apt-get install -y --no-install-recommends apt-utils && rm -rf /var/lib/apt/lists/*
DOCKER
export PINPASTE_DEBS="$tmp/debs"
unset PINPASTE_APT_GPG_KEY_FILE PINPASTE_APT_PASSPHRASE_FILE
PATH="$tmp/bin:$PATH" bash packaging/linux/build-apt-repo.sh \
    --gnupghome "$keyhome" --gpg-key "$key" --base-url https://apt.pinpaste.top \
    --deb "$tmp/debs/pinpaste_${version}_amd64.deb" --deb "$tmp/debs/pinpaste_${version}_arm64.deb" --output-dir "$out"

# Exercise the same source definition a user would install, with local transport.
docker run --rm --platform linux/amd64 --network none -v "$(cd "$out" && pwd):/repo:ro" \
    -e VERSION="$version" pinpaste-apt-tools:local bash -ec '
dpkg --add-architecture arm64
rm -f /etc/apt/sources.list.d/ubuntu.sources
cp /repo/pinpaste-archive-keyring.gpg /usr/share/keyrings/
sed s,https://apt.pinpaste.top,file:/repo, /repo/pinpaste.sources >/etc/apt/sources.list.d/pinpaste.sources
apt-get update -o APT::Update::Error-Mode=any
cd /tmp
for arch in arm64 amd64; do
    apt-get download "pinpaste:$arch=$VERSION"
    file="pinpaste_${VERSION}_${arch}.deb"
    cmp "$file" "/repo/pool/main/p/pinpaste/$file"
done'

# Verify the flat GitHub Latest layout separately, including both exact versions.
docker run --rm --platform linux/amd64 --network none -v "$(cd "$out" && pwd):/repo:ro" \
    -e VERSION="$version" pinpaste-apt-tools:local bash -ec '
dpkg --add-architecture arm64
rm -f /etc/apt/sources.list.d/ubuntu.sources
mkdir /flat
cp /repo/github/* /repo/pool/main/p/pinpaste/*.deb /flat/
cp /flat/pinpaste-archive-keyring.gpg /usr/share/keyrings/
sed "s|^URIs: .*|URIs: file:/flat/|" /flat/pinpaste.sources >/etc/apt/sources.list.d/pinpaste.sources
apt-get update -o APT::Update::Error-Mode=any
cd /tmp
for arch in amd64 arm64; do
    apt-get download "pinpaste:$arch=$VERSION"
    file="pinpaste_${VERSION}_${arch}.deb"
    cmp "$file" "/flat/$file"
done'
