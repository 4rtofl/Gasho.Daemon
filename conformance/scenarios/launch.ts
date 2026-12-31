// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/launch.test.ts (P in Gasho.Daemon#31's list of scenes): starting a
// session of Claude Code in a terminal of gasho-daemon (session.launch from the Gasho server, `gasho-daemon session
// launch`), with the fake claude drawing the screens Claude Code draws before its prompt box (fakes/claude.ts).
// Where the original reads what the terminal was started with, the scenario has the fake claude's record of its run
// (args, folder, environment, the keys it was sent).
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import type { Connection } from "../lib/gasho.ts";
import type { Daemon } from "../lib/daemon.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const PERMISSIONS_WARNING = [
  " ⚠ This folder pre-approves 1 tool permission in",
  " .claude/settings.json:",
  "   Bash(ls:*)",
  " These will apply without asking. Only proceed if",
  " you trust this configuration.",
].join("\n");

/** A folder Claude Code does not trust yet ("cloned"), with the daemon connected; `claude` is the fake's table. */
async function setup(s: Scene, claude: Record<string, unknown> = { trust: {} }) {
  const { d, c } = await s.connected();
  const folder = path.join(d.dir, "cloned");
  fs.mkdirSync(folder);
  d.claude(claude);
  return { d, c, folder };
}

/** session.launch from the Gasho server; its result, and the sessions gasho-daemon tells once it has started. */
async function launch(s: Scene, c: Connection, cmd: Record<string, unknown>) {
  const r = await c.command({ type: "session.launch", ...cmd }, 60_000);
  await s.settle(1500);
  return r;
}

/** The control socket's sessions as `gasho-daemon session list --json` gives them. */
const list = (s: Scene, d: Daemon) => s.cli(d, ["session", "list", "--json"]);

scenario("launch.test.ts:252", "without trust, the launch stops at the question: nothing is pressed, and Claude Code's warnings come back", async (s) => {
  const { d, c, folder } = await setup(s, { trust: { warnings: [PERMISSIONS_WARNING] } });
  await launch(s, c, { cwd: folder, name: "clone-test" });
  await list(s, d);
});

scenario("launch.test.ts:270", "with trust, the cursor is moved to yes before the one Enter, and the session starts", async (s) => {
  const { d, c, folder } = await setup(s);
  await launch(s, c, { cwd: folder, name: "clone-test", trust: true });
  await list(s, d);
});

scenario("launch.test.ts:296", "with `claude agents` printing nothing, the session starts with the id in Claude Code's file", async (s) => {
  const { d, c, folder } = await setup(s, { trust: {}, emptyAgents: true, sessionFile: true });
  await launch(s, c, { cwd: folder, name: "clone-test", trust: true });
  await list(s, d);
});

scenario(
  "launch.test.ts:307",
  "with `claude agents` printing nothing, a Claude Code that ends before it has a session id fails the launch, and its terminal is closed",
  async (s) => {
    const { d, c, folder } = await setup(s, { emptyAgents: true, sessionFile: true, exitAtOnce: 0 });
    await launch(s, c, { cwd: folder, name: "clone-test", trust: true });
    await list(s, d);
  },
  { timeout: 240_000 },
);

scenario("launch.test.ts:323", "the status line the user set up for the folder keeps running, through the relay", async (s) => {
  const { c, folder } = await setup(s);
  fs.mkdirSync(path.join(folder, ".claude"));
  fs.writeFileSync(path.join(folder, ".claude", "settings.json"), JSON.stringify({ statusLine: { type: "command", command: "./line.sh", padding: 0 } }));
  await launch(s, c, { cwd: folder, name: "clone-test", trust: true });
});

scenario("launch.test.ts:336", "the question about the folder's MCP servers that follows is answered with Esc, and the launch says so", async (s) => {
  const { c, folder } = await setup(s, { trust: {}, mcp: true });
  await launch(s, c, { cwd: folder, trust: true });
});

scenario("launch.test.ts:349", "with chrome, Claude Code starts with --chrome, its explanation is closed with Enter, and the session keeps it", async (s) => {
  const { d, folder } = await setup(s, { trust: {}, chrome: true });
  await s.cli(d, ["session", "launch", "--cwd", folder, "--name", "browse", "--trust", "--chrome"]);
  await s.settle(1500);
  await list(s, d);
});

scenario("launch.test.ts:363", "without chrome, Claude Code starts as before, and an explanation of Claude in Chrome is not answered", async (s) => {
  const { d, folder } = await setup(s, { trust: {}, chrome: true });
  await s.cli(d, ["session", "launch", "--cwd", folder, "--name", "plain", "--trust"]);
  await s.settle(1500);
  await list(s, d);
});

scenario("launch.test.ts:377", "with an effort level, Claude Code starts with --effort", async (s) => {
  const { c, folder } = await setup(s);
  await launch(s, c, { cwd: folder, name: "deep", trust: true, agent: "claude", effort: "high" });
});

scenario("launch.test.ts:387", "with a model, Claude Code starts with --model, before --effort", async (s) => {
  const { c, folder } = await setup(s);
  await launch(s, c, { cwd: folder, name: "tuned", trust: true, agent: "claude", effort: "high", model: "opus" });
});

scenario("launch.test.ts:397", "Codex is not started with Claude in Chrome", async (s) => {
  const { d, folder } = await setup(s);
  await s.cli(d, ["session", "launch", "--cwd", folder, "--name", "x", "--trust", "--agent", "codex", "--chrome"]);
});

/** Sends `text` to a session, as typed in Gasho's screen. */
const input = (c: Connection, sessionId: string, text: string) => c.command({ type: "session.input", sessionId, text }, 30_000);

/** Waits for the sessions that have `sessionId`, with `previous` among its earlier ids when given. */
const listed = (c: Connection, sessionId: string, previous?: string) =>
  c.next(
    (m) =>
      m.type === "sessions" &&
      (m.sessions as { sessionId: string; previousSessionIds?: string[] }[]).some(
        (x) => x.sessionId === sessionId && (!previous || (x.previousSessionIds ?? []).includes(previous)),
      ),
    30_000,
  );

/** The session's id after /clear: sent "/clear", and waited for under the new id. */
async function clear(s: Scene, d: Daemon, c: Connection, sessionId: string): Promise<string> {
  await input(c, sessionId, "/clear");
  for (let i = 0; i < 100; i++) {
    const rows = (d.claudeLog().filter((e) => e.call) as { pid: number }[]).map((e) => e.pid);
    const file = path.join(d.home, ".gasho-e2e", "claude-sessions");
    for (const name of fs.existsSync(file) ? fs.readdirSync(file) : []) {
      const row = JSON.parse(fs.readFileSync(path.join(file, name), "utf8")) as { sessionId: string; pid: number };
      if (rows.includes(row.pid) && row.sessionId !== sessionId && !seen.has(row.sessionId)) {
        seen.add(row.sessionId);
        await listed(c, row.sessionId, sessionId);
        await s.settle(1000);
        return row.sessionId;
      }
    }
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`no new id after /clear of ${sessionId}`);
}
const seen = new Set<string>();

/** The folder Claude Code was given for its temporary files (CLAUDE_CODE_TMPDIR), at its last start. */
function claudeTmp(d: Daemon): string | undefined {
  const runs = d.claudeLog().filter((e) => (e.call as { tty?: boolean } | undefined)?.tty);
  return (runs.at(-1)?.call as { env: Record<string, string> } | undefined)?.env.CLAUDE_CODE_TMPDIR;
}

/** A session's temporary folder as Claude Code leaves it, last changed long ago (launch.test.ts's oldTmpFolder). */
function oldTmpFolder(root: string, sessionId: string): string {
  const dir = path.join(root, `claude-${process.getuid?.() ?? 0}`, "-home-rg-repo", sessionId);
  fs.mkdirSync(path.join(dir, "scratchpad"), { recursive: true });
  const long = new Date(Date.now() - 30 * 24 * 60 * 60_000);
  fs.utimesSync(path.join(dir, "scratchpad"), long, long);
  fs.utimesSync(dir, long, long);
  return dir;
}

/** Started from Gasho in `folder` (trusted), its id. */
async function started(s: Scene, c: Connection, folder: string, name: string): Promise<string> {
  const r = (await launch(s, c, { cwd: folder, name, trust: true })) as { result: { ok: boolean; sessionId: string } };
  if (!r.result.ok) throw new Error(`the launch of ${name} failed`);
  return r.result.sessionId;
}

scenario("launch.test.ts:409", "a fork of a session with Claude in Chrome has it, and a fork can ask for it", async (s) => {
  const { d, c, folder } = await setup(s, { trust: {}, chrome: true });
  const plain = await started(s, c, folder, "plain");
  const browsing = JSON.parse((await s.cli(d, ["session", "launch", "--cwd", folder, "--name", "browsing", "--trust", "--chrome"])).stdout).sessionId as string;
  // A fork opens the conversation: each has one.
  for (const id of [plain, browsing]) {
    await input(c, id, "はじめ");
    await s.settle(5000);
  }
  d.claude({ chrome: true });
  await s.cli(d, ["session", "fork", "plain", "--name", "f1"]);
  await s.cli(d, ["session", "fork", "plain", "--name", "f2", "--chrome"]);
  await s.cli(d, ["session", "fork", "browsing", "--name", "f3"]);
  await s.settle(5000);
  await list(s, d);
}, { timeout: 240_000 });

scenario("launch.test.ts:440", "ending sessions opened outside Gasho signals the process `claude agents` lists for each, and kills none that stays", async (s) => {
  const { d, c } = await s.connected();
  await s.session(d, c, { sessionId: "out-1" });
  // One that does not end on SIGTERM (the folder in its arguments, for the clean-up).
  const stays = spawn("sh", ["-c", 'trap "" TERM; while :; do sleep 1; done', d.dir], { stdio: "ignore" });
  await s.session(d, c, { sessionId: "out-2", pid: stays.pid });
  const pids = d.claudeAgents().map((r) => r.pid as number);
  await c.command({ type: "session.end", sessionIds: ["out-1", "out-2", "gone"] }, 60_000);
  await new Promise((r) => setTimeout(r, 300));
  s.fact("running", pids.map((pid) => { try { process.kill(pid, 0); return true; } catch { return false; } }));
  stays.kill("SIGKILL");
}, { timeout: 120_000 });

scenario("launch.test.ts:464", "after a restart, no sessions are sent before the first refresh has ended, also one that failed", async (s) => {
  const { d, c } = await s.connected({}, (d) => d.claude({ answers: [{ args: ["agents"], stdout: "not json" }] }));
  d.claude({ answers: [] });
  await s.session(d, c, { sessionId: "s1" });
});

scenario("launch.test.ts:547", "after /clear, a session started from Gasho goes on under its new id, with its waiting inputs and attachments", async (s) => {
  const { d, c, folder } = await setup(s);
  const old = await started(s, c, folder, "-wip");
  await input(c, old, "はじめ");
  const now = await clear(s, d, c, old);
  await list(s, d);
  s.file(path.join(d.stateDir, "managed.json"));
  // gasho-daemon session send <the id from before> finds it.
  await s.cli(d, ["session", "send", old, "--text", "次の指示"]);
  await s.settle(5000);
  await c.command({ type: "session.remove", sessionId: now }, 30_000);
  await s.settle(5000);
  await list(s, d);
}, { timeout: 240_000 });

scenario("launch.test.ts:772", "the conversation from before /clear, opened again when `claude agents` fails, is no longer sent among the session's earlier ids", async (s) => {
  const { d, c, folder } = await setup(s);
  const old = await started(s, c, folder, "-wip");
  await input(c, old, "前の会話");
  await clear(s, d, c, old);
  d.claude({ answers: [{ args: ["agents"], stdout: "not json" }], sessionFile: true });
  await c.command({ type: "session.resume", sessionId: old }, 60_000);
  await s.settle(3000);
}, { timeout: 240_000 });

scenario("launch.test.ts:814", "a new session, one opened again and a fork are all given the same temporary folder", async (s) => {
  const { d, c, folder } = await setup(s);
  const id = await started(s, c, folder, "s");
  await input(c, id, "はじめ");
  await s.settle(4000);
  await s.cli(d, ["session", "fork", "s", "--name", "f"]);
  await s.settle(4000);
  s.fact("the temporary folder is there", fs.existsSync(claudeTmp(d) ?? "/nonexistent"));
}, { timeout: 240_000 });

scenario("launch.test.ts:829", "with a temporary folder that cannot be used, Claude Code starts with its default one", async (s) => {
  const { d, c } = await s.connected({}, (d) => fs.chmodSync(path.join(d.dir, "claude-tmp"), 0o555));
  const folder = path.join(d.dir, "cloned");
  fs.mkdirSync(folder);
  d.claude({});
  try {
    const id = await started(s, c, folder, "s");
    await input(c, id, "はじめ");
    await s.settle(1500);
    await s.cli(d, ["session", "fork", "s", "--name", "f"]);
    await s.settle(1500);
  } finally {
    fs.chmodSync(path.join(d.dir, "claude-tmp"), 0o755);
  }
}, { timeout: 240_000 });

scenario("launch.test.ts:850", "removing a session removes its temporary folder once its Claude Code has ended, and only then", async (s) => {
  const { d, c, folder } = await setup(s);
  const id = await started(s, c, folder, "s");
  const root = claudeTmp(d)!;
  const mine = oldTmpFolder(root, id);
  const kept = oldTmpFolder(root, "11111111-2222-3333-4444-777777777777");
  await c.command({ type: "session.remove", sessionId: id }, 30_000);
  for (let i = 0; i < 40 && fs.existsSync(mine); i++) await new Promise((r) => setTimeout(r, 100));
  s.fact("its folder is there", fs.existsSync(mine));
  s.fact("another's folder is there", fs.existsSync(kept));
}, { timeout: 120_000 });

scenario("launch.test.ts:875", "a temporary folder that cannot be removed does not fail the removal of the session", async (s) => {
  const { d, c, folder } = await setup(s);
  const id = await started(s, c, folder, "s");
  const dir = oldTmpFolder(claudeTmp(d)!, id);
  fs.chmodSync(path.dirname(dir), 0o555);
  try {
    await c.command({ type: "session.remove", sessionId: id }, 30_000);
    await s.settle(3000);
    s.fact("its folder is there", fs.existsSync(dir));
  } finally {
    fs.chmodSync(path.dirname(dir), 0o755);
  }
}, { timeout: 120_000 });

/** A record of Claude Code's SendUserFile in a transcript, sending `files` (as Claude Code 2.1.318 records it). */
function sent(cwd: string, files: string[]): string {
  const call = {
    type: "assistant",
    uuid: `a-${path.basename(files[0] ?? "")}`,
    cwd,
    timestamp: "2026-11-15T09:00:00.000Z",
    message: { model: "claude-opus-5-5", content: [{ type: "tool_use", id: "t1", name: "SendUserFile", input: { files, status: "normal" } }] },
  };
  return `${JSON.stringify(call)}\n`;
}

scenario("launch.test.ts:920", "a folder stays while a running session shows a file from it, but a session's own files do not keep it", async (s) => {
  const { d, c, folder } = await setup(s);
  // The user id is in the files' paths (a runner's is not this one's).
  s.secret(`claude-${process.getuid?.() ?? 0}`, "claude-<uid>");
  const transcript = (cwd: string, id: string) => path.join(d.home, ".claude", "projects", cwd.replace(/[^a-zA-Z0-9]/g, "-"), `${id}.jsonl`);
  const shown = await started(s, c, folder, "shown");
  const own = await started(s, c, folder, "own");
  const root = claudeTmp(d)!;
  const shownDir = oldTmpFolder(root, shown);
  const ownDir = oldTmpFolder(root, own);
  // A session started outside Gasho shows an image from the first one's folder; the second shows one of its own.
  const work = path.join(d.dir, "work");
  fs.mkdirSync(path.dirname(transcript(work, "viewer")), { recursive: true });
  fs.writeFileSync(transcript(work, "viewer"), sent(work, [path.join(shownDir, "scratchpad", "a.png")]));
  fs.mkdirSync(path.dirname(transcript(folder, own)), { recursive: true });
  fs.appendFileSync(transcript(folder, own), sent(folder, [path.join(ownDir, "scratchpad", "b.png")]));
  await s.session(d, c, { sessionId: "viewer" });
  await s.settle(1500);
  await c.command({ type: "session.remove", sessionId: shown }, 30_000);
  await c.command({ type: "session.remove", sessionId: own }, 30_000);
  for (let i = 0; i < 40 && fs.existsSync(ownDir); i++) await new Promise((r) => setTimeout(r, 100));
  await s.settle(1500);
  s.fact("the folder shown by another is there", fs.existsSync(shownDir));
  s.fact("the folder of its own files is there", fs.existsSync(ownDir));
}, { timeout: 120_000 });

scenario("launch.test.ts:1016", "a session Gasho starts loads its plugin, the hook that stops work in a worktree, and the rule; the status line stays", async (s) => {
  const { c, folder } = await setup(s);
  await launch(s, c, { cwd: folder, name: "plain", trust: true });
});

scenario("launch.test.ts:1032", "a launch from another session remembers it as the parent, by the id it has now", async (s) => {
  const { d, c, folder } = await setup(s);
  const parentCwd = path.join(d.dir, "parent");
  fs.mkdirSync(parentCwd);
  d.claude({});
  const before = await started(s, c, parentCwd, "parent");
  const now = await clear(s, d, c, before);
  const child = path.join(folder, "child");
  fs.mkdirSync(child);
  await s.cli(d, ["session", "launch", "--cwd", child, "--name", "child", "--trust"], { env: { CLAUDE_CODE_SESSION_ID: before } });
  await s.settle(1500);
  // The parent goes on under a new id (/clear): the child names it by that one.
  const later = await clear(s, d, c, now);
  await list(s, d);
  // Once Gasho no longer keeps the parent, it stays as it was remembered.
  await c.command({ type: "session.remove", sessionId: later }, 30_000);
  await s.settle(1500);
  await list(s, d);
}, { timeout: 240_000 });

scenario("launch.test.ts:1053", "a session gasho-daemon does not know of is no parent", async (s) => {
  const { d, folder } = await setup(s);
  await s.cli(d, ["session", "launch", "--cwd", folder, "--name", "child", "--trust"], { env: { CLAUDE_CODE_SESSION_ID: "stranger" } });
  await s.settle(1500);
  await list(s, d);
});

scenario("launch.test.ts:1063", "a launch from the control socket starts with the Gasho server's default model and effort level", async (s) => {
  const { g, d, c, folder } = await (async () => {
    const r = await setup(s, {});
    return { ...r, g: s.gashos[0]! };
  })();
  let n = 0;
  const launchHere = async () => {
    const dir = path.join(folder, `d${++n}`);
    fs.mkdirSync(dir);
    await s.cli(d, ["session", "launch", "--cwd", dir, "--name", `defaults-${n}`, "--trust"]);
    await s.settle(1000);
  };
  // The Gasho server has told nothing (an older one never does): the arguments are those of before.
  await launchHere();
  c.send({ type: "launch.defaults", model: "opus", effort: "high" });
  await s.settle(500);
  await launchHere();
  // Set back to Claude Code's own defaults.
  c.send({ type: "launch.defaults" });
  await s.settle(500);
  await launchHere();
  // Forgotten at the next welcome, after which a Gasho server that has them says them again.
  c.send({ type: "launch.defaults", model: "opus", effort: "high" });
  await s.settle(500);
  c.close(1011, "");
  await g.welcome(2);
  await s.settle(1500);
  await launchHere();
}, { timeout: 240_000 });
