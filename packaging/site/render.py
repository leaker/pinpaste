"""Build only localized, crawlable files. The edge aliases bare routes to English."""

import json
import os
import re
import shutil
from hashlib import sha256
from html import escape, unescape
from pathlib import Path
from string import Template

import build_site as release
import demo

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
    "snip": "Crop",
    "mark": "StepNumber",
    "blur": "Mosaic",
    "ocr": "Ocr",
}
REPO = "https://github.com/leaker/pinpaste"
LATEST = f"{REPO}/releases/latest/download"


def asset(path):
    data = path.read_bytes()
    name = f"{path.stem}.{sha256(data).hexdigest()[:16]}{path.suffix}"
    (OUT / "static" / name).write_bytes(data)
    return "/static/" + name


def stylesheet():
    fonts = HERE / "fonts"
    files = {path.name: asset(path) for path in sorted(fonts.glob("*.woff2"))}
    shutil.copyfile(fonts / "OFL.txt", OUT / "static" / "fonts-OFL.txt")
    faces = re.sub(
        r'url\("([^"]+)"\)', lambda match: f'url("{files[match[1]]}")', (fonts / "fonts.css").read_text()
    )
    drawings = (HERE / "demo.css").read_text().replace("wall.svg", asset(HERE / "features" / "wall.svg"))
    data = (faces + (HERE / "style.css").read_text() + drawings).encode()
    name = f"/static/style.{sha256(data).hexdigest()[:16]}.css"
    (OUT / name[1:]).write_bytes(data)
    return name, files["onest.woff2"]


def check_characters(html, code, where):
    """Every character must be in the fonts of its language. Run fonts.py when one is missing."""
    has = json.loads((HERE / "fonts" / "characters.json").read_text())
    drawn = set("".join(has[name] for name in ("onest", "onest-cyrillic", "symbols", "mono")))
    drawn |= set(has.get(code, "") + "".join(name for _, name in LANGS.values()))
    text = unescape(re.sub(r"<(script|style)\b.*?</\1>|<[^>]+>", " ", html, flags=re.S))
    if lacking := {c for c in text if c.isprintable()} - drawn:
        raise ValueError(f"{where}: no font has {' '.join(sorted(lacking))}. Run packaging/site/fonts.py")


def illustration(key):
    """Inline an illustration: its colors follow the theme and its ids stay apart from the others'."""
    svg = (HERE / "features" / f"{key}.svg").read_text()
    svg = re.sub(r'\b(id="|url\(#|href="#)', rf"\g<1>{key}-", svg)
    svg = re.sub(r">\s+<", "><", svg.strip())
    return svg.replace("<svg ", f'<svg class="art {key}-art" aria-hidden="true" ', 1)


def share_card(path, t):
    """The picture that chats and social sites show with a link. share.py draws it."""
    return f"""<meta property="og:image" content="{BASE}{asset(path)}">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta property="og:image:alt" content="{t["hero1"]} {t["hero2"]}">
<meta name="twitter:card" content="summary_large_image">"""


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


def download_name(item):
    return item.spec.filename("").replace("--", "-").replace("__", "_")


def downloads(t, packages):
    stores = release.published_stores()
    links = [
        f'<a class="primary" href="{url}">{label}</a>' for label, url in stores.items()
    ]
    if packages:
        links.append('<div class="packages">')
        for os_id, title, needs in [
            ("macos", "macOS", "minMac"),
            ("windows", "Windows", "minWindows"),
            ("linux", "Linux", "minLinux"),
        ]:
            main, more = [], []
            for arch in ("arm64", "x64") if os_id == "macos" else ("x64", "arm64"):
                cpu = "ARM64" if arch == "arm64" else "x64"
                if os_id == "macos":
                    cpu = "Apple silicon" if arch == "arm64" else "Intel"
                for item in packages:
                    if (item.spec.platform, item.spec.arch) != (os_id, arch):
                        continue
                    name = escape(download_name(item))
                    label = next(label for suffix, label in [
                        ("setup.exe", t["installer"]), ("portable.zip", t["portable"]),
                        (".dmg", "DMG"), (".app.zip", "ZIP"), (".deb", "DEB"),
                        (".AppImage", "AppImage"), (".tar.gz", "tar.gz"),
                    ] if name.endswith(suffix))
                    recommended = ""
                    if name.endswith(("setup.exe", ".dmg", ".AppImage")):
                        recommended = (
                            f' data-package="{os_id}-{arch}"'
                            f' data-description="{title} · {cpu} · {label}"'
                        )
                    (main if recommended else more).append(
                        f'<a download href="{LATEST}/{name}"{recommended}>'
                        f'<strong>{cpu}</strong> <span>{label}</span></a>'
                    )
            links.append(
                f'<article data-os="{os_id}"><h3>{title}</h3><p>{t[needs]}</p>{"".join(main)}'
                f'<details><summary>{t["moreFormats"]}</summary>{"".join(more)}</details>'
            )
            if os_id == "windows":
                links.append(f'<p>{t["unsigned"]}</p>')
            links.append("</article>")
        links.append(f'</div><a href="{LATEST}/SHA256SUMS-latest.txt">SHA-256</a>')
    return "".join(links) or f"<p>{t['soon']}</p>"


def hero_downloads(t, packages):
    source = f'<a href="{REPO}">{t["source"]} ↗</a>'
    if not packages:
        return f'<div class="actions"><a class="primary" href="#get">{t["get"]} ↓</a>{source}</div>'

    return (
        f'<div class="quick-download">'
        f'<a class="primary" id="recommended" href="#downloads" data-label="{t["get"]}">'
        f'<span aria-hidden="true">↓</span><span><strong>{t["chooseDesktop"]}</strong>'
        f'<small>Windows · macOS · Linux</small></span></a>'
        f'<p id="phone" hidden>{t["phone"]}</p>'
        f'<p id="unsigned" hidden>{t["unsigned"]}</p>'
        f'<div><a id="other-versions" href="#downloads" hidden>{t["formats"]}</a>{source}</div>'
        f'<p class="local">{t["onDevice"]}</p></div>'
    )


def keys(*names):
    """Draw a shortcut. MOD is ⌘ on a Mac and Ctrl elsewhere; the page shows both until it knows."""
    both = '<kbd class="mac">⌘</kbd><span class="either">/</span><kbd class="pc">Ctrl</kbd>'
    return '<span class="keys">' + "".join(
        both if name == "MOD" else f"<kbd>{name}</kbd>" for name in names
    ) + "</span>"


def pin_shortcut(text):
    """Leave only the visitor's variant of "⌘+T or Ctrl+T" in a sentence."""
    return re.sub(
        r"⌘\+T(.+?)Ctrl\+T",
        r'<span class="mac">⌘+T</span><span class="either">\1</span><span class="pc">Ctrl+T</span>',
        text,
        count=1,
    )


def content(lang, page, t, media, packages):
    if packages:
        t = {**t, "get": t["download"]}

    def table(rows):
        return (
            "<table>"
            + "".join(
                f'<tr><th scope="row">{keys(*names)}</th><td>{t[label]}</td></tr>'
                for *names, label in rows
            )
            + "</table>"
        )

    issues = f'<a href="{REPO}/issues">GitHub Issues ↗</a>'
    paths = '<table class="paths">' + "".join(
        f'<tr><th scope="row">{where}</th><td><code>{path}</code></td></tr>'
        for where, path in [
            (f'macOS<br><small>{t["direct"]}</small>', "~/Library/Application Support/dev.pinpaste.PinPaste/"),
            (
                f'macOS<br><small>{t["storeBuild"]}</small>',
                "~/Library/Containers/top.pinpaste.app/Data/Library/Application Support/",
            ),
            ("Windows", "%APPDATA%\\pinpaste\\PinPaste\\config\\"),
            ("Linux", "~/.config/pinpaste/"),
        ]
    ) + "</table>"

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
            ("Shift", "F3", "hide"),
            ("Shift", "F4", "escape"),
            ("Enter", "copy"),
            ("MOD", "S", "save"),
            ("Shift", "MOD", "S", "saveAs"),
            ("MOD", "T", "pinKey"),
            ("C", "color"),
            ("Esc", "cancel"),
        ]
    )
    if page == "support/":
        faq = "".join(
            f"""<details id="{k}"><summary>{t[k]}</summary><p>{t[k + 'Text']}</p></details>"""
            for k in ["mac", "windows", "linux", "prefs", "files", "ocr", "updates"]
        )
        return document(
            "support",
            [
                ("quick", f'<p>{t["start"]}</p>'),
                ("shortcuts", f'<p>{t["keyNote"]}</p>{hotkeys}'),
                ("guide", f'{faq}<details id="config"><summary>{t["config"]}</summary>{paths}</details>'),
                ("report", f'<p>{t["reportText"]}</p>{issues}'),
            ],
        )

    only = {"ocr": f'<span class="only">{t["macOnly"]}</span>'}
    cards = "".join(
        f'<article id="{key}"><h3>{media[key + "_icon"]}{t[key]}{only.get(key, "")}</h3>'
        f'<p>{t[key + "Text"]}</p>'
        f'{media[key]}</article>'
        for key in FEATURE_ICONS
    )
    return f"""<div class="hero"><div><div class="tag"><span>{t["builtWith"]} · {t["free"]} · <span>Apache-2.0</span></span></div>
    <h1><span>{t["hero1"]}</span> <span>{t["hero2"]}</span></h1>
    <p>{pin_shortcut(t["intro"])}</p>{hero_downloads(t, packages)}</div>
    {demo.stage(t)}</div>
    <div class="strip"><a href="#snip"><kbd>F1</kbd>{t["capture"]}</a>
    <a href="#pin"><kbd>F3</kbd>{t["paste"]}</a>
    <a href="/{lang}/support/#windows">{t["fnHint"]}</a></div>
    {demo.pins(t, lang)}
    <section id="features"><div id="screenshots"><h2>{t["gallery"]}</h2></div>
    <div class="cards">{cards}</div></section>
    <section id="shortcuts" class="pair"><div><h2>{t["shortcuts"]}</h2><p>{t["keyNote"]}</p></div>{hotkeys}</section>
    <section id="downloads"><div id="get"><h2>{t["get"]}</h2><p>{t["platform"]}</p>{downloads(t, packages)}
    <a href="/{lang}/support/">{t["guide"]} →</a></div>
    <details id="source"><summary>{t["build"]}</summary>
    <pre>git clone {REPO}.git
cd pinpaste
cargo build --release -p pinpaste

# macOS
just bundle release
open target/bundle.noindex/PinPaste.app</pre></details></section>"""


VERSION = release.read_workspace_version(ROOT)
# The first version that does what the texts say. Raise it with a text that older ones do not live up to.
DESCRIBED = "1.0.6"


def load_packages():
    manifest = os.environ.get("PINPASTE_SITE_MANIFEST")
    published = HERE / "published" / "build-manifest.json"
    if not (manifest or published.is_file()):
        return []
    version, packages = release.load_and_validate_manifest(
        Path(manifest) if manifest else published,
        expected_workspace_version=VERSION if manifest else None,
        verify_files=bool(manifest),
        require_signature=True,
        public_key_hex_path=ROOT / "crates/pinpaste-platform/src/update-public.hex",
    )
    if manifest and numbers(version) < numbers(DESCRIBED):
        raise ValueError(
            f"The pages describe PinPaste {DESCRIBED}, but the downloads are {version}. "
            f"Publish {DESCRIBED} before the site"
        )
    return packages


def numbers(version):
    return [int(part) for part in version.split(".")]


def main():
    texts = catalog()
    packages = load_packages()
    source = ROOT / "site"
    release.clean_os_junk(source)
    if OUT.exists():
        shutil.rmtree(OUT)
    (OUT / "static").mkdir(parents=True)
    for icon in ["favicon.ico", "icon.svg", "apple-touch-icon.png"]:
        shutil.copyfile(source / icon, OUT / icon)
    media = {}
    for key, name in FEATURE_ICONS.items():
        media[key] = illustration(key)
        media[key + "_icon"] = demo.app_icon(name)
    css, preload = stylesheet()
    js = asset(HERE / "choice.js")
    strip = (HERE / "strip.js").read_text().replace(
        "= {}",
        "= " + json.dumps(
            {
                tag: {"name": name, **{key: unescape(texts[code][key]) for key in ("pick", "go", "close")}}
                for code, (tag, name) in LANGS.items()
            },
            ensure_ascii=False,
            separators=(",", ":"),
        ),
        1,
    )
    recommend = asset(HERE / "recommend.js")
    cards = {
        code: share_card(path, texts[code])
        for code in LANGS
        if (path := HERE / "share" / f"{code}.jpg").is_file()
    }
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
                preload=preload,
                strip=strip,
                js=js,
                recommend=recommend,
                card=cards.get(code, ""),
                menu=menu,
                layout="doc" if page else "landing",
                body=content(code, page, t, media, packages),
                **t,
            )
            check_characters(html, code, url)
            (dest / "index.html").write_text(html)
    (OUT / "sitemap.xml").write_text(
        '<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">'
        + "".join(f"<url><loc>{url}</loc></url>" for url in urls)
        + "</urlset>"
    )
    (OUT / "robots.txt").write_text(
        f"User-agent: *\nAllow: /\nSitemap: {BASE}/sitemap.xml\n"
    )
    # Keep previously shared links working through static asset redirects.
    if packages:
        (OUT / "_redirects").write_text(
            "".join(f"/download/{name} {LATEST}/{name} 302\n"
                    for name in map(download_name, packages))
            + f"/download/SHA256SUMS.txt {LATEST}/SHA256SUMS-latest.txt 302\n"
        )
    (OUT / "_headers").write_text(
        "/static/*\n  Cache-Control: public, max-age=31536000, immutable\n"
    )
    (OUT / ".assetsignore").write_text(
        "**/.DS_Store\n**/._*\n**/Thumbs.db\n**/desktop.ini\n"
    )
    release.clean_os_junk(OUT)
    print(f"Built {len(urls)} pages in {len(LANGS)} languages")
    if not os.environ.get("PINPASTE_SITE_MANIFEST"):
        print("For a look only. Export PINPASTE_SITE_MANIFEST to deploy, see docs/RELEASE.md")


if __name__ == "__main__":
    main()
