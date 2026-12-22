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
  // Rest the drawings that are out of sight.
  const sight = new IntersectionObserver((changes) => {
    for (const { target, isIntersecting } of changes)
      target.classList.toggle("off", !isIntersecting);
  });
  for (const drawing of document.querySelectorAll(".desk, .fig"))
    sight.observe(drawing);
  // A link to one answer opens it.
  const answer = () => {
    const target = document.getElementById(location.hash.slice(1));
    if (target?.matches("main details")) target.open = true;
  };
  addEventListener("hashchange", answer);
  answer();
})();
