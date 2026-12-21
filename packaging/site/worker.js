import { download } from "./download.js";
import languages from "./languages.json" with { type: "json" };

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (url.pathname.startsWith("/download/")) return download(request);
    if (!/^\/(?:privacy\/?|support\/?)?$/.test(url.pathname)) {
      const asset = await env.ASSETS.fetch(request);
      return asset.status === 404
        ? new Response("404", {
            status: 404,
            headers: { "Cache-Control": "no-store" },
          })
        : asset;
    }
    const picked = request.headers
      .get("Cookie")
      ?.match(/(?:^|;\s*)pinpaste_lang=([a-z-]+)(?:;|$)/)?.[1];
    if (
      url.pathname === "/" &&
      picked &&
      picked !== "en" &&
      Object.hasOwn(languages, picked)
    ) {
      url.pathname = "/" + picked + "/";
      return new Response(null, {
        status: 302,
        headers: {
          Location: url.href,
          "Cache-Control": "private, no-store",
          Vary: "Cookie",
        },
      });
    }
    // Fetch the same English static object regardless of cookies, query or locale.
    const path = "/en" + url.pathname.replace(/\/?$/, "/");
    const asset = await env.ASSETS.fetch(
      new Request(new URL(path, url), { method: request.method }),
    );
    const result = new Response(asset.body, asset);
    result.headers.set(
      "Cache-Control",
      asset.ok ? "public, max-age=0, must-revalidate" : "no-store",
    );
    return result;
  },
};
