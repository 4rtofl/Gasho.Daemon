// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Runs in every page, in a world of its own (Page.addScriptToEvaluateOnNewDocument with worldName): the page sees none
// of it and cannot change it. page.rs calls `gasho`, and hears what `gashoTell` (there in this world alone) is given.
// The page's elements are read, and nothing of a field's value leaves but what the person selected in one (never in a
// password's) and the choices of a <select> that the person opened. (What an agent reads of the fields is Chromium's
// accessibility tree: read.rs, which asks here which of them are a password's.)
(() => {
  const FIELDS = "input:not([type=button i]):not([type=submit i]):not([type=reset i]), textarea, select, [contenteditable]";
  // Half a pair of surrogates would not be read as JSON.
  const whole = (s) => s.replace(/[\ud800-\udbff]$/, "").toWellFormed();
  const clip = (s, n) => whole(s.length > n ? s.slice(0, n) : s);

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
    return { text: clip(text, limit), truncated };
  };

  // --- The list of a <select> ---
  // Chromium opens it in a window that is in no picture. It is kept from opening, and the app is told what is in it.

  // The Gasho server passes on so many options, and messages of 1 MB.
  const OPTIONS = 5000;
  const BYTES = 900_000;
  // The list the person has open: its number, its <select>, the <option> of each choice told of, and how it ends.
  let list = null;
  let lists = 0;

  // Whether Chromium opens a window of `el`'s own for its list: not when it is in the page, as any of several choices is.
  const opens = (el) => {
    if (!el || el.multiple || el.size > 1 || el.matches(":disabled") || !rectOf(el)) return false;
    const drawn = (of) => getComputedStyle(el, of).appearance === "base-select";
    return !(drawn() && drawn("::picker(select)"));
  };

  const choices = (el) => {
    const options = [];
    const of = [];
    const hidden = (e) => e.hidden || getComputedStyle(e).display === "none";
    let truncated = false;
    let bytes = 0;
    let last = null;
    let without = false;
    for (const o of el.options) {
      const group = o.closest("optgroup");
      if (group !== last) [last, without] = [group, !!group && hidden(group)];
      if (without || hidden(o)) continue;
      const option = { label: clip(o.label, 300) };
      if (group?.label) option.group = clip(group.label, 100);
      if (o.disabled || group?.disabled) option.disabled = true;
      bytes += new Blob([JSON.stringify(option)]).size + 1;
      if (options.length === OPTIONS || bytes > BYTES) {
        truncated = true;
        break;
      }
      options.push(option);
      of.push(o);
    }
    return { options, of, truncated };
  };

  const drop = () => {
    list?.end();
    list = null;
  };

  // `again`: in place of the one that is open, whose choices changed.
  const show = (el, again) => {
    drop();
    const { options, of, truncated } = choices(el);
    if (!options.length || !globalThis.gashoTell) return again && gashoTell(JSON.stringify({ select: { n: lists } }));
    const rect = rectOf(el);
    const [at, was] = [JSON.stringify(rect), JSON.stringify(options)];
    const n = ++lists;
    // It ends as the page takes its <select> away or moves it.
    const look = () => {
      if (el.isConnected && !el.matches(":disabled") && JSON.stringify(rectOf(el)) === at) return;
      drop();
      gashoTell(JSON.stringify({ select: { n } }));
    };
    let due = 0;
    const changed = () => {
      due = 0;
      const now = choices(el);
      if (JSON.stringify(now.options) !== was) show(el, true);
      else list.of = now.of;
    };
    const seen = new MutationObserver(() => {
      due ||= setTimeout(changed, 250);
    });
    seen.observe(el, { childList: true, attributes: true, characterData: true, subtree: true });
    const looks = setInterval(look, 200);
    const end = () => {
      clearInterval(looks);
      clearTimeout(due);
      seen.disconnect();
    };
    list = { n, el, of, end };
    const told = { rect, options, selected: of.flatMap((o, i) => (o.selected ? [i] : [])) };
    if (truncated) told.truncated = true;
    gashoTell(JSON.stringify({ select: { n, again: !!again, list: told } }));
  };

  // Ends the list `n`, with the choice `i` or none (null). False: that cannot be chosen any more.
  const choose = (n, i) => {
    if (list?.n !== n) return i === null;
    const { el, of } = list;
    drop();
    if (i === null) return true;
    const o = of[i];
    const there = el.isConnected && !el.matches(":disabled") && [...el.options].includes(o);
    if (!there || locked(o)) return false;
    take(el, [o]);
    return true;
  };

  const locked = (o) => o.disabled || !!o.closest("optgroup")?.disabled;

  // Chooses these options and no others, as a person does.
  const take = (el, chosen) => {
    const changed = [...el.options].some((o) => o.selected !== chosen.includes(o));
    if (!changed) return;
    if (el.multiple) for (const o of el.options) o.selected = chosen.includes(o);
    else chosen[0].selected = true;
    el.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
  };

  // Calls `f` in place of what Chromium does for an event, once every listener of the page has had it and none has
  // prevented that.
  const instead = (e, f) => {
    const path = e.composedPath();
    let done = false;
    const heard = (now) => {
      if (now !== e || done || !(e.currentTarget === window || e.cancelBubble)) return;
      done = true;
      if (e.defaultPrevented) return;
      e.preventDefault();
      f();
    };
    for (const n of path) n.addEventListener(e.type, heard);
    setTimeout(() => path.forEach((n) => n.removeEventListener(e.type, heard)));
  };

  // One that opened all the same: the page opened it (showPicker), or let nobody else hear the event.
  const opened = () => {
    let el = null;
    try {
      el = document.querySelector("select:open") ?? [focused()].find((f) => f?.matches("select:open"));
    } catch {}
    if (!opens(el)) return;
    // Without the focus, its window closes.
    el.focus({ preventScroll: true });
    el.blur();
    el.focus({ preventScroll: true });
    show(el);
  };

  const mac = navigator.platform.startsWith("Mac");
  // When a letter was last typed: a space soon after it is one of what is typed to find a choice.
  let letter = -Infinity;
  const asks = (e) => {
    const arrow = e.key === "ArrowDown" || e.key === "ArrowUp";
    if (e.type === "mousedown") return e.button === 0;
    if (e.type === "keydown") return (arrow && (e.altKey || mac)) || e.key === "F4";
    if (e.key === "Enter") return true;
    if (e.key === " ") return e.timeStamp - letter > 1000;
    letter = e.timeStamp;
    return false;
  };
  for (const type of ["mousedown", "keydown", "keypress", "click"]) {
    const on = (e) => {
      if (!e.isTrusted) return;
      const el = e.composedPath().find((n) => n.localName === "select");
      if (type !== "click" && el && asks(e) && opens(el)) {
        instead(e, () => {
          el.focus({ preventScroll: true });
          show(el);
        });
      }
      setTimeout(opened);
    };
    addEventListener(type, on, true);
  }

  // --- What an agent's tools ask of this document ---

  // The fields that were a password's before the page began to show what is in them.
  const were = new WeakSet();
  new MutationObserver((seen) => {
    for (const m of seen) if (m.oldValue?.toLowerCase() === "password") were.add(m.target);
  }).observe(document, { attributeFilter: ["type"], attributeOldValue: true, subtree: true });
  const secret = (el) =>
    el.localName === "input" && (el.type === "password" || were.has(el) || /password/i.test(el.getAttribute("autocomplete") ?? ""));

  const within = (n, of) => {
    for (; n; n = n.parentNode ?? n.host) if (n === of) return true;
    return false;
  };

  // Whether a press that lands on `hit` is one on `to`: on something in it, on its label, or on the button or the link
  // whose text it is.
  const PRESSED = "a, button, label, summary, [role=button i], [role=link i], [role=tab i], [role=option i], [role^=menuitem i]";
  const reaches = (to, hit) => {
    const el = to.nodeType === Node.TEXT_NODE ? (to.parentElement ?? to.parentNode?.host) : to;
    if (!el) return false;
    return within(hit, el) || el.closest(PRESSED) === hit || [...(el.labels ?? [])].some((l) => within(hit, l));
  };

  // Whether what is typed now goes in `el`.
  const typing = (el) => {
    const f = focused();
    if (!f || !(within(f, el) || within(el, f))) return false;
    if (f.isContentEditable) return true;
    const text = f.localName === "textarea" || (f.localName === "input" && /^(text|search|url|tel|email|password|number)$/.test(f.type));
    return text && !f.readOnly && !f.matches(":disabled");
  };

  // Whether an element holds a frame whose document cannot be reached from here: the keys go there.
  const shut = (el) => {
    if (!el || !/^(iframe|frame|fencedframe|object|embed)$/.test(el.localName) || inside(el)) return false;
    return el.localName === "fencedframe" || !!el.contentWindow;
  };

  // Keeps a frame's element from having the focus, or else a press, till unbar. A press passes through it: the focus is
  // left alone, as what is pressed may move it. Whether anything had to be done.
  const PRESSES = "pointer-events";
  const bars = new WeakMap();
  const bar = (el, press) => {
    if (press) {
      const s = el.style;
      bars.set(el, [el.hasAttribute("style"), s.getPropertyValue(PRESSES), s.getPropertyPriority(PRESSES)]);
      s.setProperty(PRESSES, "none", "important");
      return true;
    }
    if (el.inert) return false;
    return (el.inert = true);
  };
  const unbar = (el) => {
    const was = bars.get(el);
    if (!was) {
      el.inert = false;
      return;
    }
    bars.delete(el);
    const [styled, value, priority] = was;
    const s = el.style;
    // What the page has said of it since then stays.
    if (s.getPropertyValue(PRESSES) === "none" && s.getPropertyPriority(PRESSES)) s.setProperty(PRESSES, value, priority);
    // Chromium writes the attribute only once it is read: until then there is none to remove, and later an empty one.
    if (!styled && el.getAttribute("style") === "") el.removeAttribute("style");
  };

  // Chooses in a <select> by the words of its options (or their values), without opening its list. Gives why not.
  const pick = (from, wanted) => {
    const el = from.closest?.("select");
    if (!el) return "none";
    if (el.matches(":disabled")) return "disabled";
    const plain = (s) => s.replace(/\s+/g, " ").trim();
    const chosen = [];
    for (const w of wanted.map(plain)) {
      const all = [...el.options];
      const o =
        all.find((o) => plain(o.label) === w) ??
        all.find((o) => plain(o.value) === w) ??
        (w.length > 1 && w.endsWith("…") ? all.find((o) => plain(o.label).startsWith(w.slice(0, -1))) : null);
      if (!o) return "missing";
      if (locked(o)) return "locked";
      chosen.push(o);
    }
    if (!el.multiple && chosen.length !== 1) return "one";
    if (list?.el === el) drop();
    take(el, chosen);
    return "";
  };

  // Told once nothing of the document has changed or scrolled for `quiet` ms, or after `most` ms.
  const settled = (quiet, most) =>
    new Promise((done) => {
      const end = () => {
        clearTimeout(timer);
        clearTimeout(last);
        seen.disconnect();
        removeEventListener("scroll", again, true);
        done(true);
      };
      let timer = setTimeout(() => end(), quiet);
      const last = setTimeout(() => end(), most);
      const again = () => {
        clearTimeout(timer);
        timer = setTimeout(end, quiet);
      };
      const seen = new MutationObserver(again);
      seen.observe(document, { attributes: true, characterData: true, childList: true, subtree: true });
      addEventListener("scroll", again, { capture: true, passive: true });
    });

  globalThis.gasho = {
    at, bar, choose, describe, focused, pick, reaches, rects, reveal, secret, selection, settled, shut, typing, unbar,
  };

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
