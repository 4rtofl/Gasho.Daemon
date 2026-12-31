// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/plugins.test.ts (P in Gasho.Daemon#31's list of scenes): the daemon
// parts of Gasho's plugins, which the Gasho server lists (plugins) and hands the code of (plugin.code, when gasho-daemon
// asks with plugin.code.get), and which it calls (plugin.request) and hears from (plugin.event, plugin.status). The
// original drives PluginRunner with a send of its own; here the fake Gasho server is that, and the code is the
// original's, built as the plugin SDK 1.32 builds it (`built`). The other tests of the file (onSessionStop's cut and
// time limit, the stop when gasho-daemon is gone, ctx.exec) are R.
import { REPO } from "../lib/impl.ts";
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection, Gasho } from "../lib/gasho.ts";
import { commit, git } from "../lib/git.ts";
import type { Message } from "../lib/record.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const V1 = `
export default {
  start(ctx) { globalThis.startedOn = ctx.machine.id; },
  methods: {
    echo: async (params, ctx) => ({
      params,
      settings: ctx.settings,
      machine: globalThis.startedOn,
      cwd: ctx.session?.cwd,
      app: ctx.session?.repo("app").dir,
    }),
    local: (params, ctx) => ({ folders: ctx.folders(), dataDir: ctx.dataDir }),
    outside: (params, ctx) => ctx.session.repo("../etc"),
    oops: () => { const e = new Error("見せてよい理由"); e.gashoPluginError = true; throw e; },
    crash: () => { throw new Error("secret detail"); },
    slow: (params, ctx) => new Promise((resolve) => ctx.signal.addEventListener("abort", () => resolve("aborted"))),
    sh: async (params, ctx) => (await ctx.exec("echo", ["hi"])).stdout.trim(),
    missing: async (params, ctx) => { try { await ctx.exec("no-such-command-gasho", []); } catch (e) { return e.code; } },
    ghRead: async (params, ctx) => (await ctx.github.read(params.args)).stdout.trim(),
    ghWrite: async (params, ctx) => (await ctx.github.write(params.args, { repo: "o/n" })).stdout.trim(),
    ghFail: async (params, ctx) => { try { await ctx.github.read(["fail"]); } catch (e) { return { code: e.code, stderr: e.stderr.trim() }; } },
    version: () => 1,
  },
};
`;
const V2 = `export default { methods: { version: () => 2 } };`;
// The original's, for a session in a folder named zen (there, /work/zen).
const STOP_SAYS = `
export default {
  methods: {},
  onSessionStop(ctx) {
    if (!ctx.session.cwd.endsWith("/zen")) return undefined;
    return { title: "レビューが終わりました", body: ctx.settings.body };
  },
};
`;
const STOP_THROWS = `export default { methods: {}, onSessionStop() { throw new Error("だめ"); } };`;
const V3 = `
export default {
  start(ctx) { ctx.emit("state", { up: true }, { retain: true }); },
  methods: {
    burst: (params, ctx) => { for (let i = 1; i <= 5; i++) ctx.emit("progress", { i }); ctx.emit("other", "x"); return "ok"; },
    big: (params, ctx) => ctx.emit("big", "a".repeat(300 * 1024)),
    noTopic: (params, ctx) => ctx.emit("", 1),
    cyclic: (params, ctx) => { const a = {}; a.a = a; ctx.emit("cyclic", a); },
  },
};
`;
const V6 = `
export default {
  async start(ctx) {
    // Long enough for the settings to change while this version is still starting.
    await new Promise((r) => setTimeout(r, 500));
    let last;
    globalThis.watch = setInterval(() => {
      const now = JSON.stringify(ctx.settings);
      if (now !== last) { last = now; ctx.emit("settings", ctx.settings); }
    }, 20);
  },
  stop() { clearInterval(globalThis.watch); },
  methods: { huge: () => "a".repeat(16 * 1024 * 1024), small: () => "ok" },
};
`;
// What it started outlives it unless its stop runs; stop writes "stopped" in its folder, after it logged and emitted
// (both fail once gasho-daemon is gone).
const STOPS = `
let ctx;
export default {
  start(c) { ctx = c; },
  async stop() {
    ctx.log("stopping");
    ctx.emit("state", "stopping");
    await new Promise((r) => setTimeout(r, 100));
    ctx.log("stopped");
    await new Promise((r) => setTimeout(r, 100));
    fs.writeFileSync(path.join(ctx.dataDir, "stopped"), String(process.pid));
  },
  methods: {
    slow: (params, c) => {
      c.log("slow begins");
      return new Promise((resolve) => c.signal.addEventListener("abort", () => resolve("aborted")));
    },
  },
};
`;
const BROKEN = `export default { start() { throw new Error("動き始められません"); }, methods: {} };`;
const HASH1 = "aaaaaaaaaaaaaaaa";
const HASH2 = "bbbbbbbbbbbbbbbb";
const HASH3 = "cccccccccccccccc";
const HASH4 = "dddddddddddddddd";
const HASH5 = "eeeeeeeeeeeeeeee";
const HASH6 = "ffffffffffffffff";
const HASH8 = "2222222222222222";
const HASH9 = "3333333333333333";
/**
 * A daemon part as the plugin SDK 1.32 builds it (`gasho-plugin build`), which both gasho-daemons run: the TypeScript one
 * imports it and takes its default export, the Rust one runs it (`node daemon.js`), and the SDK's host in it answers on
 * fd 3. The SDK's part is the one the Rust gasho-daemon's tests run (daemon/tests/fixtures/probe), around `source` (a
 * module with a default export; fs and path are there).
 */
function built(source: string): string {
  const sdk = fs.readFileSync(path.join(REPO, "daemon/tests/fixtures/probe/daemon-sdk-1.32.0.mjs"), "utf8");
  const head = sdk.slice(0, sdk.indexOf("// src/daemon/index.ts"));
  const runtime = sdk.slice(sdk.indexOf("// ../node_modules/@gasho/plugin-sdk/lib/exec.js"), sdk.indexOf("// \\0gasho-daemon-entry"));
  const plugin = source.replace("export default", "const scenePlugin =");
  return `${head}${runtime}// the scene's plugin\n${plugin}\nrunIfMain(scenePlugin, import.meta);\nexport { scenePlugin as default };\n`;
}

const CODES: Record<string, string> = Object.fromEntries(
  Object.entries({ [HASH1]: V1, [HASH2]: V2, [HASH3]: V3, [HASH4]: BROKEN, [HASH5]: STOPS, [HASH6]: V6, [HASH8]: STOP_THROWS, [HASH9]: STOP_SAYS }).map(([h, c]) => [h, built(c)]),
);

interface Entry {
  hash: string;
  run?: boolean;
  settings?: Record<string, unknown>;
  sessionStop?: boolean;
}

/** The Gasho server's list: the plugin "hello" alone. */
const list = (c: Connection, e: Entry) => c.send({ type: "plugins", plugins: [{ id: "hello", run: true, settings: {}, ...e }] });

/** The Gasho server hands over the code gasho-daemon asks for, as the original's send does. */
function serving(c: Connection): void {
  c.answering.set("plugin.code.get", (m) => setTimeout(() => giveCode(c, String(m.hash)), 5));
}
const giveCode = (c: Connection, hash: string) => c.send({ type: "plugin.code", plugin: "hello", hash, code: CODES[hash] });

const isState = (state: string, hash?: string) => (m: Message) =>
  m.type === "plugin.status" && (m.plugins as { id: string; state: string; hash?: string }[]).some((p) => p.id === "hello" && p.state === state && (!hash || p.hash === hash));

/** Waits for "hello" to be told so (dropping what was told before), then for all to be quiet. */
async function told(s: Scene, c: Connection, state: string, hash?: string): Promise<void> {
  await c.next(isState(state, hash), 30_000);
  await s.settle(500);
}

const ids = new WeakMap<Connection, number>();
/** plugin.request for "hello", and its answer. */
async function call(c: Connection, method: string, extra: { sessionId?: string; timeoutMs?: number; params?: unknown; write?: boolean } = {}): Promise<Message> {
  const n = (ids.get(c) ?? 0) + 1;
  ids.set(c, n);
  const requestId = `${method}-${n}`;
  c.send({ type: "plugin.request", requestId, plugin: "hello", method, timeoutMs: extra.timeoutMs ?? 10_000, ...extra });
  return c.next((m) => m.type === "plugin.response" && m.requestId === requestId, 30_000);
}

/** gasho-daemon connected, handing over the code it asks for (unless `serve` is false). */
async function start(s: Scene, serve = true, env: Record<string, string> = {}): Promise<{ g: Gasho; d: Daemon; c: Connection }> {
  const r = await s.connected({ env });
  if (serve) serving(r.c);
  return r;
}

/** The files named `name` in the scene's folder, where they are. */
function found(d: Daemon, name: string): string[] {
  const out: string[] = [];
  const walk = (dir: string) => {
    for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
      const file = path.join(dir, e.name);
      if (e.isDirectory() && !e.isSymbolicLink()) walk(file);
      else if (e.name === name) out.push(file);
    }
  };
  walk(d.dir);
  return out;
}

scenario("plugins.test.ts:159", "a daemon part runs in a process of its own, gets its session and settings, and answers calls", async (s) => {
  const { d, c } = await start(s);
  list(c, { hash: HASH1, settings: { interval: 60 } });
  await told(s, c, "running", HASH1);
  await call(c, "local");
  // A session in a folder with a repository: the folders change, and the running process is told.
  const work = path.join(d.dir, "work");
  fs.mkdirSync(path.join(work, "app"), { recursive: true });
  git(path.join(work, "app"), "init", "-q", "-b", "main");
  commit(path.join(work, "app"), "first");
  await s.session(d, c, { sessionId: "s1" });
  await s.settle(2000);
  await call(c, "local");
  await call(c, "echo", { sessionId: "s1", params: { a: 1 } });
  await call(c, "echo", { sessionId: "nope" });
  // A repository the daemon did not find is refused (the path comes from a browser).
  await call(c, "outside", { sessionId: "s1" });
  await call(c, "oops");
  await call(c, "crash");
  await call(c, "nothing");
  await call(c, "sh");
  await call(c, "missing");
  await call(c, "slow", { timeoutMs: 1000 });
  s.fact("its own folder is made", found(d, "hello").map((f) => fs.statSync(f).isDirectory()));
});

scenario("plugins.test.ts:191", "onSessionStop says what to notify, only with the permission and only of a session started from Gasho", async (s) => {
  const { d, c } = await start(s);
  list(c, { hash: HASH9, settings: { body: "本文" }, sessionStop: true });
  await told(s, c, "running", HASH9);
  const zen = path.join(d.dir, "zen");
  fs.mkdirSync(zen);
  d.claude({ trust: {} });
  const r = (await c.command({ type: "session.launch", cwd: zen, name: "zen", trust: true }, 60_000)) as { result: { sessionId: string } };
  const id = r.result.sessionId;
  await s.session(d, c, { sessionId: "outside" });
  await s.settle(1500);
  const stop = async (sessionId: string) => {
    await s.hook(d, { hook_event_name: "Stop", session_id: sessionId, last_assistant_message: "了解" });
    await s.settle(2000);
  };
  await stop(id);
  await stop("outside");
  // Without the permission, it is not asked.
  list(c, { hash: HASH9, settings: {} });
  await s.settle(1500);
  await stop(id);
  // One that fails leaves Gasho's own notification.
  list(c, { hash: HASH8, sessionStop: true });
  await told(s, c, "running", HASH8);
  await stop(id);
}, { timeout: 120_000 });

scenario("plugins.test.ts:238", "gasho-daemon runs gh for a daemon part: the same read again is answered without gh, and a write reads it again", async (s) => {
  const { d, c } = await start(s);
  d.fake("gh", {
    answers: [
      { args: ["pr", "list"], stdout: "gh pr list --repo o/n\n" },
      { args: ["issue", "edit"], stdout: "gh issue edit 1 --repo o/n --add-assignee @me\n" },
      { args: ["fail"], stderr: "boom\n", exitCode: 3 },
    ],
  });
  list(c, { hash: HASH1 });
  await told(s, c, "running", HASH1);
  const prs = { args: ["pr", "list", "--repo", "o/n"] };
  await call(c, "ghRead", { params: prs });
  await call(c, "ghRead", { params: prs });
  // Only a write method may change GitHub, so that the operations log has it.
  const assign = { args: ["issue", "edit", "1", "--repo", "o/n", "--add-assignee", "@me"] };
  await call(c, "ghWrite", { params: assign });
  await call(c, "ghWrite", { params: assign, write: true });
  await call(c, "ghRead", { params: prs });
  // A failure reads as from ctx.exec, so that a plugin explains it as before.
  await call(c, "ghFail");
  s.fact("gh runs", d.calls("gh").map((r) => r.args).filter((a) => ["pr", "issue", "fail"].includes(a[0] ?? "")));
});

scenario("plugins.test.ts:263", "a new version replaces the old one (hot reload), and turning the plugin off stops it", async (s) => {
  const { c } = await start(s);
  list(c, { hash: HASH1 });
  await told(s, c, "running", HASH1);
  await call(c, "version");
  list(c, { hash: HASH2 });
  await told(s, c, "running", HASH2);
  await call(c, "version");
  list(c, { hash: HASH2, run: false });
  await told(s, c, "off");
  await call(c, "version");
});

scenario("plugins.test.ts:280", "a daemon part's events go to the Gasho server, at most once a second for each topic", async (s) => {
  const { c } = await start(s);
  list(c, { hash: HASH3 });
  await told(s, c, "running", HASH3);
  // Five at once: the first now, the last when the second is over; another topic does not wait for this one.
  await call(c, "burst");
  await c.next((m) => m.type === "plugin.event" && m.topic === "progress" && (m.data as { i: number }).i === 5, 5000);
  await s.settle(1500);
  // What is not right is the plugin's error, and nothing is sent.
  await call(c, "big");
  await call(c, "noTopic");
  await call(c, "cyclic");
  // A plugin that stops tells nothing more: an event waiting for its turn is dropped.
  await call(c, "burst");
  list(c, { hash: HASH3, run: false });
  await told(s, c, "off");
  await s.settle(1500);
});

scenario("plugins.test.ts:318", "a change of the settings reaches a daemon part without a call, in what start got too", async (s) => {
  const { c } = await start(s);
  list(c, { hash: HASH6, settings: { refreshSeconds: 60, old: true } });
  // While the version starts (its start waits 500 ms), so that it is given the settings of when it was started.
  await c.next("plugin.code.get");
  await new Promise((r) => setTimeout(r, 200));
  list(c, { hash: HASH6, settings: { refreshSeconds: 30 } });
  await c.next((m) => m.type === "plugin.event" && m.topic === "settings", 10_000);
  await s.settle(500);
  // Running, and no call: a key taken away is gone too.
  list(c, { hash: HASH6, settings: { refreshSeconds: 0 } });
  await c.next((m) => m.type === "plugin.event" && m.topic === "settings", 10_000);
  await s.settle(500);
});

scenario("plugins.test.ts:337", "a result too big for one message to the Gasho server fails that call, and the next call is answered", async (s) => {
  const { c } = await start(s);
  list(c, { hash: HASH6 });
  await told(s, c, "running", HASH6);
  await call(c, "huge");
  await call(c, "small");
});

scenario("plugins.test.ts:351", "the code of a version is asked for once while it comes, and again after reconnecting", async (s) => {
  const { g, c } = await start(s, false);
  list(c, { hash: HASH1 });
  // The list again while the code comes (another plugin changed): the ask on its way is waited for.
  await c.next("plugin.code.get");
  list(c, { hash: HASH1 });
  await s.settle(1000);
  // An answer on its way is lost with the old connection.
  c.close(1012, "restart");
  const again = await g.welcome(2);
  await s.settle(1000);
  list(again, { hash: HASH1 });
  await again.next("plugin.code.get", 30_000);
  giveCode(again, HASH1);
  giveCode(again, HASH1);
  await told(s, again, "running", HASH1);
  await s.settle(1000);
}, { timeout: 120_000 });

scenario("plugins.test.ts:372", "code that was not handed over is asked for again with the next list; a version that did not start is not tried again", async (s) => {
  const { g, c } = await start(s, false);
  list(c, { hash: HASH1 });
  await c.next("plugin.code.get");
  c.send({ type: "plugin.code", plugin: "hello", hash: HASH1, error: "このプラグインの版は、Gasho サーバーにもうありません。" });
  await told(s, c, "failed");
  // Reconnected: the Gasho server sends the list again after its welcome.
  c.close(1012, "restart");
  const again = await g.welcome(2);
  await s.settle(1000);
  list(again, { hash: HASH1 });
  await again.next("plugin.code.get", 30_000);
  giveCode(again, HASH1);
  await told(s, again, "running", HASH1);
  list(again, { hash: HASH4 });
  await again.next("plugin.code.get", 30_000);
  giveCode(again, HASH4);
  // Told as failed with the version that runs (HASH1).
  await told(s, again, "failed");
  list(again, { hash: HASH4 });
  await s.settle(1500);
}, { timeout: 120_000 });

scenario("plugins.test.ts:399", "with GASHO_PLUGINS=none no daemon part runs", async (s) => {
  const { c } = await start(s, true, { GASHO_PLUGINS: "none" });
  list(c, { hash: HASH1 });
  await s.settle(1500);
  await call(c, "version");
});

scenario("plugins.test.ts:408", "when gasho-daemon stops, each daemon part runs its stop at once, without waiting for its calls, and none starts again", async (s) => {
  const { d, c } = await start(s);
  list(c, { hash: HASH5 });
  await told(s, c, "running", HASH5);
  const requestId = "slow-1";
  c.send({ type: "plugin.request", requestId, plugin: "hello", method: "slow", timeoutMs: 60_000 });
  await d.waitForLog(/slow begins/, 10_000);
  const at = Date.now();
  const code = await d.stop();
  // A hot reload would wait for the call (up to 60 s here); the bound leaves room for a busy machine.
  s.fact("ended within 20 seconds", Date.now() - at < 20_000);
  s.fact("exit code", code);
  s.fact("its stop ran", found(d, "stopped").length === 1);
}, { timeout: 120_000 });

scenario("plugins.test.ts:467", "gasho-daemon ends (an update, a signal) only once its plugins' daemon parts have stopped", async (s) => {
  const { d, c } = await start(s);
  list(c, { hash: HASH5 });
  await told(s, c, "running", HASH5);
  s.fact("exit code", await d.stop());
  s.fact("its stop ran before", found(d, "stopped").length === 1);
}, { timeout: 120_000 });
