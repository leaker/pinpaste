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
