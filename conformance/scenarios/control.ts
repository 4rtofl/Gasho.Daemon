// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/control.test.ts (P in Gasho.Daemon#31's list of scenes): the control
// socket, and `gasho-daemon session` and `gasho-daemon worktree` through it. The original runs the commands against a
// fake daemon; here they run against gasho-daemon itself, with the fake claude (which lists a new session under a
// name of its own, `listedAs`, as Claude Code does).
import { spawn } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import path from "node:path";
import type { Connection } from "../lib/gasho.ts";
import { worktreeRepo } from "../lib/git.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

/** A trusted folder ("wt") with the daemon connected. */
async function setup(s: Scene, claude: Record<string, unknown> = {}) {
  const r = await s.connected();
  const folder = path.join(r.d.dir, "wt");
  fs.mkdirSync(folder);
  r.d.claude(claude);
  return { ...r, folder };
}

/** session.launch from the Gasho server, its id. */
async function launched(s: Scene, c: Connection, cwd: string, name?: string): Promise<string> {
  const r = (await c.command({ type: "session.launch", cwd, trust: true, ...(name ? { name } : {}) }, 60_000)) as { result: { sessionId: string } };
  await s.settle(1500);
  return r.result.sessionId;
}

scenario("control.test.ts:52", "the control socket answers one JSON line per request, only for its owner, and checks what it is sent", async (s) => {
  const { d, folder } = await setup(s);
  s.file(path.join(d.stateDir, "control.sock"));
  await s.control(d, { op: "session.launch", cwd: folder, name: "n", trust: true });
  await s.control(d, { op: "session.input", sessionId: "s" });
  await s.control(d, { op: "nope" });
  await s.control(d, undefined, "not json");
  await s.settle(1500);
}, { timeout: 120_000 });

scenario("control.test.ts:77", "a socket left behind by a daemon that ended is replaced", async (s) => {
  const g = await s.gasho();
  const d = await s.daemon();
  await s.register(d, g);
  // A daemon killed while it listened leaves its socket file, which nobody answers on.
  const file = path.join(d.stateDir, "control.sock");
  const child = spawn(process.execPath, ["-e", `require("net").createServer().listen(${JSON.stringify(file)}, () => console.log("up"))`], { stdio: ["ignore", "pipe", "ignore"] });
  await once(child.stdout!, "data");
  child.kill("SIGKILL");
  await once(child, "exit");
  s.fact("a socket is left", fs.statSync(file).isSocket());
  d.start();
  await g.welcome(1);
  await s.settle(1500);
  await s.cli(d, ["session", "list", "--json"]);
});

scenario("control.test.ts:97", "when the daemon does not run, the session commands say so and what to do", async (s) => {
  const g = await s.gasho();
  const d = await s.daemon();
  await s.register(d, g);
  for (const args of [["list"], ["launch", "--cwd", d.dir], ["send", "x", "--text", "hi"], ["remove", "x"]]) await s.cli(d, ["session", ...args]);
  await s.cli(d, ["worktree", "remove", d.dir]);
});

scenario("control.test.ts:160", "launch with a name renames the session first, waits until Claude Code lists it so, then types the prompt", async (s) => {
  const { d, folder } = await setup(s, { listedAs: "worktree-ab" });
  await s.cli(d, ["session", "launch", "--cwd", folder, "--name", "impl-79", "--trust", "--prompt", "do #79"]);
  await s.settle(2000);
}, { timeout: 120_000 });

scenario("control.test.ts:173", "launch without a name gives the name Claude Code lists, and a prompt can come from a file or standard input", async (s) => {
  const { d, folder } = await setup(s, { listedAs: "wt-9f" });
  fs.writeFileSync(path.join(d.dir, "p.md"), "from the file");
  await s.cli(d, ["session", "launch", "--cwd", folder, "--prompt-file", "p.md"]);
  await s.settle(1500);
  const other = path.join(d.dir, "wt2");
  fs.mkdirSync(other);
  await s.cli(d, ["session", "launch", "--cwd", other, "--prompt", "-"], { stdin: "from stdin" });
  await s.settle(1500);
}, { timeout: 180_000 });

scenario("control.test.ts:197", "a launch that fails says why, and nothing is typed", async (s) => {
  const { d, folder } = await setup(s, { trust: {} });
  await s.cli(d, ["session", "launch", "--cwd", folder, "--prompt", "hi"]);
  await s.cli(d, ["session", "launch"]);
  await s.cli(d, ["session", "launch", "--cwd", folder, "--prompt", "a", "--prompt-file", "b"]);
}, { timeout: 120_000 });

scenario("control.test.ts:209", "send finds the session by the name Claude Code lists, its Gasho name or its id", async (s) => {
  const { d, c, folder } = await setup(s);
  await launched(s, c, folder, "impl-79");
  const b = path.join(d.dir, "b");
  fs.mkdirSync(b);
  d.claude({ listedAs: "wt-ab" });
  const id2 = await launched(s, c, b, "review");
  d.claude({});
  fs.writeFileSync(path.join(d.dir, "msg.txt"), "from the file");
  // Each waits for what the session does with it, so that what is sent next does not depend on how fast it went.
  await s.cli(d, ["session", "send", "impl-79", "--text", "hello"]);
  await s.settle(2500);
  await s.cli(d, ["session", "send", "review", "--file", "msg.txt"]);
  await s.settle(2500);
  await s.cli(d, ["session", "send", id2, "-"], { stdin: "from stdin" });
  await s.settle(2500);
  await s.cli(d, ["session", "send", "nobody", "--text", "x"]);
  await s.cli(d, ["session", "send", "impl-79"]);
  // Two sessions named alike.
  const a2 = path.join(d.dir, "a2");
  fs.mkdirSync(a2);
  await launched(s, c, a2, "impl-79");
  await s.cli(d, ["session", "send", "impl-79", "--text", "x"]);
  await s.settle(1500);
}, { timeout: 240_000 });

scenario("control.test.ts:236", "list prints one line per session, or JSON", async (s) => {
  const { d, c, folder } = await setup(s);
  await s.cli(d, ["session", "list"]);
  await launched(s, c, folder, "impl-79");
  await s.cli(d, ["session", "list"]);
  await s.cli(d, ["session", "list", "--json"]);
  // A session whose folder is gone says so.
  fs.rmSync(folder, { recursive: true });
  await s.settle(2500);
  await s.cli(d, ["session", "list"]);
  await s.cli(d, ["session", "list", "--json"]);
}, { timeout: 120_000 });

scenario("control.test.ts:255", "--agent codex starts Codex: it has no terminal, and the list says which agent runs each session", async (s) => {
  // Without Codex here (GASHO_CODEX_BIN is /bin/false): what is asked of an agent gasho-daemon does not know.
  const { d, folder } = await setup(s);
  await s.cli(d, ["session", "launch", "--cwd", folder, "--agent", "gemini"]);
});

scenario("control.test.ts:277", "session remove finds the session as send does, removes it by its id, and says why when the daemon refuses", async (s) => {
  const { d, c, folder } = await setup(s);
  await launched(s, c, folder, "impl-79");
  fs.rmSync(folder, { recursive: true });
  await s.settle(2500);
  await s.cli(d, ["session", "remove", "impl-79"]);
  await s.cli(d, ["session", "remove", "nobody"]);
  await s.cli(d, ["session", "remove"]);
  await s.settle(1500);
}, { timeout: 120_000 });

scenario("control.test.ts:297", "worktree remove sends the folder as an absolute path, waits long enough, and prints what it removed or why not", async (s) => {
  const { d, c } = await s.connected();
  d.claude({});
  const t = worktreeRepo(path.join(d.dir, "git"));
  await launched(s, c, t.done, "impl-done");
  // A relative path, from the folder the command runs in.
  await s.cli(d, ["worktree", "remove", "repo-done"], { cwd: t.dir });
  fs.writeFileSync(path.join(t.wip, "new.txt"), "x");
  await s.cli(d, ["worktree", "remove", t.wip]);
  await s.cli(d, ["worktree", "remove", "--force", t.wip]);
  await s.settle(1500);
}, { timeout: 180_000 });

scenario("control.test.ts:340", "worktree name sends the folder as an absolute path with one name, or --clear, and prints the worktree's folder", async (s) => {
  const { d, c } = await s.connected();
  const t = worktreeRepo(path.join(d.dir, "git"));
  fs.mkdirSync(path.join(t.wip, "src"));
  // The Gasho server answers worktree.name.
  const answer = async (result: Record<string, unknown>) => {
    const m = await c.next((m) => m.type === "worktree.name", 15_000);
    c.send({ type: "worktree.name.result", requestId: m.requestId, result });
  };
  await Promise.all([s.cli(d, ["worktree", "name", "src", "#255 name"], { cwd: t.wip }), answer({ ok: true })]);
  await Promise.all([s.cli(d, ["worktree", "name", "--clear", t.wip]), answer({ ok: true })]);
  await Promise.all([s.cli(d, ["worktree", "name", t.wip, "x"]), answer({ ok: false, error: "名前を付けられません。" })]);
  // Unquoted, "#255 name" would reach it as two words (or none, after a shell's "#").
  await s.cli(d, ["worktree", "name", t.wip, "255", "name"]);
  await s.cli(d, ["worktree", "name", t.wip]);
  await s.cli(d, ["worktree", "name", t.wip, "x", "--clear"]);
  await s.cli(d, ["worktree", "name", t.wip, "--force"]);
});

scenario("control.test.ts:378", "through the socket, a launch is Daemon.launch, and the rename and the prompt wait on its input queue in that order", async (s) => {
  const { d, c, folder } = await setup(s, { listedAs: "wt-3c" });
  await s.cli(d, ["session", "launch", "--cwd", folder, "--name", "impl", "--trust", "--prompt", "はじめて"]);
  await s.settle(2000);
  await s.cli(d, ["session", "list", "--json"]);
  void c;
}, { timeout: 120_000 });

scenario("control.test.ts:471", "launch --chrome asks for Claude in Chrome, and the answer says the session has it", async (s) => {
  const { d, folder } = await setup(s, { chrome: true });
  await s.cli(d, ["session", "launch", "--cwd", folder, "--chrome"]);
  await s.settle(1500);
}, { timeout: 120_000 });

scenario("control.test.ts:483", "fork finds the session as send does, forks it by its id with --chrome, then types the prompt into the copy", async (s) => {
  const { d, c, folder } = await setup(s, { chrome: true });
  const id = await launched(s, c, folder, "impl-79");
  await c.command({ type: "session.input", sessionId: id, text: "はじめ" }, 30_000);
  await s.settle(1500);
  await s.cli(d, ["session", "fork", "impl-79", "--name", "impl-79-chrome", "--chrome", "--prompt", "check it"]);
  await s.settle(2000);
}, { timeout: 180_000 });

scenario("control.test.ts:516", "a fork that fails says why, and nothing is typed; fork needs a session", async (s) => {
  const { d, c, folder } = await setup(s);
  // No conversation yet.
  await launched(s, c, folder, "s");
  await s.cli(d, ["session", "fork", "s", "--chrome", "--prompt", "hi"]);
  await s.cli(d, ["session", "fork", "--chrome"]);
  await s.cli(d, ["session", "fork", "nobody"]);
  await s.settle(1500);
}, { timeout: 120_000 });

scenario("control.test.ts:561", "launch from a session's Claude Code passes that session on as the parent, and says it remembered it", async (s) => {
  const { d, c, folder } = await setup(s, { listedAs: "wt-9f" });
  const parent = path.join(d.dir, "parent");
  fs.mkdirSync(parent);
  const pid = await launched(s, c, parent, "parent");
  await s.cli(d, ["session", "launch", "--cwd", folder], { env: { CLAUDE_CODE_SESSION_ID: pid } });
  await s.control(d, { op: "session.launch", cwd: folder, launchedBy: 1 });
  await s.settle(1500);
}, { timeout: 120_000 });
