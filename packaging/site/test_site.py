#!/usr/bin/env python3
"""Unit tests for PinPaste static site generator and offline verifier."""

from __future__ import annotations

import hashlib
import json
import pathlib
import plistlib
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

SCRIPT_DIR = pathlib.Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import build_site  # noqa: E402
import verify_site  # noqa: E402


def make_synthetic_manifest(
    directory: pathlib.Path,
    *,
    version: str = "1.0.0",
    write_package_files: bool = False,
) -> pathlib.Path:
    artifacts = []
    for idx, spec in enumerate(build_site.PACKAGE_SPECS, start=1):
        fname = spec.filename(version)
        payload = f"pinpaste-{version}-{fname}-{idx}\n".encode("utf-8") * (128 + idx)
        digest = hashlib.sha256(payload).hexdigest()
        if write_package_files:
            (directory / fname).write_bytes(payload)
        artifacts.append(
            {
                "filename": fname,
                "size_bytes": len(payload),
                "sha256": digest,
            }
        )
    manifest_data = {
        "name": "PinPaste",
        "version": version,
        "artifacts": artifacts,
    }
    manifest_path = directory / "build-manifest.json"
    manifest_path.write_text(json.dumps(manifest_data, indent=2) + "\n", encoding="utf-8")
    return manifest_path


class LocaleParityTests(unittest.TestCase):
    def test_published_downloads_in_every_language(self):
        import os
        from unittest.mock import patch
        import render

        manifest_version, packages = build_site.load_and_validate_manifest(
            SCRIPT_DIR / "published/build-manifest.json",
            expected_workspace_version=None,
            require_signature=True,
            public_key_hex_path=render.ROOT / "crates/pinpaste-platform/src/update-public.hex",
        )
        media = {
            **{key: "" for key in render.FEATURE_ICONS},
            **{key + "_icon": "" for key in render.FEATURE_ICONS},
        }
        for lang, text in render.catalog().items():
            with self.subTest(lang=lang):
                hero = render.hero_downloads(text, packages)
                self.assertNotIn('href="#get"', hero)
                self.assertIn(text["unsigned"], hero)
                self.assertEqual(hero.count('class="primary"'), 1)
                self.assertIn('id="other-versions" href="#downloads" hidden', hero)
                self.assertNotIn('type="radio"', hero)
                body = render.content(lang, "", text, media, packages)
                self.assertIn(f'data-label="{text["download"]}"', body)
                self.assertIn(f'<h2>{text["download"]}</h2>', body)
                self.assertNotIn(f"v{render.VERSION}", body)
                self.assertNotIn(f"v{manifest_version}", body)
                html = render.downloads(text, packages)
                self.assertEqual(html.count('data-package="'), 6)
                self.assertIn('href="https://github.com/leaker/pinpaste/releases/latest/download/PinPaste-macos-arm64.dmg"', html)
                self.assertIn('href="https://github.com/leaker/pinpaste/releases/latest/download/pinpaste_amd64.deb"', html)
                self.assertIn('href="https://github.com/leaker/pinpaste/releases/latest/download/SHA256SUMS-latest.txt"', html)
                self.assertNotIn("/releases/download/", html)
                self.assertNotIn("<small>", html)
                for item in packages:
                    name = render.download_name(item)
                    href = f"{render.LATEST}/{name}"
                    self.assertNotIn("--", name)
                    self.assertNotIn("__", name)
                    self.assertNotIn(manifest_version, name)
                    self.assertNotIn(item.filename, html)
                    self.assertNotIn(build_site.format_size(item.size_bytes), html)
                    self.assertEqual(html.count(f'href="{href}"'), 1)
                    if item.filename.endswith(("setup.exe", ".dmg", ".AppImage")):
                        key = f"{item.spec.platform}-{item.spec.arch}"
                        self.assertIn(f'href="{href}" data-package="{key}" data-description="', html)
                self.assertIn(text["unsigned"], html)
                self.assertNotIn(text["soon"], html)

        # Ensure download links remain correct for a different manifest version (e.g. 1.0.1).
        with tempfile.TemporaryDirectory(prefix="pinpaste-site-ver-") as tmp:
            mpath = make_synthetic_manifest(pathlib.Path(tmp), version="1.0.1")
            _, bumped = build_site.load_and_validate_manifest(mpath, expected_workspace_version="1.0.1")
            en_html = render.downloads(render.catalog()["en"], bumped)
            self.assertIn('href="https://github.com/leaker/pinpaste/releases/latest/download/PinPaste-macos-arm64.dmg"', en_html)
            self.assertIn('href="https://github.com/leaker/pinpaste/releases/latest/download/pinpaste_amd64.deb"', en_html)
            self.assertNotIn("1.0.1", en_html)

        # Normal build decouples published manifest version from workspace version while verifying signature.
        env_without_manifest = {k: v for k, v in os.environ.items() if k != "PINPASTE_SITE_MANIFEST"}
        with patch.dict(os.environ, env_without_manifest, clear=True), patch.object(render, "VERSION", "9.9.9"):
            loaded = render.load_packages()
            self.assertEqual(len(loaded), 14)

        # Explicit manifest still validates workspace version.
        env_with_manifest = {
            **env_without_manifest,
            "PINPASTE_SITE_MANIFEST": str(SCRIPT_DIR / "published/build-manifest.json"),
        }
        with patch.dict(os.environ, env_with_manifest, clear=True), patch.object(render, "VERSION", "9.9.9"):
            with self.assertRaisesRegex(ValueError, "does not match Cargo.toml version"):
                render.load_packages()

        # Tampered published manifest still fails Ed25519 signature verification even without workspace version check.
        with tempfile.TemporaryDirectory(prefix="pinpaste-site-pub-sig-") as tmp:
            tmp_here = pathlib.Path(tmp)
            pub_dir = tmp_here / "published"
            pub_dir.mkdir()
            src_manifest = SCRIPT_DIR / "published/build-manifest.json"
            src_sig = SCRIPT_DIR / "published/build-manifest.json.sig"
            (pub_dir / "build-manifest.json").write_bytes(src_manifest.read_bytes() + b"\n")
            (pub_dir / "build-manifest.json.sig").write_bytes(src_sig.read_bytes())
            with (
                patch.dict(os.environ, env_without_manifest, clear=True),
                patch.object(render, "HERE", tmp_here),
                patch.object(render, "VERSION", "9.9.9"),
            ):
                with self.assertRaisesRegex(ValueError, "Ed25519 signature verification failed"):
                    render.load_packages()

    def test_pages_wait_for_the_version_they_describe(self):
        import os
        from unittest.mock import patch
        import render

        described = [int(part) for part in render.DESCRIBED.split(".")]
        for version, published in [
            ("1.0.5", False),
            (render.DESCRIBED, True),
            (".".join(map(str, [*described[:2], described[2] + 10])), True),
            (f"{described[0] + 1}.0.0", True),
        ]:
            with (
                self.subTest(version=version),
                patch.dict(os.environ, {"PINPASTE_SITE_MANIFEST": "build-manifest.json"}),
                patch.object(render.release, "load_and_validate_manifest", return_value=(version, [])),
            ):
                if published:
                    self.assertEqual(render.load_packages(), [])
                else:
                    with self.assertRaisesRegex(ValueError, f"but the downloads are {re.escape(version)}"):
                        render.load_packages()

    def test_app_and_packages_match_site_languages(self):
        root = SCRIPT_DIR.parents[1]
        languages = json.loads((SCRIPT_DIR / "languages.json").read_text(encoding="utf-8"))
        tags = {tag for tag, _ in languages.values()}
        info = plistlib.loads((root / "assets/platform/macos/Info.plist").read_bytes())
        self.assertCountEqual(info["CFBundleLocalizations"], tags)

        manifest = ET.parse(root / "packaging/store/AppxManifest.xml")
        codes = {file.stem for file in (root / "assets/locales").glob("*.toml")}
        self.assertCountEqual(
            [item.attrib["Language"] for item in manifest.findall("./{*}Resources/{*}Resource")],
            codes,
        )
        aliases = {"zh-CN": "zh-Hans", "zh-TW": "zh-Hant", "pt-BR": "pt-BR"}
        self.assertCountEqual([aliases.get(c, c.split("-")[0]) for c in codes], tags)
        registry = (root / "crates/pinpaste-core/src/i18n.rs").read_text(encoding="utf-8")
        self.assertCountEqual(re.findall(r'^\s*code: "([^"]+)",', registry, re.M), codes)


class SiteBuildAndVerifyTests(unittest.TestCase):
    def setUp(self) -> None:
        self.repo = build_site.repo_root()
        self.site_dir = self.repo / "site"
        self.version = build_site.read_workspace_version(self.repo)

    def test_repository_default_site_passes_staged_verification(self) -> None:
        errors = verify_site.verify_site(self.site_dir, root=self.repo, mode="staged")
        self.assertEqual(errors, [])

    def test_store_rollouts_do_not_require_direct_downloads(self) -> None:
        from unittest.mock import patch

        template = (self.site_dir / "index.html").read_text()
        with tempfile.TemporaryDirectory() as tmp:
            index = pathlib.Path(tmp) / "index.html"
            for mac, win in [("1234567890", ""), ("", "9ABCDEFGHIJK"), ("1234567890", "9ABCDEFGHIJK")]:
                with self.subTest(mac=mac, win=win), patch.multiple(
                    build_site, MAC_STORE_ID=mac, MICROSOFT_STORE_ID=win
                ):
                    block = build_site.render_downloads_block(mode="staged", version=self.version)
                    self.assertEqual("apps.apple.com" in block, bool(mac))
                    self.assertEqual("apps.microsoft.com" in block, bool(win))
                    self.assertNotIn("Coming soon", block)
                    index.write_text(build_site.inject_downloads_into_html(
                        template, mode="staged", rendered_block=block
                    ))
                    self.assertEqual(verify_site.verify_site(self.site_dir, index_path=index), [])
                    index.write_text(build_site.inject_downloads_into_html(
                        template, mode="staged", rendered_block=""
                    ))
                    self.assertTrue(verify_site.verify_site(self.site_dir, index_path=index))

    def test_privacy_and_support_sibling_pages_exist(self) -> None:
        self.assertTrue((self.site_dir / "privacy" / "index.html").is_file())
        self.assertTrue((self.site_dir / "support" / "index.html").is_file())

    def test_release_mode_builds_all_14_links_and_roundtrips_to_staged(self) -> None:
        original_html = (self.site_dir / "index.html").read_text(encoding="utf-8")

        with tempfile.TemporaryDirectory(prefix="pinpaste-site-test-") as tmp:
            tmp_dir = pathlib.Path(tmp)
            manifest_path = make_synthetic_manifest(
                tmp_dir, version=self.version, write_package_files=True
            )
            release_html_path = tmp_dir / "release-index.html"
            restored_html_path = tmp_dir / "restored-staged.html"

            rc = build_site.main(
                [
                    "--mode",
                    "release",
                    "--verify-files",
                    "--template",
                    str(self.site_dir / "index.html"),
                    "--output",
                    str(release_html_path),
                    str(manifest_path),
                ]
            )
            self.assertEqual(rc, 0)

            errors = verify_site.verify_site(
                self.site_dir,
                root=self.repo,
                index_path=release_html_path,
                mode="release",
                manifest_path=manifest_path,
            )
            self.assertEqual(errors, [])

            # Release output must fail staged verification (because live binary links exist).
            staged_errors = verify_site.verify_site(
                self.site_dir,
                root=self.repo,
                index_path=release_html_path,
                mode="staged",
            )
            self.assertTrue(
                any("data-release-mode" in e or "forbids binary" in e for e in staged_errors)
            )

            # Round-trip back to staged mode must restore exact byte-identical HTML.
            rc_restore = build_site.main(
                [
                    "--mode",
                    "staged",
                    # The archived landing page is independent of the current build.
                    "--version",
                    re.search(r'class="version-chip">v([0-9.]+)<', original_html)[1],
                    "--template",
                    str(release_html_path),
                    "--output",
                    str(restored_html_path),
                ]
            )
            self.assertEqual(rc_restore, 0)
            self.assertEqual(restored_html_path.read_text(encoding="utf-8"), original_html)

    def test_release_mode_requires_explicit_manifest_and_all_14_packages(self) -> None:
        with tempfile.TemporaryDirectory(prefix="pinpaste-site-neg-") as tmp:
            tmp_dir = pathlib.Path(tmp)
            out_html = tmp_dir / "out.html"

            # 1. --mode release without manifest must fail.
            self.assertNotEqual(
                build_site.main(
                    [
                        "--mode",
                        "release",
                        "--template",
                        str(self.site_dir / "index.html"),
                        "--output",
                        str(out_html),
                    ]
                ),
                0,
            )

            # 2. Default staged mode must reject a manifest argument so release links cannot activate accidentally.
            manifest_path = make_synthetic_manifest(tmp_dir, version=self.version)
            self.assertNotEqual(
                build_site.main(
                    [
                        "--template",
                        str(self.site_dir / "index.html"),
                        "--output",
                        str(out_html),
                        str(manifest_path),
                    ]
                ),
                0,
            )

            # 3. Manifest missing 1 of the 14 packages must fail.
            data = json.loads(manifest_path.read_text(encoding="utf-8"))
            data["artifacts"].pop()
            incomplete_manifest = tmp_dir / "incomplete-manifest.json"
            incomplete_manifest.write_text(json.dumps(data), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "all 14 PinPaste packages"):
                build_site.load_and_validate_manifest(
                    incomplete_manifest, expected_workspace_version=self.version
                )

            # 4. Bad SHA-256 hex must fail.
            bad_sha_data = json.loads(manifest_path.read_text(encoding="utf-8"))
            bad_sha_data["artifacts"][0]["sha256"] = "ABCDEF"
            bad_sha_manifest = tmp_dir / "bad-sha.json"
            bad_sha_manifest.write_text(json.dumps(bad_sha_data), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "Invalid sha256"):
                build_site.load_and_validate_manifest(
                    bad_sha_manifest, expected_workspace_version=self.version
                )

            # 5. Insecure http:// base URL must fail.
            self.assertNotEqual(
                build_site.main(
                    [
                        "--mode",
                        "release",
                        "--base-url",
                        "http://example.com/releases",
                        "--template",
                        str(self.site_dir / "index.html"),
                        "--output",
                        str(out_html),
                        str(manifest_path),
                    ]
                ),
                0,
            )

    def test_verify_files_detects_tampered_artifact_digest(self) -> None:
        with tempfile.TemporaryDirectory(prefix="pinpaste-site-tamper-") as tmp:
            tmp_dir = pathlib.Path(tmp)
            manifest_path = make_synthetic_manifest(
                tmp_dir, version=self.version, write_package_files=True
            )
            victim = tmp_dir / f"pinpaste_{self.version}_arm64.deb"
            victim.write_bytes(victim.read_bytes() + b"corrupt")
            with self.assertRaisesRegex(ValueError, "Size mismatch|SHA-256 mismatch"):
                build_site.load_and_validate_manifest(
                    manifest_path,
                    expected_workspace_version=self.version,
                    verify_files=True,
                )

    def test_verifier_rejects_store_claims_external_scripts_and_windows_previews(self) -> None:
        original_html = (self.site_dir / "index.html").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory(prefix="pinpaste-site-guard-") as tmp:
            tmp_site = pathlib.Path(tmp) / "site"
            shutil.copytree(self.site_dir, tmp_site)

            # Inject forbidden store link, external script, and dead release link.
            injected = original_html.replace(
                "</body>",
                (
                    '<a href="https://apps.microsoft.com/detail/fake">Get it from Microsoft Store</a>'
                    '<a href="https://github.com/leaker/pinpaste/releases/download/v1.0.0/fake.dmg">dmg</a>'
                    '<script src="https://cdn.example.com/tracker.js"></script>'
                    "</body>"
                ),
            )
            (tmp_site / "index.html").write_text(injected, encoding="utf-8")

            # Replace one screenshot with a Windows preview image if present in repo.
            win_preview = self.repo / "assets" / "store" / "windows-preview" / "en" / "01.png"
            if win_preview.is_file():
                shutil.copyfile(win_preview, tmp_site / "media" / "mac-snip-mosaic.png")

            errors = verify_site.verify_site(tmp_site, root=self.repo, mode="staged")
            self.assertTrue(any("Storefront" in e for e in errors), errors)
            self.assertTrue(any("Prohibited storefront" in e for e in errors), errors)
            self.assertTrue(any("Staged pre-release mode forbids" in e for e in errors), errors)
            self.assertTrue(any("External or separate <script" in e for e in errors), errors)
            if win_preview.is_file():
                self.assertTrue(
                    any("Windows preview" in e for e in errors), errors
                )

    def test_custom_https_and_root_relative_base_urls_in_release_mode(self) -> None:
        with tempfile.TemporaryDirectory(prefix="pinpaste-site-baseurl-") as tmp:
            tmp_dir = pathlib.Path(tmp)
            manifest_path = make_synthetic_manifest(tmp_dir, version=self.version)

            for base_url in (
                "https://dl.pinpaste.top/releases/v1.0.0/",
                "/releases/v1.0.0",
            ):
                out_html = tmp_dir / "custom-release.html"
                rc = build_site.main(
                    [
                        "--mode",
                        "release",
                        "--base-url",
                        base_url,
                        "--template",
                        str(self.site_dir / "index.html"),
                        "--output",
                        str(out_html),
                        str(manifest_path),
                    ]
                )
                self.assertEqual(rc, 0)
                errors = verify_site.verify_site(
                    self.site_dir,
                    root=self.repo,
                    index_path=out_html,
                    mode="release",
                    manifest_path=manifest_path,
                )
                self.assertEqual(errors, [])

    def test_ed25519_signature_verification_with_ephemeral_key(self) -> None:
        openssl_bin = shutil.which("openssl")
        if openssl_bin is None:
            self.skipTest("openssl not installed")

        with tempfile.TemporaryDirectory(prefix="pinpaste-site-ed25519-") as tmp:
            tmp_dir = pathlib.Path(tmp)
            manifest_path = make_synthetic_manifest(tmp_dir, version=self.version)
            priv_pem = tmp_dir / "ephemeral-ed25519.pem"
            pub_der = tmp_dir / "ephemeral-pub.der"
            pub_hex = tmp_dir / "ephemeral-pub.hex"
            sig_path = manifest_path.with_name(manifest_path.name + ".sig")

            subprocess.run(
                [openssl_bin, "genpkey", "-algorithm", "ED25519", "-out", str(priv_pem)],
                check=True,
                timeout=10,
                capture_output=True,
            )
            subprocess.run(
                [
                    openssl_bin,
                    "pkey",
                    "-in",
                    str(priv_pem),
                    "-pubout",
                    "-outform",
                    "DER",
                    "-out",
                    str(pub_der),
                ],
                check=True,
                timeout=10,
                capture_output=True,
            )
            pub_hex.write_text(pub_der.read_bytes()[-32:].hex() + "\n", encoding="utf-8")
            subprocess.run(
                [
                    openssl_bin,
                    "pkeyutl",
                    "-sign",
                    "-rawin",
                    "-inkey",
                    str(priv_pem),
                    "-in",
                    str(manifest_path),
                    "-out",
                    str(sig_path),
                ],
                check=True,
                timeout=10,
                capture_output=True,
            )

            version, artifacts = build_site.load_and_validate_manifest(
                manifest_path,
                expected_workspace_version=self.version,
                require_signature=True,
                public_key_hex_path=pub_hex,
            )
            self.assertEqual(version, self.version)
            self.assertEqual(len(artifacts), 14)

            # Tampering a single byte of the manifest must fail signature verification.
            manifest_path.write_text(
                manifest_path.read_text(encoding="utf-8") + "\n", encoding="utf-8"
            )
            with self.assertRaisesRegex(ValueError, "Ed25519 signature verification failed"):
                build_site.load_and_validate_manifest(
                    manifest_path,
                    expected_workspace_version=self.version,
                    require_signature=True,
                    public_key_hex_path=pub_hex,
                )


if __name__ == "__main__":
    unittest.main()
