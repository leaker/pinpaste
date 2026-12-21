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
    for item in packages:
        name = escape(item.filename)
        url = f"{REPO}/releases/download/v{VERSION}/{name}"
        links.append(
            f'<p><a download href="{url}">{name}</a> · {release.format_size(item.size_bytes)}'
            f"<br><code>SHA-256 {item.sha256}</code></p>"
        )
    return "".join(links) or f"<p>{t['soon']}</p>"


def content(lang, page, t, media, packages):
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

    first = "mac-snip-annotate-" + ("zh" if lang.startswith("zh") else "en")
    icons = {
        "snip": "M8 3H3v5m13-5h5v5M3 16v5h5m13-5v5h-5M7 8h10v8H7Z",
        "pin": "M14 3l7 7m-8-6-4 6-4 1 8 8 1-4 6-4M9 15l-6 6",
        "mark": "M4 5l2-1v6m-2 0h4M4 16c0-3 5-3 4 0l-4 4h4m4-13h9m-9 10h9",
        "blur": "M3 3h6v6H3ZM9 9h6v6H9Zm6-6h6v6h-6ZM3 15h6v6H3Zm12 0h6v6h-6Z",
    }
    cards = "".join(
        f'<article id="{key}"><h3><a href="{media[name]}">'
        f'<svg aria-hidden="true" viewBox="0 0 24 24"><path d="{icons[key]}"/></svg>'
        f'{t[key]}<svg aria-hidden="true" viewBox="0 0 24 24">'
        '<path d="M15 3h6v6m0-6-7 7M9 21H3v-6m0 6 7-7"/></svg></a></h3>'
        f'<p>{t[key + "Text"]}</p>'
        f'<img src="{media[key]}" width="600" height="300" loading="lazy" alt=""></article>'
        for name, key in [
            (first, "snip"),
            ("mac-pins-workspace", "pin"),
            ("mac-snip-steps", "mark"),
            ("mac-snip-mosaic", "blur"),
        ]
    )
    return f"""<div class="hero"><div><div class="tag">{t["builtWith"]} · {t["free"]} · Apache-2.0</div>
    <h1><span>{t["hero1"]}</span> <span>{t["hero2"]}</span></h1>
    <p>{t["intro"]}</p><div class="actions"><a class="primary" href="#get">{t["get"]} ↓</a>
    <a href="{REPO}">{t["source"]} ↗</a></div></div>
    <img src="{media["alpine"]}" width="680" height="520" fetchpriority="high" alt=""></div>
    <div class="strip"><a href="#snip"><kbd>F1</kbd>{t["capture"]}</a>
    <a href="#pin"><kbd>F3</kbd>{t["paste"]}</a>
    <a href="#shortcuts">{t["shortcuts"]} ↓</a></div>
    <section id="features"><div id="screenshots"><h2>{t["gallery"]}</h2><p>{t["galleryNote"]}</p></div>
    <div class="cards">{cards}</div>
    <dialog closedby="any" aria-labelledby="preview-title">
    <form method="dialog"><strong id="preview-title"></strong>
    <button aria-label="{t["close"]}" autofocus><svg aria-hidden="true" viewBox="0 0 24 24"><path d="M6 6l12 12M6 18 18 6"/></svg></button>
    </form></dialog></section>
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
    if manifest := os.environ.get("PINPASTE_SITE_MANIFEST"):
        _, packages = release.load_and_validate_manifest(
            Path(manifest),
            expected_workspace_version=VERSION,
            verify_files=True,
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
    media = {"alpine": asset(HERE / "alpine.svg")}
    for illustration in (HERE / "features").glob("*.svg"):
        media[illustration.stem] = asset(illustration)
    for original, path in release.APPROVED_MAC_SCREENSHOTS:
        if (ROOT / original).read_bytes() != (source / path).read_bytes():
            raise ValueError(path)
        media[Path(path).stem] = asset((source / path).with_suffix(".webp"))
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
