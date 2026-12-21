#!/usr/bin/env bash
# Generate a local, GPG-signed multi-architecture APT repository for PinPaste (.deb).
# Offline generator only: this script never uploads, publishes, or deploys artifacts.
set -euo pipefail

INPUT_DIR=""
OUT_DIR=""
SUITE="stable"
CODENAME=""
COMPONENT="main"
PACKAGE_NAME="pinpaste"
GPG_KEY="${PINPASTE_APT_GPG_KEY:-}"
GPG_KEY_FILE="${PINPASTE_APT_GPG_KEY_FILE:-}"
PASSPHRASE_FILE="${PINPASTE_APT_PASSPHRASE_FILE:-}"
CUSTOM_GNUPGHOME=""
BASE_URL=""
DEB_FILES=()

usage() {
  cat <<'EOF'
Usage: build-apt-repo.sh --output-dir <dir> [options]

Generate a signed Debian/Ubuntu APT repository layout (amd64 and arm64) on local disk.
No network publication or remote deployment is performed.

Options:
  --input-dir <dir>             Directory searched recursively for .deb packages
  --deb <path>                  Explicit .deb file to include (repeatable)
  --output-dir <dir>            Destination root directory for the generated APT repo (required)
  --gpg-key <key-id|fpr>        GPG key ID or fingerprint to sign Release metadata
  --gpg-private-key-file <path> Import signing key into an ephemeral temporary keyring
  --passphrase-file <path>      Optional passphrase file for non-interactive GPG signing
  --gnupghome <dir>             Use a specific GNUPGHOME when signing with --gpg-key
  --suite <name>                APT suite name (default: stable)
  --codename <name>             APT codename (default: same as --suite)
  --component <name>            APT component name (default: main)
  --package <name>              Expected Debian package name (default: pinpaste)
  --base-url <https://...>      Optional repository URL used only to render client .sources/.list templates
  -h, --help                    Show this help text
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --input-dir)
      INPUT_DIR="${2:-}"
      shift 2
      ;;
    --deb)
      DEB_FILES+=("${2:-}")
      shift 2
      ;;
    --output-dir)
      OUT_DIR="${2:-}"
      shift 2
      ;;
    --gpg-key)
      GPG_KEY="${2:-}"
      shift 2
      ;;
    --gpg-private-key-file)
      GPG_KEY_FILE="${2:-}"
      shift 2
      ;;
    --passphrase-file)
      PASSPHRASE_FILE="${2:-}"
      shift 2
      ;;
    --gnupghome)
      CUSTOM_GNUPGHOME="${2:-}"
      shift 2
      ;;
    --suite)
      SUITE="${2:-}"
      shift 2
      ;;
    --codename)
      CODENAME="${2:-}"
      shift 2
      ;;
    --component)
      COMPONENT="${2:-}"
      shift 2
      ;;
    --package)
      PACKAGE_NAME="${2:-}"
      shift 2
      ;;
    --base-url)
      BASE_URL="${2:-}"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

CODENAME="${CODENAME:-$SUITE}"

if [[ -z "$OUT_DIR" ]]; then
  echo "error: --output-dir is required" >&2
  exit 1
fi
if [[ -z "$GPG_KEY" && -z "$GPG_KEY_FILE" ]]; then
  echo "error: provide --gpg-key or --gpg-private-key-file (or PINPASTE_APT_GPG_KEY / PINPASTE_APT_GPG_KEY_FILE)" >&2
  exit 1
fi
if [[ ! "$SUITE" =~ ^[a-z0-9][a-z0-9.-]*$ || ! "$CODENAME" =~ ^[a-z0-9][a-z0-9.-]*$ || ! "$COMPONENT" =~ ^[a-z0-9][a-z0-9.-]*$ ]]; then
  echo "error: invalid suite, codename, or component identifier" >&2
  exit 1
fi

for cmd in apt-ftparchive dpkg-deb gpg gpgv gzip; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    echo "error: required command '$cmd' is not installed" >&2
    exit 1
  fi
done

run_timed() {
  local secs="$1"
  shift
  if command -v timeout >/dev/null 2>&1; then
    timeout "$secs" "$@"
  else
    "$@"
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

if [[ -n "$INPUT_DIR" ]]; then
  if [[ ! -d "$INPUT_DIR" ]]; then
    echo "error: --input-dir does not exist: $INPUT_DIR" >&2
    exit 1
  fi
  while IFS= read -r -d '' found_deb; do
    DEB_FILES+=("$found_deb")
  done < <(find "$INPUT_DIR" -type f -name '*.deb' -print0 | sort -z)
fi

if [[ "${#DEB_FILES[@]}" -eq 0 ]]; then
  echo "error: no .deb files supplied via --input-dir or --deb" >&2
  exit 1
fi

WORK_DIR="$(mktemp -d)"
chmod 0700 "$WORK_DIR"
trap 'rm -rf "$WORK_DIR"' EXIT

ACTIVE_GNUPGHOME="$CUSTOM_GNUPGHOME"
if [[ -n "$GPG_KEY_FILE" ]]; then
  if [[ ! -f "$GPG_KEY_FILE" || -L "$GPG_KEY_FILE" ]]; then
    echo "error: --gpg-private-key-file must be a regular file: $GPG_KEY_FILE" >&2
    exit 1
  fi
  ACTIVE_GNUPGHOME="$WORK_DIR/gnupg"
  mkdir -p "$ACTIVE_GNUPGHOME"
  chmod 0700 "$ACTIVE_GNUPGHOME"
  GPG_IMPORT_ARGS=(--homedir "$ACTIVE_GNUPGHOME" --batch --yes --quiet)
  if [[ -n "$PASSPHRASE_FILE" ]]; then
    GPG_IMPORT_ARGS+=(--pinentry-mode loopback --passphrase-file "$PASSPHRASE_FILE")
  fi
  run_timed 30 gpg "${GPG_IMPORT_ARGS[@]}" --import "$GPG_KEY_FILE"
  if [[ -z "$GPG_KEY" ]]; then
    GPG_KEY="$(run_timed 15 gpg --homedir "$ACTIVE_GNUPGHOME" --batch --with-colons --list-secret-keys \
      | awk -F: '$1 == "fpr" { print $10; exit }')"
  fi
fi

if [[ -z "$GPG_KEY" ]]; then
  echo "error: could not determine GPG signing key fingerprint" >&2
  exit 1
fi

GPG_BASE_ARGS=(--batch --yes --digest-algo SHA512)
if [[ -n "$ACTIVE_GNUPGHOME" ]]; then
  GPG_BASE_ARGS=(--homedir "$ACTIVE_GNUPGHOME" "${GPG_BASE_ARGS[@]}")
fi
if [[ -n "$PASSPHRASE_FILE" ]]; then
  if [[ ! -f "$PASSPHRASE_FILE" ]]; then
    echo "error: --passphrase-file not found: $PASSPHRASE_FILE" >&2
    exit 1
  fi
  GPG_BASE_ARGS+=(--pinentry-mode loopback --passphrase-file "$PASSPHRASE_FILE")
fi

STAGE_REPO="$WORK_DIR/repo"
PREFIX_LETTER="${PACKAGE_NAME:0:1}"
POOL_DIR="$STAGE_REPO/pool/$COMPONENT/$PREFIX_LETTER/$PACKAGE_NAME"
DIST_DIR="$STAGE_REPO/dists/$SUITE"
mkdir -p \
  "$POOL_DIR" \
  "$DIST_DIR/$COMPONENT/binary-amd64" \
  "$DIST_DIR/$COMPONENT/binary-arm64"

SEEN_FILES=""
for deb in "${DEB_FILES[@]}"; do
  if [[ ! -f "$deb" || -L "$deb" ]]; then
    echo "error: refusing non-regular or symlink .deb path: $deb" >&2
    exit 1
  fi

  sidecar="${deb}.sha256"
  if [[ -f "$sidecar" ]]; then
    actual_sha="$(sha256_of "$deb")"
    recorded_sha="$(awk '{print tolower($1)}' "$sidecar")"
    if [[ "$actual_sha" != "$recorded_sha" ]]; then
      echo "error: SHA-256 mismatch against sidecar $sidecar" >&2
      exit 1
    fi
  fi

  pkg="$(run_timed 15 dpkg-deb --field "$deb" Package)"
  ver="$(run_timed 15 dpkg-deb --field "$deb" Version)"
  arch="$(run_timed 15 dpkg-deb --field "$deb" Architecture)"
  if [[ "$pkg" != "$PACKAGE_NAME" ]]; then
    echo "error: unexpected Package '$pkg' in $deb (expected '$PACKAGE_NAME')" >&2
    exit 1
  fi
  if [[ "$arch" != "amd64" && "$arch" != "arm64" ]]; then
    echo "error: unsupported Debian architecture '$arch' in $deb (expected amd64 or arm64)" >&2
    exit 1
  fi
  if [[ -z "$ver" ]]; then
    echo "error: empty Version field in $deb" >&2
    exit 1
  fi

  canonical_name="${pkg}_${ver}_${arch}.deb"
  case " $SEEN_FILES " in
    *" $canonical_name "*)
      echo "error: duplicate package/version/architecture entry: $canonical_name" >&2
      exit 1
      ;;
  esac
  SEEN_FILES="$SEEN_FILES $canonical_name"
  install -m 0644 "$deb" "$POOL_DIR/$canonical_name"
done

for arch in amd64 arm64; do
  BIN_INDEX_DIR="$DIST_DIR/$COMPONENT/binary-$arch"
  (
    cd "$STAGE_REPO"
    run_timed 60 apt-ftparchive --arch "$arch" packages "pool/$COMPONENT" > "$BIN_INDEX_DIR/Packages"
  )
  gzip -9nc "$BIN_INDEX_DIR/Packages" > "$BIN_INDEX_DIR/Packages.gz"
done

RELEASE_TMP="$WORK_DIR/Release.tmp"
(
  cd "$STAGE_REPO"
  run_timed 60 apt-ftparchive \
    -o "APT::FTPArchive::Release::Origin=PinPaste" \
    -o "APT::FTPArchive::Release::Label=PinPaste" \
    -o "APT::FTPArchive::Release::Suite=${SUITE}" \
    -o "APT::FTPArchive::Release::Codename=${CODENAME}" \
    -o "APT::FTPArchive::Release::Architectures=amd64 arm64" \
    -o "APT::FTPArchive::Release::Components=${COMPONENT}" \
    -o "APT::FTPArchive::Release::Description=PinPaste Signed APT Repository" \
    release "dists/${SUITE}" > "$RELEASE_TMP"
)
install -m 0644 "$RELEASE_TMP" "$DIST_DIR/Release"

run_timed 30 gpg "${GPG_BASE_ARGS[@]}" --local-user "$GPG_KEY" \
  --armor --detach-sign --output "$DIST_DIR/Release.gpg" "$DIST_DIR/Release"
run_timed 30 gpg "${GPG_BASE_ARGS[@]}" --local-user "$GPG_KEY" \
  --clearsign --output "$DIST_DIR/InRelease" "$DIST_DIR/Release"

EXPORT_ARGS=(--batch --yes)
if [[ -n "$ACTIVE_GNUPGHOME" ]]; then
  EXPORT_ARGS=(--homedir "$ACTIVE_GNUPGHOME" "${EXPORT_ARGS[@]}")
fi
run_timed 15 gpg "${EXPORT_ARGS[@]}" --export "$GPG_KEY" > "$STAGE_REPO/pinpaste-archive-keyring.gpg"
run_timed 15 gpg "${EXPORT_ARGS[@]}" --armor --export "$GPG_KEY" > "$STAGE_REPO/pinpaste-archive-keyring.asc"
chmod 0644 "$STAGE_REPO/pinpaste-archive-keyring.gpg" "$STAGE_REPO/pinpaste-archive-keyring.asc"

if [[ ! -s "$STAGE_REPO/pinpaste-archive-keyring.gpg" ]]; then
  echo "error: exported public keyring is empty" >&2
  exit 1
fi

# Verify both detached and inline signatures against the exported public keyring before publishing locally.
run_timed 15 gpgv --keyring "$STAGE_REPO/pinpaste-archive-keyring.gpg" \
  "$DIST_DIR/Release.gpg" "$DIST_DIR/Release" >/dev/null
run_timed 15 gpgv --keyring "$STAGE_REPO/pinpaste-archive-keyring.gpg" \
  "$DIST_DIR/InRelease" >/dev/null

if [[ -n "$BASE_URL" ]]; then
  BASE_URL="${BASE_URL%/}"
  if [[ "$BASE_URL" != https://* ]]; then
    echo "error: --base-url must use https:// (got: $BASE_URL)" >&2
    exit 1
  fi
  cat > "$STAGE_REPO/pinpaste.sources" <<EOF
Types: deb
URIs: ${BASE_URL}
Suites: ${SUITE}
Components: ${COMPONENT}
Architectures: amd64 arm64
Signed-By: /usr/share/keyrings/pinpaste-archive-keyring.gpg
EOF
  cat > "$STAGE_REPO/pinpaste.list" <<EOF
deb [arch=amd64,arm64 signed-by=/usr/share/keyrings/pinpaste-archive-keyring.gpg] ${BASE_URL} ${SUITE} ${COMPONENT}
EOF
  chmod 0644 "$STAGE_REPO/pinpaste.sources" "$STAGE_REPO/pinpaste.list"
fi

# GitHub Releases serves a flat repository. Put only metadata here, reusing
# the exact versioned .debs already uploaded with each stable release.
flat="$STAGE_REPO/github"
mkdir "$flat"
for arch in amd64 arm64; do
  sed 's|^Filename: .*/|Filename: |' "$DIST_DIR/$COMPONENT/binary-$arch/Packages"
done > "$flat/Packages"
gzip -9nc "$flat/Packages" > "$flat/Packages.gz"
(
  cd "$flat"
  run_timed 60 apt-ftparchive -o APT::FTPArchive::Release::Origin=PinPaste \
    -o APT::FTPArchive::Release::Label=PinPaste \
    -o "APT::FTPArchive::Release::Architectures=amd64 arm64" release .
) > "$WORK_DIR/flat-release"
run_timed 30 gpg "${GPG_BASE_ARGS[@]}" --local-user "$GPG_KEY" \
  --clearsign --output "$flat/InRelease" "$WORK_DIR/flat-release"
run_timed 15 gpgv --keyring "$STAGE_REPO/pinpaste-archive-keyring.gpg" "$flat/InRelease"
cp "$STAGE_REPO/pinpaste-archive-keyring.gpg" "$flat/"
cat > "$flat/pinpaste.sources" <<EOF
Types: deb
URIs: https://github.com/leaker/pinpaste/releases/latest/download/
Suites: ./
Architectures: amd64 arm64
Signed-By: /usr/share/keyrings/pinpaste-archive-keyring.gpg
EOF

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
if [[ -n "$(ls -A "$OUT_DIR")" ]]; then
  echo "Refusing to overwrite a non-empty APT repository directory" >&2
  exit 1
fi
cp -R "$STAGE_REPO"/. "$OUT_DIR"/

echo "Generated signed APT repository in $OUT_DIR (suite=$SUITE, component=$COMPONENT):"
find "$OUT_DIR" -maxdepth 5 -type f | sort
