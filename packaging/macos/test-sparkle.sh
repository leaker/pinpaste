#!/bin/bash
# Run in a logged-in macOS session. Only the disposable test app can be replaced.
set -euo pipefail
cd "$(dirname "$0")/../.."
mkdir -p target
work=$(mktemp -d "$PWD/target/sparkle-test.XXXXXXXX")
trap 'if [[ -n "${server:-}" ]]; then kill "$server" 2>/dev/null || true; fi; rm -rf "$work"' EXIT
app="$work/PinPaste.app"
plist="$app/Contents/Info.plist"
mkdir -p "$app/Contents/MacOS" "$work/public"
cp assets/platform/macos/Info.plist "$plist"
PINPASTE_SIGN_IDENTITY=- bash packaging/macos/update-tools.sh "$app" "$(uname -m)"
python3 -u - "$work/public" >"$work/port" <<'PY' &
from http.server import ThreadingHTTPServer, SimpleHTTPRequestHandler
import os, sys
os.chdir(sys.argv[1])
with ThreadingHTTPServer(('127.0.0.1', 0), SimpleHTTPRequestHandler) as server:
    print(server.server_port)
    server.serve_forever()
PY
server=$!
for _ in {1..50}; do [[ -s "$work/port" ]] && break; sleep .1; done
base="http://127.0.0.1:$(cat "$work/port")"
plutil -replace SUFeedURL -string "$base/feed.xml" "$plist"
openssl genpkey -algorithm ED25519 -out "$work/key"
pub=$(openssl pkey -in "$work/key" -pubout -outform DER | tail -c 32 | base64)
plutil -replace SUPublicEDKey -string "$pub" "$plist"
cat > "$work/probe.m" <<'PROBE'
#import <AppKit/AppKit.h>
#import <dlfcn.h>
typedef int (*API)(int, int, void (*)(int, const char *));
static API api;
static void notify(int event, const char *version) {
    NSLog(@"event=%d", event);
    if (event == 1 && getenv("REMIND")) {
        dispatch_async(dispatch_get_main_queue(), ^{ api(2, 0, notify); });
    } else if (event == 2 || event == 3) {
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC), dispatch_get_main_queue(), ^{
            if (!api(3, 0, notify)) exit(2);
        });
    } else if (event == 5) {
        NSString *dir = NSBundle.mainBundle.bundlePath.stringByDeletingLastPathComponent;
        [@"ok" writeToFile:[dir stringByAppendingPathComponent:@"success"]
                atomically:YES encoding:NSUTF8StringEncoding error:nil];
        dispatch_async(dispatch_get_main_queue(), ^{ exit(0); });
    } else if (event == 4 && getenv("CORRUPT")) {
        exit(0);
    }
}
int main(void) {
    [NSApplication sharedApplication];
    [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    [NSApp finishLaunching];
    NSString *path = [NSBundle.mainBundle.privateFrameworksPath stringByAppendingPathComponent:@"PinPasteUpdater.dylib"];
    void *handle = dlopen(path.fileSystemRepresentation, RTLD_NOW | RTLD_LOCAL);
    if (!handle) return 1;
    api = dlsym(handle, "pinpaste_sparkle");
    if (!api || !api(0, 0, notify)) return 2;
    if (getenv("MANUAL") || getenv("REMIND")) {
        if (getenv("REMIND")) api(1, 1, notify);
        else api(2, 0, notify);
        [NSTimer scheduledTimerWithTimeInterval:0.2 repeats:YES block:^(NSTimer *timer) {
            for (NSWindow *window in NSApp.windows) {
                if (window.visible && window.defaultButtonCell && window.defaultButtonCell.enabled) {
                    [timer invalidate];
                    [window.defaultButtonCell performClick:nil];
                    break;
                }
            }
        }];
    } else {
        api(1, 3, notify);
    }
    [NSApp run];
    return 0;
}
PROBE
bin="$app/Contents/MacOS/pinpaste"
clang -fobjc-arc -framework AppKit "$work/probe.m" -o "$bin"
for mode in CORRUPT AUTO MANUAL REMIND; do
    rm -f "$work/success" "$work/public/next.zip"
    plutil -replace CFBundleIdentifier -string "top.pinpaste.qa.$(uuidgen)" "$plist"
    plutil -replace CFBundleVersion -string 4 "$plist"
    plutil -replace CFBundleShortVersionString -string 1.0.2 "$plist"
    codesign --force --sign - "$app"
    zip="$work/public/next.zip"
    ditto -c -k --keepParent "$app" "$zip"
    sig=$(openssl pkeyutl -sign -rawin -inkey "$work/key" -in "$zip" | base64)
    if [[ "$mode" == CORRUPT ]]; then printf 'x' >> "$zip"; fi
    cat > "$work/public/feed.xml" <<XML
<rss xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" version="2.0"><channel><title>QA</title><item>
<title>1.0.2</title><sparkle:version>4</sparkle:version><sparkle:shortVersionString>1.0.2</sparkle:shortVersionString>
<enclosure url="$base/next.zip" length="$(stat -f%z "$zip")" type="application/octet-stream" sparkle:edSignature="$sig"/>
</item></channel></rss>
XML
    plutil -replace CFBundleVersion -string 3 "$plist"
    plutil -replace CFBundleShortVersionString -string 1.0.1 "$plist"
    codesign --force --sign - "$app"
    python3 - "$bin" "$mode" <<'PY'
import os, subprocess, sys
result = subprocess.run([sys.argv[1]], env={**os.environ, sys.argv[2]: '1'}, timeout=25, check=True, stderr=subprocess.PIPE)
print(result.stderr.decode())
assert b'event=' + {'CORRUPT': b'4', 'AUTO': b'2', 'MANUAL': b'3', 'REMIND': b'3'}[sys.argv[2]] in result.stderr
if sys.argv[2] == "REMIND":
    assert b"event=1" in result.stderr
PY
    if [[ "$mode" == CORRUPT ]]; then
        [[ $(plutil -extract CFBundleVersion raw "$plist") == 3 ]]
    else
        for _ in {1..100}; do [[ -f "$work/success" ]] && break; sleep .1; done
        [[ -f "$work/success" && $(plutil -extract CFBundleVersion raw "$plist") == 4 ]]
    fi
    codesign --verify --deep --strict "$app"
    echo "$mode passed"
done
