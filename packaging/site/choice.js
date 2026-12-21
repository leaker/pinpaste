(() => {
  const preview = document.querySelector("#features dialog");
  if (preview?.showModal) {
    for (const link of document.querySelectorAll(".cards a")) {
      const button = document.createElement("button");
      button.type = "button";
      button.setAttribute("aria-haspopup", "dialog");
      button.append(...link.childNodes);
      link.replaceWith(button);
      button.onclick = () => {
        preview.querySelector("strong").textContent = button.textContent;
        preview.querySelector("img")?.remove();
        const full = new Image(1290, 850);
        full.alt = button.textContent;
        full.src = link.href;
        preview.append(full);
        preview.showModal();
      };
    }
    preview.onclick = (event) => {
      if (event.target === preview) preview.close();
    };
  }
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
  const trigger = menu.querySelector("summary");
  const options = [...links.values()];
  const current = menu.querySelector('[aria-current="true"]');
  const reveal = (link) => {
    const panel = link.parentElement;
    panel.scrollTop =
      link.offsetTop - (panel.clientHeight - link.offsetHeight) / 2;
  };
  menu.addEventListener("toggle", () => {
    if (menu.open && !options.includes(document.activeElement)) reveal(current);
  });
  menu.addEventListener("keydown", (e) => {
    if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
    const i = options.indexOf(document.activeElement);
    let next;
    switch (e.key) {
      case "ArrowDown":
        next = i < 0 ? current : options[(i + 1) % options.length];
        break;
      case "ArrowUp":
        next =
          i < 0 ? current : options[(i + options.length - 1) % options.length];
        break;
      case "Home":
        next = options[0];
        break;
      case "End":
        next = options.at(-1);
        break;
      default:
        return;
    }
    e.preventDefault();
    menu.open = true;
    next.focus({ preventScroll: true });
    reveal(next);
  });
  document.addEventListener("focusin", (e) => {
    if (!menu.contains(e.target)) menu.open = false;
  });
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && menu.open) {
      menu.open = false;
      trigger.focus();
    }
  });
  const theme = document.querySelector("#theme");
  theme.hidden = false;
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
  link.removeAttribute("aria-current");
  link.textContent = link.dataset.view;
  link.onclick = () => remember(link);
  const bar = document.createElement("aside");
  bar.lang = target;
  bar.dataset.nosnippet = "";
  const close = document.createElement("button");
  close.type = "button";
  close.setAttribute("aria-label", link.dataset.close);
  close.onclick = () => {
    remember(links.get(page));
    bar.remove();
  };
  bar.append(link, close);
  document.querySelector("header").before(bar);
})();
