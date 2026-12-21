#!/usr/bin/env bash
# Install native Ubuntu 24.04 build and packaging dependencies for PinPaste.
set -euo pipefail

DRY_RUN=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run|--print-only)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      echo "Usage: $0 [--dry-run]"
      exit 0
      ;;
    *)
      echo "error: unknown argument: $1" >&2
      exit 1
      ;;
  esac
done

PACKAGES=(
  # Toolchain, C/C++ compiler, bindgen (libclang), pkg-config, AppImage SquashFS, and APT/Debian tools
  apt-utils
  build-essential
  ca-certificates
  clang
  curl
  dpkg-dev
  file
  gnupg
  libclang-dev
  pkg-config
  python3
  python3-pil
  squashfs-tools
  xz-utils

  # GTK 3 & StatusNotifier / AppIndicator tray integration (muda, tray-icon)
  libayatana-appindicator3-dev
  libgtk-3-dev

  # PipeWire & D-Bus screen capture / portal integration (xcap, libwayshot-xcap, ashpd)
  libdbus-1-dev
  libpipewire-0.3-dev

  # X11 / XCB windowing, hotkeys, clipboard, and monitor inspection (gpui, xcap, global-hotkey, clipboard-rs)
  libx11-dev
  libx11-xcb-dev
  libxcb-cursor-dev
  libxcb-dri3-dev
  libxcb-randr0-dev
  libxcb-render0-dev
  libxcb-shape0-dev
  libxcb-shm0-dev
  libxcb-xfixes0-dev
  libxcb-xkb-dev
  libxcb1-dev
  libxcursor-dev
  libxi-dev
  libxrandr-dev
  libxtst-dev

  # Wayland, XKB keyboard mapping, fonts, and Vulkan / EGL / GBM rendering (gpui_platform_linux, gpui_renderer_wgpu)
  libdrm-dev
  libegl-dev
  libfontconfig1-dev
  libfreetype-dev
  libgbm-dev
  libgles-dev
  libvulkan-dev
  libwayland-dev
  libxkbcommon-dev
  libxkbcommon-x11-dev

  # FreeDesktop metadata validators
  appstream
  desktop-file-utils
)

if [[ "$DRY_RUN" -eq 1 ]]; then
  printf '%s\n' "${PACKAGES[@]}"
  exit 0
fi

if ! command -v apt-get >/dev/null 2>&1; then
  echo "error: apt-get is required on Ubuntu CI runners" >&2
  exit 1
fi

SUDO=()
if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
  SUDO=(sudo)
fi

export DEBIAN_FRONTEND=noninteractive
"${SUDO[@]}" apt-get update -y
"${SUDO[@]}" apt-get install -y --no-install-recommends "${PACKAGES[@]}"
