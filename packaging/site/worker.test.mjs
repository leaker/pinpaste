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
        if (src.startsWith("/download/")) continue;
        assert.ok(fs.existsSync("dist" + src.split("#")[0]), src);
      }
    }
});

test("localized sections link correctly and feature cards use static illustrations and app icons", () => {
  for (const code of Object.keys(languages)) {
    const home = fs.readFileSync(`dist/${code}/index.html`, "utf8");
    assert.doesNotMatch(home, /<dialog|mac-snip-|mac-pins-/);
    const cards = [...home.matchAll(/<article id="(\w+)">(.*?)<\/article>/gs)];
    const icons = {
      snip: "crop",
      pin: "pin",
      mark: "step_number",
      blur: "mosaic",
    };
    assert.deepEqual(
      cards.map(([, key]) => key),
      Object.keys(icons),
    );
    for (const [, key, card] of cards) {
      assert.doesNotMatch(card, /<(?:a|button)\b/);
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
    const illustrations = [
      ...home.matchAll(/<article id="(\w+)">.*?<img src="([^"]+\.svg)"/g),
    ];
    assert.equal(illustrations.length, 4, code);
    for (const [, feature, src] of illustrations) {
      assert.ok(src.startsWith(`/static/${feature}.`), src);
    }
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
      const elements = { "#recommended": button, "#unsigned": warning, "#other-versions": other,
        [`[data-package="${key}"]`]: {href, dataset: {description}} };
      await showDownload({querySelector: id => elements[id]}, {
        platform: platform === "windows" ? "Windows" : platform,
        userAgentData: {getHighEntropyValues: async () => ({architecture: cpu})}
      });
      assert.equal(button.href, href);
      assert.equal(detail.textContent, description);
      assert.equal(warning.hidden, platform !== "windows");
      assert.equal(other.hidden, false);
    }
  }
});

import { checkRelease } from "./download.js";
import published from "./published/build-manifest.json" with { type: "json" };

test("permanent routes accept only complete stable releases", () => {
  const future = JSON.parse(JSON.stringify(published).replaceAll(published.version, "10.0.0"));
  assert.equal(checkRelease(future), "10.0.0");
  assert.throws(() => checkRelease({ ...future, version: "10.0.0-beta" }));
  assert.throws(() => checkRelease({ ...future, artifacts: future.artifacts.slice(1) }));
});

test("all download routes use verified metadata, including in an outage", async t => {
  const manifest = "packaging/site/published/build-manifest.json";
  const remote = t.mock.method(globalThis, "fetch", async url =>
    new Response(fs.readFileSync(manifest + (url.endsWith(".sig") ? ".sig" : ""))));
  const responses = new Map();
  globalThis.caches = { default: {
    match: async key => responses.get(key)?.clone(),
    put: async (key, response) => responses.set(key, response),
  }};
  t.after(() => { delete globalThis.caches; });
  const links = [...fs.readFileSync("dist/en/index.html", "utf8").matchAll(/href="(\/download\/[^"]+)"/g)];
  assert.equal(links.length, 15);
  const root = "https://github.com/leaker/pinpaste/releases/download/v" + published.version + "/";
  const expected = new Set([...published.artifacts.map(a => a.filename), "SHA256SUMS.txt"]);
  for (const [, path] of links) {
    const res = await worker.fetch(new Request(base + path + "?ref=test"), env);
    assert.equal(res.status, 302);
    assert.equal(res.headers.get("Cache-Control"), "no-store");
    const dest = res.headers.get("Location");
    assert.ok(dest.startsWith(root) && expected.delete(dest.slice(root.length)), dest);
  }
  assert.equal(expected.size, 0);
  assert.equal(remote.mock.callCount(), 2);
  assert.equal(responses.size, 1);
  responses.clear();
  remote.mock.mockImplementation(async () => new Response("invalid"));
  const req = new Request(base + "/download/PinPaste-macos-arm64.dmg", { method: "HEAD" });
  assert.equal((await worker.fetch(req, env)).headers.get("Location"), root + "PinPaste-" + published.version + "-macos-arm64.dmg");
  assert.equal(responses.size, 0);
  assert.equal((await worker.fetch(new Request(base + "/download/unknown"), env)).status, 404);
});
