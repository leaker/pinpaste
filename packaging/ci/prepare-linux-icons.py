#!/usr/bin/env python3
"""Populate Linux FreeDesktop hicolor icon hierarchy from assets/icons/pinpaste.png."""

from __future__ import annotations

import argparse
import pathlib
import shutil
import struct
import subprocess
import sys

HICOLOR_SIZES = (16, 24, 32, 48, 64, 96, 128, 256, 512, 1024)


def png_dimensions(path: pathlib.Path) -> tuple[int, int]:
    data = path.read_bytes()[:24]
    if len(data) < 24 or data[:8] != b"\x89PNG\r\n\x1a\n" or data[12:16] != b"IHDR":
        raise SystemExit(f"error: invalid PNG file: {path}")
    return struct.unpack(">II", data[16:24])


def resize_png(master_png: pathlib.Path, out_png: pathlib.Path, size: int) -> None:
    out_png.parent.mkdir(parents=True, exist_ok=True)
    try:
        from PIL import Image  # type: ignore[import-not-found]

        with Image.open(master_png) as img:
            resized = img.convert("RGBA").resize((size, size), Image.Resampling.LANCZOS)
            resized.save(out_png, format="PNG", optimize=True)
        return
    except ImportError:
        pass

    if shutil.which("magick"):
        subprocess.run(
            ["magick", str(master_png), "-resize", f"{size}x{size}", f"PNG32:{out_png}"],
            check=True,
        )
        return

    if shutil.which("sips"):
        subprocess.run(
            [
                "sips",
                "-z",
                str(size),
                str(size),
                str(master_png),
                "--out",
                str(out_png),
            ],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        return

    raise SystemExit(
        f"error: pre-rendered icon for {size}x{size} missing and neither Pillow, ImageMagick, nor sips is available"
    )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--icons-dir", type=pathlib.Path, required=True)
    parser.add_argument("--dest-hicolor", type=pathlib.Path, required=True)
    parser.add_argument("--dest-pixmaps", type=pathlib.Path)
    args = parser.parse_args()

    master_png = args.icons_dir / "pinpaste.png"
    if not master_png.is_file():
        raise SystemExit(f"error: master icon missing: {master_png}")
    width, height = png_dimensions(master_png)
    if (width, height) != (1024, 1024):
        raise SystemExit(
            f"error: expected 1024x1024 master PNG at {master_png}, got {width}x{height}"
        )

    prebuilt_dir = args.icons_dir / "linux"
    for size in HICOLOR_SIZES:
        target = args.dest_hicolor / f"{size}x{size}" / "apps" / "pinpaste.png"
        target.parent.mkdir(parents=True, exist_ok=True)
        if size == 1024:
            shutil.copy2(master_png, target)
            continue

        candidate = prebuilt_dir / f"{size}.png"
        if candidate.is_file() and png_dimensions(candidate) == (size, size):
            shutil.copy2(candidate, target)
        else:
            resize_png(master_png, target, size)

        if png_dimensions(target) != (size, size):
            raise SystemExit(f"error: generated icon {target} does not match {size}x{size}")

    svg_icon = args.icons_dir / "pinpaste.svg"
    if svg_icon.is_file():
        scalable_target = args.dest_hicolor / "scalable" / "apps" / "pinpaste.svg"
        scalable_target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(svg_icon, scalable_target)

    if args.dest_pixmaps is not None:
        args.dest_pixmaps.mkdir(parents=True, exist_ok=True)
        shutil.copy2(
            args.dest_hicolor / "128x128" / "apps" / "pinpaste.png",
            args.dest_pixmaps / "pinpaste.png",
        )

    return 0


if __name__ == "__main__":
    sys.exit(main())
