#!/usr/bin/env python3
"""Resolve the GitHub Actions packaging matrix for PinPaste (x64 and arm64 only)."""

from __future__ import annotations

import argparse
import json
import pathlib
import sys

TARGETS: tuple[dict[str, str], ...] = (
    {
        "id": "linux-x64",
        "os": "linux",
        "arch": "x64",
        "runs_on": "ubuntu-24.04",
        "rust_target": "x86_64-unknown-linux-gnu",
    },
    {
        "id": "linux-arm64",
        "os": "linux",
        "arch": "arm64",
        "runs_on": "ubuntu-24.04-arm",
        "rust_target": "aarch64-unknown-linux-gnu",
    },
    {
        "id": "windows-x64",
        "os": "windows",
        "arch": "x64",
        "runs_on": "windows-2025",
        "rust_target": "x86_64-pc-windows-msvc",
    },
    {
        "id": "windows-arm64",
        "os": "windows",
        "arch": "arm64",
        "runs_on": "windows-11-arm",
        "rust_target": "aarch64-pc-windows-msvc",
    },
    {
        "id": "macos-arm64",
        "os": "macos",
        "arch": "arm64",
        "runs_on": "macos-15",
        "rust_target": "aarch64-apple-darwin",
    },
    {
        "id": "macos-x64",
        "os": "macos",
        "arch": "x64",
        "runs_on": "macos-15-intel",
        "rust_target": "x86_64-apple-darwin",
    },
)

VALID_CHOICES = (
    "all",
    "linux",
    "windows",
    "macos",
    *(entry["id"] for entry in TARGETS),
)


def select_targets(selector: str) -> list[dict[str, str]]:
    if selector == "all":
        return list(TARGETS)
    if selector in ("linux", "windows", "macos"):
        return [entry for entry in TARGETS if entry["os"] == selector]
    matched = [entry for entry in TARGETS if entry["id"] == selector]
    if not matched:
        raise SystemExit(
            f"error: unsupported target selector {selector!r}; expected one of {', '.join(VALID_CHOICES)}"
        )
    return matched


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--target",
        default="all",
        choices=VALID_CHOICES,
        help="Target OS, target ID, or 'all'.",
    )
    parser.add_argument(
        "--github-output",
        type=pathlib.Path,
        help="Append matrix=<json> to a GitHub Actions output file.",
    )
    args = parser.parse_args()

    payload = json.dumps({"include": select_targets(args.target)}, separators=(",", ":"))
    if args.github_output is not None:
        with args.github_output.open("a", encoding="utf-8") as fh:
            fh.write(f"matrix={payload}\n")
    else:
        print(payload)
    return 0


if __name__ == "__main__":
    sys.exit(main())
