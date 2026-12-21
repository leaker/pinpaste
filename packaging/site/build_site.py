#!/usr/bin/env python3
"""Build PinPaste static homepage downloads block and sync local site assets.

By default (`--mode staged`), renders the 14-package catalog (x64 and ARM64 across
macOS, Windows, and Linux) without clickable binary download links so unpublished
releases never expose dead links.

Live static download links, exact file sizes, and SHA-256 digests are emitted ONLY
when `--mode release` is explicitly specified together with a verified local
`build-manifest.json` covering all 14 release artifacts.
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass
import hashlib
import html
import json
import pathlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import tomllib
from urllib.parse import urlsplit

STABLE_SEMVER_RE = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$")
SHA256_HEX_RE = re.compile(r"^[0-9a-f]{64}$")
MAX_ARTIFACT_BYTES = 256 * 1024 * 1024

MARKER_START = "<!-- PINPASTE:DOWNLOADS:START -->"
MARKER_END = "<!-- PINPASTE:DOWNLOADS:END -->"
RELEASE_MODE_ATTR_RE = re.compile(r'(\bdata-release-mode=")(staged|release)(")')

DEFAULT_RELEASE_BASE_URL_TEMPLATE = (
    "https://github.com/leaker/pinpaste/releases/download/v{version}"
)

JUNK_FILENAMES = frozenset({".DS_Store", "Thumbs.db", "desktop.ini"})

APPROVED_MAC_SCREENSHOTS: tuple[tuple[str, str], ...] = (
    ("assets/store/source/en/1.png", "media/mac-snip-annotate-en.png"),
    ("assets/store/source/zh-Hans/1.png", "media/mac-snip-annotate-zh.png"),
    ("assets/store/source/en/2.png", "media/mac-snip-mosaic.png"),
    ("assets/store/source/en/3.png", "media/mac-snip-steps.png"),
    ("assets/store/source/en/4.png", "media/mac-pins-workspace.png"),
)

FAVICON_ICO_SIZES: tuple[int, ...] = (16, 32, 48)


@dataclass(frozen=True)
class PackageSpec:
    platform: str
    arch: str
    arch_badge: str
    format_zh: str
    format_en: str
    detail_zh: str
    detail_en: str
    filename_template: str

    def filename(self, version: str) -> str:
        return self.filename_template.format(version=version)


@dataclass(frozen=True)
class VerifiedArtifact:
    spec: PackageSpec
    filename: str
    size_bytes: int
    sha256: str


PACKAGE_SPECS: tuple[PackageSpec, ...] = (
    # macOS (4 packages: arm64 + x64, .dmg + .app.zip)
    PackageSpec(
        platform="macos",
        arch="arm64",
        arch_badge="ARM64",
        format_zh="磁盘映像 (.dmg)",
        format_en="Disk Image (.dmg)",
        detail_zh="Apple Silicon 首次拖拽安装",
        detail_en="Apple Silicon drag-and-drop install",
        filename_template="PinPaste-{version}-macos-arm64.dmg",
    ),
    PackageSpec(
        platform="macos",
        arch="arm64",
        arch_badge="ARM64",
        format_zh="应用归档 (.app.zip)",
        format_en="App Archive (.app.zip)",
        detail_zh="Apple Silicon 直装与就地更新包",
        detail_en="Apple Silicon app bundle archive",
        filename_template="PinPaste-{version}-macos-arm64.app.zip",
    ),
    PackageSpec(
        platform="macos",
        arch="x64",
        arch_badge="x64",
        format_zh="磁盘映像 (.dmg)",
        format_en="Disk Image (.dmg)",
        detail_zh="Intel Mac 首次拖拽安装",
        detail_en="Intel Mac drag-and-drop install",
        filename_template="PinPaste-{version}-macos-x64.dmg",
    ),
    PackageSpec(
        platform="macos",
        arch="x64",
        arch_badge="x64",
        format_zh="应用归档 (.app.zip)",
        format_en="App Archive (.app.zip)",
        detail_zh="Intel Mac 直装与就地更新包",
        detail_en="Intel Mac app bundle archive",
        filename_template="PinPaste-{version}-macos-x64.app.zip",
    ),
    # Windows (4 packages: x64 + arm64, -setup.exe + -portable.zip)
    PackageSpec(
        platform="windows",
        arch="x64",
        arch_badge="x64",
        format_zh="安装程序 (-setup.exe)",
        format_en="Installer (-setup.exe)",
        detail_zh="64 位标准桌面安装向导",
        detail_en="64-bit Inno Setup desktop installer",
        filename_template="PinPaste-{version}-windows-x64-setup.exe",
    ),
    PackageSpec(
        platform="windows",
        arch="x64",
        arch_badge="x64",
        format_zh="便携压缩包 (-portable.zip)",
        format_en="Portable (-portable.zip)",
        detail_zh="64 位免安装解压即用",
        detail_en="64-bit standalone portable archive",
        filename_template="PinPaste-{version}-windows-x64-portable.zip",
    ),
    PackageSpec(
        platform="windows",
        arch="arm64",
        arch_badge="ARM64",
        format_zh="安装程序 (-setup.exe)",
        format_en="Installer (-setup.exe)",
        detail_zh="Windows on ARM 原生安装向导",
        detail_en="Native Windows on ARM installer",
        filename_template="PinPaste-{version}-windows-arm64-setup.exe",
    ),
    PackageSpec(
        platform="windows",
        arch="arm64",
        arch_badge="ARM64",
        format_zh="便携压缩包 (-portable.zip)",
        format_en="Portable (-portable.zip)",
        detail_zh="Windows on ARM 免安装便携包",
        detail_en="Native Windows on ARM portable archive",
        filename_template="PinPaste-{version}-windows-arm64-portable.zip",
    ),
    # Linux (6 packages: x64 + arm64, .AppImage + .deb + .tar.gz)
    PackageSpec(
        platform="linux",
        arch="x64",
        arch_badge="x64",
        format_zh="AppImage (.AppImage)",
        format_en="AppImage (.AppImage)",
        detail_zh="x86_64 单文件可执行包",
        detail_en="x86_64 single-file Type 2 AppImage",
        filename_template="PinPaste-{version}-linux-x64.AppImage",
    ),
    PackageSpec(
        platform="linux",
        arch="x64",
        arch_badge="x64 · amd64",
        format_zh="Debian / Ubuntu (.deb)",
        format_en="Debian / Ubuntu (.deb)",
        detail_zh="Ubuntu 24.04+ 系统软件包",
        detail_en="Ubuntu 24.04+ / Debian amd64 package",
        filename_template="pinpaste_{version}_amd64.deb",
    ),
    PackageSpec(
        platform="linux",
        arch="x64",
        arch_badge="x64",
        format_zh="便携归档 (.tar.gz)",
        format_en="Portable Tarball (.tar.gz)",
        detail_zh="含 ~/.local 安装与卸载脚本",
        detail_en="Archive with ~/.local install script",
        filename_template="pinpaste-{version}-linux-x64.tar.gz",
    ),
    PackageSpec(
        platform="linux",
        arch="arm64",
        arch_badge="ARM64",
        format_zh="AppImage (.AppImage)",
        format_en="AppImage (.AppImage)",
        detail_zh="aarch64 单文件可执行包",
        detail_en="aarch64 single-file Type 2 AppImage",
        filename_template="PinPaste-{version}-linux-arm64.AppImage",
    ),
    PackageSpec(
        platform="linux",
        arch="arm64",
        arch_badge="ARM64",
        format_zh="Debian / Ubuntu (.deb)",
        format_en="Debian / Ubuntu (.deb)",
        detail_zh="Ubuntu 24.04+ ARM64 软件包",
        detail_en="Ubuntu 24.04+ / Debian arm64 package",
        filename_template="pinpaste_{version}_arm64.deb",
    ),
    PackageSpec(
        platform="linux",
        arch="arm64",
        arch_badge="ARM64",
        format_zh="便携归档 (.tar.gz)",
        format_en="Portable Tarball (.tar.gz)",
        detail_zh="ARM64 含 ~/.local 安装脚本",
        detail_en="ARM64 archive with ~/.local script",
        filename_template="pinpaste-{version}-linux-arm64.tar.gz",
    ),
)

assert len(PACKAGE_SPECS) == 14, "Expected exactly 14 target package specifications"

PLATFORM_GROUPS: tuple[tuple[str, str, str, str, str], ...] = (
    (
        "macos",
        "macOS",
        "macOS 13+ · Apple Silicon (ARM64) & Intel (x64)",
        "macOS 13+ · Apple Silicon (ARM64) 与 Intel (x64)",
        "4",
    ),
    (
        "windows",
        "Windows",
        "Windows 10 / 11 · x64 & ARM64",
        "Windows 10 / 11 · x64 与 ARM64",
        "4",
    ),
    (
        "linux",
        "Linux",
        "64-bit Linux (Ubuntu 24.04+) · x64 & ARM64",
        "64 位 Linux（Ubuntu 24.04+）· x64 与 ARM64",
        "6",
    ),
)


def repo_root() -> pathlib.Path:
    return pathlib.Path(__file__).resolve().parents[2]


def read_workspace_version(root: pathlib.Path) -> str:
    cargo_toml = root / "Cargo.toml"
    if not cargo_toml.is_file():
        raise ValueError(f"Cargo.toml not found at {cargo_toml}")
    with cargo_toml.open("rb") as fh:
        data = tomllib.load(fh)
    version = str(data.get("workspace", {}).get("package", {}).get("version", "")).strip()
    if not STABLE_SEMVER_RE.fullmatch(version):
        raise ValueError(f"Expected stable SemVer in Cargo.toml, found {version!r}")
    return version


def expected_filenames(version: str) -> dict[str, PackageSpec]:
    if not STABLE_SEMVER_RE.fullmatch(version):
        raise ValueError(f"Invalid stable release version: {version!r}")
    mapping = {spec.filename(version): spec for spec in PACKAGE_SPECS}
    if len(mapping) != 14:
        raise AssertionError("Duplicate package filename template detected")
    return mapping


def sha256_file(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def format_size(size_bytes: int) -> str:
    if size_bytes < 1024:
        return f"{size_bytes} B"
    if size_bytes < 1024 * 1024:
        return f"{size_bytes / 1024:.1f} KiB"
    return f"{size_bytes / (1024 * 1024):.1f} MiB"


def normalize_base_url(raw_base_url: str) -> str:
    base = raw_base_url.strip()
    if not base:
        raise ValueError("Release base URL must not be empty")
    if any(ch.isspace() for ch in base):
        raise ValueError(f"Release base URL contains whitespace: {raw_base_url!r}")

    if base.startswith("/"):
        if base.startswith("//") or "?" in base or "#" in base:
            raise ValueError(f"Invalid root-relative base URL: {raw_base_url!r}")
        normalized = base.rstrip("/")
        if not normalized:
            raise ValueError("Root-relative base URL must include a directory prefix")
        return normalized

    parsed = urlsplit(base)
    if parsed.scheme != "https" or not parsed.netloc:
        raise ValueError(
            f"Release base URL must use https:// or a root-relative /path, got {raw_base_url!r}"
        )
    if parsed.query or parsed.fragment or parsed.username or parsed.password:
        raise ValueError(
            f"Release base URL must not include credentials, query, or fragment: {raw_base_url!r}"
        )
    return base.rstrip("/")


def verify_ed25519_signature(
    manifest_path: pathlib.Path,
    sig_path: pathlib.Path,
    public_key_hex_path: pathlib.Path,
) -> None:
    if not sig_path.is_file() or sig_path.is_symlink():
        raise ValueError(f"Missing detached manifest signature: {sig_path}")
    sig_bytes = sig_path.read_bytes()
    if len(sig_bytes) != 64:
        raise ValueError(
            f"Expected 64-byte raw Ed25519 signature in {sig_path}, found {len(sig_bytes)} bytes"
        )
    if not public_key_hex_path.is_file():
        raise ValueError(f"Missing embedded public key file: {public_key_hex_path}")
    raw_hex = public_key_hex_path.read_text(encoding="utf-8").strip()
    if len(raw_hex) != 64 or not SHA256_HEX_RE.fullmatch(raw_hex.lower()):
        raise ValueError(f"Invalid 32-byte Ed25519 public key hex in {public_key_hex_path}")

    openssl_bin = shutil.which("openssl")
    if openssl_bin is None:
        raise ValueError("openssl is required when --require-signature is set")

    # ASN.1 SubjectPublicKeyInfo prefix for raw 32-byte Ed25519 public key (RFC 8410).
    spki_der = bytes.fromhex("302a300506032b6570032100") + bytes.fromhex(raw_hex)
    with tempfile.TemporaryDirectory(prefix="pinpaste-site-pub-") as tmp_dir:
        der_path = pathlib.Path(tmp_dir) / "pub.der"
        pem_path = pathlib.Path(tmp_dir) / "pub.pem"
        der_path.write_bytes(spki_der)
        conv = subprocess.run(
            [openssl_bin, "pkey", "-pubin", "-inform", "DER", "-in", str(der_path), "-out", str(pem_path)],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        if conv.returncode != 0:
            raise ValueError(f"Failed to convert Ed25519 public key with openssl: {conv.stderr.strip()}")
        verify = subprocess.run(
            [
                openssl_bin,
                "pkeyutl",
                "-verify",
                "-rawin",
                "-pubin",
                "-inkey",
                str(pem_path),
                "-sigfile",
                str(sig_path),
                "-in",
                str(manifest_path),
            ],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        if verify.returncode != 0:
            raise ValueError(
                f"Ed25519 signature verification failed for {manifest_path}: {verify.stderr.strip()}"
            )


def load_and_validate_manifest(
    manifest_path: pathlib.Path,
    *,
    expected_workspace_version: str | None = None,
    verify_files: bool = False,
    artifacts_dir: pathlib.Path | None = None,
    require_signature: bool = False,
    public_key_hex_path: pathlib.Path | None = None,
) -> tuple[str, list[VerifiedArtifact]]:
    if not manifest_path.is_file() or manifest_path.is_symlink():
        raise ValueError(f"Manifest file does not exist or is a symlink: {manifest_path}")

    if require_signature:
        if public_key_hex_path is None:
            raise ValueError("public_key_hex_path is required when require_signature=True")
        verify_ed25519_signature(
            manifest_path,
            manifest_path.with_name(manifest_path.name + ".sig"),
            public_key_hex_path,
        )

    try:
        payload = json.loads(manifest_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        raise ValueError(f"Invalid JSON in manifest {manifest_path}: {exc}") from exc

    if not isinstance(payload, dict):
        raise ValueError("Manifest root must be a JSON object")

    if payload.get("name") != "PinPaste":
        raise ValueError(f"Expected manifest name 'PinPaste', found {payload.get('name')!r}")

    version = payload.get("version")
    if not isinstance(version, str) or not STABLE_SEMVER_RE.fullmatch(version):
        raise ValueError(
            f"Expected stable SemVer 'MAJOR.MINOR.PATCH' in manifest, found {version!r}"
        )

    if expected_workspace_version is not None and version != expected_workspace_version:
        raise ValueError(
            f"Manifest version {version!r} does not match Cargo.toml version "
            f"{expected_workspace_version!r} (pass --allow-version-mismatch to override)"
        )

    raw_artifacts = payload.get("artifacts")
    if not isinstance(raw_artifacts, list):
        raise ValueError("Manifest 'artifacts' must be a JSON array")

    spec_by_filename = expected_filenames(version)
    by_name: dict[str, VerifiedArtifact] = {}

    for idx, entry in enumerate(raw_artifacts):
        if not isinstance(entry, dict):
            raise ValueError(f"Manifest artifacts[{idx}] must be an object")
        filename = entry.get("filename")
        size_bytes = entry.get("size_bytes")
        sha256 = entry.get("sha256")

        if not isinstance(filename, str) or not filename:
            raise ValueError(f"Manifest artifacts[{idx}].filename must be a non-empty string")
        if filename in by_name:
            raise ValueError(f"Duplicate artifact filename in manifest: {filename}")
        if filename not in spec_by_filename:
            raise ValueError(
                f"Unexpected artifact filename {filename!r} for version {version}"
            )
        if (
            not isinstance(size_bytes, int)
            or isinstance(size_bytes, bool)
            or not (1 <= size_bytes <= MAX_ARTIFACT_BYTES)
        ):
            raise ValueError(
                f"Invalid size_bytes {size_bytes!r} for {filename} "
                f"(expected 1..={MAX_ARTIFACT_BYTES})"
            )
        if not isinstance(sha256, str) or not SHA256_HEX_RE.fullmatch(sha256):
            raise ValueError(
                f"Invalid sha256 {sha256!r} for {filename} (expected 64 lowercase hex digits)"
            )

        by_name[filename] = VerifiedArtifact(
            spec=spec_by_filename[filename],
            filename=filename,
            size_bytes=size_bytes,
            sha256=sha256,
        )

    missing = [name for name in spec_by_filename if name not in by_name]
    if missing or len(by_name) != 14:
        raise ValueError(
            f"Manifest must contain all 14 PinPaste packages for v{version}; missing: {', '.join(missing)}"
        )

    ordered = [by_name[spec.filename(version)] for spec in PACKAGE_SPECS]

    if verify_files:
        pkg_dir = (artifacts_dir or manifest_path.parent).resolve()
        for item in ordered:
            pkg_path = pkg_dir / item.filename
            if pkg_path.parent != pkg_dir or pkg_path.is_symlink() or not pkg_path.is_file():
                raise ValueError(f"Missing or symlinked package artifact on disk: {pkg_path}")
            actual_size = pkg_path.stat().st_size
            if actual_size != item.size_bytes:
                raise ValueError(
                    f"Size mismatch for {pkg_path}: manifest has {item.size_bytes}, disk has {actual_size}"
                )
            actual_sha = sha256_file(pkg_path)
            if actual_sha != item.sha256:
                raise ValueError(
                    f"SHA-256 mismatch for {pkg_path}: manifest has {item.sha256}, disk has {actual_sha}"
                )

    return version, ordered


def render_downloads_block(
    *,
    mode: str,
    version: str,
    artifacts: list[VerifiedArtifact] | None = None,
    base_url: str | None = None,
) -> str:
    esc_ver = html.escape(version, quote=True)
    lines: list[str] = []

    if mode == "staged":
        lines.extend(
            [
                '      <div class="release-notice release-notice--staged" role="status">',
                '        <div class="release-notice-badge">',
                '          <span class="notice-dot notice-dot--staged" aria-hidden="true"></span>',
                f'          <span data-lang-only="zh" lang="zh-Hans">v{esc_ver} 发布准备中 · 暂未公开挂载安装包链接</span>',
                f'          <span data-lang-only="en" lang="en">v{esc_ver} Release Preparation · Prebuilt Binary Links Disabled</span>',
                "        </div>",
                '        <p data-lang-only="zh" lang="zh-Hans">',
                f"          PinPaste v{esc_ver} 尚未公开发布。为严格避免失效死链，下方 14 个 <code>x64</code> 与 <code>ARM64</code> 目标安装包仅展示构建规格与目标文件名；待全部平台构建与签名校验完成后，再通过本地发布清单生成静态下载直链与 SHA-256 校验值。现在可直接使用下方命令从源码本地构建。",
                "        </p>",
                '        <p data-lang-only="en" lang="en">',
                f"          PinPaste v{esc_ver} is not publicly released yet. To guarantee zero dead links, all 14 <code>x64</code> and <code>ARM64</code> target packages below are listed without download links until final release verification completes, at which point static URLs and SHA-256 checksums are generated from the local release manifest. You can build locally from source right below.",
                "        </p>",
                "      </div>",
            ]
        )
        items_by_platform: dict[str, list[PackageSpec | VerifiedArtifact]] = {
            "macos": [],
            "windows": [],
            "linux": [],
        }
        for spec in PACKAGE_SPECS:
            items_by_platform[spec.platform].append(spec)
    elif mode == "release":
        if artifacts is None or len(artifacts) != 14 or not base_url:
            raise ValueError("Release mode requires 14 verified artifacts and a normalized base_url")
        normalized_base = normalize_base_url(base_url)
        lines.extend(
            [
                '      <div class="release-notice release-notice--live" role="status">',
                '        <div class="release-notice-badge">',
                '          <span class="notice-dot notice-dot--live" aria-hidden="true"></span>',
                f'          <span data-lang-only="zh" lang="zh-Hans">PinPaste v{esc_ver} 正式版 · 14 个 x64 / ARM64 安装包已就绪</span>',
                f'          <span data-lang-only="en" lang="en">PinPaste v{esc_ver} Stable · 14 Verified x64 &amp; ARM64 Packages</span>',
                "        </div>",
                '        <p data-lang-only="zh" lang="zh-Hans">',
                "          以下静态下载链接、精确文件大小与 SHA-256 校验摘要均由本地 <code>build-manifest.json</code> 清单校验生成。下载后可使用 <code>shasum -a 256</code> 或 <code>Get-FileHash</code> 核对摘要。",
                "        </p>",
                '        <p data-lang-only="en" lang="en">',
                "          Every static download link, exact file size, and SHA-256 digest below was generated from the verified local <code>build-manifest.json</code>. Verify downloads locally with <code>shasum -a 256</code>, <code>sha256sum</code>, or <code>Get-FileHash</code>.",
                "        </p>",
                "      </div>",
            ]
        )
        items_by_platform = {"macos": [], "windows": [], "linux": []}
        for art in artifacts:
            items_by_platform[art.spec.platform].append(art)
    else:
        raise ValueError(f"Unsupported mode: {mode!r}")

    lines.append('      <div class="platform-grid">')

    for plat_key, plat_title, sub_en, sub_zh, count_str in PLATFORM_GROUPS:
        esc_plat_key = html.escape(plat_key, quote=True)
        esc_title = html.escape(plat_title, quote=True)
        lines.extend(
            [
                f'        <section class="platform-card" data-platform-card="{esc_plat_key}" aria-labelledby="plat-{esc_plat_key}">',
                '          <div class="platform-card-head">',
                "            <div>",
                f'              <h3 id="plat-{esc_plat_key}">{esc_title}</h3>',
                f'              <p class="platform-sub" data-lang-only="zh" lang="zh-Hans">{html.escape(sub_zh)}</p>',
                f'              <p class="platform-sub" data-lang-only="en" lang="en">{html.escape(sub_en)}</p>',
                "            </div>",
                '            <span class="platform-count">',
                f'              <span data-lang-only="zh" lang="zh-Hans">{count_str} 个包</span>',
                f'              <span data-lang-only="en" lang="en">{count_str} packages</span>',
                "            </span>",
                "          </div>",
                '          <ul class="pkg-list">',
            ]
        )

        for entry in items_by_platform[plat_key]:
            if mode == "staged":
                assert isinstance(entry, PackageSpec)
                spec = entry
                fname = spec.filename(version)
                esc_fname = html.escape(fname, quote=True)
                lines.extend(
                    [
                        f'            <li class="pkg-item pkg-item--staged" data-pkg-arch="{html.escape(spec.arch, quote=True)}">',
                        '              <div class="pkg-main">',
                        '                <div class="pkg-title-row">',
                        f'                  <span class="pkg-arch">{html.escape(spec.arch_badge)}</span>',
                        f'                  <span class="pkg-format" data-lang-only="zh" lang="zh-Hans">{html.escape(spec.format_zh)}</span>',
                        f'                  <span class="pkg-format" data-lang-only="en" lang="en">{html.escape(spec.format_en)}</span>',
                        "                </div>",
                        f'                <p class="pkg-detail" data-lang-only="zh" lang="zh-Hans">{html.escape(spec.detail_zh)}</p>',
                        f'                <p class="pkg-detail" data-lang-only="en" lang="en">{html.escape(spec.detail_en)}</p>',
                        f'                <code class="pkg-filename">{esc_fname}</code>',
                        "              </div>",
                        '              <div class="pkg-action">',
                        '                <span class="pkg-status-pill" aria-disabled="true">',
                        '                  <span data-lang-only="zh" lang="zh-Hans">待发布</span>',
                        '                  <span data-lang-only="en" lang="en">Pending</span>',
                        "                </span>",
                        "              </div>",
                        "            </li>",
                    ]
                )
            else:
                assert isinstance(entry, VerifiedArtifact)
                spec = entry.spec
                esc_fname = html.escape(entry.filename, quote=True)
                href = html.escape(f"{normalized_base}/{entry.filename}", quote=True)
                esc_size = html.escape(format_size(entry.size_bytes))
                esc_sha = html.escape(entry.sha256, quote=True)
                lines.extend(
                    [
                        f'            <li class="pkg-item pkg-item--live" data-pkg-arch="{html.escape(spec.arch, quote=True)}">',
                        '              <div class="pkg-main">',
                        '                <div class="pkg-title-row">',
                        f'                  <span class="pkg-arch">{html.escape(spec.arch_badge)}</span>',
                        f'                  <span class="pkg-format" data-lang-only="zh" lang="zh-Hans">{html.escape(spec.format_zh)}</span>',
                        f'                  <span class="pkg-format" data-lang-only="en" lang="en">{html.escape(spec.format_en)}</span>',
                        f'                  <span class="pkg-size" data-size-bytes="{entry.size_bytes}">{esc_size}</span>',
                        "                </div>",
                        f'                <p class="pkg-detail" data-lang-only="zh" lang="zh-Hans">{html.escape(spec.detail_zh)}</p>',
                        f'                <p class="pkg-detail" data-lang-only="en" lang="en">{html.escape(spec.detail_en)}</p>',
                        f'                <code class="pkg-filename">{esc_fname}</code>',
                        '                <div class="pkg-checksum">',
                        f'                  <code class="pkg-sha256" data-sha256="{esc_sha}">SHA-256: {esc_sha}</code>',
                        f'                  <button type="button" class="copy-sha-btn" data-copy-sha="{esc_sha}">',
                        '                    <span data-lang-only="zh" lang="zh-Hans">复制</span>',
                        '                    <span data-lang-only="en" lang="en">Copy</span>',
                        "                  </button>",
                        "                </div>",
                        "              </div>",
                        '              <div class="pkg-action">',
                        f'                <a class="pkg-dl-btn" href="{href}" download="{esc_fname}" rel="noopener noreferrer">',
                        '                  <span data-lang-only="zh" lang="zh-Hans">下载</span>',
                        '                  <span data-lang-only="en" lang="en">Download</span>',
                        "                </a>",
                        "              </div>",
                        "            </li>",
                    ]
                )

        lines.extend(
            [
                "          </ul>",
                "        </section>",
            ]
        )

    lines.append("      </div>")
    return "\n".join(lines)


def inject_downloads_into_html(template_html: str, *, mode: str, rendered_block: str) -> str:
    start_idx = template_html.find(MARKER_START)
    end_idx = template_html.find(MARKER_END)
    if start_idx == -1 or end_idx == -1 or end_idx < start_idx:
        raise ValueError(
            f"Template HTML is missing {MARKER_START} ... {MARKER_END} markers"
        )

    updated, count = RELEASE_MODE_ATTR_RE.subn(rf"\g<1>{mode}\g<3>", template_html, count=1)
    if count != 1:
        raise ValueError('Template HTML is missing data-release-mode="staged|release" on <html>')

    start_idx = updated.index(MARKER_START)
    end_idx = updated.index(MARKER_END)
    prefix = updated[: start_idx + len(MARKER_START)]
    suffix = updated[end_idx:]
    return f"{prefix}\n{rendered_block}\n      {suffix.lstrip()}"


def build_favicon_ico(root: pathlib.Path, dest_ico: pathlib.Path) -> None:
    frames: list[tuple[int, bytes]] = []
    for sz in FAVICON_ICO_SIZES:
        src = root / "assets" / "icons" / "linux" / f"{sz}.png"
        if not src.is_file():
            raise ValueError(f"Missing source icon frame: {src}")
        png_bytes = src.read_bytes()
        if len(png_bytes) < 24 or png_bytes[:8] != b"\x89PNG\r\n\x1a\n":
            raise ValueError(f"Invalid PNG header in {src}")
        w, h = struct.unpack(">II", png_bytes[16:24])
        if (w, h) != (sz, sz):
            raise ValueError(f"Expected {sz}x{sz} icon at {src}, found {w}x{h}")
        frames.append((sz, png_bytes))

    header = bytearray(struct.pack("<HHH", 0, 1, len(frames)))
    offset = 6 + 16 * len(frames)
    payload = bytearray()
    for sz, png_bytes in frames:
        dim = 0 if sz >= 256 else sz
        header.extend(struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(png_bytes), offset))
        payload.extend(png_bytes)
        offset += len(png_bytes)

    dest_ico.parent.mkdir(parents=True, exist_ok=True)
    dest_ico.write_bytes(bytes(header + payload))


def clean_os_junk(site_dir: pathlib.Path) -> int:
    removed = 0
    if not site_dir.is_dir():
        return removed
    for path in list(site_dir.rglob("*")):
        if path.is_file() and (path.name in JUNK_FILENAMES or path.name.startswith("._")):
            path.unlink()
            removed += 1
    return removed


def sync_site_assets(root: pathlib.Path, site_dir: pathlib.Path) -> None:
    build_favicon_ico(root, site_dir / "favicon.ico")

    apple_touch = site_dir / "apple-touch-icon.png"
    rsvg = shutil.which("rsvg-convert")
    src_svg = root / "assets" / "icons" / "pinpaste.svg"
    if rsvg and src_svg.is_file():
        subprocess.run(
            [rsvg, "-w", "180", "-h", "180", str(src_svg), "-o", str(apple_touch)],
            check=True,
            timeout=15,
        )
    elif not apple_touch.is_file():
        raise ValueError(
            f"Missing {apple_touch} and rsvg-convert is unavailable to render {src_svg}"
        )

    cwebp = shutil.which("cwebp")
    for rel_src, rel_dst in APPROVED_MAC_SCREENSHOTS:
        src_png = root / rel_src
        if not src_png.is_file():
            raise ValueError(f"Missing approved Mac screenshot source: {src_png}")
        dst_png = site_dir / rel_dst
        dst_png.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src_png, dst_png)
        dst_webp = dst_png.with_suffix(".webp")
        if cwebp:
            subprocess.run(
                [cwebp, "-quiet", "-lossless", str(dst_png), "-o", str(dst_webp)],
                check=True,
                timeout=20,
            )
        elif not dst_webp.is_file():
            raise ValueError(
                f"Missing {dst_webp} and cwebp is unavailable to encode {dst_png}"
            )

    clean_os_junk(site_dir)


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    root = repo_root()
    default_index = root / "site" / "index.html"

    parser = argparse.ArgumentParser(
        description="Render PinPaste static site downloads block (staged by default; live links only in explicit release mode)."
    )
    parser.add_argument(
        "manifest_pos",
        nargs="?",
        type=pathlib.Path,
        metavar="manifest",
        help="Path to local build-manifest.json (required when --mode release is used).",
    )
    parser.add_argument(
        "--mode",
        choices=("staged", "release"),
        default="staged",
        help="Build mode: 'staged' (default, no binary links) or 'release' (manifest-verified static links).",
    )
    parser.add_argument(
        "--manifest",
        dest="manifest_opt",
        type=pathlib.Path,
        help="Path to local build-manifest.json (alternative to positional manifest).",
    )
    parser.add_argument(
        "--template",
        type=pathlib.Path,
        default=default_index,
        help="Input HTML template containing PINPASTE:DOWNLOADS markers (default: site/index.html).",
    )
    parser.add_argument(
        "--output",
        type=pathlib.Path,
        default=default_index,
        help="Output HTML file path (default: site/index.html).",
    )
    parser.add_argument(
        "--base-url",
        help="Release download base URL (only valid with --mode release; default: GitHub Releases v<version>).",
    )
    parser.add_argument(
        "--version",
        help="Override target SemVer in staged mode (defaults to Cargo.toml workspace version).",
    )
    parser.add_argument(
        "--allow-version-mismatch",
        action="store_true",
        help="Allow manifest version in release mode to differ from Cargo.toml workspace version.",
    )
    parser.add_argument(
        "--verify-files",
        action="store_true",
        help="Verify all 14 artifact files exist on disk and match manifest size_bytes and sha256.",
    )
    parser.add_argument(
        "--artifacts-dir",
        type=pathlib.Path,
        help="Directory containing packaged files for --verify-files (defaults to manifest parent directory).",
    )
    parser.add_argument(
        "--require-signature",
        action="store_true",
        help="Verify detached build-manifest.json.sig against crates/pinpaste-platform/src/update-public.hex.",
    )
    parser.add_argument(
        "--sync-assets",
        action="store_true",
        help="Refresh site/favicon.ico, site/apple-touch-icon.png, and real Mac screenshots under site/media/.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    root = repo_root()

    if args.manifest_pos is not None and args.manifest_opt is not None:
        print("error: specify manifest either positionally or via --manifest, not both", file=sys.stderr)
        return 1
    manifest_path: pathlib.Path | None = args.manifest_pos or args.manifest_opt

    try:
        workspace_version = read_workspace_version(root)

        if args.sync_assets:
            sync_site_assets(root, args.output.resolve().parent)

        if not args.template.is_file():
            raise ValueError(f"Template HTML not found: {args.template}")
        template_html = args.template.read_text(encoding="utf-8")

        if args.mode == "staged":
            if manifest_path is not None:
                raise ValueError(
                    "Refusing to read a release manifest in staged mode; pass '--mode release' explicitly to enable download links"
                )
            if args.base_url is not None:
                raise ValueError(
                    "--base-url is only valid when '--mode release' is explicitly set"
                )
            target_version = args.version or workspace_version
            if not STABLE_SEMVER_RE.fullmatch(target_version):
                raise ValueError(f"Expected stable SemVer, got {target_version!r}")
            block = render_downloads_block(mode="staged", version=target_version)
        else:
            if manifest_path is None:
                raise ValueError(
                    "--mode release requires a local build-manifest.json path"
                )
            expected_ver = None if args.allow_version_mismatch else workspace_version
            target_version, artifacts = load_and_validate_manifest(
                manifest_path,
                expected_workspace_version=expected_ver,
                verify_files=args.verify_files,
                artifacts_dir=args.artifacts_dir,
                require_signature=args.require_signature,
                public_key_hex_path=root / "crates" / "pinpaste-platform" / "src" / "update-public.hex",
            )
            base_url = (
                args.base_url
                if args.base_url is not None
                else DEFAULT_RELEASE_BASE_URL_TEMPLATE.format(version=target_version)
            )
            normalized_base = normalize_base_url(base_url)
            block = render_downloads_block(
                mode="release",
                version=target_version,
                artifacts=artifacts,
                base_url=normalized_base,
            )

        rendered_html = inject_downloads_into_html(
            template_html,
            mode=args.mode,
            rendered_block=block,
        )
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(rendered_html, encoding="utf-8")
        clean_os_junk(args.output.resolve().parent)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    if args.mode == "staged":
        print(
            f"Built {args.output} in staged mode (v{target_version}, 14 package specs, 0 binary download links)."
        )
    else:
        print(
            f"Built {args.output} in release mode (v{target_version}, 14 verified static download links)."
        )
    return 0


if __name__ == "__main__":
    sys.exit(main())
