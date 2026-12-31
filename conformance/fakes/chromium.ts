#!/usr/bin/env -S node --disable-warning=ExperimentalWarning
// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The fake Chromium of the IntegratedBrowser's scenarios: the DevTools Protocol on the pipes (commands on fd 3, answers
// and events on fd 4, each ended by a NUL). Pages are made up: an address is navigated to at once, a screencast gives
// a JPEG of the size asked, and every command is written to $HOME/.gasho-e2e/chromium.log.jsonl. Addresses with a
// meaning: "…/fail" does not load; "…/dialog" asks a confirm; "…/log" writes to the console; "…/crash" crashes the tab;
// "…/popup" opens a window.
import fs from "node:fs";
import path from "node:path";

const log = path.join(process.env.HOME ?? "/", ".gasho-e2e", "chromium.log.jsonl");
fs.mkdirSync(path.dirname(log), { recursive: true });
const note = (v: unknown) => fs.appendFileSync(log, `${JSON.stringify(v)}\n`);
note({ start: process.argv.slice(2).filter((a) => !a.startsWith("--user-data-dir")) });

function send(v: unknown) {
  const bytes = Buffer.from(`${JSON.stringify(v)}\0`);
  for (let at = 0; at < bytes.length; ) {
    try {
      at += fs.writeSync(4, bytes, at);
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "EAGAIN") process.exit(0);
    }
  }
}

interface Page {
  id: string;
  session: string;
  history: { id: number; url: string; title: string }[];
  at: number;
  casting: boolean;
  width: number;
  height: number;
  seq: number;
}

const pages = new Map<string, Page>();
let n = 0;
let entries = 0;
let auto = false;

/** A JPEG that only says its size (SOI, SOF0, EOI). */
function jpeg(width: number, height: number): string {
  const b = Buffer.from([0xff, 0xd8, 0xff, 0xc0, 0, 11, 8, height >> 8, height & 255, width >> 8, width & 255, 1, 1, 0x11, 0, 0xff, 0xd9]);
  return b.toString("base64");
}

function event(p: Page, method: string, params: unknown) {
  send({ method, params, sessionId: p.session });
}

function frame(p: Page) {
  if (!p.casting) return;
  event(p, "Page.screencastFrame", { sessionId: ++p.seq, data: jpeg(p.width, p.height), metadata: { deviceWidth: p.width / 2, deviceHeight: p.height / 2, scrollOffsetX: 0, scrollOffsetY: 0 } });
}

function make(url: string, opener?: string): Page {
  const id = `target-${++n}`;
  const p: Page = { id, session: `session-${n}`, history: [{ id: ++entries, url, title: "" }], at: 0, casting: false, width: 800, height: 600, seq: 0 };
  pages.set(p.session, p);
  if (auto) send({ method: "Target.attachedToTarget", params: { sessionId: p.session, targetInfo: { targetId: id, type: "page", url, ...(opener ? { openerId: opener } : {}) }, waitingForDebugger: true } });
  return p;
}

function arrive(p: Page, url: string, sameEntry = false) {
  event(p, "Page.frameStartedLoading", { frameId: p.id });
  if (url.endsWith("/fail")) {
    event(p, "Network.loadingFailed", { requestId: "loader", type: "Document", errorText: "net::ERR_CONNECTION_REFUSED" });
    event(p, "Page.frameNavigated", { frame: { id: p.id, loaderId: "loader", url: "chrome-error://chromewebdata/", unreachableUrl: url } });
  } else {
    if (!sameEntry) {
      p.history.splice(p.at + 1, Infinity, { id: ++entries, url, title: `title of ${url}` });
      p.at = p.history.length - 1;
    }
    event(p, "Page.frameNavigated", { frame: { id: p.id, loaderId: "loader", url } });
  }
  event(p, "Page.frameStoppedLoading", { frameId: p.id });
  if (url.endsWith("/log")) {
    event(p, "Runtime.consoleAPICalled", { type: "warning", args: [{ type: "string", value: "warned" }, { type: "number", value: 3 }, { type: "object", subtype: "null", value: null }, { type: "undefined" }], stackTrace: { callFrames: [{ url, lineNumber: 4 }] } });
    event(p, "Runtime.exceptionThrown", { exceptionDetails: { text: "Uncaught", exception: { description: "Error: boom\n at x" }, url, lineNumber: 1 } });
    event(p, "Log.entryAdded", { entry: { level: "error", text: "Failed to load resource", url } });
  }
  if (url.endsWith("/dialog")) event(p, "Page.javascriptDialogOpening", { type: "confirm", message: "sure?" });
  if (url.endsWith("/popup")) make("https://popup.example/", p.id);
  if (url.endsWith("/crash")) event(p, "Inspector.targetCrashed", {});
  frame(p);
}

function handle(m: { id: number; method: string; params: Record<string, unknown>; sessionId?: string }) {
  const params = m.params ?? {};
  note({ method: m.method, params: m.method === "Page.addScriptToEvaluateOnNewDocument" ? { ...params, source: "…" } : params, session: m.sessionId });
  const p = m.sessionId ? pages.get(m.sessionId) : undefined;
  const answer = (result: unknown = {}) => send({ id: m.id, result, ...(m.sessionId ? { sessionId: m.sessionId } : {}) });
  switch (m.method) {
    case "Browser.getVersion":
      return answer({ product: "HeadlessChrome/999.0.0.0" });
    case "Target.getTargets":
      return answer({ targetInfos: [{ targetId: "first", type: "page" }] });
    case "Target.setAutoAttach":
      auto = true;
      return answer();
    case "Target.createTarget": {
      // The answer goes first, then the target attaches.
      const id = `target-${n + 1}`;
      answer({ targetId: id });
      make(String(params.url));
      return;
    }
    case "Target.closeTarget": {
      answer({ success: true });
      for (const [s, t] of pages) if (t.id === params.targetId) pages.delete(s);
      return;
    }
    case "Browser.close":
      answer();
      return process.exit(0);
    case "Page.navigate":
      answer({ frameId: p?.id, loaderId: "loader" });
      if (p) arrive(p, String(params.url));
      return;
    case "Page.reload":
      answer();
      if (p) arrive(p, p.history[p.at]!.url, true);
      return;
    case "Page.getNavigationHistory":
      return answer({ currentIndex: p?.at ?? 0, entries: p?.history ?? [] });
    case "Page.navigateToHistoryEntry": {
      answer();
      const i = p?.history.findIndex((e) => e.id === params.entryId) ?? -1;
      if (p && i >= 0) {
        p.at = i;
        arrive(p, p.history[i]!.url, true);
      }
      return;
    }
    case "Page.startScreencast":
      answer();
      if (p) {
        p.casting = true;
        p.width = Number(params.maxWidth ?? p.width);
        p.height = Number(params.maxHeight ?? p.height);
        frame(p);
      }
      return;
    case "Page.stopScreencast":
      if (p) p.casting = false;
      return answer();
    case "Page.addScriptToEvaluateOnNewDocument":
      answer({ identifier: "1" });
      if (p) event(p, "Runtime.executionContextCreated", { context: { id: 7, name: "gasho", auxData: { frameId: p.id } } });
      return;
    case "Runtime.evaluate": {
      const code = String(params.expression);
      if (params.returnByValue === false) return answer({ result: { type: "object", objectId: "obj-1" } });
      if (code.includes("gasho.selection")) return answer({ result: { type: "object", value: { text: "selected words", truncated: false } } });
      return answer({ result: { type: "boolean", value: false } });
    }
    case "Runtime.callFunctionOn":
      return answer({ result: { type: "object", value: { rect: [1, 2, 30, 40], tag: "button", text: "送る", named: true, name: "n", selector: ["#a", "button"], classes: ["c"] } } });
    case "Accessibility.getPartialAXTree":
      return answer({ nodes: [{ role: { value: "button" }, name: { value: "送る" } }] });
    default:
      return answer();
  }
}

let buffer = Buffer.alloc(0);
const input = fs.createReadStream("", { fd: 3 });
input.on("data", (d) => {
  buffer = Buffer.concat([buffer, d as Buffer]);
  for (let i = buffer.indexOf(0); i >= 0; i = buffer.indexOf(0)) {
    const line = buffer.subarray(0, i).toString();
    buffer = buffer.subarray(i + 1);
    handle(JSON.parse(line));
  }
});
input.on("end", () => process.exit(0));
input.on("error", () => process.exit(0));
