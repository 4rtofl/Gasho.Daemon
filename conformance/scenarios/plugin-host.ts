// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-plugin-host: the hub parts of plugins, over the socket on fd 3 as gasho-hub speaks to it, with the test
// component of plugin-host/probe (components/gasho_hub_probe.wasm); `check` and `--version`.
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import type { Duplex } from "node:stream";
import { binDir, ROOT } from "../lib/impl.ts";
import { type Scene, scenario } from "../lib/scenario.ts";
import { sha } from "./wasm.ts";

const PROBE = path.join(ROOT, "components", "gasho_hub_probe.wasm");
const PROGRAM = () => path.join(binDir(), "gasho-plugin-host");

type Message = Record<string, unknown> & { type: string };

async function host(s: Scene) {
  const d = await s.daemon();
  const env = { PATH: "/usr/bin:/bin", HOME: d.home, TMPDIR: d.dir };
  const p = spawn(PROGRAM(), ["--cache-dir", path.join(d.dir, "compiled")], { stdio: ["ignore", "ignore", "pipe", "pipe"], env });
  const sock = p.stdio[3] as Duplex;
  const got: Message[] = [];
  const waiters: [(m: Message) => boolean, () => void][] = [];
  let buffer = "";
  let seen = 0;
  sock.on("data", (d) => {
    buffer += String(d);
    for (let i = buffer.indexOf("\n"); i >= 0; i = buffer.indexOf("\n")) {
      const m = JSON.parse(buffer.slice(0, i)) as Message;
      buffer = buffer.slice(i + 1);
      got.push(m);
      for (const [want, done] of waiters) if (want(m)) done();
    }
  });
  s.afterwards(() => {
    p.kill("SIGKILL");
  });
  const send = (m: unknown) => sock.write(`${JSON.stringify(m)}\n`);
  const next = (want: (m: Message) => boolean, ms = 90_000) =>
    new Promise<Message>((resolve, reject) => {
      const found = got.slice(seen).find(want);
      if (found) return resolve((seen = got.indexOf(found) + 1), found);
      const timer = setTimeout(() => reject(new Error(`gasho-plugin-host sent no such message: ${JSON.stringify(got.slice(-3))}`)), ms);
      waiters.push([want, () => {
        clearTimeout(timer);
        const m = got.slice(seen).find(want);
        if (!m) return;
        seen = got.indexOf(m) + 1;
        resolve(m);
      }]);
    });
  // When the part ends by itself, its status and the answer to the call that ended it come in either order.
  const record = () => {
    s.fact("sent", got.filter((m) => m.type !== "plugin.status"));
    s.fact("statuses", got.filter((m) => m.type === "plugin.status"));
  };
  return { d, p, send, next, record, sock, got };
}

const start = (file: string, dir: string, over: Record<string, unknown> = {}) => ({
  type: "plugin.start",
  plugin: "p1",
  version: "1.0.0",
  api: "2.0",
  sha256: sha(fs.readFileSync(file)),
  path: file,
  dataDir: dir,
  settings: { greeting: "hi" },
  shared: { note: 1 },
  ...over,
});

const caller = "app";

scenario("plugin-host:calls", "hello, start, methods called, a daemons list and call, settings and shared, stop", async (s) => {
  const h = await host(s);
  await h.next((m) => m.type === "hello");
  h.send(start(PROBE, path.join(h.d.dir, "data")));
  await h.next((m) => m.type === "plugin.status" && JSON.stringify(m).includes("running"));
  let n = 0;
  const call = async (method: string, params?: unknown) => {
    const id = `q${++n}`;
    h.send({ type: "plugin.request", requestId: id, plugin: "p1", method, ...(params === undefined ? {} : { params }), timeoutMs: 20_000, caller });
    await h.next((m) => m.type === "plugin.response" && m.requestId === id);
  };
  h.send({ type: "daemons", machines: [{ id: "m1", name: "box", online: true, plugins: { p1: "1.0.0" } }], sessions: [], worktrees: [] });
  await call("echo", { a: "あ" });
  await call("info");
  await call("daemons");
  await call("env");
  await call("write", { path: path.join(h.d.dir, "data", "f"), text: "x" });
  await call("read", { path: path.join(h.d.dir, "data", "f") });
  await call("read", { path: "/etc/hostname" });
  await call("connect", { addr: "127.0.0.1:1" });
  h.send({ type: "plugin.settings", plugin: "p1", settings: { greeting: "yo" } });
  h.send({ type: "plugin.shared", plugin: "p1", key: "note", value: 2 });
  await call("changed");
  await call("shared-get", { key: "note" });
  await call("fail");
  await call("no-such-method");
  await call("panic");
  h.send({ type: "plugin.request", requestId: "nope", plugin: "nope", method: "echo", timeoutMs: 1000, caller });
  await h.next((m) => m.type === "plugin.response" && m.requestId === "nope");
  h.send({ type: "plugin.stop", plugin: "p1" });
  await s.settle(3000);
  h.record();
}, { timeout: 200_000 });

scenario("plugin-host:broken", "a wrong hash, a missing file, an api too new; the socket closed ends it", async (s) => {
  const h = await host(s);
  await h.next((m) => m.type === "hello");
  h.send(start(PROBE, path.join(h.d.dir, "data"), { sha256: "0".repeat(64) }));
  h.send(start(PROBE, path.join(h.d.dir, "data2"), { plugin: "p2", path: "/nonexistent.wasm" }));
  h.send(start(PROBE, path.join(h.d.dir, "data3"), { plugin: "p3", api: "9.0" }));
  await s.settle(20_000);
  h.sock.end();
  const code = await new Promise((r) => h.p.on("exit", r));
  s.fact("exit", code);
  const last = h.got.filter((m) => m.type === "plugin.status").at(-1) as { plugins: { id: string }[] } | undefined;
  s.fact("status", [...(last?.plugins ?? [])].sort((a, b) => a.id.localeCompare(b.id)));
  s.fact("hello", h.got[0]);
}, { timeout: 200_000 });

scenario("plugin-host:cli", "--version, check of a part and of junk, a run with no socket on fd 3", async (s) => {
  const d = await s.daemon();
  const junk = path.join(d.dir, "junk.wasm");
  fs.writeFileSync(junk, "junk");
  for (const args of [["--version"], ["check", PROBE], ["check", junk], ["check"], [], ["--cache-dir", d.dir], ["bogus"]]) {
    const r = spawnSync(PROGRAM(), args, { env: { PATH: "/usr/bin:/bin", HOME: d.home, TMPDIR: d.dir }, encoding: "utf8", timeout: 60_000 });
    s.fact("run", { args, code: r.status, stdout: r.stdout.replace(/"(startedInMs|maxRss\w*)":\d+/g, '"$1":"<n>"'), stderr: r.stderr.replace(/^\S+Z /gm, "") });
  }
}, { timeout: 200_000 });
