"""The drawn demonstrations on the landing page. demo.css places and moves them.

Every measure is in em, so a drawing scales with its frame. The base styles show
the finished picture, which is what a visitor who prefers less motion gets.
"""

import re
from pathlib import Path

ICONS = Path(__file__).resolve().parents[2] / "crates/pinpaste-ui/src"
TOOLS = (
    "Select Rect Ellipse Arrow Polyline Brush Highlighter Mosaic Text Spotlight StepNumber Eraser"
    " | Undo Redo | Ocr Save SaveAs Pin Cancel Check"
)
POINTER = (
    '<svg class="ptr" viewBox="0 0 27 30"><path d="M2 2v22l6-5.4 4 9 4.6-2-4-8.8 8.4-.6z"/></svg>'
)


def app_icon(name):
    """An icon as the app draws it, in the color of the text around it."""
    source = (ICONS / "icons.rs").read_text()
    match = re.search(
        rf'Self::{name} => (?:br##"(<svg.*?</svg>)"##|include_bytes!\("([^"]+)"\)),', source
    )
    svg = match[1] or (ICONS / match[2]).read_text()
    return svg.replace("#FFFFFF", "currentColor").replace("<svg ", '<svg aria-hidden="true" ', 1)


def toolbar():
    kinds = {"Pin": ' class="p"', "Cancel": ' class="x"', "Check": ' class="ok"'}
    return "".join(
        "<hr>" if name == "|" else f"<span{kinds.get(name, '')}>{app_icon(name)}</span>"
        for name in TOOLS.split()
    )


def stage(t):
    """Capture the address in an email, pin it, switch to the form and copy it from the pin."""
    address = [t[key] for key in ("demoName", "demoPhone", "demoStreet", "demoCity")]
    card = '<div class="addr">' + "".join(f"<span>{line}</span>" for line in address) + "</div>"
    lights = "<i></i><i></i><i></i>"
    handles = "".join(
        f'<i style="left:{x}%;top:{y}%"></i>'
        for y in (0, 50, 100)
        for x in (0, 50, 100)
        if (x, y) != (50, 50)
    )
    fields = "".join(
        f'<div><small>{t[label]}</small><span class="box {box}">{body}</span></div>'
        for label, box, body in [
            ("fieldName", "f1", f'<span class="t1">{address[0]}</span>'),
            ("fieldPhone", "f2", f'<span class="t2">{address[1]}</span>'),
            (
                "fieldAddress",
                "tall f3",
                f'<span class="t3">{address[2]}</span><span class="t4">{address[3]}</span>',
            ),
        ]
    )
    return f"""<div class="stage" aria-hidden="true"><div class="desk"><div class="scene">
<div class="win mail"><div class="title">{lights}<b>{t["demoInbox"]}</b></div>
<div class="from"><i><span>{t["demoName"][0]}</span></i><div><b>{t["demoSubject"]}</b><small>{t["demoName"]}</small></div></div>
<div class="line">{t["demoText"]}</div>{card}<div class="line bye">{t["demoThanks"]}</div></div>
<div class="win form"><div class="title">{lights}<b>{t["demoForm"]}</b></div>
<div class="fields"><strong>{t["demoForm"]}</strong>{fields}<span class="next">{t["demoNext"]}</span></div></div>
<div class="shot">{card}</div><div class="sel"><em>500 × 264</em>{handles}</div>
<div class="bar">{toolbar()}</div>{POINTER}</div>
<div class="hud"><span><kbd class="k1">F1</kbd><small>{t["demoSnip"]}</small></span>
<span><kbd class="k2 mac">⌘</kbd><kbd class="k2 pc">Ctrl</kbd><kbd class="k2">T</kbd><small>{t["demoPin"]}</small></span></div>
</div></div>"""


def pins(t, lang):
    page = (
        '<div class="ui {}"><div class="pic"></div>'
        f'<b>{t["demoEvent"]}</b><small>{t["demoDate"]}</small><u>{t["demoBook"]}</u></div>'
    )
    compare = f'{page.format("built")}{page.format("design")}<div class="tap"><kbd>-</kbd></div>'
    notes = (
        f'<div class="note"><span>{t["demoCode"]}</span><span>{t["demoPlace"]}</span></div>'
        '<div class="swatch"><i></i><span>#007ACC</span><small>rgb(0, 122, 204)</small></div>'
    )
    through = (
        f'<div class="pane"><i></i><i></i><i></i><u>{t["demoSubmit"]}</u></div>'
        f'<div class="ghost"></div>{POINTER}'
    )
    items = "".join(
        f'<div class="use {name}"><div class="fig" aria-hidden="true"><div>{drawing}</div></div>'
        f'<div><h3>{t[title]}</h3><p>{re.sub("`(.)`", r"<kbd>\1</kbd>", t[title + "Text"])}</p></div></div>'
        for name, title, drawing in [
            ("cmp", "compare", compare),
            ("txt", "pinAny", notes),
            ("thru", "through", through),
        ]
    )
    return f"""<section id="pin"><h2>{t["pins"]}</h2><div class="pins">{items}</div>
<p class="fine"><a href="/{lang}/support/#linux">{t["linuxPins"]}</a> {t["drawn"]}</p></section>"""
