"""Build only localized, crawlable files. The edge aliases bare routes to English."""

import json
import os
import shutil
from hashlib import sha256
from html import escape
from pathlib import Path
from string import Template

import build_site as release

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
OUT = ROOT / "dist"
BASE = "https://pinpaste.top"
LANGS = json.loads((HERE / "languages.json").read_text())
PAGES = {
    "": ("title", "intro"),
    "support/": ("faq", "start"),
    "privacy/": ("privacy", "localText"),
}
FEATURE_ICONS = {
    "snip": "crop",
    "pin": "pin",
    "mark": "step_number",
    "blur": "mosaic",
}
REPO = "https://github.com/leaker/pinpaste"


def asset(path):
    data = path.read_bytes()
    name = f"{path.stem}.{sha256(data).hexdigest()[:16]}{path.suffix}"
    (OUT / "static" / name).write_bytes(data)
    return "/static/" + name


def catalog():
    texts = {}
    keys = None
    for lang in LANGS:
        data = json.loads((HERE / "locales" / f"{lang}.json").read_text())
        if keys is None:
            keys = data.keys()
        if data.keys() != keys or not all(
            isinstance(v, str) and v.strip() for v in data.values()
        ):
            raise ValueError(f"Incomplete translation: {lang} {keys ^ data.keys()}")
        texts[lang] = {k: escape(v) for k, v in data.items()}
    return texts


def downloads(t, packages):
    stores = release.published_stores()
    links = [
        f'<a class="primary" href="{url}">{label}</a>' for label, url in stores.items()
    ]
    if packages:
        base = f"{REPO}/releases/download/v{VERSION}"
        links.append('<div class="packages">')
        for os_id, title in [("macos", "macOS"), ("windows", "Windows"), ("linux", "Linux")]:
            links.append(f'<article><h3>{title}</h3>')
            for arch in ("x64", "arm64"):
                cpu = "ARM64" if arch == "arm64" else "x64"
                if os_id == "macos":
                    cpu = "Apple silicon" if arch == "arm64" else "Intel"
                links.append(f"<h4>{cpu}</h4>")
                for item in packages:
                    if (item.spec.platform, item.spec.arch) != (os_id, arch):
                        continue
                    name = escape(item.filename)
                    label = next(label for suffix, label in [
                        ("setup.exe", t["installer"]), ("portable.zip", t["portable"]),
                        (".dmg", "DMG"), (".app.zip", "ZIP"), (".deb", "DEB"),
                        (".AppImage", "AppImage"), (".tar.gz", "tar.gz"),
                    ] if name.endswith(suffix))
                    links.append(
                        f'<a download href="{base}/{name}" aria-label="{title} {cpu} {label}">'
                        f'{label} <small>{release.format_size(item.size_bytes)}</small></a>'
                    )
            if os_id == "windows":
                links.append(f'<p>{t["unsigned"]}</p>')
            links.append("</article>")
        links.append(f'</div><a href="{base}/SHA256SUMS.txt">SHA-256</a>')
    return "".join(links) or f"<p>{t['soon']}</p>"


def hero_downloads(t, packages):
    source = f'<a href="{REPO}">{t["source"]} ↗</a>'
    if not packages:
        return f'<div class="actions"><a class="primary" href="#get">{t["get"]} ↓</a>{source}</div>'

    base = f"{REPO}/releases/download/v{VERSION}"
    tabs, panels = [], []
    for platform, title, suffix, fmt, cpus in [
        ("windows", "Windows", "setup.exe", t["installer"], [("x64", "x64"), ("arm64", "ARM64")]),
        ("macos", "macOS", ".dmg", "DMG", [("arm64", "Apple silicon"), ("x64", "Intel")]),
        ("linux", "Linux", ".AppImage", "AppImage", [("x64", "x64"), ("arm64", "ARM64")]),
    ]:
        checked = " checked" if not tabs else ""
        tabs.append(
            f'<input type="radio" name="os" id="os-{platform}" value="{platform}"{checked}>'
            f'<label for="os-{platform}">{title}</label>'
        )
        buttons, other = [], []
        for arch, cpu in cpus:
            for item in packages:
                if (item.spec.platform, item.spec.arch) != (platform, arch):
                    continue
                url = f"{base}/{escape(item.filename)}"
                if item.filename.endswith(suffix):
                    buttons.append(
                        f'<a class="primary" download href="{url}">'
                        f'<strong><span aria-hidden="true">↓ </span>{cpu}</strong>'
                        f'<small>{fmt} · {release.format_size(item.size_bytes)}</small></a>'
                    )
                else:
                    alternate = "DEB" if item.filename.endswith(".deb") else "tar.gz" if platform == "linux" else "ZIP"
                    if platform == "windows":
                        alternate = t["portable"] + " ZIP"
                    other.append(f'<a download href="{url}">{cpu} · {alternate}</a>')
        notice = f'<p>{t["unsigned"]}</p>' if platform == "windows" else ""
        panels.append(
            f'<div class="os-panel {platform}"><div class="direct">{"".join(buttons)}</div>{notice}'
            f'<div class="download-more"><details><summary>{t["formats"]}</summary>{"".join(other)}</details>{source}</div></div>'
        )
    return (
        f'<fieldset class="quick-download"><legend>{t["get"]}</legend>'
        f'{"".join(tabs)}{"".join(panels)}</fieldset>'
    )


def content(lang, page, t, media, packages):
    if packages:
        t = {**t, "get": f'{t["download"]} v{VERSION}'}

    def section(key, body=None):
        return f"<section><h2>{t[key]}</h2><p>{t[body or key + 'Text']}</p></section>"

    def table(rows):
        return (
            "<table>"
            + "".join(
                f'<tr><th scope="row"><kbd>{key}</kbd></th><td>{t[label]}</td></tr>'
                for key, label in rows
            )
            + "</table>"
        )

    issues = f'<a href="{REPO}/issues">GitHub Issues ↗</a>'
    paths = """<pre>macOS    ~/Library/Application Support/dev.pinpaste.PinPaste/
macOS    ~/Library/Containers/top.pinpaste.app/Data/Library/Application Support/
Windows  %APPDATA%\\pinpaste\\PinPaste\\config\\
Linux    ~/.config/pinpaste/</pre>"""

    def document(title, chapters, lead=""):
        links = "".join(f'<a href="#{key}">{t[key]}</a>' for key, _ in chapters)
        sections = "".join(
            f'<section id="{key}"><h2>{t[key]}</h2>{body}</section>'
            for key, body in chapters
        )
        return f"""<div class="mast"><a href="/{lang}/">PinPaste</a> / {t[title]}
        <h1>{t["faq" if title == "support" else title]}</h1>{lead}</div>
        <div class="reading"><nav aria-label="{t[title]}">{links}</nav>
        <div>{sections}</div></div>"""

    if page == "privacy/":
        return document(
            "privacy",
            [
                ("policy", f'<p>{t["localText"]}</p>'),
                ("access", f'<p>{t["accessText"]}</p>'),
                ("storage", f'<p>{t["storageText"]}</p>{paths}<p>{t["delete"]}</p>'),
                ("updates", f'<p>{t["updatesText"]}</p><p>{t["install"]}</p>'),
                ("web", f'<p>{t["webText"]}</p>'),
                ("contact", f'<p>{t["contactText"]}</p>{issues}'),
            ],
            f'<p>{t["scope"]}</p>',
        )
    hotkeys = table(
        [
            ("F1", "capture"),
            ("F3", "paste"),
            ("Shift+F3", "hide"),
            ("Shift+F4", "escape"),
            ("Enter", "copy"),
            ("⌘/Ctrl + S", "save"),
            ("⇧ + ⌘/Ctrl + S", "saveAs"),
            ("⌘/Ctrl + T", "pinKey"),
            ("C", "color"),
            ("Esc", "cancel"),
        ]
    )
    if page == "support/":
        faq = "".join(
            f"<details><summary>{t[k]}</summary><p>{t[k + 'Text']}</p></details>"
            for k in ["mac", "windows", "linux", "prefs", "files", "ocr", "updates"]
        )
        return document(
            "support",
            [
                ("quick", f'<p>{t["start"]}</p>'),
                ("shortcuts", f'<p>{t["keyNote"]}</p>{hotkeys}'),
                ("guide", faq + paths),
                ("report", f'<p>{t["reportText"]}</p>{issues}'),
            ],
        )

    cards = "".join(
        f'<article id="{key}"><h3>{media[key + "_icon"]}{t[key]}</h3>'
        f'<p>{t[key + "Text"]}</p>'
        f'<img src="{media[key]}" width="600" height="300" loading="lazy" alt=""></article>'
        for key in FEATURE_ICONS
    )
    return f"""<div class="hero"><div><div class="tag">{t["builtWith"]} · {t["free"]} · Apache-2.0</div>
    <h1><span>{t["hero1"]}</span> <span>{t["hero2"]}</span></h1>
    <p>{t["intro"]}</p>{hero_downloads(t, packages)}</div>
    <div class="hero-preview" aria-hidden="true">
    <img src="{media["alpine"]}" width="680" height="540" fetchpriority="high" alt="">
    <img class="toolbar-main" src="{media["primary"]}" width="636" height="38" alt="">
    <img class="toolbar-style" src="{media["toolbar"][lang]}" width="544" height="70" alt="">
    </div></div>
    <div class="strip"><a href="#snip"><kbd>F1</kbd>{t["capture"]}</a>
    <a href="#pin"><kbd>F3</kbd>{t["paste"]}</a>
    <a href="#shortcuts">{t["shortcuts"]} ↓</a></div>
    <section id="features"><div id="screenshots"><h2>{t["gallery"]}</h2></div>
    <div class="cards">{cards}</div></section>
    <section id="shortcuts" class="pair"><div><h2>{t["shortcuts"]}</h2><p>{t["keyNote"]}</p>
    {section("ocr")}</div>{hotkeys}</section>
    <section id="downloads"><div id="get"><h2>{t["get"]}</h2><p>{t["platform"]}</p>{downloads(t, packages)}
    <a href="/{lang}/support/">{t["guide"]} →</a></div>
    <details id="source"><summary>{t["build"]}</summary>
    <pre>git clone {REPO}.git
cd pinpaste
cargo build --release -p pinpaste

# macOS
just bundle release
open target/bundle/PinPaste.app</pre></details></section>"""


VERSION = release.read_workspace_version(ROOT)


def main():
    texts = catalog()
    packages = []
    manifest = os.environ.get("PINPASTE_SITE_MANIFEST")
    published = HERE / "published" / "build-manifest.json"
    if manifest or published.is_file():
        _, packages = release.load_and_validate_manifest(
            Path(manifest) if manifest else published,
            expected_workspace_version=VERSION,
            verify_files=bool(manifest),
            require_signature=True,
            public_key_hex_path=ROOT / "crates/pinpaste-platform/src/update-public.hex",
        )
    source = ROOT / "site"
    release.clean_os_junk(source)
    if OUT.exists():
        shutil.rmtree(OUT)
    (OUT / "static").mkdir(parents=True)
    for icon in ["favicon.ico", "icon.svg", "apple-touch-icon.png"]:
        shutil.copyfile(source / icon, OUT / icon)
    toolbar = HERE / "toolbar"
    styles = {}
    for path in toolbar.glob("??-??.png"):
        code = {"zh-CN": "zh", "zh-TW": "zh-tw", "pt-BR": "pt-br"}.get(
            path.stem, path.stem.split("-")[0]
        )
        if code in styles:
            raise ValueError(f"Duplicate toolbar locale: {code}")
        styles[code] = asset(path)
    if styles.keys() != LANGS.keys():
        raise ValueError(f"Missing or unexpected toolbar locales: {styles.keys() ^ LANGS.keys()}")
    media = {
        "alpine": asset(HERE / "alpine.svg"),
        "primary": asset(toolbar / "primary.png"),
        "toolbar": styles,
    }
    for key, name in FEATURE_ICONS.items():
        media[key] = asset(HERE / "features" / f"{key}.svg")
        svg = (ROOT / "crates/pinpaste-ui/src/icons" / f"{name}.svg").read_text()
        media[key + "_icon"] = svg.replace("#FFFFFF", "currentColor").replace(
            "<svg ", '<svg aria-hidden="true" '
        )
    css, js = asset(HERE / "style.css"), asset(HERE / "choice.js")
    template = Template((HERE / "page.html").read_text())
    urls = []
    for page, (title, desc) in PAGES.items():
        refs = "".join(
            f'<link rel="alternate" hreflang="{tag}" href="{BASE}/{code}/{page}">\n'
            for code, (tag, _) in LANGS.items()
        )
        refs += f'<link rel="alternate" hreflang="x-default" href="{BASE}/en/{page}">'
        for code, (tag, name) in LANGS.items():
            t = texts[code]
            url = f"{BASE}/{code}/{page}"
            urls.append(url)
            menu = "".join(
                f'<a href="/{loc}/{page}" hreflang="{lt}" lang="{lt}" '
                f'data-view="{texts[loc]["view"]}" data-close="{texts[loc]["close"]}" '
                f'aria-current="{str(loc == code).lower()}">{label}</a>'
                for loc, (lt, label) in LANGS.items()
            )
            dest = OUT / code / page
            dest.mkdir(exist_ok=True, parents=True)
            html = template.substitute(
                tag=tag,
                code=code,
                name=name,
                url=url,
                refs=refs,
                heading=t[title],
                desc=t[desc],
                css=css,
                js=js,
                menu=menu,
                layout="doc" if page else "landing",
                body=content(code, page, t, media, packages),
                **t,
            )
            (dest / "index.html").write_text(html)
    (OUT / "sitemap.xml").write_text(
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">'
        + "".join(f"<url><loc>{url}</loc></url>" for url in urls)
        + "</urlset>"
    )
    (OUT / "robots.txt").write_text(
        f"User-agent: *\nAllow: /\nSitemap: {BASE}/sitemap.xml\n"
    )
    (OUT / "_headers").write_text(
        "/static/*\n  Cache-Control: public, max-age=31536000, immutable\n"
    )
    (OUT / ".assetsignore").write_text(
        "**/.DS_Store\n**/._*\n**/Thumbs.db\n**/desktop.ini\n"
    )
    release.clean_os_junk(OUT)
    print(f"Built {len(urls)} pages in {len(LANGS)} languages")


if __name__ == "__main__":
    main()
