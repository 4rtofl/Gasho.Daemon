// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Runs in every page of a reply, beside the browser's page.js (../browser/page.js) and in the same world of its own:
// how tall the page is, where it scrolls, what has the focus. In a card the page does not scroll: it is held where
// gasho-daemon needs it for the pictures, and what it would show by scrolling is told, for the app to move to.
(() => {
  if (globalThis.gashoHtml) return;
  const tell = (v) => globalThis.gashoTell?.(JSON.stringify({ html: v }));
  const outer = window === top;
  const root = () => document.documentElement;

  // --- What it asks to be made ready beforehand, which no request tells of ---
  const hints = new Set();
  const hint = (el) => {
    if (el.localName !== "link" || !/\b(dns-prefetch|preconnect)\b/i.test(el.getAttribute("rel") ?? "")) return;
    try {
      const { host, protocol } = new URL(el.getAttribute("href"), document.baseURI);
      if (!host || !/^(https?|wss?):$/.test(protocol) || host === location.host || hints.has(host)) return;
      hints.add(host);
      tell({ hint: host });
    } catch {}
  };
  new MutationObserver((seen) => {
    for (const m of seen) {
      if (m.type === "attributes") hint(m.target);
      for (const n of m.addedNodes) {
        if (n.nodeType !== 1) continue;
        hint(n);
        for (const l of n.getElementsByTagName("link")) hint(l);
      }
    }
  }).observe(document, { attributeFilter: ["rel", "href"], childList: true, subtree: true });

  if (!outer) return;

  // --- How tall it is ---
  // The document's own height, which is never less than the window's, tells nothing of a page that is shorter: then it
  // is the height of what is in it.
  const height = () => {
    const el = root();
    if (!el) return 0;
    if (el.scrollHeight > innerHeight) return el.scrollHeight;
    const own = Math.ceil(el.getBoundingClientRect().height);
    if (own >= 16) return Math.min(own, innerHeight);
    // All of it stands out of the flow.
    let low = own;
    for (const e of [...(document.body?.querySelectorAll("*") ?? [])].slice(0, 2000)) {
      low = Math.max(low, Math.ceil(e.getBoundingClientRect().bottom + scrollY));
    }
    return Math.min(low, innerHeight);
  };
  let told = -1;
  let due = 0;
  const measure = () => {
    due = 0;
    const h = height();
    if (h === told) return;
    told = h;
    tell({ height: h });
  };
  const later = () => {
    due ||= setTimeout(measure, 30);
  };
  const sizes = new ResizeObserver(later);
  new MutationObserver(() => {
    if (root()) sizes.observe(root());
    if (document.body) sizes.observe(document.body);
    later();
  }).observe(document, { attributes: true, characterData: true, childList: true, subtree: true });
  for (const e of ["DOMContentLoaded", "load", "resize", "transitionend"]) addEventListener(e, later);

  // --- Held in a card ---
  let held = null;
  const place = (r) => ({ x: r.x + scrollX, y: r.y + scrollY, width: r.width, height: r.height });
  const keep = () => {
    const y = scrollY;
    scrollTo({ left: 0, top: held, behavior: "instant" });
    return { y };
  };
  // What the page went to show: the part its address names, what has the focus, or the place it scrolled to.
  const shows = () => {
    const here = (el) => {
      const r = el?.getBoundingClientRect();
      return r && (r.width || r.height) && r.bottom > 0 && r.top < innerHeight ? place(r) : null;
    };
    const active = document.activeElement;
    return (active !== document.body && here(active)) || { x: 0, y: scrollY, width: innerWidth, height: Math.min(innerHeight, 200) };
  };
  // The keys that scroll a page: in a card they do not.
  let key = -Infinity;
  addEventListener(
    "keydown",
    (e) => {
      if (/^(Arrow|Page|Home$|End$| $)/.test(e.key)) key = e.timeStamp;
    },
    true,
  );
  addEventListener(
    "scroll",
    (e) => {
      if (e.target !== document || held === null || Math.abs(scrollY - held) < 1) return;
      const rect = shows();
      const { y } = keep();
      // Not when it is held as near as the page is tall.
      if (Math.abs(y - scrollY) >= 1 && performance.now() - key > 500) tell({ reveal: rect });
    },
    true,
  );
  const named = () => {
    const el = held === null ? null : document.querySelector(":target");
    if (!el) return;
    const rect = place(el.getBoundingClientRect());
    keep();
    tell({ reveal: rect });
  };
  addEventListener("hashchange", () => named());

  // --- What has the focus ---
  let said = "null";
  let drawn = false;
  const caret = (el) => {
    if (!el.isContentEditable) return null;
    const s = getSelection();
    return s?.rangeCount ? s.getRangeAt(0).getClientRects()[0] : null;
  };
  const editable = (el) =>
    el.isContentEditable ||
    (el.localName === "textarea" && !el.readOnly && !el.disabled) ||
    (el.localName === "input" && /^(text|search|url|tel|email|password|number)$/.test(el.type) && !el.readOnly && !el.disabled);
  const focus = () => {
    drawn = false;
    let el = document.hasFocus() ? document.activeElement : null;
    while (el?.shadowRoot?.activeElement) el = el.shadowRoot.activeElement;
    if (el === document.body || el === root()) el = null;
    const r = el && (caret(el) ?? el.getBoundingClientRect());
    // From the top of the page, and of what is seen: the place of the page decides which is told.
    const now = el ? { editable: !!editable(el), rect: place(r), seen: { x: r.x, y: r.y } } : null;
    const s = JSON.stringify(now && held !== null ? { ...now, seen: null } : now);
    if (s === said) return;
    said = s;
    tell({ focus: now });
  };
  const soon = () => {
    if (drawn) return;
    drawn = true;
    requestAnimationFrame(focus);
  };
  for (const e of ["focusin", "focusout", "input", "scroll", "resize"]) addEventListener(e, soon, { capture: true, passive: true });
  document.addEventListener("selectionchange", soon);

  const style = (name, value) => {
    const s = root()?.style;
    if (!s || s.getPropertyValue(name) === value) return;
    if (value) s.setProperty(name, value, "important");
    else s.removeProperty(name);
  };

  globalThis.gashoHtml = {
    // Holds the page at `y`, or lets it scroll (null). Where it is then.
    hold: (y) => {
      held = y;
      // Its own scrollbar takes no room in a card, and what would glide is there at once.
      style("scrollbar-width", y === null ? "" : "none");
      style("scroll-behavior", y === null ? "" : "auto");
      if (y !== null) keep();
      soon();
      return scrollY;
    },
    // Shows the part of the page that `name` names.
    named: (name) => {
      const el = document.getElementById(name) ?? document.getElementById(decodeURIComponent(name)) ?? document.getElementsByName(name)[0];
      if (!el) return;
      if (held === null) el.scrollIntoView();
      else tell({ reveal: place(el.getBoundingClientRect()) });
    },
    // The theme, for a page that reads it from its address.
    theme: (name) => {
      const others = location.hash.slice(1).split("&").filter((p) => p && !p.startsWith("theme="));
      location.replace(`#${[...others, `theme=${name}`].join("&")}`);
    },
    measure: () => {
      told = -1;
      measure();
    },
  };
  later();
})();
