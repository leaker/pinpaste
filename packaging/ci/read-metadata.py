#!/usr/bin/env python3
"""Read workspace release metadata and verify source icon assets."""

from __future__ import annotations

import argparse
import pathlib
import re
import struct
import sys
import tomllib

SEMVER_RE = re.compile(
    r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)"
    r"(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?"
    r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$"
)


def repo_root() -> pathlib.Path:
    return pathlib.Path(__file__).resolve().parents[2]


def verify_master_png(icon_path: pathlib.Path) -> tuple[int, int]:
    if not icon_path.is_file():
        raise SystemExit(f"error: master icon not found: {icon_path}")
    header = icon_path.read_bytes()[:24]
    if len(header) < 24 or header[:8] != b"\x89PNG\r\n\x1a\n" or header[12:16] != b"IHDR":
        raise SystemExit(f"error: invalid PNG header in {icon_path}")
    width, height = struct.unpack(">II", header[16:24])
    if (width, height) != (1024, 1024):
        raise SystemExit(
            f"error: expected 1024x1024 master icon at {icon_path}, found {width}x{height}"
        )
    return width, height


def load_metadata(root: pathlib.Path) -> dict[str, str]:
    cargo_toml = root / "Cargo.toml"
    toolchain_toml = root / "rust-toolchain.toml"
    if not cargo_toml.is_file():
        raise SystemExit(f"error: Cargo.toml not found at {cargo_toml}")
    if not toolchain_toml.is_file():
        raise SystemExit(f"error: rust-toolchain.toml not found at {toolchain_toml}")

    with cargo_toml.open("rb") as fh:
        cargo_data = tomllib.load(fh)
    with toolchain_toml.open("rb") as fh:
        toolchain_data = tomllib.load(fh)

    ws_pkg = cargo_data.get("workspace", {}).get("package", {})
    version = str(ws_pkg.get("version", "")).strip()
    if not SEMVER_RE.match(version):
        raise SystemExit(
            f"error: invalid [workspace.package].version in Cargo.toml: {version!r}"
        )
    license_id = str(ws_pkg.get("license", "Apache-2.0")).strip() or "Apache-2.0"

    channel = str(toolchain_data.get("toolchain", {}).get("channel", "")).strip()
    if not channel:
        raise SystemExit("error: missing [toolchain].channel in rust-toolchain.toml")

    verify_master_png(root / "assets" / "icons" / "pinpaste.png")

    return {
        "version": version,
        "license": license_id,
        "rust_channel": channel,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--field",
        choices=("version", "license", "rust_channel"),
        help="Print a single metadata field to stdout.",
    )
    parser.add_argument(
        "--github-output",
        type=pathlib.Path,
        help="Append key=value metadata lines to a GitHub Actions output file.",
    )
    args = parser.parse_args()

    meta = load_metadata(repo_root())

    if args.github_output is not None:
        with args.github_output.open("a", encoding="utf-8") as out:
            for key, value in meta.items():
                out.write(f"{key}={value}\n")

    if args.field:
        print(meta[args.field])
    elif args.github_output is None:
        for key, value in meta.items():
            print(f"{key}={value}")

    return 0


if __name__ == "__main__":
    sys.exit(main())
