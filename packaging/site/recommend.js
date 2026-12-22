// Use explicit architecture hints first. MacIntel alone is not proof of Intel.
export async function recommendedPackage(nav) {
  const hints = nav.userAgentData;
  const platform = hints?.platform || nav.platform || "";
  const ua = nav.userAgent || "";
  if (hints?.mobile || /Android|iPhone|iPad|iPod|CrOS|Windows Phone/i.test(platform + " " + ua)
      || (/Mac/.test(platform) && nav.maxTouchPoints > 1)) return null;

  const os = /^Mac/i.test(platform) ? "macos"
    : /^Win/i.test(platform) ? "windows"
    : /^Linux/i.test(platform) ? "linux" : null;
  if (!os) return null;

  let architecture, bitness;
  try {
    if (hints?.getHighEntropyValues) {
      ({ architecture, bitness } = await hints.getHighEntropyValues(["architecture", "bitness"]));
    }
  } catch {
    // Browsers can withhold architecture hints.
  }
  if (bitness === "32" || /armv[67]|i[3-6]86|riscv|ppc|s390/i.test(platform)) return null;
  if (/^(arm|arm64|aarch64)$/i.test(architecture)) return os + "-arm64";
  if (/^(x86|x86_64|x64)$/i.test(architecture)) return os + "-x64";
  if (architecture) return null;
  if (/aarch64|arm64/i.test(platform + " " + ua)) return os + "-arm64";
  return os === "macos" ? "macos-arm64" : os + "-x64";
}

export async function showDownload(root, nav) {
  const button = root.querySelector("#recommended");
  if (!button) return;
  const key = await recommendedPackage(nav);
  if (!key) {
    // Nothing here installs on a phone or tablet.
    if (nav.userAgentData?.mobile || nav.maxTouchPoints > 1) root.querySelector("#phone").hidden = false;
    return;
  }
  const file = root.querySelector('[data-package="' + key + '"]');
  if (!file) return;
  button.href = file.href;
  button.download = "";
  button.querySelector("strong").textContent = button.dataset.label;
  button.querySelector("small").textContent = file.dataset.description;
  file.classList.add("fits");
  const system = file.closest("article");
  system.parentElement.prepend(system);
  root.querySelector("#other-versions").hidden = false;
  root.querySelector("#unsigned").hidden = !key.startsWith("windows-");
}
