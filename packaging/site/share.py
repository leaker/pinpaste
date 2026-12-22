#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.12"
# dependencies = ["playwright==1.65.1"]
# ///
"""Draw the pictures that chats show with a link to the site, and those of the READMEs.

    uv run --script packaging/site/share.py

It arranges the headline and the demonstration of each built home page in
dist/ and writes share/<language>.jpg. The demonstration alone, in English and
in Chinese, is share/readme-<language>.png. It uses the installed Google Chrome.
Rerun it after either changes, then build the site again.
"""

import functools
import json
import threading
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from playwright.sync_api import sync_playwright

HERE = Path(__file__).resolve().parent
OUT = HERE / "share"
STYLE = """
body { margin: 0; width: 1200px; height: 630px; overflow: hidden; background: #f4f8fe; }
.share { box-sizing: border-box; height: 100%; padding: 0 52px; display: grid;
  grid-template-columns: 1fr 620px; gap: 40px; align-items: center; }
.share .brand { font-size: 34px; gap: 14px; margin-bottom: 38px; }
.share .brand img { width: 54px; height: 54px; }
.share h1 { font-size: var(--size); line-height: 1.16; margin: 0;
  overflow-wrap: normal; word-break: auto-phrase; }
.share h1 span { display: block; }
.share .stage { max-width: none; }
"""
ARRANGE = """async () => {
  const card = document.createElement("div"), words = document.createElement("div");
  card.className = "share";
  const title = document.querySelector("h1");
  words.append(document.querySelector("header .brand"), title);
  card.append(words, document.querySelector(".stage"));
  document.body.replaceChildren(card);
  await document.fonts.ready;
  // The largest headline that keeps its words whole and takes at most five lines.
  for (let size = 62; size > 30; size--) {
    document.body.style.setProperty("--size", size + "px");
    if (title.scrollWidth <= title.clientWidth && title.clientHeight <= size * 1.16 * 5 + 1) return;
  }
  throw Error("The headline does not fit");
}"""


class Quiet(SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


def main():
    OUT.mkdir(exist_ok=True)
    handler = functools.partial(Quiet, directory=HERE.parents[1] / "dist")
    server = ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(channel="chrome")
        page = browser.new_page(
            viewport={"width": 1200, "height": 630}, color_scheme="light", reduced_motion="reduce"
        )
        for code in json.loads((HERE / "languages.json").read_text()):
            page.goto(f"http://127.0.0.1:{server.server_port}/{code}/")
            page.add_style_tag(content=STYLE)
            page.evaluate(ARRANGE)
            page.wait_for_load_state("networkidle")
            page.screenshot(path=OUT / f"{code}.jpg", type="jpeg", quality=86)
        page = browser.new_page(
            viewport={"width": 720, "height": 630},
            device_scale_factor=2,
            color_scheme="light",
            reduced_motion="reduce",
        )
        for code in ("en", "zh"):
            page.goto(f"http://127.0.0.1:{server.server_port}/{code}/")
            # Clear corners suit the light and the dark theme of GitHub.
            page.add_style_tag(content="html, body { background: none; margin: 0; }")
            page.evaluate(
                """async () => {
                  const stage = document.querySelector(".stage");
                  stage.style.maxWidth = "none";
                  document.body.replaceChildren(stage);
                  await document.fonts.ready;
                }"""
            )
            page.wait_for_load_state("networkidle")
            page.locator(".stage").screenshot(path=OUT / f"readme-{code}.png", omit_background=True)
        browser.close()
    server.shutdown()


if __name__ == "__main__":
    main()
