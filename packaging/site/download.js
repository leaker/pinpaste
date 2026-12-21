import fallback from "./published/build-manifest.json" with { type: "json" };

const releases = "https://github.com/leaker/pinpaste/releases";
const publicKey = "d66a46e2d6df4da5f0d364fa84de0ee4e2acea7a62d29e068b8dbc825031e43d";
const routes = new Map(fallback.artifacts.map(({ filename }) => [
  "/download/" + filename.replace(fallback.version + (filename.endsWith(".deb") ? "_" : "-"), ""),
  filename,
]));
routes.set("/download/SHA256SUMS.txt", "SHA256SUMS.txt");

// Never use a URL or filename from an incoming request or a remote manifest.
export function checkRelease({ name, version, artifacts }) {
  if (name !== "PinPaste" || !/^\d+\.\d+\.\d+$/.test(version) ||
      version.localeCompare(fallback.version, "en", { numeric: true }) < 0 ||
      !fallback.artifacts.every(({ filename }) =>
        artifacts.some(a => a.filename === filename.replace(fallback.version, version)
          && a.size_bytes > 0 && /^[a-f0-9]{64}$/.test(a.sha256)))) {
    throw new Error("Incomplete or invalid release");
  }
  return version;
}

async function latestVersion() {
  const signal = AbortSignal.timeout(5000);
  const [data, signature] = await Promise.all(["", ".sig"].map(async ext => {
    const res = await fetch(releases + "/latest/download/build-manifest.json" + ext, {
      signal, redirect: "follow", headers: { "User-Agent": "PinPaste-site" },
    });
    if (!res.ok) throw new Error("Manifest HTTP " + res.status);
    return res.arrayBuffer();
  }));
  const key = await crypto.subtle.importKey("raw",
    Uint8Array.from(publicKey.match(/../g), b => parseInt(b, 16)), "Ed25519", false, ["verify"]);
  if (!await crypto.subtle.verify("Ed25519", key, signature, data)) {
    throw new Error("Invalid release signature");
  }
  return checkRelease(JSON.parse(new TextDecoder().decode(data)));
}

// Cache only the verified version in each edge location. On a GitHub outage,
// reuse the last good selection for up to a day, then the bundled release.
async function resolveVersion(cache) {
  const key = "https://pinpaste.top/.release-cache/" + fallback.version;
  let prior;
  try {
    prior = await (await cache?.match(key))?.json();
  } catch {
    // A cache miss or outage must not prevent a new release check.
  }
  if (prior && Date.now() - prior.checked < 300000) return prior.version;
  let version;
  try {
    version = await latestVersion();
  } catch (error) {
    console.warn("Using verified download fallback", error.message);
    return prior?.version ?? fallback.version;
  }
  try {
    await cache?.put(key, Response.json({ version, checked: Date.now() }, {
      headers: { "Cache-Control": "public, max-age=86400" },
    }));
  } catch {
    // A valid download is still usable if the edge cache cannot store it.
  }
  return version;
}

export async function download(request) {
  const file = routes.get(new URL(request.url).pathname);
  if (!file) return new Response("404", { status: 404 });
  if (!["GET", "HEAD"].includes(request.method)) return new Response(null, { status: 405 });
  const version = await resolveVersion(globalThis.caches?.default);
  const target = file.replace(fallback.version, version);
  return new Response(null, { status: 302, headers: {
    Location: releases + "/download/v" + version + "/" + target,
    "Cache-Control": "no-store",
  }});
}
