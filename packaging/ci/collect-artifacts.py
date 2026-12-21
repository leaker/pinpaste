#!/usr/bin/env python3
"""Verify downloaded per-target CI artifacts and write unified SHA256SUMS.txt + summary."""

from __future__ import annotations

import argparse
import hashlib
import json
import pathlib
import shutil
import sys

ALLOWED_PACKAGE_SUFFIXES = (".AppImage", ".tar.gz", ".deb", ".dmg", ".app.zip", "-portable.zip", "-setup.exe")


def sha256_file(path: pathlib.Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def is_package_file(name: str) -> bool:
    return any(name.endswith(sfx) for sfx in ALLOWED_PACKAGE_SUFFIXES)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input-dir", type=pathlib.Path, required=True)
    parser.add_argument("--output-dir", type=pathlib.Path, required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--summary-file", type=pathlib.Path)
    args = parser.parse_args()

    if not args.input_dir.is_dir():
        raise SystemExit(f"error: input directory does not exist: {args.input_dir}")

    args.output_dir.mkdir(parents=True, exist_ok=True)

    discovered: dict[str, tuple[pathlib.Path, str, int]] = {}
    for file_path in sorted(args.input_dir.rglob("*")):
        if not file_path.is_file() or file_path.name.endswith(".sha256"):
            continue
        if not is_package_file(file_path.name):
            raise SystemExit(f"error: unexpected artifact file discovered: {file_path}")
        if file_path.name in discovered:
            raise SystemExit(f"error: duplicate artifact filename: {file_path.name}")

        size = file_path.stat().st_size
        if size <= 0:
            raise SystemExit(f"error: empty package artifact: {file_path}")

        digest = sha256_file(file_path)
        sidecar = file_path.with_name(file_path.name + ".sha256")
        if not sidecar.is_file():
            raise SystemExit(f"error: missing .sha256 checksum sidecar for {file_path}")

        recorded = sidecar.read_text(encoding="utf-8").strip().split()
        if len(recorded) < 2 or recorded[0].lower() != digest or recorded[-1] != file_path.name:
            raise SystemExit(
                f"error: checksum mismatch in {sidecar} (expected '{digest}  {file_path.name}')"
            )

        shutil.copy2(file_path, args.output_dir / file_path.name)
        discovered[file_path.name] = (file_path, digest, size)

    if not discovered:
        raise SystemExit(f"error: no packaged artifacts found under {args.input_dir}")

    checksums_lines = [
        f"{digest}  {name}" for name, (_p, digest, _sz) in sorted(discovered.items())
    ]
    (args.output_dir / "SHA256SUMS.txt").write_text(
        "\n".join(checksums_lines) + "\n", encoding="utf-8"
    )

    manifest = {
        "name": "PinPaste",
        "version": args.version,
        "artifacts": [
            {
                "filename": name,
                "size_bytes": size,
                "sha256": digest,
            }
            for name, (_p, digest, size) in sorted(discovered.items())
        ],
    }
    (args.output_dir / "build-manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
    )

    summary_lines = [
        f"## PinPaste v{args.version} Packaged Artifacts (Manual Build Only)",
        "",
        "> No GitHub Release or external publication was performed (`contents: read`).",
        "",
        "| File | Size (bytes) | SHA-256 |",
        "| :--- | ---: | :--- |",
    ]
    for name, (_p, digest, size) in sorted(discovered.items()):
        summary_lines.append(f"| `{name}` | `{size:,}` | `{digest}` |")
    summary_md = "\n".join(summary_lines) + "\n"

    print(summary_md)
    if args.summary_file is not None:
        with args.summary_file.open("a", encoding="utf-8") as fh:
            fh.write(summary_md)

    return 0


if __name__ == "__main__":
    sys.exit(main())
