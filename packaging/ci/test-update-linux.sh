#!/usr/bin/env bash
# Check the real archive layout, then exercise restart and rollback without a display.
set -euo pipefail
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
archive=$1
root=$(basename "$archive" .tar.gz)
tar -xzf "$archive" -C "$work" "$root/bin/pinpaste"
test -x "$work/$root/bin/pinpaste"
target="$work/old pinpaste"
helper=crates/pinpaste-platform/src/updates/relaunch.sh
for mode in success rollback; do
  stage=$(mktemp -d "$work/.pinpaste-XXXXXXXX")
  printf '#!/bin/sh\nexit 1\n' > "$target"
  chmod +x "$target"
  cat > "$stage/previous" <<'PROBE'
#!/bin/sh
echo started > "$0.started"
sleep 2
PROBE
  chmod +x "$stage/previous"
  if [[ "$mode" = success ]]; then
    cp "$stage/previous" "$target"
    rm "$stage/previous"
  fi
  /bin/sh "$helper" 2147483647 "$target" linux "$stage/previous"
  test -f "$target.started"
  test ! -d "$stage"
  rm "$target.started"
done
