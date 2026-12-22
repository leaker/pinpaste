import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import worker from "./worker.js";
import languages from "./languages.json" with { type: "json" };
const base = "https://pinpaste.top";
const env = {
  ASSETS: {
    fetch(req) {
      const url = new URL(req.url);
      assert.equal(req.headers.get("Accept-Language"), null);
      assert.equal(req.headers.get("Cookie"), null);
      assert.equal(url.search, "");
      return new Response(url.pathname);
    },
  },
};
test("English aliases ignore visitor headers, except explicit root preference", async () => {
  for (const path of ["/", "/support", "/support/", "/privacy/", "/privacy"]) {
    for (const lang of ["", "zh-TW", "ko", "en-US"]) {
      const res = await worker.fetch(
        new Request(base + path + "?lang=ja", {
          headers: {
            "Accept-Language": lang,
            Cookie: path === "/" ? "pinpaste_lang=bad" : "pinpaste_lang=fr",
          },
        }),
        env,
      );
      assert.equal(res.status, 200);
      assert.match(
        res.headers.get("Cache-Control"),
        /max-age=0, must-revalidate/,
      );
      assert.equal(await res.text(), "/en" + path.replace(/\/?$/, "/"));
    }
  }
  const res = await worker.fetch(
    new Request(base + "/?ref=test", {
      headers: { Cookie: "a=b; pinpaste_lang=zh-tw" },
    }),
    env,
  );
  assert.equal(res.status, 302);
  assert.equal(res.headers.get("Location"), base + "/zh-tw/?ref=test");
  assert.equal(res.headers.get("Vary"), "Cookie");
  assert.equal(res.headers.get("Cache-Control"), "private, no-store");
});
test("all published pages link back to every translation and have canonical URLs", () => {
  const sitemap = fs.readFileSync("dist/sitemap.xml", "utf8");
  assert.equal(
    sitemap.match(/<loc>/g).length,
    Object.keys(languages).length * 3,
  );
  for (const path of ["", "support/", "privacy/"])
    for (const [code, [tag]] of Object.entries(languages)) {
      const url = base + "/" + code + "/" + path;
      const html = fs.readFileSync(
        "dist/" + code + "/" + path + "index.html",
        "utf8",
      );
      assert.ok(html.includes('<html lang="' + tag + '">'));
      assert.ok(html.includes('rel="canonical" href="' + url + '"'));
      assert.ok(
        html.includes(
          'hreflang="x-default" href="' + base + "/en/" + path + '"',
        ),
      );
      assert.ok(sitemap.includes("<loc>" + url + "</loc>"));
      for (const [peer, [lang]] of Object.entries(languages)) {
        assert.ok(
          html.includes(
            'rel="alternate" hreflang="' +
              lang +
              '" href="' +
              base +
              "/" +
              peer +
              "/" +
              path +
              '"',
          ),
        );
        assert.ok(
          html.includes(
            'href="/' + peer + "/" + path + '" hreflang="' + lang + '"',
          ),
        );
      }
      for (const [, src] of html.matchAll(/(?:src|href)="(\/[^"]*)"/g)) {
        assert.ok(fs.existsSync("dist" + src.split("#")[0]), src);
      }
    }
});

test("localized sections link correctly and feature cards use inline illustrations and app icons", () => {
  for (const code of Object.keys(languages)) {
    const home = fs.readFileSync(`dist/${code}/index.html`, "utf8");
    assert.doesNotMatch(home, /<dialog|mac-snip-|mac-pins-/);
    const cards = [...home.matchAll(/<article id="(\w+)">(.*?)<\/article>/gs)];
    const icons = { snip: "crop", mark: "step_number", blur: "mosaic" };
    assert.deepEqual(
      cards.map(([, key]) => key),
      [...Object.keys(icons), "ocr"],
    );
    for (const [, key, card] of cards) {
      assert.doesNotMatch(card, /<(?:a|button)\b/);
      if (key === "ocr") continue; // The app keeps this icon in its source.
      const svg = fs.readFileSync(
        `crates/pinpaste-ui/src/icons/${icons[key]}.svg`,
        "utf8",
      );
      assert.ok(
        card.includes(
          svg
            .replaceAll("#FFFFFF", "currentColor")
            .replace("<svg ", '<svg aria-hidden="true" '),
        ),
      );
    }
    // Inline, so the drawings follow the theme.
    for (const [, key, card] of cards) assert.ok(card.includes(`<svg class="art ${key}-art"`), code + key);
    for (const page of ["", "support/", "privacy/"]) {
      const html = fs.readFileSync(`dist/${code}/${page}index.html`, "utf8");
      const ids = [...html.matchAll(/\sid="([^"]+)"/g)].map(
        (match) => match[1],
      );
      assert.equal(new Set(ids).size, ids.length, code + page);
      for (const [, path, anchor] of html.matchAll(
        /href="([^"#]*)#([^"]+)"/g,
      )) {
        const target = path
          ? fs.readFileSync(`dist${path}index.html`, "utf8")
          : html;
        assert.ok(
          target.includes(`id="${anchor}"`),
          code + page + "#" + anchor,
        );
      }
    }
  }
});

import { recommendedPackage, showDownload } from "./recommend.js";

test("desktop recommendations prefer reported CPU over compatibility platform", async () => {
  for (const [platform, architecture, expected] of [
    ["Windows", "arm", "windows-arm64"], ["Windows", "x86", "windows-x64"],
    ["macOS", "arm", "macos-arm64"], ["macOS", "x86", "macos-x64"],
    ["Linux", "arm", "linux-arm64"], ["Linux", "x86", "linux-x64"],
    ["Windows", "other", null],
  ]) {
    const userAgentData = { platform, getHighEntropyValues: async () => ({ architecture, bitness: "64" }) };
    assert.equal(await recommendedPackage({ platform: "MacIntel", userAgentData }), expected);
  }
  for (const [nav, result] of [
    [{ platform: "MacIntel" }, "macos-arm64"],
    [{ platform: "Win32", userAgentData: { getHighEntropyValues: async () => { throw Error(); } } }, "windows-x64"],
    [{ platform: "Linux aarch64" }, "linux-arm64"],
    [{ platform: "Linux x86_64" }, "linux-x64"],
    [{ platform: "Linux armv7l" }, null],
    [{ platform: "Linux aarch64", userAgent: "Android" }, null],
    [{ platform: "MacIntel", maxTouchPoints: 5 }, null],
    [{ platform: "iPhone" }, null],
    [{ platform: "Linux x86_64", userAgent: "CrOS" }, null],
    [{ platform: "Win32", userAgentData: { getHighEntropyValues: async () => ({bitness:"32"}) } }, null],
    [{}, null],
  ]) assert.equal(await recommendedPackage(nav), result);
});

test("one primary button links directly to the matching signed-manifest package", async () => {
  for (const code of Object.keys(languages)) {
    const html = fs.readFileSync(`dist/${code}/index.html`, "utf8");
    const links = [...html.matchAll(/href="([^"]+)" data-package="([^"]+)" data-description="([^"]+)"/g)];
    assert.equal(links.length, 6);
    for (const [, href, key, description] of links) {
      const [platform, cpu] = key.split("-");
      const label = {}, detail = {}, warning = {}, other = { hidden: true };
      const button = { dataset: { label: "Download" }, querySelector: tag => tag === "strong" ? label : detail };
      const marks = [], order = [];
      const card = { parentElement: { prepend: item => order.push(item) } };
      const elements = { "#recommended": button, "#unsigned": warning, "#other-versions": other,
        [`[data-package="${key}"]`]: {
          href, dataset: {description}, classList: {add: mark => marks.push(mark)}, closest: () => card } };
      await showDownload({querySelector: id => elements[id]}, {
        platform: platform === "windows" ? "Windows" : platform,
        userAgentData: {getHighEntropyValues: async () => ({architecture: cpu})}
      });
      assert.equal(button.href, href);
      assert.equal(detail.textContent, description);
      assert.equal(warning.hidden, platform !== "windows");
      assert.equal(other.hidden, false);
      assert.deepEqual(marks, ["fits"]);
      assert.deepEqual(order, [card]);
    }
  }
});

test("phones are told to download on a computer, unknown desktops keep the list", async () => {
  for (const [nav, hidden] of [
    [{ platform: "iPhone", maxTouchPoints: 5 }, false],
    [{ platform: "MacIntel", maxTouchPoints: 5 }, false],
    [{ platform: "Linux armv8l", userAgentData: { mobile: true } }, false],
    [{ platform: "FreeBSD amd64", maxTouchPoints: 0 }, true],
  ]) {
    const phone = { hidden: true };
    const elements = { "#recommended": {}, "#phone": phone };
    await showDownload({ querySelector: id => elements[id] }, nav);
    assert.equal(phone.hidden, hidden, nav.platform);
  }
});

test("every language is offered in its own words, before the header", () => {
  const html = fs.readFileSync("dist/en/index.html", "utf8");
  const strip = html.indexOf("const TEXTS = ");
  assert.ok(strip > html.indexOf("<body") && strip < html.indexOf("<header"));
  const texts = JSON.parse(html.slice(strip).match(/const TEXTS = (\{.*\});/)[1]);
  assert.deepEqual(Object.keys(texts), Object.values(languages).map(([tag]) => tag));
  for (const [tag, words] of Object.entries(texts))
    for (const key of ["name", "pick", "go", "close"]) assert.ok(words[key], tag + key);
});

test("the home page shows a pin at work and a picture for shared links", () => {
  for (const code of Object.keys(languages)) {
    const html = fs.readFileSync(`dist/${code}/index.html`, "utf8");
    assert.equal(html.match(/<div class="stage" aria-hidden="true">/g).length, 1, code);
    assert.equal(html.match(/<div class="fig" aria-hidden="true">/g).length, 3, code);
    assert.match(html, /<section id="pin"><h2>/);
    for (const page of ["", "support/", "privacy/"]) {
      const head = fs.readFileSync(`dist/${code}/${page}index.html`, "utf8");
      const [, picture] = head.match(/property="og:image" content="https:\/\/pinpaste\.top(\/[^"]+)"/);
      assert.ok(fs.statSync("dist" + picture).size < 300_000, code);
      assert.ok(head.includes(`property="og:url" content="${base}/${code}/${page}"`));
    }
  }
});

test("shortcuts name the modifier of each system", () => {
  for (const code of Object.keys(languages)) {
    const html = fs.readFileSync(`dist/${code}/index.html`, "utf8");
    assert.doesNotMatch(html, /\bMOD\b/);
    for (const name of ["mac", "either", "pc"]) assert.ok(html.includes(`class="${name}"`), code + name);
  }
});

test("direct GitHub Latest links and static redirects cover all packages", () => {
  const root = "https://github.com/leaker/pinpaste/releases/latest/download/";
  const redirects = fs.readFileSync("dist/_redirects", "utf8").trim().split("\n");
  assert.equal(redirects.length, 15);
  const targets = new Set();
  for (const line of redirects) {
    const [path, url, status] = line.split(" ");
    assert.equal(status, "302");
    assert.ok(path.startsWith("/download/"));
    assert.equal(url, root + path.slice(10).replace("SHA256SUMS.txt", "SHA256SUMS-latest.txt"));
    targets.add(url);
  }
  assert.equal(targets.size, 15);
  for (const code of Object.keys(languages)) {
    const html = fs.readFileSync(`dist/${code}/index.html`, "utf8");
    assert.ok(!html.includes('href="/download/'));
    const urls = [...html.matchAll(/href="([^"]+)"/g)].map(m => m[1]);
    assert.deepEqual(new Set(urls.filter(url => url.startsWith(root))), targets);
  }
});
