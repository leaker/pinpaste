#!/usr/bin/env python3
"""Offline static verifier for PinPaste website assets, links, and release modes.

Validates:
- Zero OS junk files under `site/`
- Complete local favicons (`favicon.ico` 16/32/48, `icon.svg`, `apple-touch-icon.png` 180x180)
- Real macOS screenshots proven by SHA-256 against `assets/store/source/` (never `windows-preview`)
- Zero external runtime requests (no remote scripts, stylesheets, fonts, images, or fetch/XHR)
- Zero broken internal anchors or missing local routes (`/`, `/privacy/`, `/support/`)
- No premature App Store / Microsoft Store claims or links
- Mode policy:
  - `staged` (default): 0 binary/release `<a href>` links, no placeholder package names
  - `release`: 14 static verified `x64` & `ARM64` download links, sizes, and SHA-256 checksums
"""

from __future__ import annotations

import argparse
from html.parser import HTMLParser
import pathlib
import re
import struct
import sys
from urllib.parse import urlsplit

SCRIPT_DIR = pathlib.Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

import build_site  # noqa: E402

PACKAGE_LINK_SUFFIXES = (
    ".dmg",
    ".app.zip",
    "-setup.exe",
    ".exe",
    "-portable.zip",
    ".AppImage",
    ".deb",
    ".tar.gz",
    ".msix",
    ".msixbundle",
    ".pkg",
    ".sha256",
    ".sig",
    ".delta",
    "build-manifest.json",
    "SHA256SUMS.txt",
)

FORBIDDEN_STORE_HOSTS = (
    "apps.apple.com",
    "itunes.apple.com",
    "apps.microsoft.com",
    "www.microsoft.com",
    "microsoft.com",
    "apt.pinpaste.top",
)

FORBIDDEN_STORE_SCHEMES = (
    "macappstore",
    "itms-apps",
    "ms-windows-store",
)

FORBIDDEN_STORE_PHRASES = (
    "available on the mac app store",
    "download on the mac app store",
    "get it from microsoft store",
    "get it on microsoft store",
    "available on microsoft store",
    "已上架 app store",
    "已上架 mac app store",
    "已上架 microsoft store",
    "已上架微软商店",
    "前往微软商店下载",
    "前往 mac app store 下载",
)

FORBIDDEN_JS_PATTERNS: tuple[tuple[str, re.Pattern[str]], ...] = (
    ("fetch()", re.compile(r"\bfetch\s*\(")),
    ("XMLHttpRequest", re.compile(r"\bXMLHttpRequest\b")),
    ("navigator.sendBeacon", re.compile(r"\bsendBeacon\b")),
    ("WebSocket", re.compile(r"\bWebSocket\b")),
    ("EventSource", re.compile(r"\bEventSource\b")),
)

CSS_IMPORT_RE = re.compile(r"@import\b", re.IGNORECASE)
CSS_URL_RE = re.compile(r"url\(\s*(['\"]?)(.*?)\1\s*\)", re.IGNORECASE)


class SiteHTMLInspector(HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.html_attrs: dict[str, str] = {}
        self.ids: set[str] = set()
        self.anchors: list[dict[str, str]] = []
        self.links: list[dict[str, str]] = []
        self.metas: list[dict[str, str]] = []
        self.images: list[dict[str, str]] = []
        self.sources: list[dict[str, str]] = []
        self.scripts_src: list[str] = []
        self.inline_scripts: list[str] = []
        self.inline_styles: list[str] = []
        self.style_attrs: list[str] = []
        self.forbidden_embeds: list[tuple[str, dict[str, str]]] = []
        self.lang_zh_count = 0
        self.lang_en_count = 0
        self.pkg_filenames: list[str] = []
        self.pkg_sha256_attrs: list[str] = []
        self.pkg_size_attrs: list[str] = []
        self.visible_text_chunks: list[str] = []

        self._in_script = False
        self._in_style = False
        self._in_pkg_filename = False
        self._buf: list[str] = []

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        attr_map = {k.lower(): (v if v is not None else "") for k, v in attrs}

        if tag == "html" and not self.html_attrs:
            self.html_attrs = attr_map

        elem_id = attr_map.get("id", "").strip()
        if elem_id:
            self.ids.add(elem_id)

        if "style" in attr_map and attr_map["style"]:
            self.style_attrs.append(attr_map["style"])

        if attr_map.get("data-lang-only") == "zh":
            self.lang_zh_count += 1
        elif attr_map.get("data-lang-only") == "en":
            self.lang_en_count += 1

        classes = set(attr_map.get("class", "").split())
        if "pkg-filename" in classes:
            self._in_pkg_filename = True
            self._buf = []
        if "data-sha256" in attr_map:
            self.pkg_sha256_attrs.append(attr_map["data-sha256"])
        if "data-size-bytes" in attr_map:
            self.pkg_size_attrs.append(attr_map["data-size-bytes"])

        if tag == "a":
            self.anchors.append(attr_map)
        elif tag == "link":
            self.links.append(attr_map)
        elif tag == "meta":
            self.metas.append(attr_map)
        elif tag == "img":
            self.images.append(attr_map)
        elif tag == "source":
            self.sources.append(attr_map)
        elif tag == "script":
            if attr_map.get("src"):
                self.scripts_src.append(attr_map["src"])
            self._in_script = True
            self._buf = []
        elif tag == "style":
            self._in_style = True
            self._buf = []
        elif tag in {"iframe", "object", "embed", "frame", "applet"}:
            self.forbidden_embeds.append((tag, attr_map))

    def handle_endtag(self, tag: str) -> None:
        if tag == "script" and self._in_script:
            self.inline_scripts.append("".join(self._buf))
            self._in_script = False
            self._buf = []
        elif tag == "style" and self._in_style:
            self.inline_styles.append("".join(self._buf))
            self._in_style = False
            self._buf = []
        elif self._in_pkg_filename and tag == "code":
            text = "".join(self._buf).strip()
            if text:
                self.pkg_filenames.append(text)
            self._in_pkg_filename = False
            self._buf = []

    def handle_data(self, data: str) -> None:
        if self._in_script or self._in_style or self._in_pkg_filename:
            self._buf.append(data)
        if not self._in_script and not self._in_style:
            stripped = data.strip()
            if stripped:
                self.visible_text_chunks.append(stripped)


def inspect_ico_sizes(ico_path: pathlib.Path) -> set[tuple[int, int]]:
    raw = ico_path.read_bytes()
    if len(raw) < 6:
        raise ValueError(f"ICO file too short: {ico_path}")
    reserved, ico_type, count = struct.unpack("<HHH", raw[:6])
    if reserved != 0 or ico_type != 1 or count < 1:
        raise ValueError(f"Invalid ICO header in {ico_path}")
    if len(raw) < 6 + 16 * count:
        raise ValueError(f"Truncated ICO directory in {ico_path}")

    dims: set[tuple[int, int]] = set()
    for idx in range(count):
        base = 6 + 16 * idx
        w_b, h_b, _pal, _res, _planes, _bpp, size, offset = struct.unpack(
            "<BBBBHHII", raw[base : base + 16]
        )
        if size <= 0 or offset + size > len(raw):
            raise ValueError(f"Out-of-bounds frame {idx} in {ico_path}")
        w = 256 if w_b == 0 else w_b
        h = 256 if h_b == 0 else h_b
        frame = raw[offset : offset + size]
        if frame[:8] == b"\x89PNG\r\n\x1a\n":
            pw, ph = struct.unpack(">II", frame[16:24])
            if (pw, ph) != (w, h):
                raise ValueError(
                    f"ICO directory size {w}x{h} mismatches PNG payload {pw}x{ph} in {ico_path}"
                )
        dims.add((w, h))
    return dims


def inspect_png_dimensions(png_path: pathlib.Path) -> tuple[int, int]:
    hdr = png_path.read_bytes()[:24]
    if len(hdr) < 24 or hdr[:8] != b"\x89PNG\r\n\x1a\n" or hdr[12:16] != b"IHDR":
        raise ValueError(f"Invalid PNG header in {png_path}")
    return struct.unpack(">II", hdr[16:24])


def inspect_webp(webp_path: pathlib.Path) -> None:
    hdr = webp_path.read_bytes()[:16]
    if len(hdr) < 16 or hdr[:4] != b"RIFF" or hdr[8:12] != b"WEBP":
        raise ValueError(f"Invalid RIFF/WEBP header in {webp_path}")


def resolve_local_route(site_dir: pathlib.Path, href_path: str) -> pathlib.Path:
    clean = href_path.split("?", 1)[0].split("#", 1)[0]
    rel = clean.lstrip("/")
    candidate = (site_dir / rel) if rel else site_dir
    if clean.endswith("/") or candidate.is_dir():
        return candidate / "index.html"
    return candidate


def verify_site(
    site_dir: pathlib.Path,
    *,
    root: pathlib.Path | None = None,
    index_path: pathlib.Path | None = None,
    mode: str = "staged",
    manifest_path: pathlib.Path | None = None,
    expected_version: str | None = None,
) -> list[str]:
    errors: list[str] = []
    repo = (root or build_site.repo_root()).resolve()
    site_dir = site_dir.resolve()
    html_file = (index_path or (site_dir / "index.html")).resolve()

    if not site_dir.is_dir():
        return [f"Site directory does not exist: {site_dir}"]
    if not html_file.is_file():
        return [f"Homepage HTML does not exist: {html_file}"]

    # 1. Zero OS or Python junk files under site_dir.
    for item in site_dir.rglob("*"):
        if item.name in build_site.JUNK_FILENAMES or item.name.startswith("._"):
            errors.append(f"OS junk file present under site directory: {item}")
        if item.name == "__pycache__" or item.suffix == ".pyc":
            errors.append(f"Python cache file present under site directory: {item}")

    # 2. Favicons & brand assets under site_dir.
    icon_svg = site_dir / "icon.svg"
    favicon_ico = site_dir / "favicon.ico"
    apple_touch = site_dir / "apple-touch-icon.png"

    if not icon_svg.is_file() or icon_svg.stat().st_size == 0:
        errors.append(f"Missing or empty SVG icon: {icon_svg}")
    if not favicon_ico.is_file():
        errors.append(f"Missing favicon.ico: {favicon_ico}")
    else:
        try:
            ico_dims = inspect_ico_sizes(favicon_ico)
            required_ico = {(16, 16), (32, 32), (48, 48)}
            if not required_ico.issubset(ico_dims):
                errors.append(
                    f"favicon.ico missing required sizes {sorted(required_ico)}, found {sorted(ico_dims)}"
                )
        except ValueError as exc:
            errors.append(str(exc))

    if not apple_touch.is_file():
        errors.append(f"Missing apple-touch-icon.png: {apple_touch}")
    else:
        try:
            dims = inspect_png_dimensions(apple_touch)
            if dims != (180, 180):
                errors.append(f"Expected 180x180 apple-touch-icon.png, found {dims[0]}x{dims[1]}")
        except ValueError as exc:
            errors.append(str(exc))

    # 3. Parse HTML and check structure.
    html_text = html_file.read_text(encoding="utf-8")
    if build_site.MARKER_START not in html_text or build_site.MARKER_END not in html_text:
        errors.append("Homepage HTML is missing PINPASTE:DOWNLOADS markers")

    inspector = SiteHTMLInspector()
    inspector.feed(html_text)

    actual_mode = inspector.html_attrs.get("data-release-mode", "")
    if actual_mode != mode:
        errors.append(
            f"Expected <html data-release-mode={mode!r}>, found {actual_mode!r}"
        )

    if inspector.lang_zh_count < 20 or inspector.lang_en_count < 20:
        errors.append(
            f"Incomplete bilingual coverage (zh={inspector.lang_zh_count}, en={inspector.lang_en_count})"
        )
    if inspector.lang_zh_count != inspector.lang_en_count:
        errors.append(
            f"Unbalanced bilingual blocks: zh={inspector.lang_zh_count} vs en={inspector.lang_en_count}"
        )

    # Check light & dark theme styles + toggle button.
    all_css = "\n".join(inspector.inline_styles)
    if "prefers-color-scheme: dark" not in all_css or 'html[data-theme="dark"]' not in all_css:
        errors.append("Missing prefers-color-scheme: dark or explicit dark theme CSS rules")
    if "theme-toggle" not in inspector.ids:
        errors.append("Missing #theme-toggle theme switcher control")

    # Check required icon & theme-color declarations in <head>.
    icon_hrefs = {
        lnk.get("href", "")
        for lnk in inspector.links
        if any(tok in {"icon", "apple-touch-icon"} for tok in lnk.get("rel", "").lower().split())
    }
    for req_icon in ("/favicon.ico", "/icon.svg", "/apple-touch-icon.png"):
        if req_icon not in icon_hrefs:
            errors.append(f"Homepage <head> is missing <link> for {req_icon}")
    if not any(m.get("name", "").lower() == "theme-color" for m in inspector.metas):
        errors.append("Homepage <head> is missing <meta name='theme-color'>")

    # 4. Zero external runtime requests (scripts, stylesheets, embeds, CSS urls, JS fetch/XHR).
    for src in inspector.scripts_src:
        errors.append(f"External or separate <script src={src!r}> is not allowed")
    for tag, attrs in inspector.forbidden_embeds:
        errors.append(f"Embedded frame/object <{tag}> is not allowed: {attrs}")

    for lnk in inspector.links:
        rel_tokens = set(lnk.get("rel", "").lower().split())
        href = lnk.get("href", "").strip()
        if not href:
            errors.append(f"Empty <link href> in {lnk}")
            continue
        if rel_tokens == {"canonical"}:
            if not href.startswith("https://pinpaste.top/"):
                errors.append(f"Unexpected canonical URL: {href}")
            continue
        if "preconnect" in rel_tokens or "dns-prefetch" in rel_tokens:
            errors.append(f"External preconnect/dns-prefetch link is forbidden: {href}")
            continue
        if not href.startswith("/") or href.startswith("//"):
            errors.append(f"Non-local <link> resource is forbidden: {href}")
            continue
        target = resolve_local_route(site_dir, href)
        if not target.is_file() or target.stat().st_size == 0:
            errors.append(f"Missing local <link> asset {href} -> {target}")

    for css_chunk in [*inspector.inline_styles, *inspector.style_attrs]:
        if CSS_IMPORT_RE.search(css_chunk):
            errors.append("CSS @import is forbidden (no external requests)")
        for _q, url_val in CSS_URL_RE.findall(css_chunk):
            cleaned = url_val.strip()
            if not cleaned or cleaned.startswith("data:"):
                continue
            if cleaned.startswith(("http://", "https://", "//")):
                errors.append(f"External CSS url() is forbidden: {cleaned}")
            elif cleaned.startswith("/"):
                target = resolve_local_route(site_dir, cleaned)
                if not target.is_file():
                    errors.append(f"Missing local CSS url() asset: {cleaned}")

    for js_chunk in inspector.inline_scripts:
        for label, pattern in FORBIDDEN_JS_PATTERNS:
            if pattern.search(js_chunk):
                errors.append(f"Runtime network API {label} is forbidden in inline script")

    # 5. Verify images & real Mac screenshots (never Windows preview!).
    approved_mac_hashes: set[str] = set()
    mac_source_dir = repo / "assets" / "store" / "source"
    if mac_source_dir.is_dir():
        for png in mac_source_dir.rglob("*.png"):
            approved_mac_hashes.add(build_site.sha256_file(png))

    forbidden_win_hashes: set[str] = set()
    win_preview_dir = repo / "assets" / "store" / "windows-preview"
    if win_preview_dir.is_dir():
        for png in win_preview_dir.rglob("*.png"):
            forbidden_win_hashes.add(build_site.sha256_file(png))

    referenced_media: set[pathlib.Path] = set()

    for img in inspector.images:
        src = img.get("src", "").strip()
        if not src.startswith("/") or src.startswith("//"):
            errors.append(f"Non-local <img src={src!r}> is forbidden")
            continue
        if "windows" in src.lower():
            errors.append(f"Windows preview image path is forbidden: {src}")
        target = resolve_local_route(site_dir, src)
        if not target.is_file() or target.stat().st_size == 0:
            errors.append(f"Missing local <img> file {src} -> {target}")
            continue
        referenced_media.add(target)

    for source_el in inspector.sources:
        srcset = source_el.get("srcset", "").strip()
        if not srcset:
            errors.append("Empty <source srcset>")
            continue
        for candidate in srcset.split(","):
            url_part = candidate.strip().split()[0]
            if not url_part.startswith("/") or url_part.startswith("//"):
                errors.append(f"Non-local <source srcset={url_part!r}> is forbidden")
                continue
            if "windows" in url_part.lower():
                errors.append(f"Windows preview source path is forbidden: {url_part}")
            target = resolve_local_route(site_dir, url_part)
            if not target.is_file() or target.stat().st_size == 0:
                errors.append(f"Missing local <source> file {url_part} -> {target}")
                continue
            referenced_media.add(target)

    media_dir = site_dir / "media"
    if not media_dir.is_dir():
        errors.append(f"Missing media directory: {media_dir}")
    else:
        media_pngs = sorted(media_dir.glob("*.png"))
        if len(media_pngs) < 5:
            errors.append(
                f"Expected 5 real Mac screenshot PNGs in {media_dir}, found {len(media_pngs)}"
            )
        for png_file in media_pngs:
            digest = build_site.sha256_file(png_file)
            if digest in forbidden_win_hashes:
                errors.append(
                    f"FORBIDDEN: {png_file} matches a Windows preview asset in assets/store/windows-preview/"
                )
            if approved_mac_hashes and digest not in approved_mac_hashes:
                errors.append(
                    f"{png_file} SHA-256 ({digest[:12]}...) does not match any real Mac capture in assets/store/source/"
                )
            dims = inspect_png_dimensions(png_file)
            if dims != (1290, 850):
                errors.append(f"Expected 1290x850 Mac source capture for {png_file}, found {dims}")

        for webp_file in sorted(media_dir.glob("*.webp")):
            try:
                inspect_webp(webp_file)
            except ValueError as exc:
                errors.append(str(exc))
            companion_png = webp_file.with_suffix(".png")
            if not companion_png.is_file():
                errors.append(f"WebP screenshot {webp_file} is missing verified PNG companion")

    # 6. Verify visible copy: real features present & zero false store availability claims.
    full_visible_text = " ".join(inspector.visible_text_chunks)
    lowered_visible_text = full_visible_text.lower()
    for phrase in FORBIDDEN_STORE_PHRASES:
        if phrase in lowered_visible_text:
            errors.append(f"Prohibited storefront availability claim detected: {phrase!r}")

    for required_token in ("F1", "F3", "Shift+F3", "Shift+F4", "Apple Vision", "Apache-2.0"):
        if required_token not in full_visible_text:
            errors.append(f"Homepage copy is missing required feature token: {required_token!r}")

    # 7. Verify all <a href> links and mode-specific download link policy.
    version = expected_version or build_site.read_workspace_version(repo)
    manifest_artifacts: dict[str, build_site.VerifiedArtifact] = {}
    if manifest_path is not None:
        m_ver, m_list = build_site.load_and_validate_manifest(
            manifest_path,
            expected_workspace_version=expected_version,
        )
        version = m_ver
        manifest_artifacts = {a.filename: a for a in m_list}

    expected_pkg_map = build_site.expected_filenames(version)
    if mode == "staged" and inspector.pkg_filenames:
        errors.append("Pre-release homepage must not display pending package names")
    if mode == "release" and (set(inspector.pkg_filenames) != set(expected_pkg_map) or len(inspector.pkg_filenames) != 14):
        errors.append(
            f"Expected exactly 14 package filenames for v{version}, found {len(inspector.pkg_filenames)}: {inspector.pkg_filenames}"
        )

    release_dl_anchors: list[dict[str, str]] = []

    pending_stores = set(build_site.published_stores().values())
    for anchor in inspector.anchors:
        href = anchor.get("href", "").strip()
        if href in pending_stores:
            pending_stores.remove(href)
            continue
        classes = set(anchor.get("class", "").split())
        if not href or href == "#":
            errors.append(f"Empty or placeholder <a href={href!r}> is forbidden")
            continue
        if href.lower().startswith(("javascript:", "data:", "vbscript:")):
            errors.append(f"Unsafe script URI in <a href={href!r}>")
            continue

        parsed = urlsplit(href)
        if parsed.scheme in FORBIDDEN_STORE_SCHEMES:
            errors.append(f"Store deep-link URI is forbidden before store publication: {href}")
            continue
        if parsed.netloc.lower() in FORBIDDEN_STORE_HOSTS:
            errors.append(f"Storefront or unpublished APT link is forbidden: {href}")
            continue

        if href.startswith("#"):
            target_id = href[1:]
            if target_id not in inspector.ids:
                errors.append(f"Broken in-page anchor link {href!r} (missing id={target_id!r})")
            continue

        is_pkg_link = (
            "pkg-dl-btn" in classes
            or "/releases/" in href
            or any(parsed.path.endswith(sfx) for sfx in PACKAGE_LINK_SUFFIXES)
        )

        if mode == "staged":
            if is_pkg_link:
                errors.append(
                    f"Staged pre-release mode forbids binary/release download link: {href}"
                )
                continue
            if parsed.scheme in {"http", "https"}:
                if href != "https://github.com/leaker/pinpaste":
                    errors.append(
                        f"Unexpected external URL in staged mode (dead-link risk): {href}"
                    )
                continue
        else:
            if "pkg-dl-btn" in classes:
                release_dl_anchors.append(anchor)
                is_https = parsed.scheme == "https" and bool(parsed.netloc)
                is_root_rel = (
                    not parsed.scheme
                    and not parsed.netloc
                    and href.startswith("/")
                    and not href.startswith("//")
                )
                if not (is_https or is_root_rel):
                    errors.append(
                        f"Release download link must use https:// or a root-relative /path: {href}"
                    )
                continue
            if parsed.scheme in {"http", "https"}:
                if href != "https://github.com/leaker/pinpaste":
                    errors.append(f"Unexpected non-package external URL in release mode: {href}")
                continue

        # Local route under site_dir (e.g. /, /support/, /privacy/).
        if href.startswith("/") and not href.startswith("//"):
            target_file = resolve_local_route(site_dir, href)
            if not target_file.is_file():
                errors.append(f"Broken local route {href!r} -> missing {target_file}")
            if parsed.fragment:
                # Only validate fragment if linking to index.html itself.
                if target_file == html_file and parsed.fragment not in inspector.ids:
                    errors.append(f"Broken local fragment {href!r}")
        else:
            errors.append(f"Unrecognized relative or protocol-relative link: {href!r}")

    if pending_stores:
        errors.append(f"Missing published storefront links: {sorted(pending_stores)}")

    if mode == "staged":
        if inspector.pkg_sha256_attrs or inspector.pkg_size_attrs:
            errors.append("Staged mode must not expose release checksum/size attributes")
    elif mode == "release":
        if len(release_dl_anchors) != 14:
            errors.append(
                f"Release mode must render exactly 14 .pkg-dl-btn links, found {len(release_dl_anchors)}"
            )
        seen_files: set[str] = set()
        for anchor in release_dl_anchors:
            href = anchor.get("href", "")
            dl_name = anchor.get("download", "")
            url_tail = href.rsplit("/", 1)[-1]
            if not dl_name or dl_name != url_tail:
                errors.append(
                    f"Mismatched download attribute {dl_name!r} and URL filename {url_tail!r}"
                )
            if dl_name not in expected_pkg_map:
                errors.append(f"Unexpected package download link filename: {dl_name!r}")
            if dl_name in seen_files:
                errors.append(f"Duplicate package download link for {dl_name!r}")
            seen_files.add(dl_name)

        if seen_files != set(expected_pkg_map.keys()):
            missing = sorted(set(expected_pkg_map.keys()) - seen_files)
            errors.append(f"Release mode missing download links for: {', '.join(missing)}")

        if len(inspector.pkg_sha256_attrs) != 14:
            errors.append(
                f"Release mode must render 14 SHA-256 digests, found {len(inspector.pkg_sha256_attrs)}"
            )
        for digest in inspector.pkg_sha256_attrs:
            if not build_site.SHA256_HEX_RE.fullmatch(digest):
                errors.append(f"Invalid SHA-256 attribute in release HTML: {digest!r}")

        if len(inspector.pkg_size_attrs) != 14:
            errors.append(
                f"Release mode must render 14 size attributes, found {len(inspector.pkg_size_attrs)}"
            )
        for sz_raw in inspector.pkg_size_attrs:
            if not sz_raw.isdigit() or not (1 <= int(sz_raw) <= build_site.MAX_ARTIFACT_BYTES):
                errors.append(f"Invalid data-size-bytes attribute in release HTML: {sz_raw!r}")

        if manifest_artifacts:
            expected_shas = [
                manifest_artifacts[spec.filename(version)].sha256
                for spec in build_site.PACKAGE_SPECS
            ]
            expected_sizes = [
                str(manifest_artifacts[spec.filename(version)].size_bytes)
                for spec in build_site.PACKAGE_SPECS
            ]
            if inspector.pkg_sha256_attrs != expected_shas:
                errors.append("Rendered SHA-256 digests do not match build-manifest.json order/values")
            if inspector.pkg_size_attrs != expected_sizes:
                errors.append("Rendered file sizes do not match build-manifest.json order/values")

    return errors


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    default_site = build_site.repo_root() / "site"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "site_dir",
        nargs="?",
        type=pathlib.Path,
        default=default_site,
        help="Path to the static site root directory (default: site/).",
    )
    parser.add_argument(
        "--index",
        type=pathlib.Path,
        help="Optional alternative homepage HTML file to inspect against site_dir.",
    )
    parser.add_argument(
        "--mode",
        choices=("staged", "release"),
        default="staged",
        help="Expected release state of the homepage ('staged' by default, or 'release').",
    )
    parser.add_argument(
        "--manifest",
        type=pathlib.Path,
        help="Optional build-manifest.json to cross-check sizes and SHA-256 digests in release mode.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    try:
        errors = verify_site(
            args.site_dir,
            index_path=args.index,
            mode=args.mode,
            manifest_path=args.manifest,
        )
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    if errors:
        for err in errors:
            print(f"error: {err}", file=sys.stderr)
        return 1

    target_label = args.index if args.index is not None else (args.site_dir / "index.html")
    print(f"Verified {target_label} ({args.mode} mode): 0 errors.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
