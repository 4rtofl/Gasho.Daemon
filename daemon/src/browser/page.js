// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Runs in every page, in a world of its own (Page.addScriptToEvaluateOnNewDocument with worldName): the page sees none
// of it and cannot change it. page.rs calls `gasho`, and hears what `gashoTell` (there in this world alone) is given.
// The page's elements are read, and nothing of a field's value leaves but what the person selected in one (never in a
// password's).
(() => {
  const FIELDS = "input:not([type=button i]):not([type=submit i]):not([type=reset i]), textarea, select, [contenteditable]";
  const clip = (s, n) => (s.length > n ? s.slice(0, n) : s);

  // The rectangle of `el` in the coordinates of the outermost document: with the place of each iframe around it.
  const rectOf = (el, r = el.getBoundingClientRect()) => {
    let { x, y } = r;
    for (let w = el.ownerDocument.defaultView; w && w !== top; w = w.parent) {
      let f = null;
      try {
        f = w.frameElement;
      } catch {}
      if (!f) return null;
      const b = f.getBoundingClientRect();
      x += b.x + f.clientLeft;
      y += b.y + f.clientTop;
    }
    return { x, y, width: r.width, height: r.height };
  };

  // The document inside an iframe of the same origin; null for another's.
  const inside = (el) => {
    try {
      return el.contentDocument;
    } catch {
      return null;
    }
  };

  // The innermost element at a place: through open shadow roots and iframes of the same origin.
  const at = (x, y) => {
    let root = document;
    let found = null;
    while (root) {
      const el = root.elementFromPoint(x, y);
      if (!el || el === found) break;
      found = el;
      if (el.shadowRoot) {
        root = el.shadowRoot;
      } else if ((root = inside(el))) {
        const b = el.getBoundingClientRect();
        x -= b.x + el.clientLeft;
        y -= b.y + el.clientTop;
      }
    }
    return found;
  };

  const only = (root, el, s) => {
    const all = root.querySelectorAll(s);
    return all.length === 1 && all[0] === el;
  };

  // A selector of `el` alone in its document or shadow root: by its id or its test id, else by its place under the
  // nearest element that has one.
  const selectorIn = (root, el) => {
    let tail = "";
    for (let e = el; e; e = e.parentElement) {
      for (const a of ["id", "data-testid"]) {
        const v = e.getAttribute(a);
        if (!v || v.length > 100) continue;
        const s = (a === "id" ? `#${CSS.escape(v)}` : `[${a}="${CSS.escape(v)}"]`) + tail;
        if (only(root, el, s)) return s;
      }
      const tag = CSS.escape(e.localName);
      const same = [...(e.parentNode?.children ?? [])].filter((c) => c.localName === e.localName);
      const step = same.length > 1 ? `${tag}:nth-of-type(${same.indexOf(e) + 1})` : tag;
      tail = ` > ${step}${tail}`;
    }
    return tail.slice(3);
  };

  const pathOf = (el) => {
    const path = [];
    for (let e = el; e; ) {
      const root = e.getRootNode();
      path.unshift(selectorIn(root, e));
      if (root instanceof ShadowRoot) {
        e = root.host;
      } else {
        try {
          e = root.defaultView?.frameElement;
        } catch {
          e = null;
        }
      }
    }
    return path;
  };

  const find = (path) => {
    let root = document;
    let el = null;
    for (const s of path) {
      if (!root) return null;
      try {
        el = root.querySelector(s);
      } catch {
        el = null;
      }
      if (!el) return null;
      root = el.shadowRoot ?? inside(el);
    }
    return el;
  };

  // What is told of an element. `named`: its accessible name (Chromium's) holds no field's value. A name made of what
  // is inside an element, or of a label around another field, would.
  const describe = (el) => {
    const holds = (e) => [...e.querySelectorAll(FIELDS)].some((f) => f !== el);
    const by = (el.getAttribute("aria-labelledby") ?? "").split(/\s+/).filter(Boolean);
    const labels = [...(el.labels ?? []), ...by.map((id) => el.getRootNode().getElementById?.(id)).filter(Boolean)];
    const named = !holds(el) && !labels.some((l) => holds(l) || l.matches(FIELDS)) && !el.isContentEditable;
    const first = el.classList[0];
    return {
      label: clip(el.localName + (first ? `.${first}` : ""), 100),
      named,
      name: clip(el.getAttribute("aria-label") ?? "", 300),
      selector: pathOf(el),
      rect: rectOf(el),
    };
  };

  // The rectangles of the marks, and how far the page is scrolled as they are read.
  const rects = (marks) => {
    const here = location.href.split("#")[0];
    return {
      x: scrollX,
      y: scrollY,
      rects: marks.map((m) => {
        const el = m.url.split("#")[0] === here ? find(m.selector) : null;
        return { id: m.id, rect: el && rectOf(el) };
      }),
    };
  };

  const reveal = (path) => find(path)?.scrollIntoView({ block: "center", inline: "nearest" });

  // The innermost element that has the focus: through open shadow roots and iframes of the same origin.
  const focused = () => {
    let el = document.activeElement;
    for (;;) {
      const next = el?.shadowRoot?.activeElement ?? (el?.localName === "iframe" ? inside(el)?.activeElement : null);
      if (!next) return el;
      el = next;
    }
  };

  // The text selected in the page, or in the field that has the focus.
  const selection = (limit) => {
    const el = focused();
    let text = "";
    if (el?.localName === "input" && el.type === "password") {
      text = "";
    } else if ((el?.localName === "input" || el?.localName === "textarea") && el.selectionStart !== null) {
      text = el.value.slice(el.selectionStart, el.selectionEnd);
    } else {
      const doc = el?.ownerDocument ?? document;
      const s = doc.getSelection();
      text = String(s ?? "") || String(s?.anchorNode?.shadowRoot?.getSelection?.() ?? "");
    }
    const truncated = text.length > limit;
    if (truncated) text = text.slice(0, limit).replace(/[\ud800-\udbff]$/, "");
    return { text, truncated };
  };

  globalThis.gasho = { at, describe, rects, reveal, selection };

  // The page's title, once it has one and whenever it changes.
  if (window === top) {
    const title = () => globalThis.gashoTell?.(JSON.stringify({ title: clip(document.title, 300) }));
    addEventListener("DOMContentLoaded", () => {
      title();
      const seen = new MutationObserver(title);
      if (document.head) seen.observe(document.head, { childList: true, characterData: true, subtree: true });
    });
  }

  // Where text goes: a field is entered or left, or its caret moves.
  let told = '{"editable":false}';
  let due = false;
  const field = () => {
    let el = document.activeElement;
    while (el?.shadowRoot?.activeElement) el = el.shadowRoot.activeElement;
    if (!el) return null;
    if (el.isContentEditable) return el;
    if (el.localName === "textarea") return el.readOnly || el.disabled ? null : el;
    const typed = /^(text|search|url|tel|email|password|number)$/.test(el.type);
    return el.localName === "input" && typed && !el.readOnly && !el.disabled ? el : null;
  };
  const tell = () => {
    due = false;
    if (!globalThis.gashoTell) return;
    const el = document.hasFocus() ? field() : null;
    let rect = null;
    if (el) {
      const s = el.isContentEditable ? getSelection() : null;
      const caret = s?.rangeCount ? s.getRangeAt(0).getClientRects()[0] : null;
      rect = rectOf(el, caret ?? el.getBoundingClientRect());
    }
    const now = JSON.stringify(rect ? { editable: true, rect } : { editable: !!el });
    if (now === told) return;
    told = now;
    gashoTell(now);
  };
  const later = () => {
    if (due) return;
    due = true;
    requestAnimationFrame(tell);
  };
  for (const e of ["focusin", "focusout", "input", "scroll"]) addEventListener(e, later, { capture: true, passive: true });
  document.addEventListener("selectionchange", later);

  // A link to another program (mailto:) would open it on the working server.
  const leaves = /^(?!https?:|about:|blob:|data:|javascript:)[a-z][a-z0-9+.-]*:/i;
  addEventListener(
    "click",
    (e) => {
      const a = e.composedPath().find((n) => n.localName === "a" || n.localName === "area");
      if (a && leaves.test(a.href?.baseVal ?? a.href ?? "")) e.preventDefault();
    },
    true,
  );
})();
