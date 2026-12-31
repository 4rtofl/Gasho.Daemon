// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The daemon parts of plugins of plugin API 2 (WebAssembly components), with the test component of wasm-host/probe
// (components/gasho_wasm_probe.wasm): taken from the Gasho server, run, called, drawn; `gasho-daemon wasm-check`.
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { ROOT } from "../lib/impl.ts";
import { sleep } from "../lib/record.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

export const PROBE = path.join(ROOT, "components", "gasho_wasm_probe.wasm");
const bytes = () => fs.readFileSync(PROBE);
export const sha = (b: Buffer) => createHash("sha256").update(b).digest("hex");

const entry = (id: string, component: Buffer, over: Record<string, unknown> = {}) => ({
  id,
  hash: "0000000000000000",
  run: true,
  settings: { greeting: "hi" },
  shared: { note: 1 },
  wasm: { api: "2.0", components: [{ part: "daemon", sha256: sha(component), size: component.length }], permissions: ["session.input"] },
  ...over,
});

async function setup(s: Scene) {
  const { d, c, g } = await s.connected();
  s.condensed = true;
  const component = bytes();
  g.files.set(`/plugins/p1/components/${sha(component)}`, component);
  c.send({ type: "plugins", plugins: [entry("p1", component)] });
  await c.next((m) => m.type === "plugin.status" && JSON.stringify(m).includes('"running"'), 90_000);
  return { d, c, g, component };
}

const app = { kind: "web", revision: 2, narrow: false, settings: {} };

scenario("wasm:request", "methods called: echo, info, a failure, a panic and the part back, env, files, an unknown one", async (s) => {
  const { c } = await setup(s);
  let n = 0;
  const call = async (method: string, params?: unknown) => {
    const id = `q${++n}`;
    c.send({ type: "plugin.request", requestId: id, plugin: "p1", method, ...(params === undefined ? {} : { params }), timeoutMs: 20_000 });
    await c.next((m) => m.type === "plugin.response" && m.requestId === id, 60_000);
  };
  await call("echo", { a: [1, 2.5, "三"], b: null });
  await call("info");
  await call("env");
  await call("write", { path: "/etc/x", text: "no" });
  await call("read", { path: "/etc/hostname" });
  await call("connect", { addr: "127.0.0.1:1" });
  await call("lookup", { host: "localhost" });
  await call("shared-get", { key: "note" });
  await call("fail");
  await call("no-such-method");
  await call("panic");
  await sleep(4000);
  await call("echo", { again: true });
  c.send({ type: "plugin.request", requestId: "none", plugin: "nope", method: "echo", timeoutMs: 5000 });
  await s.settle(2000);
}, { timeout: 200_000 });

scenario("wasm:views", "a view rendered, its events, contributions, close, then the plugin stopped and removed", async (s) => {
  const { c, component } = await setup(s);
  const view = { slot: "session-panel", id: "ok", app };
  c.send({ type: "plugin.view.render", requestId: "v1", plugin: "p1", instance: "i1", view });
  await c.next((m) => m.type === "plugin.view.tree", 30_000);
  c.send({ type: "plugin.view.event", requestId: "e1", plugin: "p1", instance: "i1", event: { kind: "click", node: "0", action: "a", value: null } });
  await s.settle(2000);
  c.send({ type: "plugin.view.contributions", requestId: "c1", plugin: "p1", place: "session-badge", app });
  c.send({ type: "plugin.view.close", plugin: "p1", instance: "i1" });
  c.send({ type: "plugin.view.render", requestId: "v2", plugin: "nope", instance: "i2", view });
  await s.settle(3000);
  c.send({ type: "plugins", plugins: [entry("p1", component, { run: false })] });
  await s.settle(2000);
  c.send({ type: "plugins", plugins: [] });
  await s.settle(2000);
}, { timeout: 200_000 });

scenario("wasm:broken", "a component that is missing, one of another hash, one that is not wasm, an api too new", async (s) => {
  const { d, c, g } = await s.connected();
  s.condensed = true;
  const component = bytes();
  const junk = Buffer.from("not wasm at all");
  g.files.set(`/plugins/other/components/${sha(component)}`, junk);
  g.files.set(`/plugins/junk/components/${sha(junk)}`, junk);
  g.files.set(`/plugins/new/components/${sha(component)}`, component);
  // The part whose API is too new falls back to daemon.js, which the Gasho server does not have.
  c.answering.set("plugin.code.get", (m) => c.send({ type: "plugin.code", plugin: m.plugin, hash: m.hash, error: "no such code" }));
  c.send({ type: "plugins", plugins: [entry("missing", component), entry("other", component), entry("junk", junk), entry("new", component, { wasm: { api: "9.0", components: [{ part: "daemon", sha256: sha(component), size: component.length }] } })] });
  await s.settle(15_000);
  fs.writeFileSync(path.join(d.dir, "junk.wasm"), junk);
  await s.cli(d, ["wasm-check", path.join(d.dir, "junk.wasm")]);
  await s.cli(d, ["wasm-check", path.join(d.dir, "nope.wasm")]);
  await s.cli(d, ["wasm-check"]);
  const ok = await d.cli(["wasm-check", PROBE, "2"]);
  const out = JSON.parse(ok.stdout.trim().split("\n").at(-1) || "{}") as { echo?: unknown; tree?: unknown; parts?: number };
  s.fact("wasm-check", { code: ok.code, echo: out.echo, parts: out.parts, tree: out.tree });
}, { timeout: 200_000 });

scenario("wasm:ui", "a part that redraws its views, sets a shared value and calls its hub part (answered), a view's image, a write with a note", async (s) => {
  const { c } = await setup(s);
  c.answering.set("plugin.shared.set", (m) => c.send({ type: "plugin.shared.result", requestId: m.requestId }));
  c.answering.set("plugin.hub.call", (m) => c.send({ type: "plugin.hub.result", requestId: m.requestId, result: { from: "hub" } }));
  c.send({ type: "hub.features", features: ["plugin.hub"] });
  c.send({ type: "plugin.view.render", requestId: "v1", plugin: "p1", instance: "i1", view: { slot: "session-panel", id: "ok", app } });
  await c.next((m) => m.type === "plugin.view.tree", 30_000);
  let n = 0;
  const call = async (method: string, params?: unknown) => {
    const id = `q${++n}`;
    c.send({ type: "plugin.request", requestId: id, plugin: "p1", method, ...(params === undefined ? {} : { params }), timeoutMs: 20_000, write: true });
    await c.next((m) => m.type === "plugin.response" && m.requestId === id, 60_000);
    await s.settle(1000);
  };
  await call("invalidate", { instance: "i1" });
  await call("refresh");
  await call("redraw", { instances: ["i1", "i1"], times: 3 });
  await call("shared-set", { key: "note", value: 3 });
  await call("shared-get", { key: "note" });
  await call("hub", { method: "m", params: { a: 1 } });
  await call("gh-write-noted", { summary: "did a thing", args: ["pr", "comment"], repo: "acme/app" });
  for (const [i, event] of [{ kind: "click", node: "0", action: "screen", value: null }, { kind: "click", node: "0", action: "a", value: "x" }].entries()) {
    c.send({ type: "plugin.view.event", requestId: `e${i}`, plugin: "p1", instance: "i1", event });
    await s.settle(1500);
  }
  c.send({ type: "plugin.asset.get", requestId: "as", plugin: "p1", name: "none", offset: 0, length: 100 });
  await s.settle(2000);
}, { timeout: 200_000 });
