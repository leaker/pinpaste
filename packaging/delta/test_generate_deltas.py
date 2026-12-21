#!/usr/bin/env python3
"""Unit and replay/corruption tests for packaging/delta/generate-deltas.py."""

from __future__ import annotations

import hashlib
import importlib.util
import io
import json
import os
import pathlib
import struct
import sys
import tempfile
import unittest

SCRIPT_PATH = pathlib.Path(__file__).resolve().parent / "generate-deltas.py"
_SPEC = importlib.util.spec_from_file_location("generate_deltas", SCRIPT_PATH)
assert _SPEC is not None and _SPEC.loader is not None
gd = importlib.util.module_from_spec(_SPEC)
sys.modules["generate_deltas"] = gd
_SPEC.loader.exec_module(gd)


def _deterministic_bytes(seed: int, length: int) -> bytes:
    state = (seed ^ 0x9E3779B97F4A7C15) & 0xFFFFFFFFFFFFFFFF
    out = bytearray(length)
    for idx in range(length):
        state ^= (state << 13) & 0xFFFFFFFFFFFFFFFF
        state ^= state >> 7
        state ^= (state << 17) & 0xFFFFFFFFFFFFFFFF
        out[idx] = state & 0xFF
    return bytes(out)


def _all_fourteen_filenames(version: str) -> list[str]:
    names: list[str] = []
    for cpu in ("arm64", "x64"):
        names.append(f"PinPaste-{version}-macos-{cpu}.app.zip")
        names.append(f"PinPaste-{version}-macos-{cpu}.dmg")
        names.append(f"PinPaste-{version}-windows-{cpu}-portable.zip")
        names.append(f"PinPaste-{version}-windows-{cpu}-setup.exe")
        names.append(f"PinPaste-{version}-linux-{cpu}.AppImage")
        names.append(f"pinpaste-{version}-linux-{cpu}.tar.gz")
    for deb_cpu in ("amd64", "arm64"):
        names.append(f"pinpaste_{version}_{deb_cpu}.deb")
    return sorted(names)


def _write_release_dir(
    directory: pathlib.Path,
    version: str,
    payloads: dict[str, bytes],
    with_manifest: bool = True,
    with_checksums: bool = False,
    with_sidecars: bool = False,
    extra_manifest_fields: dict[str, object] | None = None,
) -> dict[str, str]:
    directory.mkdir(parents=True, exist_ok=True)
    artifacts = []
    digests: dict[str, str] = {}
    checksum_lines: list[str] = []
    for name in sorted(payloads):
        data = payloads[name]
        fpath = directory / name
        fpath.write_bytes(data)
        digest = hashlib.sha256(data).hexdigest()
        digests[name] = digest
        artifacts.append(
            {
                "filename": name,
                "size_bytes": len(data),
                "sha256": digest,
            }
        )
        checksum_lines.append(f"{digest}  {name}")
        if with_sidecars:
            (directory / f"{name}.sha256").write_text(
                f"{digest}  {name}\n", encoding="utf-8"
            )
    if with_manifest:
        manifest: dict[str, object] = {
            "name": "PinPaste",
            "version": version,
            "artifacts": artifacts,
        }
        if extra_manifest_fields:
            manifest.update(extra_manifest_fields)
        (directory / "build-manifest.json").write_text(
            json.dumps(manifest, indent=2) + "\n", encoding="utf-8"
        )
    if with_checksums:
        (directory / "SHA256SUMS.txt").write_text(
            "\n".join(checksum_lines) + "\n", encoding="utf-8"
        )
    return digests


class DeltaPackagingTests(unittest.TestCase):
    def test_release_manifest_skips_macos_and_emits_ten_windows_linux_deltas(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            shared_core = _deterministic_bytes(101, 48 * 1024)

            v100_files = {
                name: shared_core + f":v1.0.0:{name}".encode("utf-8")
                for name in _all_fourteen_filenames("1.0.0")
            }
            v101_files = {
                name: (
                    shared_core[:12_000]
                    + f":patched-1.0.1:{name}:".encode("utf-8")
                    + shared_core[12_032:]
                )
                for name in _all_fourteen_filenames("1.0.1")
            }

            base_dir = root / "v1.0.0"
            rel_dir = root / "v1.0.1"
            sparkle_entry = [
                {
                    "filename": "PinPaste-1.0.1-macos-arm64.app.zip.from-1.0.0.sparkle",
                    "size_bytes": 1234,
                    "sha256": "a" * 64,
                }
            ]
            base_digests = _write_release_dir(base_dir, "1.0.0", v100_files)
            target_digests = _write_release_dir(
                rel_dir,
                "1.0.1",
                v101_files,
                with_checksums=True,
                extra_manifest_fields={"sparkle": sparkle_entry},
            )
            sparkle_file = rel_dir / "PinPaste-1.0.1-macos-arm64.app.zip.from-1.0.0.sparkle"
            sparkle_file.write_bytes(b"s" * 1234)
            stale_sig = rel_dir / "build-manifest.json.sig"
            stale_sig.write_bytes(b"stale-sig")
            orphan_delta = rel_dir / "obsolete.from-0.9.0.delta"
            orphan_delta.write_bytes(b"orphan")

            exit_code = gd.main(
                ["--release-dir", str(rel_dir), "--base-dir", str(base_dir)]
            )
            self.assertEqual(exit_code, 0)
            self.assertFalse(stale_sig.exists(), "stale .sig must be invalidated on manifest update")
            self.assertFalse(orphan_delta.exists(), "orphan .delta files must be cleaned up")
            self.assertTrue(sparkle_file.is_file(), "Sparkle patch files must remain untouched")

            manifest = json.loads((rel_dir / "build-manifest.json").read_text(encoding="utf-8"))
            self.assertEqual(len(manifest["artifacts"]), 14)
            self.assertEqual(manifest.get("sparkle"), sparkle_entry)
            self.assertIn("deltas", manifest)
            deltas = manifest["deltas"]
            # Exactly 10 Windows + Linux items; macOS .dmg and .app.zip are skipped.
            self.assertEqual(len(deltas), 10)

            expected_targets = {
                "PinPaste-1.0.1-windows-arm64-portable.zip",
                "PinPaste-1.0.1-windows-x64-portable.zip",
                "PinPaste-1.0.1-windows-arm64-setup.exe",
                "PinPaste-1.0.1-windows-x64-setup.exe",
                "PinPaste-1.0.1-linux-arm64.AppImage",
                "PinPaste-1.0.1-linux-x64.AppImage",
                "pinpaste-1.0.1-linux-arm64.tar.gz",
                "pinpaste-1.0.1-linux-x64.tar.gz",
                "pinpaste_1.0.1_amd64.deb",
                "pinpaste_1.0.1_arm64.deb",
            }
            self.assertEqual({d["target"] for d in deltas}, expected_targets)

            for item in deltas:
                self.assertEqual(
                    set(item.keys()),
                    {"filename", "size_bytes", "sha256", "base_sha256", "target"},
                )
                target_name = item["target"]
                self.assertFalse(target_name.endswith((".dmg", ".app.zip")))
                self.assertEqual(item["filename"], f"{target_name}.from-1.0.0.delta")

                delta_path = rel_dir / item["filename"]
                self.assertTrue(delta_path.is_file())
                self.assertEqual(delta_path.stat().st_size, item["size_bytes"])
                self.assertLess(item["size_bytes"], len(v101_files[target_name]) // 5)
                self.assertEqual(
                    hashlib.sha256(delta_path.read_bytes()).hexdigest(), item["sha256"]
                )

                base_name = gd.map_target_to_base_filename(target_name, "1.0.1", "1.0.0")
                assert base_name is not None
                self.assertEqual(item["base_sha256"], base_digests[base_name])

                reconstructed = root / f"replayed-{target_name}"
                replayed_sha = gd.apply_patch_file(
                    base_path=base_dir / base_name,
                    patch_path=delta_path,
                    expected_size=len(v101_files[target_name]),
                    expected_sha256=target_digests[target_name],
                    output_path=reconstructed,
                )
                self.assertEqual(replayed_sha, target_digests[target_name])
                self.assertEqual(reconstructed.read_bytes(), v101_files[target_name])

            sums_text = (rel_dir / "SHA256SUMS.txt").read_text(encoding="utf-8")
            self.assertIn(".from-1.0.0.delta", sums_text)
            self.assertNotIn(".app.zip.from-1.0.0.delta", sums_text)
            self.assertNotIn(".dmg.from-1.0.0.delta", sums_text)
            self.assertNotIn("obsolete.from-0.9.0.delta", sums_text)

    def test_avoid_ineffective_deltas_and_omit_empty_deltas_key(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            v1_name = "pinpaste-1.0.0-linux-x64.tar.gz"
            v2_name = "pinpaste-1.0.1-linux-x64.tar.gz"
            base_dir = root / "base"
            rel_dir = root / "rel"
            _write_release_dir(base_dir, "1.0.0", {v1_name: _deterministic_bytes(1, 16384)})
            _write_release_dir(rel_dir, "1.0.1", {v2_name: _deterministic_bytes(2, 16384)})

            deltas = gd.generate_release_deltas(rel_dir, [base_dir], max_ratio=0.90)
            self.assertEqual(deltas, [])
            self.assertEqual(list(rel_dir.glob("*.delta")), [])

            manifest = json.loads((rel_dir / "build-manifest.json").read_text(encoding="utf-8"))
            self.assertNotIn("deltas", manifest)

            same_bytes = _deterministic_bytes(55, 16384)
            base_same = root / "base-same"
            rel_same = root / "rel-same"
            _write_release_dir(base_same, "1.0.0", {v1_name: same_bytes})
            _write_release_dir(rel_same, "1.0.1", {v2_name: same_bytes})
            self.assertEqual(gd.generate_release_deltas(rel_same, [base_same]), [])

    def test_multi_base_versions_and_manifestless_base_with_sidecars(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            core = _deterministic_bytes(77, 32 * 1024)
            b100 = root / "1.0.0-raw"
            b101 = root / "1.0.1"
            r102 = root / "1.0.2"

            # 1.0.0 directory has no build-manifest.json, only package + .sha256 sidecar.
            _write_release_dir(
                b100,
                "1.0.0",
                {"PinPaste-1.0.0-linux-x64.AppImage": core + b"-100"},
                with_manifest=False,
                with_sidecars=True,
            )
            _write_release_dir(
                b101,
                "1.0.1",
                {"PinPaste-1.0.1-linux-x64.AppImage": core + b"-101"},
                with_manifest=True,
            )
            _write_release_dir(
                r102,
                "1.0.2",
                {"PinPaste-1.0.2-linux-x64.AppImage": core + b"-102"},
                with_manifest=True,
            )

            emitted = gd.generate_release_deltas(r102, [b100, b101])
            self.assertEqual(
                [d["filename"] for d in emitted],
                [
                    "PinPaste-1.0.2-linux-x64.AppImage.from-1.0.0.delta",
                    "PinPaste-1.0.2-linux-x64.AppImage.from-1.0.1.delta",
                ],
            )

            sidecar = b100 / "PinPaste-1.0.0-linux-x64.AppImage.sha256"
            sidecar.write_text(
                "0" * 64 + "  PinPaste-1.0.0-linux-x64.AppImage\n", encoding="utf-8"
            )
            with self.assertRaises(gd.DeltaError):
                gd.generate_release_deltas(r102, [b100])

    def test_reject_invalid_versions_tampered_artifacts_and_symlinks(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            core = _deterministic_bytes(9, 8192)
            bdir = root / "base"
            rdir = root / "rel"
            _write_release_dir(bdir, "1.0.1", {"pinpaste_1.0.1_arm64.deb": core + b"a"})
            _write_release_dir(rdir, "1.0.1", {"pinpaste_1.0.1_arm64.deb": core + b"b"})

            with self.assertRaises(gd.DeltaError):
                gd.generate_release_deltas(rdir, [bdir])

            for bad in ("v1.0.0", "1.0.0-rc.1", "1.0", "01.0.0"):
                with self.assertRaises(gd.DeltaError):
                    gd.parse_pure_semver(bad)

            r102 = root / "rel102"
            _write_release_dir(r102, "1.0.2", {"pinpaste_1.0.2_arm64.deb": core + b"c"})
            (r102 / "pinpaste_1.0.2_arm64.deb").write_bytes(core + b"tampered")
            with self.assertRaises(gd.DeltaError):
                gd.generate_release_deltas(r102, [bdir])

            if hasattr(os, "symlink"):
                r103 = root / "rel103"
                _write_release_dir(r103, "1.0.3", {"pinpaste_1.0.3_arm64.deb": core + b"d"})
                pkg = r103 / "pinpaste_1.0.3_arm64.deb"
                real_copy = root / "outside.deb"
                real_copy.write_bytes(pkg.read_bytes())
                pkg.unlink()
                os.symlink(real_copy, pkg)
                with self.assertRaises(gd.DeltaError):
                    gd.generate_release_deltas(r103, [bdir])

    def test_corruption_and_adversarial_stream_rejection(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            root = pathlib.Path(tmp)
            base = _deterministic_bytes(12, 4096)
            target = base[:1024] + b"new-payload-segment" + base[1040:]
            base_path = root / "base.bin"
            base_path.write_bytes(base)
            valid = gd.encode_patch_bytes(base, target)

            def assert_bad(patch_bytes: bytes, exp_size: int = len(target)) -> None:
                out_path = root / "should-not-exist.bin"
                with self.assertRaises(gd.DeltaError):
                    gd.apply_patch_stream(
                        base_path=base_path,
                        patch_stream=io.BytesIO(patch_bytes),
                        expected_size=exp_size,
                        output_path=out_path,
                    )
                self.assertFalse(out_path.exists())

            assert_bad(b"")
            assert_bad(valid[:50])
            assert_bad(b"PPDLTA99" + valid[8:])
            assert_bad(valid[:-1])
            assert_bad(valid + b"\x00")
            assert_bad(valid, exp_size=len(target) + 1)
            assert_bad(valid, exp_size=0)

            flipped_base_sha = bytearray(valid)
            flipped_base_sha[28] ^= 0x01
            assert_bad(bytes(flipped_base_sha))

            flipped_target_sha = bytearray(valid)
            flipped_target_sha[64] ^= 0x01
            assert_bad(bytes(flipped_target_sha))

            flipped_body = bytearray(valid)
            flipped_body[gd.HEADER_LEN + 6] ^= 0xFF
            assert_bad(bytes(flipped_body))

            hdr = gd.HEADER_STRUCT.pack(
                gd.MAGIC,
                len(base),
                16,
                hashlib.sha256(base).digest(),
                hashlib.sha256(b"x" * 16).digest(),
            )
            assert_bad(hdr + bytes([0x55, gd.OP_END]), exp_size=16)
            assert_bad(
                hdr + bytes([gd.OP_COPY]) + struct.pack("<QI", 0, 0) + bytes([gd.OP_END]),
                exp_size=16,
            )
            assert_bad(
                hdr
                + bytes([gd.OP_COPY])
                + struct.pack("<QI", len(base) - 4, 8)
                + bytes([gd.OP_END]),
                exp_size=8,
            )


if __name__ == "__main__":
    unittest.main()
