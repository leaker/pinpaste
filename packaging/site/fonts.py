#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12"
# dependencies = ["fonttools[woff]==4.69.1"]
# ///
"""Cut the site's fonts down to the characters its pages show.

    uv run --script packaging/site/fonts.py

Onest draws Latin and Cyrillic, JetBrains Mono draws code, and each Chinese,
Japanese and Korean translation has the Noto Sans made for it. The site has no
text input, so the translations tell which characters are needed. Rerun this
after a translation gains a character; render.py stops the build when one is
missing. It writes the fonts, fonts.css and characters.json to fonts/:

    <name>.woff2          the characters of that language's pages
    <name>-offer.woff2    what pages in other languages show in this one: its
                          name and the texts of the strip that offers it
"""

import json
import tempfile
import urllib.request
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from fontTools import subset
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer

HERE = Path(__file__).resolve().parent
OUT = HERE / "fonts"
SOURCE = "https://github.com/google/fonts/raw/a85815a42757630ce188fdad368c2dfc444d4773/ofl/"
ONEST = "onest/Onest%5Bwght%5D.ttf"
MONO = "jetbrainsmono/JetBrainsMono%5Bwght%5D.ttf"
# Onest has no arrows or Mac modifier keys.
SYMBOLS = "inter/Inter%5Bopsz%2Cwght%5D.ttf"
NOTO = {
    "zh": "notosanssc/NotoSansSC%5Bwght%5D.ttf",
    "zh-tw": "notosanstc/NotoSansTC%5Bwght%5D.ttf",
    "ja": "notosansjp/NotoSansJP%5Bwght%5D.ttf",
    "ko": "notosanskr/NotoSansKR%5Bwght%5D.ttf",
}
ASCII = {chr(c) for c in range(0x20, 0x7F)}
LATIN = ASCII | {chr(c) for c in range(0xA0, 0x180)} | set("–—‘’“”„…×")
CYRILLIC = {chr(c) for c in range(0x400, 0x460)} | {"№"}
# Chinese and Japanese give these a full-width shape of their own.
MARKS = set("—…‘’“”·")
OWN_MARKS = {"zh", "zh-tw", "ja"}
PUNCTUATION = {
    "zh": "，。、；：？！（）《》「」",
    "zh-tw": "，。、；：？！（）「」『』《》",
    "ja": "、。！？（）「」『』・ー",
    "ko": "",
}
WEIGHTS = (400, 760)


def download(name):
    with urllib.request.urlopen(SOURCE + name, timeout=120) as answer:
        return answer.read()


def write(source, characters, name):
    font = TTFont(source, recalcTimestamp=False)  # The same characters give the same file.
    has = {chr(c) for c in font.getBestCmap()}
    if lacking := {c for c in characters - has if c.isprintable()} - LATIN - CYRILLIC:
        raise SystemExit(f"{name} has no {' '.join(sorted(lacking))}")
    subsetter = subset.Subsetter(
        subset.Options(layout_features=["kern", "locl", "ccmp", "mark", "mkmk"], hinting=False)
    )
    subsetter.populate(text="".join(sorted(characters)))
    subsetter.subset(font)
    limits = {"wght": WEIGHTS}
    if any(axis.axisTag == "opsz" for axis in font["fvar"].axes):
        limits["opsz"] = 14
    font = instancer.instantiateVariableFont(font, limits)
    font.flavor = "woff2"
    font.save(OUT / f"{name}.woff2")
    print(f"{name}: {len(characters & has)} characters, {(OUT / f'{name}.woff2').stat().st_size / 1024:.0f} KB")
    return characters & has


def ranges(characters):
    runs = []
    for code in sorted(map(ord, characters)):
        if runs and code == runs[-1][1] + 1:
            runs[-1][1] = code
        else:
            runs.append([code, code])
    return ", ".join(f"U+{a:X}" if a == b else f"U+{a:X}-{b:X}" for a, b in runs)


def face(family, name, characters=None):
    only = f" unicode-range: {ranges(characters)};" if characters else ""
    return (
        f'@font-face {{ font-family: "{family}"; src: url("{name}.woff2") format("woff2"); '
        f"font-weight: {WEIGHTS[0]} {WEIGHTS[1]}; font-display: swap;{only} }}\n"
    )


def main():
    names = json.loads((HERE / "languages.json").read_text())
    texts = {
        code: json.loads((HERE / "locales" / f"{code}.json").read_text()) for code in names
    }
    OUT.mkdir(exist_ok=True)
    for old in OUT.glob("*.woff2"):
        old.unlink()
    sources = [ONEST, MONO, SYMBOLS, *NOTO.values()]
    with tempfile.TemporaryDirectory() as directory:
        files = {name: Path(directory) / f"{i}.ttf" for i, name in enumerate(sources)}
        with ThreadPoolExecutor() as pool:
            for path, data in zip(files.values(), pool.map(download, files)):
                path.write_bytes(data)
        has = {}
        css = "/* Written by fonts.py. */\n"
        for name, wanted in [("onest", LATIN), ("onest-cyrillic", CYRILLIC)]:
            has[name] = write(files[ONEST], wanted, name)
            css += face("Onest", name, has[name])
        has["symbols"] = write(files[SYMBOLS], set("⌘⇧→↓↗"), "symbols")
        css += face("Onest", "symbols", has["symbols"])
        has["mono"] = write(files[MONO], ASCII | {"×"}, "mono")
        css += face("JetBrains Mono", "mono")
        drawn = has["onest"] | has["onest-cyrillic"] | has["symbols"]
        for code, source in NOTO.items():
            text = texts[code]
            wanted = set("".join(text.values()) + names[code][1] + PUNCTUATION[code]) - drawn
            if code in OWN_MARKS:
                wanted |= MARKS
            offer = set(names[code][1] + text["pick"] + text["go"]) & wanted
            has[code] = write(files[source], wanted, f"noto-{code}")
            write(files[source], offer, f"noto-{code}-offer")
            css += face(f"Noto {code}", f"noto-{code}", has[code])
            # Of two rules that have a character, a browser takes the later one.
            css += face(f"Noto {code}", f"noto-{code}-offer", offer)
            if code in OWN_MARKS:
                css += face(f"Noto {code} marks", f"noto-{code}", MARKS)
    licences = "\n\n".join(
        download(f"{folder}/OFL.txt").decode().strip()
        for folder in dict.fromkeys(name.split("/")[0] for name in sources)
    )
    (OUT / "OFL.txt").write_text(licences + "\n")
    (OUT / "fonts.css").write_text(css)
    (OUT / "characters.json").write_text(
        json.dumps({k: "".join(sorted(v)) for k, v in has.items()}, ensure_ascii=False, indent=1) + "\n"
    )


if __name__ == "__main__":
    main()
