// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/claude-tmp.test.ts (P in Gasho.Daemon#31's list of scenes): the
// temporary folder gasho-daemon gives the Claude Codes it starts (CLAUDE_CODE_TMPDIR, `<root>/claude-<uid>/<folder>/
// <session id>/`), where it is, how it is made ready, and how the folders of sessions are removed (with a session, and
// by the clean-up of those that have not changed for 72 hours). The original calls the functions with a folder and a
// time of its own; here gasho-daemon runs on the scene's folders, made before it starts (the first clean-up comes after
// the first reading of the sessions) or while it runs, and what is left is recorded. The other tests of the file
// (sessionOfTmpFile, the ids looked for, links at every level, a session opened again while being read) are R.
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection } from "../lib/gasho.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const UID = process.getuid?.() ?? 0;
const A = "0b4d15fc-2468-4535-a574-5db3ba695366";
const B = "8b2865d0-3f0c-4a4c-9e0c-14092681530e";
const C = "e2f97bb2-a44c-41b3-a9a6-24b4ade72272";
/** A session whose old folder the first clean-up removes: when it is gone, the clean-up is done. */
const GONE = "11111111-2222-3333-4444-000000000000";
const HOUR = 60 * 60_000;
const MAX_AGE = 72 * HOUR;

/** Names this machine's user id in the recording (a runner's is not this one's), and the sessions' ids. */
function users(s: Scene): void {
  s.secret(`claude-${UID + 1}`, "claude-<another uid>");
  s.secret(`claude-${UID}`, "claude-<uid>");
  for (const [id, name] of [[A, "A"], [B, "B"], [C, "C"], [GONE, "gone"]]) s.secret(id, `<${name}>`);
}

/** The folder in `base` of a gasho-daemon whose state is in `stateDir` (claudeTmpRoot). */
const rootIn = (base: string, stateDir: string) => path.join(base, createHash("sha256").update(path.resolve(stateDir)).digest("hex").slice(0, 12));
/** `d`'s folder, in GASHO_CLAUDE_TMPDIR. */
const rootOf = (d: Daemon) => rootIn(d.env.GASHO_CLAUDE_TMPDIR ?? "", d.stateDir);
/** Where `d` puts its folder: GASHO_CLAUDE_TMPDIR, or gasho's in the cache folder. */
const base = (d: Daemon) => d.env.GASHO_CLAUDE_TMPDIR || path.join(d.env.XDG_CACHE_HOME ?? "", "gasho", "claude-tmp");
/** The folder of a gasho-daemon with another state folder, beside `d`'s. */
const another = (d: Daemon) => rootIn(base(d), path.join(d.dir, "another-state"));
const project = (root: string, name = "-home-rg-repo", uid = UID) => path.join(root, `claude-${uid}`, name);

/** Sets the time of a folder and all that is in it. */
function age(dir: string, at: number): void {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const file = path.join(dir, entry.name);
    if (entry.isDirectory()) age(file, at);
    else fs.lutimesSync(file, new Date(at), new Date(at));
  }
  fs.lutimesSync(dir, new Date(at), new Date(at));
}

/** A session's folder as Claude Code leaves it, last changed `ago` ms ago. */
function session(project: string, id: string, ago: number): string {
  const dir = path.join(project, id);
  fs.mkdirSync(path.join(dir, "scratchpad"), { recursive: true });
  fs.mkdirSync(path.join(dir, "tasks"));
  fs.writeFileSync(path.join(dir, "scratchpad", "note.txt"), "x");
  age(dir, Date.now() - ago);
  return dir;
}

/** All that is in `dir`, folders with "/" and links with where they point. */
function tree(dir: string): string[] {
  if (!fs.existsSync(dir)) return [];
  const out: string[] = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
    const file = path.join(dir, entry.name);
    if (entry.isSymbolicLink()) out.push(`${file} -> ${fs.readlinkSync(file)}`);
    else if (entry.isDirectory()) out.push(`${file}/`, ...tree(file));
    else out.push(file);
  }
  return out;
}

/** Waits (up to 15 seconds) for `file` to be gone, then for all to be quiet. */
async function gone(s: Scene, file: string): Promise<void> {
  for (let i = 0; i < 150 && fs.existsSync(file); i++) await new Promise((r) => setTimeout(r, 100));
  await s.settle(1000);
}

/** gasho-daemon started on folders `made` before it starts, with its first clean-up done; what is left in `base`. */
async function swept(s: Scene, made: (d: Daemon) => void, opts: { env?: Record<string, string> } = {}): Promise<{ d: Daemon; c: Connection }> {
  users(s);
  let canary = "";
  const { d, c } = await s.connected(opts, (d) => {
    canary = session(project(rootIn(base(d), d.stateDir), "-canary"), GONE, MAX_AGE + HOUR);
    made(d);
  });
  await gone(s, canary);
  return { d, c };
}

/** A session started from Gasho in `<dir>/work`; its id. */
async function started(s: Scene, d: Daemon, c: Connection, name: string): Promise<string> {
  const folder = path.join(d.dir, "work");
  fs.mkdirSync(folder, { recursive: true });
  d.claude({ trust: {} });
  const r = (await c.command({ type: "session.launch", cwd: folder, name, trust: true }, 60_000)) as { result: { ok: boolean; sessionId: string } };
  await s.settle(1500);
  if (!r.result.ok) throw new Error(`the launch of ${name} failed`);
  s.secret(r.result.sessionId, `<session ${name}>`);
  return r.result.sessionId;
}

scenario("claude-tmp.test.ts:48", "the folder is in the one chosen with an absolute path, or in gasho's in the cache folder", async (s) => {
  users(s);
  // As the scenes run: an absolute GASHO_CLAUDE_TMPDIR. Then a relative one, an empty one, and no cache folder either.
  for (const env of [{}, { GASHO_CLAUDE_TMPDIR: "relative/tmp" }, { GASHO_CLAUDE_TMPDIR: "" }, { GASHO_CLAUDE_TMPDIR: "", XDG_CACHE_HOME: "" }]) {
    const { d, c } = await s.connected({ env });
    await started(s, d, c, "s");
  }
}, { timeout: 240_000 });

scenario("claude-tmp.test.ts:58", "a daemon with another state folder has another folder, and its clean-up leaves the first one's sessions alone", async (s) => {
  for (const env of [{}, { GASHO_CLAUDE_TMPDIR: "" }]) {
    const { d } = await swept(
      s,
      (d) => {
        session(project(another(d), "-home-rg-app"), A, 100 * HOUR);
        session(project(rootIn(base(d), d.stateDir), "-home-rg-app"), B, 100 * HOUR);
      },
      { env },
    );
    s.fact("left in its own", tree(rootIn(base(d), d.stateDir)));
    s.fact("left in another's", tree(another(d)));
  }
}, { timeout: 120_000 });

scenario("claude-tmp.test.ts:79", "a folder is ready when Claude Code can make its own in it, and leaves nothing of the try behind", async (s) => {
  users(s);
  const { d, c } = await s.connected();
  const base = d.env.GASHO_CLAUDE_TMPDIR ?? "";
  const root = rootOf(d);
  // Not there yet: it is made.
  await started(s, d, c, "fresh");
  s.fact("made", tree(base));
  // Already there, so that making it succeeds: with a read-only claude-<uid> in it, and read-only itself. Claude Code is
  // then started with its own folder.
  fs.chmodSync(path.join(root, `claude-${UID}`), 0o555);
  try {
    await started(s, d, c, "inner");
  } finally {
    fs.chmodSync(path.join(root, `claude-${UID}`), 0o755);
  }
  fs.rmSync(path.join(root, `claude-${UID}`), { recursive: true });
  fs.chmodSync(root, 0o555);
  try {
    await started(s, d, c, "read-only");
  } finally {
    fs.chmodSync(root, 0o755);
  }
  // Below a file.
  fs.rmSync(base, { recursive: true });
  fs.writeFileSync(base, "x");
  await started(s, d, c, "file");
}, { timeout: 240_000 });

scenario("claude-tmp.test.ts:112", "removing a session removes its folder in every working folder, and nothing else", async (s) => {
  users(s);
  const { d, c } = await s.connected();
  const id = await started(s, d, c, "s");
  const root = rootOf(d);
  const mine = session(project(root), id, 0);
  session(project(root, "-home-rg-other"), id, 0);
  session(project(root), B, 0);
  await c.command({ type: "session.remove", sessionId: id }, 30_000);
  await gone(s, mine);
  s.fact("left", tree(d.env.GASHO_CLAUDE_TMPDIR ?? ""));
}, { timeout: 120_000 });

scenario("claude-tmp.test.ts:161", "a link inside a session's folder is removed, and what it points to stays", async (s) => {
  users(s);
  const { d, c } = await s.connected();
  const id = await started(s, d, c, "s");
  const outside = path.join(d.dir, "outside.txt");
  fs.writeFileSync(outside, "keep");
  const mine = session(project(rootOf(d)), id, 0);
  fs.symlinkSync(outside, path.join(mine, "scratchpad", "link"));
  await c.command({ type: "session.remove", sessionId: id }, 30_000);
  await gone(s, mine);
  s.fact("left", tree(d.env.GASHO_CLAUDE_TMPDIR ?? ""));
  s.fact("what it pointed to", fs.readFileSync(outside, "utf8"));
}, { timeout: 120_000 });

scenario("claude-tmp.test.ts:176", "the clean-up removes what has not changed for 72 hours, and keeps what has", async (s) => {
  const { d } = await swept(s, (d) => {
    const p = project(rootOf(d));
    session(p, A, MAX_AGE + HOUR);
    session(p, B, MAX_AGE - HOUR);
    // Old itself, but with one file written lately, deep inside.
    const touched = session(p, C, MAX_AGE + HOUR);
    const lately = new Date(Date.now() - HOUR);
    fs.lutimesSync(path.join(touched, "scratchpad", "note.txt"), lately, lately);
  });
  s.fact("left", tree(d.env.GASHO_CLAUDE_TMPDIR ?? ""));
});

scenario("claude-tmp.test.ts:194", "the empty folder Claude Code makes at each start, under an id no session uses, goes after 72 hours too", async (s) => {
  const { d } = await swept(s, (d) => {
    const p = project(rootOf(d));
    for (const [id, ago] of [[A, MAX_AGE - HOUR], [B, MAX_AGE + HOUR]] as const) {
      const dir = path.join(p, id);
      fs.mkdirSync(path.join(dir, "scratchpad"), { recursive: true });
      age(dir, Date.now() - ago);
    }
  });
  s.fact("left", tree(d.env.GASHO_CLAUDE_TMPDIR ?? ""));
});

scenario("claude-tmp.test.ts:208", "the clean-up keeps the folder of a session in use, however old", async (s) => {
  const { d } = await swept(s, (d) => {
    const cwd = path.join(d.dir, "work");
    fs.mkdirSync(cwd);
    s.pid(d.agent({ sessionId: A, cwd }), "a");
    session(project(rootOf(d)), A, 30 * 24 * HOUR);
  });
  s.fact("left", tree(d.env.GASHO_CLAUDE_TMPDIR ?? ""));
});

scenario("claude-tmp.test.ts:234", "the clean-up touches only sessions' folders in claude-<uid> of the folder it is given", async (s) => {
  const { d } = await swept(s, (d) => {
    const root = rootOf(d);
    const long = 365 * 24 * HOUR;
    // Another user's, one beside claude-<uid>, one outside, one with another name, and a file.
    session(project(root, "-home-x", UID + 1), A, long);
    session(path.join(root, "not-claude"), A, long);
    session(path.join(d.dir, "outside"), A, long);
    const p = project(root);
    fs.mkdirSync(path.join(p, "not-a-session"), { recursive: true });
    fs.writeFileSync(path.join(p, C), "x");
    age(p, Date.now() - long);
  });
  s.fact("left", tree(d.env.GASHO_CLAUDE_TMPDIR ?? ""));
  s.fact("outside", tree(path.join(d.dir, "outside")));
});

scenario("claude-tmp.test.ts:255", "a folder that does not exist yet is nothing to clean up", async (s) => {
  users(s);
  const { d, c } = await s.connected();
  // Its first clean-up has nothing to read.
  await s.settle(3000);
  s.fact("at the start", tree(d.env.GASHO_CLAUDE_TMPDIR ?? ""));
  // Nor has the removal of a session, once the folder is gone.
  const id = await started(s, d, c, "s");
  fs.rmSync(rootOf(d), { recursive: true });
  await c.command({ type: "session.remove", sessionId: id }, 30_000);
  await s.settle(3000);
  s.fact("after the removal", tree(d.env.GASHO_CLAUDE_TMPDIR ?? ""));
}, { timeout: 120_000 });
