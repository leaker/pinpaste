import { bindings, defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "pinpaste-site",
    compatibilityDate: "2026-12-01",
    workersDev: false,
    previewUrls: false,
    domains: ["pinpaste.top", "www.pinpaste.top"],
    entrypoint: "packaging/site/worker.js",
    env: { ASSETS: bindings.assets() },
    assets: {
      runWorkerFirst: ["/download/*", "/", "/privacy", "/privacy/", "/support", "/support/"],
      notFoundHandling: "none",
    },
  },
});
