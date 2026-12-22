// Offer the page in the visitor's language in a strip above the header. Never
// redirect. Closing the strip or continuing is remembered in this browser only.
//
// This runs before the header is there, so the page is first drawn with the
// strip and does not move down later.
(() => {
  const TEXTS = {};
  const page = document.documentElement.lang;
  const address = (tag) => document.querySelector(`link[hreflang="${tag}"]`).href;
  const remember = (tag) => {
    const code = new URL(address(tag)).pathname.split("/")[1];
    document.cookie = `pinpaste_lang=${code}; Max-Age=31536000; Path=/; SameSite=Lax; Secure`;
  };
  if (/(?:^|;\s*)pinpaste_lang=/.test(document.cookie)) return;

  // Taiwan, Hong Kong and Macau write traditional characters.
  const translation = (tag) => {
    try {
      const { language, script } = new Intl.Locale(tag).maximize();
      return { zh: `zh-${script}`, pt: "pt-BR" }[language] ?? language;
    } catch {
      return undefined; // Not a language tag.
    }
  };
  const wanted = navigator.languages.map(translation).find((tag) => TEXTS[tag]) ?? "en";
  if (wanted === page) return;

  const make = (name, properties, ...children) => {
    const element = Object.assign(document.createElement(name), properties);
    element.append(...children);
    return element;
  };
  const { pick, go, close } = TEXTS[wanted];
  const options = Object.entries(TEXTS).map(([tag, { name }]) =>
    make("option", { value: tag, lang: tag, selected: tag === wanted }, name),
  );
  const choice = make("select", { id: "offer-language", autocomplete: "off" }, ...options);
  const form = make(
    "form",
    {},
    make("label", { htmlFor: choice.id }, pick),
    choice,
    make("button", { className: "go" }, go),
  );
  const shut = make("button", { type: "button", className: "close", ariaLabel: close });
  const strip = make("aside", { className: "offer", lang: wanted, ariaLabel: pick }, make("div", {}, form, shut));
  strip.firstChild.dataset.nosnippet = "";

  const stay = () => {
    remember(page);
    strip.remove();
  };
  shut.addEventListener("click", stay);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    if (choice.value === page) return stay();
    remember(choice.value);
    location.assign(new URL(address(choice.value)).pathname + location.hash);
  });
  // Going back can bring this page out of memory with the strip still on it.
  addEventListener("pageshow", (event) => {
    if (event.persisted && /(?:^|;\s*)pinpaste_lang=/.test(document.cookie)) strip.remove();
  });
  document.currentScript.after(strip);
})();
