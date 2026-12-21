#!/bin/bash
# Launch an isolated native probe and verify real LaunchServices acknowledgements.
set -euo pipefail
cd "$(dirname "$0")/../.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
clang -fobjc-arc -framework AppKit packaging/macos/relaunch.m -o "$work/relaunch"
cat > "$work/probe.m" <<'PROBE'
#include <stdlib.h>
#include <stdio.h>
#import <AppKit/AppKit.h>
#include <unistd.h>
int main(void) {
    [NSApplication.sharedApplication finishLaunching];
    if (getenv("PINPASTE_UPDATE_FAILED")) {
        FILE *out=fopen(MARKER,"wx");
        if (out) fclose(out);
        return 0;
    }
    if (FAIL) return 1;
    const char *path=getenv("PINPASTE_UPDATE_READY");
    FILE *out=path ? fopen(path,"wx") : NULL;
    if(!out) return 2;
    fputs(getenv("PINPASTE_UPDATE_VERSION"),out);
    fclose(out);
    sleep(4);
    return 0;
}
PROBE
for fail in 0 1; do
    stage=$(mktemp -d "$work/.pinpaste-XXXXXXXX")
    live="$work/Update rehearsal $fail.app"
    old="$stage/PinPaste.app"
    for app in "$live" "$old"; do
        mkdir -p "$app/Contents/MacOS"
        cp assets/platform/macos/Info.plist "$app/Contents/"
        plutil -replace CFBundleIdentifier -string "dev.pinpaste.probe.$fail" "$app/Contents/Info.plist"
        clang -framework AppKit "-DMARKER=\"$work/restored\"" -DFAIL=$fail "$work/probe.m" -o "$app/Contents/MacOS/pinpaste"
        codesign --force --sign - "$app"
    done
    inode=$(stat -f %i "$old")
    sleep 0.1 &
    pid=$!
    "$work/relaunch" "$pid" "$live" "$old" 1.2.3
    if [[ "$fail" == 0 ]]; then
        test ! -d "$stage"
    else
        test "$inode" = "$(stat -f %i "$live")"
        for i in {1..50}; do [[ -f "$work/restored" ]] && break; sleep 0.1; done
        test -f "$work/restored"
    fi
done
echo 'Verified new-app acknowledgement and automatic rollback after startup failure'
