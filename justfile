set shell := ["bash", "-euo", "pipefail", "-c"]
set windows-shell := ["powershell.exe", "-NoLogo", "-Command"]

# List all available recipes by default
default:
    @just --list --unsorted

alias r := run
alias rr := run-release
alias c := check
alias t := test
alias lint := clippy

# === Run & Build (automatically picks the native launch flow per OS) ===

# Run PinPaste in Debug mode (foreground logs, Ctrl+C to exit; macOS bundles .app to preserve permissions & tray)
[macos]
run: (bundle "debug")
    @pkill -x pinpaste 2>/dev/null && for _ in $(seq 1 30); do pgrep -x pinpaste >/dev/null || break; sleep 0.05; done || true
    exec target/bundle/PinPaste.app/Contents/MacOS/pinpaste

[windows]
run:
    cargo run -p pinpaste

[linux]
run:
    cargo run -p pinpaste

# Run PinPaste with verbose debug logging
[macos]
run-debug: (bundle "debug")
    @pkill -x pinpaste 2>/dev/null && for _ in $(seq 1 30); do pgrep -x pinpaste >/dev/null || break; sleep 0.05; done || true
    RUST_LOG=debug exec target/bundle/PinPaste.app/Contents/MacOS/pinpaste

[windows]
run-debug:
    $env:RUST_LOG="debug"; cargo run -p pinpaste

[linux]
run-debug:
    RUST_LOG=debug cargo run -p pinpaste

# Run PinPaste in Release mode
[macos]
run-release: (bundle "release")
    @pkill -x pinpaste 2>/dev/null && for _ in $(seq 1 30); do pgrep -x pinpaste >/dev/null || break; sleep 0.05; done || true
    exec target/bundle/PinPaste.app/Contents/MacOS/pinpaste

[windows]
run-release:
    cargo run --release -p pinpaste

[linux]
run-release:
    cargo run --release -p pinpaste

# Launch PinPaste detached in the background
[macos]
run-bg profile="debug": (bundle profile)
    @pkill -x pinpaste 2>/dev/null && for _ in $(seq 1 30); do pgrep -x pinpaste >/dev/null || break; sleep 0.05; done || true
    open target/bundle/PinPaste.app

[windows]
run-bg profile="debug":
    if ("{{profile}}" -eq "release") { cargo build --release -p pinpaste; Start-Process target\release\pinpaste.exe } else { cargo build -p pinpaste; Start-Process target\debug\pinpaste.exe }

[linux]
run-bg profile="debug":
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "{{profile}}" == "release" ]]; then
      cargo build --release -p pinpaste
      nohup target/release/pinpaste >/dev/null 2>&1 &
    else
      cargo build -p pinpaste
      nohup target/debug/pinpaste >/dev/null 2>&1 &
    fi

# Stop any background PinPaste process
[macos]
stop:
    @pkill -x pinpaste && echo "Stopped background pinpaste process" || echo "No running pinpaste process found"

[linux]
stop:
    @pkill -x pinpaste && echo "Stopped background pinpaste process" || echo "No running pinpaste process found"

[windows]
stop:
    Stop-Process -Name pinpaste -ErrorAction SilentlyContinue

# Build native platform bundle (profile: debug or release, default: debug)
[macos]
bundle profile="debug":
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "{{profile}}" != "debug" && "{{profile}}" != "release" ]]; then
      echo "profile must be 'debug' or 'release', got: {{profile}}" >&2
      exit 1
    fi
    if [[ "{{profile}}" == "release" ]]; then
      cargo build --release -p pinpaste
      BIN="target/release/pinpaste"
    else
      cargo build -p pinpaste
      BIN="target/debug/pinpaste"
    fi
    APP_DIR="target/bundle/PinPaste.app"
    rm -rf "$APP_DIR"
    mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
    cp "$BIN" "$APP_DIR/Contents/MacOS/pinpaste"
    cp "assets/platform/macos/Info.plist" "$APP_DIR/Contents/Info.plist"
    bash packaging/macos/bundle-identity.sh "$APP_DIR" dev
    bash packaging/mac-icons.sh "$APP_DIR"
    if [[ "{{profile}}" == "release" ]]; then bash packaging/macos/update-tools.sh "$APP_DIR" "$(uname -m)"; fi
    # A stable development signature lets macOS recognize subsequent rebuilds.
    identity="${PINPASTE_DEV_SIGN_IDENTITY:-}"
    if [[ -z "$identity" ]]; then
      identities=$(security find-identity -v -p codesigning | awk '/"Apple Development: / {print $2}')
      if [[ -n "$identities" && "$identities" != *$'\n'* ]]; then identity="$identities"; fi
    fi
    codesign --force --sign "${identity:--}" "$APP_DIR"
    codesign --verify --strict "$APP_DIR"

[windows]
bundle profile="debug":
    if ("{{profile}}" -eq "release") { cargo build --release -p pinpaste } elseif ("{{profile}}" -eq "debug") { cargo build -p pinpaste } else { Write-Error "profile must be 'debug' or 'release'"; exit 1 }

[linux]
bundle profile="debug":
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ "{{profile}}" == "release" ]]; then
      cargo build --release -p pinpaste
    elif [[ "{{profile}}" == "debug" ]]; then
      cargo build -p pinpaste
    else
      echo "profile must be 'debug' or 'release', got: {{profile}}" >&2
      exit 1
    fi

# Build Debug binary
build:
    cargo build -p pinpaste

# Build optimized Release binary
release:
    cargo build --release -p pinpaste

# === Code Quality & Tests ===

# Fast compilation check across all workspace targets
check:
    cargo check --workspace --all-targets

# Run unit tests (full workspace by default, or pass args such as: just test -p pinpaste-core)
test *args:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ -z "{{args}}" ]]; then
      cargo test --workspace
    else
      cargo test {{args}}
    fi

# Strict Clippy lint check
clippy:
    cargo clippy --workspace --all-targets -- -D warnings

# Format all Rust source files
fmt:
    cargo fmt --all

# Check formatting without modifying files
fmt-check:
    cargo fmt --all -- --check

# Run full local CI checks (format + clippy + tests)
ci: fmt-check clippy test
    @{{ if os() == "macos" { "bash packaging/macos/test-identity.sh && bash packaging/macos/test-icons.sh" } else { "echo Skipping macOS icon tests" } }}

# Run headed dual-screen E2E regression suite (2 full passes + WindowServer verification)
e2e:
    cargo run -p pinpaste-ui --example e2e_dual_screen

# Capture real GPU UI screenshots to /tmp/pinpaste_visual_audit for visual inspection
visual-audit:
    cargo run -p pinpaste-ui --example visual_audit

# === Maintenance ===

# Open local configuration directory
[macos]
open-config:
    @DIR="$HOME/Library/Application Support/dev.pinpaste.PinPaste"; mkdir -p "$DIR"; open "$DIR"

[linux]
open-config:
    @DIR="${XDG_CONFIG_HOME:-$HOME/.config}/pinpaste"; mkdir -p "$DIR"; xdg-open "$DIR"

[windows]
open-config:
    $dir = Join-Path $env:APPDATA "pinpaste\PinPaste\config"; New-Item -ItemType Directory -Force -Path $dir | Out-Null; explorer.exe $dir

# Clean Cargo build artifacts
clean:
    cargo clean
