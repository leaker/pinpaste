"""Stage fixed-name GitHub Latest assets alongside the signed updater files."""

import sys
from pathlib import Path
from tempfile import TemporaryDirectory

import build_site
from render import download_name


def stage(manifest: Path) -> None:
    root = manifest.parent
    _, packages = build_site.load_and_validate_manifest(
        manifest,
        verify_files=True,
        require_signature=True,
        public_key_hex_path=build_site.repo_root() / "crates/pinpaste-platform/src/update-public.hex",
    )
    with TemporaryDirectory(dir=root) as tmp:
        sums = []
        for item in packages:
            name = download_name(item)
            target = Path(tmp) / name
            with target.open("xb") as out:
                out.write((root / item.filename).read_bytes())
            sums.append(f"{item.sha256}  {name}\n")
        (Path(tmp) / "SHA256SUMS-latest.txt").write_text("".join(sorted(sums)))
        for file in Path(tmp).iterdir():
            file.replace(root / file.name)


if __name__ == "__main__":
    stage(Path(sys.argv[1]))
