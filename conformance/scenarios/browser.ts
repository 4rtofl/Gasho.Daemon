// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The IntegratedBrowser (browser.rs), with the fake Chromium (fakes/chromium.ts): what the daemon sends the Gasho server
// for each browser.* command, and what it says to Chromium.
import fs from "node:fs";
import path from "node:path";
import { FAKES } from "../lib/daemon.ts";
import type { Connection } from "../lib/gasho.ts";
import { sleep } from "../lib/record.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

async function setup(s: Scene, env: Record<string, string> = { GASHO_BROWSER_BIN: path.join(FAKES, "chromium.ts") }) {
  const r = await s.connected({ env });
  s.condensed = true;
  r.d.claude({ trust: {} });
  const id = await s.launched(r.d, r.c, "one");
  return { ...r, id };
}

const step = async (s: Scene, c: Connection, m: Record<string, unknown>, ms = 700) => {
  c.send(m);
  await s.settle(ms);
};

/** The commands Chromium got, per page session, in the order each got them. */
function chromiumLog(s: Scene, home: string): void {
  const file = path.join(home, ".gasho-e2e", "chromium.log.jsonl");
  const lines = fs.existsSync(file) ? fs.readFileSync(file, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l) as { session?: string; start?: unknown; method?: string }) : [];
  const by = new Map<string, unknown[]>();
  // These two come when a page's events arrive, between whatever else is sent: only that they were sent is kept.
  const whenever = ["Page.getNavigationHistory", "Page.screencastFrameAck"];
  s.fact("chromium asked", whenever.filter((m) => lines.some((l) => l.method === m)));
  for (const l of lines.filter((l) => !whenever.includes(l.method ?? ""))) {
    const key = l.start ? "start" : (l.session ?? "browser");
    by.set(key, [...(by.get(key) ?? []), l]);
  }
  for (const [k, v] of [...by].sort(([a], [b]) => a.localeCompare(b))) s.fact(`chromium ${k}`, v);
}

scenario("browser:open", "open, navigate, history, reload, resize, and the frames acknowledged", async (s) => {
  const { d, c, id } = await setup(s);
  await step(s, c, { type: "browser.open", view: "v1", sessionId: id, width: 400, height: 300, scale: 2, url: "https://a.example/" }, 2000);
  await step(s, c, { type: "browser.frame.ack", view: "v1", seq: 1 });
  const tab = () => (c.pending().filter((m) => m.type === "browser.state").at(-1) as { tabs?: { id: string }[] } | undefined)?.tabs?.[0]?.id ?? "1";
  const t = tab();
  await step(s, c, { type: "browser.navigate", view: "v1", tab: t, url: "https://b.example/page" });
  await step(s, c, { type: "browser.history", view: "v1", tab: t, action: "back" });
  await step(s, c, { type: "browser.history", view: "v1", tab: t, action: "forward" });
  await step(s, c, { type: "browser.history", view: "v1", tab: t, action: "reload" });
  await step(s, c, { type: "browser.history", view: "v1", tab: t, action: "stop" });
  await step(s, c, { type: "browser.resize", view: "v1", width: 800, height: 600, scale: 1 });
  await step(s, c, { type: "browser.show", view: "v1", shown: false });
  await step(s, c, { type: "browser.show", view: "v1", shown: true });
  for (const url of ["ftp://x", "not a url", "", "about:blank", "x".repeat(9000), "example.com", "localhost:3000", "file:///etc/passwd"]) await step(s, c, { type: "browser.navigate", view: "v1", tab: t, url }, 500);
  await step(s, c, { type: "browser.close", view: "v1" });
  chromiumLog(s, d.home);
});

scenario("browser:tabs", "tabs added, selected and closed, a popup, a dialog, a crash, a failed load, the console", async (s) => {
  const { d, c, id } = await setup(s);
  await step(s, c, { type: "browser.open", view: "v1", sessionId: id, width: 400, height: 300, scale: 1 }, 1500);
  await step(s, c, { type: "browser.tab.add", view: "v1", url: "https://two.example/" }, 1500);
  await step(s, c, { type: "browser.tab.add", view: "v1" }, 1500);
  const ids = () => (c.pending().filter((m) => m.type === "browser.state").at(-1) as { tabs: { id: string }[] } | undefined)?.tabs.map((t) => t.id) ?? [];
  const [a = "1", b = "2", e = "3"] = ids();
  await step(s, c, { type: "browser.tab.select", view: "v1", tab: a });
  await step(s, c, { type: "browser.navigate", view: "v1", tab: a, url: "https://x.example/popup" }, 1500);
  await step(s, c, { type: "browser.navigate", view: "v1", tab: a, url: "https://x.example/dialog" });
  await step(s, c, { type: "browser.navigate", view: "v1", tab: a, url: "https://x.example/fail" });
  await step(s, c, { type: "browser.navigate", view: "v1", tab: a, url: "https://x.example/log" }, 1500);
  await step(s, c, { type: "browser.console.get", view: "v1", requestId: "c1", tab: a });
  await step(s, c, { type: "browser.navigate", view: "v1", tab: b, url: "https://x.example/crash" });
  await step(s, c, { type: "browser.history", view: "v1", tab: b, action: "reload" }, 1500);
  await step(s, c, { type: "browser.tab.close", view: "v1", tab: e });
  await step(s, c, { type: "browser.tab.close", view: "v1", tab: a });
  await step(s, c, { type: "browser.tab.close", view: "v1", tab: "nope" });
  await step(s, c, { type: "browser.tab.close", view: "v1", tab: b }, 1500);
  chromiumLog(s, d.home);
});

scenario("browser:input", "mouse, wheel, keys, text and composition, the element, the selection, marks and a select", async (s) => {
  const { d, c, id } = await setup(s);
  await step(s, c, { type: "browser.open", view: "v1", sessionId: id, width: 400, height: 300, scale: 1, url: "https://a.example/" }, 2000);
  const t = (c.pending().filter((m) => m.type === "browser.state").at(-1) as { tabs: { id: string }[] } | undefined)?.tabs[0]?.id ?? "1";
  const input = (i: unknown) => step(s, c, { type: "browser.input", view: "v1", tab: t, input: i }, 300);
  await input({ type: "mouse", action: "move", x: 1.5, y: 2 });
  await input({ type: "mouse", action: "down", x: 3, y: 4, button: "right", clicks: 2, modifiers: ["shift", "control"] });
  await input({ type: "mouse", action: "up", x: 3, y: 4, button: "middle" });
  await input({ type: "mouse", action: "leave", x: 0, y: 0 });
  await input({ type: "wheel", x: 1, y: 1, dx: 0, dy: 100, modifiers: ["alt", "meta"] });
  await input({ type: "key", action: "down", key: "a", code: "KeyA", text: "a" });
  await input({ type: "key", action: "up", key: "a", code: "KeyA" });
  await input({ type: "key", action: "down", key: "ArrowLeft", code: "ArrowLeft", modifiers: ["meta"] });
  await input({ type: "key", action: "down", key: "Enter", code: "Enter", repeat: true });
  await input({ type: "text", text: "日本語" });
  await input({ type: "compose", text: "にほ", selectionStart: 2, selectionEnd: 2 });
  await step(s, c, { type: "browser.element.get", view: "v1", requestId: "e1", tab: t, x: 10, y: 20 });
  await step(s, c, { type: "browser.element.reveal", view: "v1", tab: t, selector: ["#a"] });
  await step(s, c, { type: "browser.marks.set", view: "v1", tab: t, marks: [{ id: "m1", url: "https://a.example/", selector: ["#a"] }] });
  await step(s, c, { type: "browser.selection.get", view: "v1", requestId: "s1", tab: t });
  await step(s, c, { type: "browser.select.choose", view: "v1", tab: t, id: "nope", selected: [1] });
  await step(s, c, { type: "browser.control", view: "v1", to: "agent" });
  await input({ type: "text", text: "while the agent has it" });
  await step(s, c, { type: "browser.control", view: "v1", to: "user" });
  await step(s, c, { type: "browser.ports.get", view: "v1", requestId: "p1" });
  await step(s, c, { type: "browser.data.clear", view: "v1", requestId: "d1" }, 3000);
  c.send({ type: "browser.element.get", view: "none", requestId: "e2", tab: t, x: 0, y: 0 });
  c.send({ type: "browser.console.get", view: "v1", requestId: "c9", tab: "nope" });
  await s.settle(700);
  await sleep(0);
  chromiumLog(s, d.home);
});

scenario("browser:refused", "an unknown session, a missing Chromium, an install that cannot be done, a view closed", async (s) => {
  const { c, id } = await setup(s, { GASHO_BROWSER_BIN: "/nonexistent/chrome" });
  await step(s, c, { type: "browser.open", view: "v1", sessionId: "00000000-0000-4000-8000-0000000000ff", width: 1, height: 1, scale: 1 }, 1500);
  await step(s, c, { type: "browser.open", view: "v2", sessionId: id, width: 100, height: 100, scale: 3, url: "https://a.example" }, 2000);
  await step(s, c, { type: "browser.navigate", view: "v2", tab: "1", url: "https://b.example" });
  await step(s, c, { type: "browser.close", view: "v2" });
  await step(s, c, { type: "browser.close", view: "v2" });
  await step(s, c, { type: "browser.open", view: "v3", sessionId: id, width: 100000, height: -1, scale: 0 }, 1500);
});
