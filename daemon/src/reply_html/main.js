// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Runs in the page's own world before anything of the page does, in each of its documents: what only that world can
// tell. The function it tells with is taken from the page. What stops WebRTC is not here but the flags (wall.rs): this
// says where to it would have gone, so that the person is told.
(() => {
  const say = globalThis.gashoPage;
  delete globalThis.gashoPage;
  if (!say) return;
  const [string, assign, apply] = [JSON.stringify, Object.assign, Reflect.apply];
  const tell = (v) => {
    try {
      say(string(v));
    } catch {}
  };

  const servers = (c) => {
    try {
      const urls = [...(c?.iceServers ?? [])].flatMap((s) => s?.urls ?? s?.url ?? []);
      if (urls.length) tell({ rtc: urls.slice(0, 50).map(String) });
    } catch {}
  };
  const Real = globalThis.RTCPeerConnection;
  if (Real) {
    const Told = new Proxy(Real, {
      construct(of, args, as) {
        servers(args[0]);
        return Reflect.construct(of, args, as);
      },
    });
    for (const name of ["RTCPeerConnection", "webkitRTCPeerConnection"]) {
      if (name in globalThis) Object.defineProperty(globalThis, name, { value: Told, configurable: true, enumerable: false, writable: true });
    }
    Real.prototype.constructor = Told;
    const set = Real.prototype.setConfiguration;
    Real.prototype.setConfiguration = function (...args) {
      servers(args[0]);
      return apply(set, this, args);
    };
  }

  // In a card the page does not scroll (page.js): what it scrolls to is told at once, and nothing glides, or only the
  // first step of the way would be seen.
  if (window !== top) return;
  const held = () => document.documentElement?.style.scrollbarWidth === "none";
  const at = (o) => (o && typeof o === "object" ? assign({}, o, { behavior: "instant" }) : o);
  const into = Element.prototype.scrollIntoView;
  Element.prototype.scrollIntoView = function (...args) {
    if (!held()) return apply(into, this, args);
    const how = args[0] && typeof args[0] === "object" ? args[0] : { block: args[0] === false ? "end" : "start" };
    apply(into, this, [at(how)]);
    const r = this.getBoundingClientRect();
    tell({ reveal: { x: r.x + scrollX, y: r.y + scrollY, width: r.width, height: r.height } });
  };
  for (const name of ["scroll", "scrollTo", "scrollBy"]) {
    const real = window[name];
    window[name] = function (...args) {
      return apply(real, this ?? window, held() ? args.map(at) : args);
    };
  }
})();
