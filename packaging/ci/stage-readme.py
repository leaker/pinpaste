"""Bundle both READMEs and preserve their relative image paths for offline readers."""

import shutil
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FILES = (
    "README.md",
    "README.zh-CN.md",
    "LICENSE",
    "assets/icons/pinpaste.png",
    "packaging/site/share/readme-en.png",
    "packaging/site/share/readme-zh.png",
    "packaging/site/features/snip.svg",
    "packaging/site/features/pin.svg",
    "packaging/site/toolbar/primary.png",
    "packaging/site/toolbar/en-US.png",
    "packaging/site/toolbar/zh-CN.png",
)


def stage(destination: Path) -> None:
    for name in FILES:
        target = destination / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, target)
        target.chmod(0o644)


if __name__ == "__main__":
    stage(Path(sys.argv[1]))
