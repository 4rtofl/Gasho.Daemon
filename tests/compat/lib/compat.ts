// A scene of the file compatibility tests (Gasho.Daemon#31's 3, #37's 2): one gasho-daemon writes its files, and then
// another reads them, on the same folders, as when a working server goes from the TypeScript gasho-daemon to the Rust
// one or back (`current` is switched: Daemon.use). It is built on the parity tests' tools (tests/parity/lib/): the fake
// Gasho server, the fake claude, gh, npm and codex, and the placeholders of the recordings.
//
// A scene has three parts:
// - write: the first gasho-daemon is driven from outside (its command line, the fake Gasho server, the fake claude)
//   until it has saved what the scene is about, and is stopped. The files it wrote (`files`, those `compared`) are
//   recorded as "written".
// - read: the second gasho-daemon starts on those files, and what it does with them is recorded, as the parity tests
//   record it (what the Gasho server is sent, what the fake claude is typed, the files it saves again).
// Each scene runs for the pairs COMPAT_PAIRS names (writer>reader). Every pair must record what the TypeScript
// gasho-daemon recorded writing and reading its own files (ts>ts, recordings/<file>/<line>.json), but for the
// differences differences.json approved:
// - ts>rust: the Rust gasho-daemon reads what the TypeScript one wrote.
// - rust>ts: the TypeScript gasho-daemon reads what the Rust one wrote.
// - rust>rust: the Rust gasho-daemon writes what the TypeScript one wrote ("written"), and reads it as it reads its own.
// - fixture>rust: the Rust gasho-daemon reads what the TypeScript one wrote when the recording was made, kept in
//   fixtures/<file>/<line>.json (paths, ports and times as placeholders, made this run's again). It needs no
//   TypeScript gasho-daemon, as CI has none. Only scenes whose files alone hold the state (no process of the writer is
//   left that the reader takes over) have one.
//
// PARITY_MODE=record runs ts>ts twice, checks that both recorded the same, and writes the recording and the fixture.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { type Daemon, type DaemonOptions, type Impl, installFiles, versionOf } from "../../parity/lib/daemon.ts";
import type { Connection, Gasho } from "../../parity/lib/gasho.ts";
import { canonical, firstDifference } from "../../parity/lib/normalize.ts";
import { sleep } from "../../parity/lib/record.ts";
import { Scene } from "../../parity/lib/scenario.ts";
import { approve } from "./differences.ts";

const ROOT = path.resolve(import.meta.dirname, "..");
const MODE = process.env.PARITY_MODE === "record" ? "record" : "check";

export type Pair = "ts>ts" | "ts>rust" | "rust>ts" | "rust>rust" | "fixture>rust";
const ALL: Pair[] = ["ts>ts", "ts>rust", "rust>ts", "rust>rust", "fixture>rust"];
const PAIRS: Pair[] = (process.env.COMPAT_PAIRS ?? "ts>rust,rust>ts,rust>rust,fixture>rust").split(",").map((p) => {
  const pair = p.trim() as Pair;
  if (!ALL.includes(pair)) throw new Error(`COMPAT_PAIRS: no pair ${p} (${ALL.join(", ")})`);
  return pair;
});

/** The pid a Claude Code had that has ended: no process has it (as in the parity tests' hibernate scenes). */
export const GONE = 4_194_000;

/** What a part of a scene is given. */
export class Stage {
  readonly s: Scene;
  readonly g: Gasho;
  readonly d: Daemon;
  /**
   * What the write part found out and the read part needs (a session's id), kept in the fixture too. Strings only;
   * the folder of the scene is written as "<dir>" in the fixture.
   */
  readonly vars: Record<string, string>;
  c?: Connection;

  constructor(s: Scene, g: Gasho, d: Daemon, vars: Record<string, string>) {
    this.s = s;
    this.g = g;
    this.d = d;
    this.vars = vars;
  }

  /** Registers gasho-daemon with the fake Gasho server (its command line is not recorded). */
  register(): Promise<void> {
    return this.s.register(this.d, this.g);
  }

  /**
   * Starts gasho-daemon and waits for it to connect and be quiet; what it says on connecting is recorded apart, as the
   * parity tests' Scene.connected does ("<connection>:setup", in no order). `ready` is waited for first.
   */
  async up(ready?: (c: Connection) => Promise<void>): Promise<Connection> {
    const { s, g, d } = this;
    // The memory in use is told on connecting (recorded, in the setup) and then every so often (not recorded).
    g.ignore.delete("memory");
    d.start();
    const c = await g.welcome(g.connections.length + 1);
    await s.hookPortUp(d);
    await c.next((m) => m.type === "memory", 10_000);
    g.ignore.add("memory");
    if (ready) await ready(c);
    await s.settle(1000);
    s.setAside(c);
    while (c.pending().length > 0) await c.next();
    this.c = c;
    return c;
  }

  /** Stops gasho-daemon (SIGTERM, as the service manager does), and waits for the Gasho server to see it go. */
  async down(): Promise<void> {
    await this.d.stop();
    await sleep(300);
  }
}

export interface Compat {
  /** Before the write part, and before the read part of a fixture: what is there besides gasho-daemon's files. */
  setup?: (st: Stage) => Promise<void> | void;
  /** The first gasho-daemon (registered, unless `register` is false), driven until it has saved what the scene is about. */
  write: (st: Stage) => Promise<void>;
  /** The second gasho-daemon, on the same files: what it does with them. */
  read: (st: Stage) => Promise<void>;
  /** gasho-daemon's files the write part leaves, compared with what the TypeScript gasho-daemon wrote. */
  compared: (d: Daemon) => string[];
  /**
   * Other files the read part needs (the transcripts Claude Code wrote, say), kept in the fixture with `compared`.
   * Without `fixture`, there is no fixture: the read part takes over what the writer left running.
   */
  kept?: (d: Daemon) => string[];
  fixture?: boolean;
  /** Not registered before `write` (the scene is about the registration). */
  register?: boolean;
  /** The environment of both gasho-daemons. */
  env?: (st: { dir: string }) => Record<string, string>;
  timeout?: number;
}

/** The file of a fixture: what is in it (JSON parsed), and its mode. */
type Frozen = { mode: string; json?: unknown; text?: string };
interface Fixture {
  /** When it was written: times in it are put as long before now as they were before this. */
  at: number;
  vars: Record<string, string>;
  files: Record<string, Frozen>;
}

const DAY = 86_400_000;
const HOUR = 3_600_000;
const isTime = (n: number) => Number.isInteger(n) && n >= 1e12 && n < 1e13;
const DATE = /^\d{4}-\d{2}-\d{2}$/;
const ISO = /\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z/g;

/** What a fixture keeps of a string: the scene's folder, the Gasho server's port and the hook port as placeholders. */
function freezeText(text: string, o: Ports): string {
  return text.split(dashed(o.dir)).join("<dashed-dir>").split(o.dir).join("<dir>").split(`127.0.0.1:${o.port}`).join("127.0.0.1:<gasho-port>").split(`127.0.0.1:${o.hookPort}`).join("127.0.0.1:<hook-port>");
}

/** A folder as Claude Code names its folder of transcripts after it (~/.claude/projects/<dashed>). */
export const dashed = (folder: string) => folder.replace(/[^a-zA-Z0-9]/g, "-");

interface Ports {
  dir: string;
  /** The Gasho server's. */
  port: number;
  hookPort: number;
}

/**
 * A fixture's value made this run's: its folder and port, and its times moved by `shift` (days by whole days), and the
 * pids of processes (the writer's Claude Codes) as one that has ended.
 */
function thaw(v: unknown, o: Ports & { shift: number }, key = ""): unknown {
  if (typeof v === "string") return thawText(v, o);
  if (typeof v === "number") {
    if (key === "pid" && v > 0) return GONE;
    return isTime(v) ? v + o.shift : v;
  }
  if (Array.isArray(v)) return v.map((x) => thaw(x, o));
  if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [thawText(k, o), thaw(x, o, k)]));
  return v;
}

function thawText(text: string, o: Ports & { shift: number }): string {
  const days = Math.round(o.shift / DAY);
  const out = text.split("<dashed-dir>").join(dashed(o.dir)).split("<dir>").join(o.dir).split("<gasho-port>").join(String(o.port)).split("<hook-port>").join(String(o.hookPort));
  if (DATE.test(out)) return new Date(Date.parse(`${out}T00:00:00Z`) + days * DAY).toISOString().slice(0, 10);
  return out.replace(ISO, (t) => new Date(Date.parse(t) + o.shift).toISOString());
}

function freeze(st: Stage, paths: string[]): Fixture {
  const o = { dir: st.d.dir, port: st.g.port, hookPort: st.d.hookPort };
  const files: Record<string, Frozen> = {};
  for (const p of paths) {
    if (!fs.existsSync(p)) continue;
    const text = fs.readFileSync(p, "utf8");
    const mode = (fs.statSync(p).mode & 0o777).toString(8);
    const name = freezeText(p, o);
    let json: unknown;
    try {
      json = p.endsWith(".jsonl") ? undefined : JSON.parse(text);
    } catch {
      // kept as text
    }
    files[name] = json === undefined ? { mode, text: freezeText(text, o) } : { mode, json: JSON.parse(freezeText(JSON.stringify(json), o)) };
  }
  const vars = Object.fromEntries(Object.entries(st.vars).map(([k, v]) => [k, freezeText(v, o)]));
  return { at: Date.now(), vars, files };
}

function place(st: Stage, f: Fixture): void {
  const o = { dir: st.d.dir, port: st.g.port, hookPort: st.d.hookPort, shift: Date.now() - f.at };
  for (const [name, file] of Object.entries(f.files)) {
    const p = thawText(name, o);
    fs.mkdirSync(path.dirname(p), { recursive: true, mode: 0o700 });
    const text = file.json === undefined ? (file.text ?? "").split("\n").map((l) => thawLine(l, o)).join("\n") : `${JSON.stringify(thaw(file.json, o), null, 2)}\n`;
    fs.writeFileSync(p, text, { mode: Number.parseInt(file.mode, 8) });
    fs.chmodSync(p, Number.parseInt(file.mode, 8));
  }
  for (const [k, v] of Object.entries(f.vars)) st.vars[k] = thawText(v, o);
}

/** A line of a JSONL file (a transcript): parsed and made this run's, or as text. */
function thawLine(line: string, o: Ports & { shift: number }): string {
  try {
    return JSON.stringify(thaw(JSON.parse(line), o));
  } catch {
    return thawText(line, o);
  }
}

/**
 * A day (YYYY-MM-DD, a whole key or value: the days of the tokens, in Japan Standard Time as gasho-daemon counts them)
 * as how many days it is from today: "<day+0>", "<day-1>".
 */
function days(v: unknown): unknown {
  const day = (s: string) => {
    if (!DATE.test(s)) return s;
    const n = Math.round((Date.parse(`${s}T00:00:00Z`) - Date.parse(`${new Date(Date.now() + 9 * HOUR).toISOString().slice(0, 10)}T00:00:00Z`)) / DAY);
    return `<day${n < 0 ? "" : "+"}${n}>`;
  };
  if (typeof v === "string") return day(v);
  if (Array.isArray(v)) return v.map(days);
  if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [day(k), days(x)]));
  return v;
}

/** The pids in the files gasho-daemon wrote are the writer's Claude Codes: not compared. */
function withoutPids(v: unknown, key = ""): unknown {
  if (key === "pid" && typeof v === "number") return "<pid>";
  if (Array.isArray(v)) return v.map((x) => withoutPids(x));
  if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, withoutPids(x, k)]));
  return v;
}

/**
 * What the fake claude of the read part was run with and typed, as the party "claude": the parity tests'
 * Scene.recordClaude, but from where the read part began, so that a Claude Code the writer started and the reader types
 * into is recorded by what it is typed alone.
 */
function recordClaude(st: Stage, from: number): void {
  const runs = new Map<number, Record<string, unknown>>();
  // Every Claude Code is named in the order it was started, the writer's too (their pids are in the files), apart: a
  // fixture has no writer's.
  const log = st.d.claudeLog();
  const named = { writer: new Set<number>(), reader: new Set<number>() };
  log.forEach((e, i) => {
    const call = e.call as { args: string[] } | undefined;
    const pid = e.pid as number;
    if (!call || call.args[0] === "agents" || named.writer.has(pid) || named.reader.has(pid)) return;
    const by = i < from ? named.writer : named.reader;
    by.add(pid);
    st.s.pid(pid, `${i < from ? "writer-claude" : "claude"}-${by.size}`);
  });
  log.slice(from).forEach((e) => {
    const pid = e.pid as number;
    const call = e.call as { args: string[] } | undefined;
    if (call?.args[0] === "agents") return;
    let run = runs.get(pid);
    if (!run) {
      runs.set(pid, (run = { pid, ...(call ?? {}) }));
      if (call) return;
    }
    for (const k of ["keys", "signal", "event", "stdin"] as const) {
      const x = e[k];
      if (typeof x !== "string") continue;
      if (k === "keys") run.keys = `${(run.keys as string | undefined) ?? ""}${x}`;
      else (run[`${k}s`] as string[] | undefined)?.push(x) ?? (run[`${k}s`] = [x]);
    }
  });
  for (const run of runs.values()) st.s.rec.add("claude", run);
}

async function runPair(pair: Pair, source: string, c: Compat): Promise<Record<string, unknown>> {
  const [writer, reader] = pair.split(">") as [Impl | "fixture", Impl];
  const s = new Scene();
  const vars: Record<string, string> = {};
  let fixture: Fixture | undefined;
  try {
    const g = await s.gasho();
    const opts = (impl: Impl): DaemonOptions => ({ impl });
    const d = await s.daemon(opts(writer === "fixture" ? reader : writer));
    if (c.env) Object.assign(d.env, c.env({ dir: d.dir }));
    // Both versions' files of their own are named alike.
    for (const impl of ["ts", "rust"] as Impl[]) {
      if (impl !== writer && impl !== reader) continue;
      for (const [p, name] of Object.entries(installFiles(impl))) s.secret(p, name);
      s.secret(versionOf(impl), "<daemon-version>");
    }
    s.secret(dashed(d.dir), "<dashed-dir-1>");
    const st = new Stage(s, g, d, vars);
    await c.setup?.(st);
    if (writer === "fixture") {
      if (c.register !== false) await st.register();
      const file = fixturePath(source);
      place(st, JSON.parse(fs.readFileSync(file, "utf8")) as Fixture);
    } else {
      if (c.register !== false) await st.register();
      await c.write(st);
      await st.down();
      fixture = freeze(st, [...c.compared(d), ...(c.kept?.(d) ?? [])]);
    }
    // What the writer was sent and typed is the parity tests'; here only what it left.
    s.rec.parties.clear();
    for (const p of c.compared(d)) s.file(p);
    s.rec.parties.set("written", (s.rec.parties.get("files") ?? []).map((e) => withoutPids(e) as Record<string, unknown>));
    s.rec.parties.delete("files");
    const from = d.claudeLog().length;
    // The read part's connections are numbered from its first (the writer's are gone), as they are with a fixture.
    const before = g.connections.length;
    d.use(reader);
    const rs = new Stage(s, g, d, vars);
    await c.read(rs);
    await s.settle();
    for (const conn of g.connections.slice(before)) conn.recordTranscripts();
    recordClaude(rs, from);
    for (const [party, list] of s.rec.parties) s.rec.parties.set(party, list.map((e) => days(e) as Record<string, unknown>));
    const out = Object.fromEntries(
      Object.entries(s.normalized()).map(([party, list]) => [party.replace(/(?<=:ws-)\d+/, (n) => String(Number(n) - before)), list]),
    );
    return { parties: out, fixture };
  } catch (e) {
    const logs = s.daemons.map((d, i) => `--- gasho-daemon ${i + 1} ---\n${d.log.slice(-4000)}`).join("\n");
    throw new Error(`${e instanceof Error ? e.stack : String(e)}\n${logs}`);
  } finally {
    await s.dispose();
  }
}

const fixturePath = (source: string) => {
  const [file = "", line = ""] = source.split(":");
  return path.join(ROOT, "fixtures", file.replace(/\.test\.ts$/, ""), `${line}.json`);
};
const recordingPath = (source: string) => {
  const [file = "", line = ""] = source.split(":");
  return path.join(ROOT, "recordings", file.replace(/\.test\.ts$/, ""), `${line}.json`);
};

/**
 * A scene made from one test of 4rtofl/Gasho's apps/daemon/test (`source` is "<file>:<line>" at the commit in
 * tests/parity/ts-daemon/COMMIT), recorded as recordings/<file>/<line>.json.
 */
export function compat(source: string, title: string, c: Compat): void {
  const timeout = c.timeout ?? 180_000;
  if (MODE === "record") {
    test(`${source} ${title} (ts>ts)`, { timeout: 2 * timeout }, async () => {
      const a = await runPair("ts>ts", source, c);
      const b = await runPair("ts>ts", source, c);
      const d = firstDifference(a.parties, b.parties);
      if (d) assert.fail(`two runs recorded differently at ${d.at}: ${canonical(d.expected)} / ${canonical(d.actual)}`);
      const out = recordingPath(source);
      fs.mkdirSync(path.dirname(out), { recursive: true });
      fs.writeFileSync(out, `${canonical({ source, title, parties: a.parties })}\n`);
      const fixture = fixturePath(source);
      if (c.fixture && a.fixture) {
        fs.mkdirSync(path.dirname(fixture), { recursive: true });
        fs.writeFileSync(fixture, `${JSON.stringify(a.fixture, null, 2)}\n`);
      } else fs.rmSync(fixture, { force: true });
    });
    return;
  }
  for (const pair of PAIRS) {
    const skip = pair === "fixture>rust" && !c.fixture ? "no fixture: the reader takes over processes the writer left" : false;
    test(`${source} ${title} (${pair})`, { timeout, skip }, async () => {
      const got = await runPair(pair, source, c);
      const recorded = got.parties;
      const approved = pair === "ts>ts" ? recorded : approve(source, pair, recorded);
      const want = (JSON.parse(fs.readFileSync(recordingPath(source), "utf8")) as { parties: unknown }).parties;
      const d = firstDifference(want, approved);
      if (d) {
        const actual = path.join(ROOT, ".out", pair.replace(">", "-"), path.relative(path.join(ROOT, "recordings"), recordingPath(source)));
        fs.mkdirSync(path.dirname(actual), { recursive: true });
        fs.writeFileSync(actual, `${canonical({ source, title, parties: recorded })}\n`);
        assert.fail(`differs from the recording at ${d.at} (all of it: ${actual}):\n  expected ${clip(canonical(d.expected))}\n  got ${clip(canonical(d.actual))}`);
      }
    });
  }
}

const clip = (s: string | undefined) => (s === undefined ? "nothing" : s.length > 600 ? `${s.slice(0, 600)}…` : s);
