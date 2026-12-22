#!/bin/bash
set -euo pipefail
cd -P "$(dirname "$0")/../.."
app="$PWD/target/bundle.noindex/PinPaste.app"
exe="$app/Contents/MacOS/pinpaste"

# Match this checkout only, including processes started by the old exec recipe.
dev_pids() {
    local pid path
    for pid in $(pgrep -x pinpaste || true); do
        path=$(ps -p "$pid" -o comm=) || continue
        if [[ "$path" == "$exe" ]]; then
            echo "$pid"
        elif [[ "$path" == "target/bundle.noindex/PinPaste.app/Contents/MacOS/pinpaste" ]] &&
             [[ "$(lsof -a -p "$pid" -d cwd -Fn 2>/dev/null | sed -n 's/^n//p')" == "$PWD" ]]; then
            echo "$pid"
        fi
    done
}

# LaunchServices drops an app shortly after its process exits. Opening the
# bundle in between fails with error -600.
registered() {
    local pid
    for pid in "$@"; do
        [[ -z "$(lsappinfo find "pid=$pid")" ]] || return 0
    done
    return 1
}

stop_dev() {
    local pid
    for pid in $(dev_pids); do
        kill -TERM "$pid" 2>/dev/null || true
    done
}

old_pids=$(dev_pids)
stop_dev
if [[ "${1:-}" == stop ]]; then exit 0; fi
for _ in {1..30}; do
    [[ -z "$(dev_pids)" ]] && break
    sleep 0.05
done
if [[ -n "$(dev_pids)" ]]; then
    echo "PinPaste Dev is still running. Quit it before restarting." >&2
    exit 1
fi

# Run in the terminal by default. macOS then checks the terminal's permissions.
if [[ -z "${1:-}" ]]; then exec "$exe"; fi

for _ in {1..60}; do
    # shellcheck disable=SC2086
    registered $old_pids || break
    sleep 0.05
done

# LaunchServices gives the app its own TCC identity instead of the terminal's.
if [[ "${1:-}" == background ]]; then exec open "$app"; fi
# LaunchServices opens these paths in a different process. /dev/stdout
# there is not the invoking terminal. Use private pipes for redirected runs.
if [[ -t 0 && -t 1 && -t 2 ]]; then
    terminal=$(tty)
    args=(-W --stdout "$terminal" --stderr "$terminal")
else
    streams=$(mktemp -d)
    trap 'rm -rf "$streams"' EXIT
    mkfifo "$streams/out" "$streams/err"
    cat "$streams/out" & out=$!
    cat "$streams/err" >&2 & err=$!
    trap 'kill "$out" "$err" 2>/dev/null || true; rm -rf "$streams"' EXIT
    args=(-W --stdout "$streams/out" --stderr "$streams/err")
fi
if [[ -n "${RUST_LOG:-}" ]]; then args+=(--env "RUST_LOG=$RUST_LOG"); fi
trap 'stop_dev; exit 130' INT
trap 'stop_dev; exit 143' TERM
open "${args[@]}" "$app" &
wait $!
