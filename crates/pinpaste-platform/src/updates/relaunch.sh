# Invoked with positional arguments only. Never evaluate paths as shell code.
old_pid=$1
target=$2
platform=$3
backup=${4-}
while kill -0 "$old_pid" 2>/dev/null; do sleep 0.2; done
launch() {
    if [ "$platform" = macos ]; then
        /usr/bin/open -n "$target"
    else
        "$target" &
        child=$!
        sleep 1
        kill -0 "$child" 2>/dev/null
    fi
}
if ! launch; then
    [ -n "$backup" ] || exit 1
    mv "$target" "${backup%/*}/failed" || exit 1
    mv "$backup" "$target" || exit 1
    launch || exit 1
fi
if [ -n "$backup" ]; then
    stage=${backup%/*}
    case "${stage##*/}" in .pinpaste-?*) rm -rf "$stage";; esac
fi
