"""Exercise real navigation GETs after deploying a localized build."""

import subprocess
from concurrent.futures import ThreadPoolExecutor
import re
from render import BASE, LANGS, PAGES, OUT


def get(path, lang="", cookie=""):
    args = [
        "curl",
        "-sS",
        "--max-time",
        "15",
        "--retry",
        "1",
        "-D",
        "-",
        "-H",
        "Sec-Fetch-Mode: navigate",
        "-H",
        "Sec-Fetch-Dest: document",
        "-H",
        "Accept: text/html",
        "-H",
        "Accept-Language: " + lang,
        "-H",
        "Cookie: " + cookie,
        BASE + path,
    ]
    headers, body = subprocess.check_output(args).split(b"\r\n\r\n", 1)
    return headers.decode().lower(), body


def verify(path):
    ref = (
        OUT
        / (path.lstrip("/") if path.split("/")[1] in LANGS else "en" + path)
        / "index.html"
    ).read_bytes()
    baseline = None
    for lang in ["", "en-US", "zh-TW", "ko"]:
        headers, body = get(
            path, lang, "pinpaste_lang=fr" if lang == "ko" and path != "/" else ""
        )
        if baseline is None:
            baseline = body
        assert body == baseline, (path, lang, "navigation responses differ")
        # Cloudflare may append its own Web Analytics tag on browser navigations.
        clean = re.sub(
            rb'<script type="module" src="https://static[.]cloudflareinsights[.]com/beacon[.]min[.]js/[^>]+></script>\n',
            b"",
            body,
        )
        assert " 200" in headers and clean == ref, (
            path,
            lang,
            headers[:100],
            len(body),
            len(ref),
        )


if __name__ == "__main__":
    paths = [
        "/" + prefix + p
        for p in PAGES
        for prefix in [""] + [lang + "/" for lang in LANGS]
    ]
    with ThreadPoolExecutor(max_workers=6) as pool:
        list(pool.map(verify, paths))
    h, _ = get("/", "ko", "pinpaste_lang=ja")
    assert all(
        s in h
        for s in [
            " 302",
            "location: " + BASE + "/ja/",
            "private, no-store",
            "vary: cookie",
        ]
    ), h
    assert " 404" in get("/.DS_Store")[0]
    print(
        len(paths),
        "routes × 4 language headers match local HTML. Cookie redirect and junk 404 verified.",
    )
