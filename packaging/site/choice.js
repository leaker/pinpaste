(() => {
  const menu = document.querySelector("details.languages");
  const links = new Map(
    [...menu.querySelectorAll("a")].map((a) => [a.hreflang, a]),
  );
  const remember = (link) => {
    const id = link.pathname.split("/")[1];
    document.cookie =
      "pinpaste_lang=" +
      id +
      "; Max-Age=31536000; Path=/; SameSite=Lax; Secure";
  };
  for (const a of links.values())
    a.addEventListener("click", () => remember(a));
  document.addEventListener("click", (e) => {
    if (!menu.contains(e.target)) menu.open = false;
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && menu.open) {
      menu.open = false;
      menu.querySelector("summary").focus();
    }
  });
  const theme = document.querySelector("#theme");
  theme.onclick = () => {
    const root = document.documentElement;
    const dark = root.dataset.theme
      ? root.dataset.theme === "dark"
      : matchMedia("(prefers-color-scheme: dark)").matches;
    root.dataset.theme = dark ? "light" : "dark";
    try {
      localStorage.setItem("pinpaste-theme", root.dataset.theme);
    } catch {}
  };
  if (document.cookie.split(/;\s*/).some((c) => c.startsWith("pinpaste_lang=")))
    return;
  function resolve(tag) {
    try {
      const { language, script, region } = new Intl.Locale(tag);
      if (language === "zh")
        return script === "Hant" ||
          (!script && ["TW", "HK", "MO"].includes(region))
          ? "zh-Hant"
          : "zh-Hans";
      if (language === "pt") return "pt-BR";
      return links.has(language) ? language : undefined;
    } catch {
      return undefined;
    }
  }
  const target = navigator.languages.map(resolve).find(Boolean) || "en";
  const page = document.documentElement.lang;
  if (target === page) return;
  const link = links.get(target).cloneNode(false);
  link.textContent = link.dataset.view;
  link.onclick = () => remember(link);
  const bar = document.createElement("aside");
  bar.lang = target;
  bar.dataset.nosnippet = "";
  const close = document.createElement("button");
  close.textContent = "×";
  close.setAttribute("aria-label", link.dataset.close);
  close.onclick = () => {
    remember(links.get(page));
    bar.remove();
  };
  bar.append(link, close);
  document.body.append(bar);
})();
