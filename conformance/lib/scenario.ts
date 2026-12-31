// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A scenario: it drives gasho-daemon from outside (its command line, its hook port, a fake Gasho server, the fake
// claude, gh and npm) and records what each party saw, one list per party. scenario() registers it; lib/worker.ts runs
// one of them, in a process of its own (run.ts).
//
// Recording (with the Rust gasho-daemon) runs it twice, checks that both runs recorded the same, and writes
// recordings/<id>.json. Checking runs it once and compares with that file; on a difference it writes what it recorded
// to .out/ and fails with where they first differ.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import net from "node:net";
import path from "node:path";
import { Daemon, type DaemonOptions, installFiles } from "./daemon.ts";
import { ROOT } from "./impl.ts";
import { type Connection, Gasho, PAIRED } from "./gasho.ts";
import { canonical, firstDifference, Normalizer } from "./normalize.ts";
import { Recording, sleep } from "./record.ts";

/** What a scenario is given. */
export class Scene {
  readonly rec = new Recording();
  readonly daemons: Daemon[] = [];
  readonly gashos: Gasho[] = [];
  private literals: Record<string, string> = {};

  /** A fake Gasho server of its own. */
  async gasho(): Promise<Gasho> {
    const n = this.gashos.length + 1;
    const g = await Gasho.create(this.rec, n === 1 ? "gasho" : `gasho-${n}`);
    this.gashos.push(g);
    this.literals[`127.0.0.1:${g.port}`] = n === 1 ? "<gasho-host>" : `<gasho-host-${n}>`;
    return g;
  }

  /** A gasho-daemon of its own, not started. */
  async daemon(opts: DaemonOptions = {}): Promise<Daemon> {
    const d = await Daemon.create(opts);
    this.daemons.push(d);
    const n = this.daemons.length;
    this.literals[d.dir] = `<dir-${n}>`;
    // Its name alone: a session launched there is named after it (in lower case in its terminal's name).
    this.literals[path.basename(d.dir)] = `<dirname-${n}>`;
    const lower = path.basename(d.dir).toLowerCase();
    if (lower !== path.basename(d.dir)) this.literals[lower] = `<dirname-lower-${n}>`;
    if (process.env.CONFORMANCE_TMP) this.literals[process.env.CONFORMANCE_TMP] = "<tmp>";
    this.literals[String(d.hookPort)] = `<hook-port-${n}>`;
    const version = (await d.cli(["version"])).stdout.trim();
    if (version) this.literals[version] = "<daemon-version>";
    Object.assign(this.literals, installFiles(), {
      // The paths of this machine: Node.js (in PATH), and this folder (the fakes).
      [process.execPath]: "<node>",
      [path.dirname(process.execPath)]: "<node-bin>",
      [ROOT]: "<conformance>",
    });
    return d;
  }

  /** Registers `d` with `g`: a scenario's setup. Its command line is not recorded; what `g` is sent is. */
  async register(d: Daemon, g: Gasho, name = "ubuntu"): Promise<void> {
    this.secret(PAIRED.token, "<machine-token>");
    const r = await d.cli(["register", "--server", g.url, "--code", "ABCD-EFGH", "--name", name]);
    assert.equal(r.code, 0, `register: ${r.stdout}${r.stderr}`);
  }

  /**
   * The common start: a fake Gasho server, and a gasho-daemon registered with it, started and welcomed, after it has
   * said what it says on connecting. What it said then is recorded apart, as "<connection>:setup", in no order: the
   * order on connecting depends on when Claude Code answers (hub-client's scenarios check it).
   * `before` runs once it is registered, before it starts (to set what a fake answers from the start). After the
   * setup, `memory` is no longer recorded.
   */
  /**
   * gasho-daemon started (after `before`) and connected; what it sent until it was quiet is set aside. `ready` is
   * waited for first, when it starts on work of its own that has pauses (bringing back a session, say), which would
   * otherwise be set aside half done.
   */
  async connected(
    opts: DaemonOptions = {},
    before?: (d: Daemon) => void,
    ready?: (d: Daemon) => Promise<void>,
  ): Promise<{ g: Gasho; d: Daemon; c: Connection }> {
    const g = await this.gasho();
    const d = await this.daemon(opts);
    await this.register(d, g);
    before?.(d);
    d.start();
    const c = await g.welcome(1);
    await this.hookPortUp(d);
    if (ready) {
      // The memory in use is told on connecting and then every so often: how often it is told while `ready` waits
      // depends on how long that takes, so only the first is kept.
      await c.next((m) => m.type === "memory", 10_000);
      g.ignore.add("memory");
      await ready(d);
    }
    await this.settle(1000);
    this.setAside(c);
    // Taken: the scenario waits for what comes after.
    while (c.pending().length > 0) await c.next();
    // The memory in use is told on connecting (in the setup) and then every so often: when, depends on how long the
    // scenario takes.
    g.ignore.add("memory");
    return { g, d, c };
  }

  /** Moves what `c` has recorded so far to "<its party>:setup", sorted. */
  setAside(c: Connection): void {
    const list = this.rec.parties.get(c.party) ?? [];
    this.rec.parties.delete(c.party);
    const n = new Normalizer({ literals: this.literals });
    const sorted = [...list].sort((a, b) => canonical(n.value(this.named(a))).localeCompare(canonical(n.value(this.named(b)))));
    for (const e of sorted) this.rec.add(`${c.party}:setup`, e);
  }

  /**
   * A session of Claude Code started outside Gasho (Daemon.agent), in `<dir>/work`, waited for in the sessions `c`
   * is sent. Its pid becomes "<pid:sessionId>".
   */
  async session(d: Daemon, c: Connection, row: { sessionId: string; status?: string; name?: string; pid?: number }) {
    const cwd = path.join(d.dir, "work");
    fs.mkdirSync(cwd, { recursive: true });
    const pid = d.agent({ cwd, ...row });
    this.pid(pid, row.sessionId);
    return c.next((m) => m.type === "sessions" && (m.sessions as { sessionId: string; status: string }[]).some((x) => x.sessionId === row.sessionId && x.status === (row.status ?? "idle")), 20_000);
  }

  /**
   * A session started from Gasho in `<dir>/work`, named `name` (without one, as Gasho starts it then), the fake claude trusting the folder and answering from
   * `table` besides: its id, once gasho-daemon has settled after it.
   */
  async launched(d: Daemon, c: Connection, name: string | undefined, table: Record<string, unknown> = {}): Promise<string> {
    const cwd = path.join(d.dir, "work");
    fs.mkdirSync(cwd, { recursive: true });
    d.claude({ trust: {}, ...table });
    const r = (await c.command({ type: "session.launch", cwd, ...(name === undefined ? {} : { name }), trust: true }, 60_000)) as { result: { ok: boolean; sessionId?: string } };
    await this.settle(1500);
    if (!r.result.ok || !r.result.sessionId) throw new Error(`the launch of ${name} failed`);
    return r.result.sessionId;
  }

  /**
   * A process's pid, recorded as "<pid:name>" (as a number and in text). In text, only where it is not part of a longer
   * word: a pid's digits may also be found in a hash.
   */
  pid(pid: number | undefined, name: string): void {
    if (pid === undefined) return;
    this.patterns.push([new RegExp(`(?<![0-9A-Za-z])${pid}(?![0-9A-Za-z])`, "g"), `<pid:${name}>`]);
    this.numbers.set(pid, `<pid:${name}>`);
  }

  /**
   * What each gasho-daemon's fake claude was run with and sent, as the party "claude" ("claude-<n>" for the n-th
   * gasho-daemon from the second): each run of it (but `claude agents --json`, read every second) with its arguments,
   * folder and environment, what it was typed (as one string), the lines it read as `claude -p`, the signals it got, what the hooks it ran printed and keys it got where they do harm (events). Its pids become "<claude-N>".
   */
  recordClaude(): void {
    this.daemons.forEach((d, i) => {
      const party = i === 0 ? "claude" : `claude-${i + 1}`;
      const runs = new Map<number, Record<string, unknown>>();
      const probes = new Map<string, unknown>();
      for (const e of d.claudeLog()) {
        const pid = e.pid as number;
        const call = e.call as { args: string[] } | undefined;
        if (call?.args[0] === "agents") continue;
        // gasho-daemon looks at Claude Code (--version, auth status) beside its other work: in what order and how often
        // differ between runs, so these are recorded once each, apart.
        if (call && (call.args[0] === "--version" || (call.args[0] === "auth" && call.args[1] === "status"))) {
          probes.set(JSON.stringify(call), call);
          continue;
        }
        let run = runs.get(pid);
        if (!run) {
          if (!call) continue;
          if (!this.numbers.has(pid)) this.numbers.set(pid, `<claude-${this.numbers.size + 1}>`);
          runs.set(pid, (run = { pid, ...call }));
          continue;
        }
        if (typeof e.keys === "string") run.keys = `${(run.keys as string | undefined) ?? ""}${e.keys}`;
        if (typeof e.signal === "string") (run.signals as string[] | undefined)?.push(e.signal) ?? (run.signals = [e.signal]);
        if (typeof e.event === "string") (run.events as string[] | undefined)?.push(e.event) ?? (run.events = [e.event]);
        if (typeof e.stdin === "string") (run.stdin as string[] | undefined)?.push(e.stdin) ?? (run.stdin = [e.stdin]);
        if (typeof e.hook === "string") {
          // What a hook printed is compared as JSON, when it is.
          let out: unknown = e.stdout;
          try {
            out = JSON.parse(String(e.stdout));
          } catch {
            // as it is
          }
          const h = { hook: e.hook, ...(e.stdin === undefined ? {} : { stdin: e.stdin }), stdout: out };
          (run.hooks as unknown[] | undefined)?.push(h) ?? (run.hooks = [h]);
        }
      }
      for (const run of runs.values()) this.rec.add(party, run);
      for (const key of [...probes.keys()].sort()) this.rec.add(`${party}:probes`, probes.get(key) as Record<string, unknown>);
    });
  }

  /** Something the scenario worked out, recorded as it is (after placeholders). */
  fact(name: string, value: unknown): void {
    this.rec.add("facts", { [name]: value });
  }

  /** A command of gasho-daemon's command line, recorded with what it printed and how it ended. */
  async cli(d: Daemon, args: string[], opts: { env?: Record<string, string>; stdin?: string; cwd?: string } = {}) {
    const r = await d.cli(args, opts.env, opts.stdin, opts.cwd);
    // Output that is JSON is compared as JSON: not by its spacing or the order of its keys.
    let stdout: unknown = r.stdout;
    try {
      if (/^\s*[[{]/.test(r.stdout)) stdout = { json: JSON.parse(r.stdout) };
    } catch {
      // kept as text
    }
    this.rec.add("cli", { args, code: r.code, stdout, stderr: r.stderr });
    return r;
  }

  /**
   * One request on gasho-daemon's control socket (<state>/control.sock), as one JSON line, recorded with the line it
   * answers under "control"; `raw` is sent as it is.
   */
  async control(d: Daemon, req: unknown, raw?: string): Promise<unknown> {
    const line = raw ?? JSON.stringify(req);
    const answer = await new Promise<string>((resolve, reject) => {
      const sock = net.connect(path.join(d.stateDir, "control.sock"));
      let got = "";
      sock.on("data", (b) => {
        got += String(b);
        const i = got.indexOf("\n");
        if (i >= 0) {
          sock.destroy();
          resolve(got.slice(0, i));
        }
      });
      sock.on("error", reject);
      sock.on("end", () => resolve(got));
      sock.on("connect", () => sock.write(`${line}\n`));
      setTimeout(() => {
        sock.destroy();
        resolve(got);
      }, 60_000).unref();
    });
    let res: unknown = answer;
    try {
      res = JSON.parse(answer);
    } catch {
      // kept as text
    }
    this.rec.add("control", { req: line, res });
    return res;
  }

  /**
   * A request to gasho-daemon's hook port (POST /hooks by default, as Claude Code's hooks send them), recorded with its
   * answer under "hooks" unless `record` is false.
   */
  async hook(d: Daemon, body: unknown, opts: { path?: string; headers?: Record<string, string>; record?: boolean; signal?: AbortSignal; tcp?: boolean; method?: string } = {}) {
    const headers = { "content-type": "application/json", ...opts.headers };
    const p = opts.path ?? "/hooks";
    const method = opts.method ?? "POST";
    let res: Response;
    try {
      const data = typeof body === "string" ? body : JSON.stringify(body);
      // As the hooks of sessions gasho-daemon starts send them: to its socket. `tcp`: to the port, which takes only what
      // the sessions an older gasho-daemon started send.
      res = opts.tcp
        ? await fetch(`http://127.0.0.1:${d.hookPort}${p}`, { method, headers, body: method === "GET" ? undefined : data, signal: opts.signal })
        : await socketPost(path.join(d.stateDir, `hooks-${d.hookPort}.sock`), p, headers, data, opts.signal, method);
    } catch (e) {
      // Given up by the scenario, as Claude Code gives up a hook (closes the connection).
      if (!opts.signal?.aborted) throw e;
      if (opts.record !== false) this.rec.add("hooks", { req: { path: p, headers: opts.headers ?? {}, body, ...(opts.method ? { method } : {}) }, abandoned: true });
      return { status: 0, body: undefined };
    }
    const text = await res.text();
    let resBody: unknown = text;
    try {
      resBody = text ? JSON.parse(text) : "";
    } catch {
      // kept as text
    }
    if (opts.record !== false) this.rec.add("hooks", { req: { path: p, headers: opts.headers ?? {}, body, ...(opts.method ? { method } : {}) }, res: { status: res.status, body: resBody } });
    return { status: res.status, body: resBody };
  }

  /** Waits until gasho-daemon's hook port answers. */
  async hookPortUp(d: Daemon, ms = 20_000): Promise<void> {
    const until = Date.now() + ms;
    for (;;) {
      try {
        await fetch(`http://127.0.0.1:${d.hookPort}/`, { signal: AbortSignal.timeout(1000) });
        return;
      } catch {
        if (Date.now() > until) throw new Error(`gasho-daemon's hook port did not answer in ${ms} ms`);
        await sleep(100);
      }
    }
  }

  /** A file, recorded with its mode and what is in it (JSON parsed), or as missing. */
  file(p: string): void {
    if (!fs.existsSync(p)) {
      this.rec.add("files", { path: p, missing: true });
      return;
    }
    const st = fs.statSync(p);
    if (!st.isFile()) {
      const kind = st.isSocket() ? "socket" : st.isDirectory() ? "directory" : "other";
      this.rec.add("files", { path: p, kind, mode: (st.mode & 0o777).toString(8) });
      return;
    }
    const text = fs.readFileSync(p, "utf8");
    let content: unknown = text;
    try {
      content = JSON.parse(text);
    } catch {
      // kept as text
    }
    const mode = (fs.statSync(p).mode & 0o777).toString(8);
    const dirMode = (fs.statSync(path.dirname(p)).mode & 0o777).toString(8);
    this.rec.add("files", { path: p, mode, dirMode, content });
  }

  /** A value to write as `name` wherever it appears in the recording (a token, a code). */
  secret(value: string, name: string): void {
    this.literals[value] = name;
  }

  /** Waits until no WebSocket connection has received anything for `ms`, so that what gasho-daemon still sends is recorded. */
  async settle(ms = 500): Promise<void> {
    // Counted from now as well: what was just done may not have been sent yet.
    const since = Date.now();
    for (;;) {
      const last = Math.max(since, ...this.gashos.flatMap((g) => g.connections.map((c) => c.lastMessageAt)));
      const wait = last + ms - Date.now();
      if (wait <= 0) {
        for (const c of this.gashos.flatMap((g) => g.connections)) c.snapshot();
        return;
      }
      await sleep(wait);
    }
  }

  /** Numbers to write as a name (pids): Normalizer replaces strings only. */
  private numbers = new Map<number, string>();

  /**
   * Values of gasho-daemon's own that differ every run, in the shape Normalizer gives (numbered by first appearance):
   * the temporary folder a session of Claude Code is given (CLAUDE_CODE_TMPDIR, a random name), and the end of a
   * terminal's name ("gasho-<session's name>-<4 random hex digits>", when that is the whole value), when an attachment
   * was saved (the start of its file's name). A name in <> is
   * written as it is (pids).
   */
  private patterns: [RegExp, string][] = [
    // The time in the name of the backup `hooks install` makes.
    [/(?<=\.gasho-backup-)\d{13}/g, "<epoch-ms>"],
    // The Node.js of this machine (doctor tells it).
    [/(?<=Node\.js +)\d+\.\d+\.\d+/g, "<node>"],
    [/(?<=\/claude-tmp\/)[0-9a-f]{12}(?![0-9a-f])/g, "claude-tmp"],
    [/(?<=^gasho-.+-)[0-9a-f]{4}$/g, "terminal"],
    // An attachment's file is named after when it was saved ("20261204T055400-1-a.txt").
    [/(?<=\/attachments\/[^/]+\/)\d{8}T\d{6}(?=-\d+-)/g, "<saved>"],
  ];
  private seen = new Map<string, string>();

  private patterned(text: string): string {
    let out = text;
    for (const [re, kind] of this.patterns) {
      out = out.replace(re, (m) => {
        if (kind.startsWith("<")) return kind;
        const key = `${kind}:${m}`;
        let p = this.seen.get(key);
        if (!p) {
          p = `<${kind}-${[...this.seen.keys()].filter((k) => k.startsWith(`${kind}:`)).length + 1}>`;
          this.seen.set(key, p);
        }
        return p;
      });
    }
    return out;
  }

  private named(v: unknown): unknown {
    // The day of the run (in UTC, as gasho-daemon's TZ), when that is the whole value (a day of token.days).
    if (typeof v === "string" && /^\d{4}-\d{2}-\d{2}$/.test(v)) {
      const day = (ago: number) => new Date(Date.now() - ago).toISOString().slice(0, 10);
      if (v === day(0)) return "<today>";
      if (v === day(86_400_000)) return "<yesterday>";
    }
    if (typeof v === "string") return this.patterned(v);
    // A time of now in milliseconds since the epoch (context.at, limits.at): within a day of the run.
    if (typeof v === "number" && !this.numbers.has(v) && Math.abs(v - Date.now()) < 86_400_000) return "<epoch-ms>";
    if (typeof v === "number") return this.numbers.get(v) ?? v;
    if (Array.isArray(v)) return v.map((x) => this.named(x));
    if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, this.named(x)]));
    return v;
  }

  /**
   * Set by a scenario whose messages are large (a folder of 2000 files, pages of long messages): after the other
   * placeholders, a string longer than 300 characters and a list of more than 50 items are recorded as their length
   * and the start of their SHA-256, so that the recording stays small and still tells any change.
   */
  condensed = false;

  /** Keys left out of the states: what is read at a moment of its own (a mock's context use, say). */
  unsteady: string[] = [];

  normalized(): Record<string, unknown> {
    const n = new Normalizer({ literals: this.literals });
    const out: Record<string, unknown> = {};
    for (const [party, list] of byType(this.rec.parties)) {
      let v = n.value(this.named(list)) as unknown[];
      // A state taken again (see Connection.snapshot) that differs only in what differs every run (a time, say) is
      // the same state: whether it is taken again depends on when gasho-daemon sent it.
      if (STATE_PARTY.test(party)) v = v.filter((x, i) => i === 0 || canonical(x) !== canonical(v[i - 1]));
      // What is read from a session's conversation appears once gasho-daemon has read it, and whether a state was taken
      // before that depends on timing: a state whose next one only adds these is left out.
      if (STATE_PARTY.test(party)) v = v.filter((x, i) => i === v.length - 1 || !onlyAdds(x, v[i + 1], FROM_CONVERSATION));
      if (STATE_PARTY.test(party) && this.unsteady.length > 0) {
        v = v.map((x) => without(x, this.unsteady));
        v = v.filter((x, i) => i === 0 || canonical(x) !== canonical(v[i - 1]));
      }
      out[party] = this.condensed ? v.map(condense) : v;
    }
    return out;
  }

  /** Runs `done` when the scene ends, after its gasho-daemons have stopped (a fake server of the scene's own, say). */
  afterwards(done: () => Promise<void> | void): void {
    this.cleanups.push(done);
  }

  private cleanups: (() => Promise<void> | void)[] = [];

  async dispose(): Promise<void> {
    for (const d of this.daemons) await d.dispose();
    for (const done of this.cleanups) await done();
    for (const g of this.gashos) await g.dispose();
  }
}

/** A POST over a unix socket, answered as fetch answers. */
function socketPost(socketPath: string, p: string, headers: Record<string, string>, body: string, signal?: AbortSignal, method = "POST"): Promise<{ status: number; text(): Promise<string> }> {
  return new Promise((resolve, reject) => {
    const req = http.request({ socketPath, path: p, method, headers, signal, agent: false }, (res) => {
      let text = "";
      res.on("data", (d) => (text += String(d)));
      res.on("end", () => resolve({ status: res.statusCode ?? 0, text: async () => text }));
      res.on("error", reject);
    });
    req.on("error", reject);
    req.end(method === "GET" ? undefined : body);
  });
}

/** The answers to requests: they come in the order the work ends in, so they are put in the order they were asked. */
const ANSWERS = new Set(["command.result", "dir", "file", "media", "git.graph", "transcript.page", "worktree.name", "usage", "plugin.response", "plugin.view.tree", "plugin.view.result"]);

/**
 * The parties in order, what was said over a WebSocket with each type of message in a party of its own: gasho-daemon
 * sends the answers, the turns and the events from tasks of their own, so only the order within a type says anything.
 */
function byType(parties: Map<string, unknown[]>): [string, unknown[]][] {
  const out = new Map<string, unknown[]>();
  for (const [party, list] of parties) {
    for (const e of list) {
      const { in: i, out: o } = (e ?? {}) as { in?: { type?: string }; out?: { type?: string } };
      const type = /:ws-\d+(:setup)?$/.test(party) ? (i ? i.type : o?.type) : undefined;
      const key = type ? `${party} ${i ? "in" : "out"} ${type}` : party;
      out.set(key, [...(out.get(key) ?? []), e]);
    }
  }
  // By the scenario's own "r1", "q2", …; an id made at random says nothing about the order.
  const asked = (e: unknown) => {
    const id = String((e as { in?: { requestId?: string } }).in?.requestId ?? "");
    return /[0-9a-f]{8}-[0-9a-f]{4}-/.test(id) ? "" : id;
  };
  const text = (e: unknown) => JSON.stringify(e).replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, "");
  // Components are fetched side by side, and fetched again after a while when that failed: what was fetched, not when.
  for (const [key, list] of out) {
    if (!key.endsWith(":http")) continue;
    const get = (e: unknown) => (e as { req?: { method?: string } }).req?.method === "GET";
    const fetched = [...new Set(list.filter(get).map((e) => JSON.stringify(e)))].sort();
    out.set(key, [...list.filter((e) => !get(e)), ...fetched.map((e) => JSON.parse(e) as unknown)]);
  }
  for (const [key, list] of out) {
    if (ANSWERS.has(key.split(" in ")[1] ?? "")) list.sort((a, b) => asked(a).localeCompare(asked(b), "en", { numeric: true }) || text(a).localeCompare(text(b)));
  }
  return [...out].sort((a, b) => a[0].localeCompare(b[0]));
}

/** The parties of the states Connection.snapshot records. */
const STATE_PARTY = /:(sessions|capabilities|plugin\.status)$/;

const sha = (text: string) => createHash("sha256").update(text).digest("hex").slice(0, 16);

const FROM_CONVERSATION = ["lastActivityAt", "model", "tokens", "tokenHours"];

/** Whether `b` is `a` with some of the keys `added` that `a` lacks, and nothing else is different. */
function onlyAdds(a: unknown, b: unknown, added: string[]): boolean {
  if (!a || !b || typeof a !== "object" || typeof b !== "object") return canonical(a) === canonical(b);
  if (Array.isArray(a)) return Array.isArray(b) && a.length === b.length && a.every((x, i) => onlyAdds(x, b[i], added));
  const x = a as Record<string, unknown>;
  const y = b as Record<string, unknown>;
  const keys = new Set([...Object.keys(x), ...Object.keys(y)]);
  return [...keys].every((k) => (added.includes(k) && !(k in x)) || (k in x && k in y && onlyAdds(x[k], y[k], added)));
}

/** A value without the keys `left`, wherever they are. */
function without(v: unknown, left: string[]): unknown {
  if (left.length === 0 || !v || typeof v !== "object") return v;
  if (Array.isArray(v)) return v.map((x) => without(x, left));
  return Object.fromEntries(Object.entries(v).filter(([k]) => !left.includes(k)).map(([k, x]) => [k, without(x, left)]));
}

/** A value with its long strings and lists put as their length and hash (Scene.condensed). */
function condense(v: unknown): unknown {
  if (typeof v === "string") return v.length > 300 ? `<text of ${v.length} characters, sha256 ${sha(v)}>` : v;
  if (Array.isArray(v)) return v.length > 50 ? `<list of ${v.length} items, sha256 ${sha(canonical(v))}>` : v.map(condense);
  if (v && typeof v === "object") return Object.fromEntries(Object.entries(v).map(([k, x]) => [k, condense(x)]));
  return v;
}

const clip = (s: string | undefined) => (s === undefined ? "nothing" : s.length > 300 ? `${s.slice(0, 300)}…` : s);

/** Every place two recordings differ (firstDifference, Gasho.Hub's, gives the first). */
function differences(a: unknown, b: unknown, at = "$", out: { at: string; expected: unknown; actual: unknown }[] = []) {
  if (a === b) return out;
  if (typeof a !== typeof b || a === null || b === null || typeof a !== "object" || Array.isArray(a) !== Array.isArray(b)) {
    out.push({ at, expected: a, actual: b });
    return out;
  }
  if (Array.isArray(a) && Array.isArray(b)) {
    for (let i = 0; i < Math.max(a.length, b.length); i++) {
      if (i >= a.length || i >= b.length) out.push({ at: `${at}[${i}]`, expected: a[i], actual: b[i] });
      else differences(a[i], b[i], `${at}[${i}]`, out);
    }
    return out;
  }
  const ao = a as Record<string, unknown>;
  const bo = b as Record<string, unknown>;
  for (const k of [...new Set([...Object.keys(ao), ...Object.keys(bo)])].sort()) differences(ao[k], bo[k], `${at}.${k}`, out);
  return out;
}

/** A failing scenario shows what gasho-daemon printed. */
function withLogs(scene: Scene, e: unknown): Error {
  const logs = scene.daemons.map((d, i) => `--- gasho-daemon ${i + 1} ---\n${d.log.slice(-4000)}`).join("\n");
  return new Error(`${e instanceof Error ? e.stack : String(e)}\n${logs}`);
}

/** What the gasho-daemons of the last run printed. */
let printed = "";

async function runOnce(fn: (s: Scene) => Promise<void>): Promise<Record<string, unknown>> {
  const scene = new Scene();
  try {
    await fn(scene);
    await scene.settle();
    // A gasho-daemon that ended by itself (a crash) shows in the recording.
    scene.daemons.forEach((d, i) => {
      const ended = d.endedItself;
      if (ended === undefined) return;
      scene.rec.add("daemon", { daemon: i + 1, ended });
      // What it printed, for whoever looks into it.
      fs.mkdirSync(path.join(ROOT, ".out"), { recursive: true });
      fs.writeFileSync(path.join(ROOT, ".out", "ended-daemon.log"), d.log);
    });
    for (const c of scene.gashos.flatMap((g) => g.connections)) c.recordTranscripts();
    scene.recordClaude();
    printed = scene.daemons.map((d) => d.log).join("\n----\n");
    return scene.normalized();
  } catch (e) {
    throw withLogs(scene, e);
  } finally {
    await scene.dispose();
  }
}

export interface Scenario {
  id: string;
  title: string;
  fn: (s: Scene) => Promise<void>;
  timeout: number;
}

export const registry = new Map<string, Scenario>();

/**
 * Registers a scenario. `source` is "<group>:<name>" (the ones taken from 4rtofl/Gasho's apps/daemon/test keep
 * "<file>:<line>"): its ID is "<group>/<name>", and its recording recordings/<ID>.json.
 */
export function scenario(source: string, title: string, fn: (s: Scene) => Promise<void>, opts: { timeout?: number } = {}): void {
  const id = source.replace(/\.test\.ts:|:/, "/");
  if (registry.has(id)) throw new Error(`two scenarios are ${id}`);
  registry.set(id, { id, title, fn, timeout: opts.timeout ?? 120_000 });
}

export interface Outcome {
  id: string;
  title: string;
  pass: boolean;
  /** Milliseconds it took (twice the run when recording). */
  ms: number;
  /** Where it first differs from the recording, or between two runs when recording. */
  first?: { at: string; expected: string; actual: string };
  error?: string;
  /** How many times check ran it (run.ts: one that does not pass is run again, at most twice). */
  attempts?: number;
  /** What the first run said, of one that passed only when run again. */
  firstFailure?: { first?: Outcome["first"]; error?: string };
}

const recordingOf = (id: string) => path.join(ROOT, "recordings", `${id}.json`);

const shown = (d: { at: string; expected: unknown; actual: unknown }) => ({ at: d.at, expected: clip(canonical(d.expected)), actual: clip(canonical(d.actual)) });

export async function record(sc: Scenario): Promise<Omit<Outcome, "ms">> {
  const a = await runOnce(sc.fn);
  const b = await runOnce(sc.fn);
  const d = firstDifference(a, b);
  const out = recordingOf(sc.id);
  if (d) {
    const dir = path.join(ROOT, ".out", "record", sc.id);
    fs.mkdirSync(path.dirname(dir), { recursive: true });
    fs.writeFileSync(`${dir}.1.json`, `${canonical({ id: sc.id, parties: a })}\n`);
    fs.writeFileSync(`${dir}.2.json`, `${canonical({ id: sc.id, parties: b })}\n`);
    return { id: sc.id, title: sc.title, pass: false, first: shown(d), error: "two runs recorded differently" };
  }
  fs.mkdirSync(path.dirname(out), { recursive: true });
  fs.writeFileSync(out, `${canonical({ id: sc.id, title: sc.title, parties: a })}\n`);
  return { id: sc.id, title: sc.title, pass: true };
}

export async function check(sc: Scenario): Promise<Omit<Outcome, "ms">> {
  const out = recordingOf(sc.id);
  if (!fs.existsSync(out)) return { id: sc.id, title: sc.title, pass: false, error: "no recording" };
  const got = await runOnce(sc.fn);
  const want = (JSON.parse(fs.readFileSync(out, "utf8")) as { parties: unknown }).parties;
  const d = firstDifference(want, got);
  if (!d) return { id: sc.id, title: sc.title, pass: true };
  const actual = path.join(ROOT, ".out", "check", `${sc.id}.json`);
  fs.mkdirSync(path.dirname(actual), { recursive: true });
  fs.writeFileSync(actual, `${canonical({ id: sc.id, title: sc.title, parties: got })}\n`);
  fs.writeFileSync(actual.replace(/\.json$/, ".daemon.log"), printed);
  const all = differences(want, got).slice(0, 20).map((x) => `  ${x.at}: expected ${clip(canonical(x.expected))}, got ${clip(canonical(x.actual))}`);
  return { id: sc.id, title: sc.title, pass: false, first: shown(d), error: `differs from the recording (all of it: ${actual}):\n${all.join("\n")}` };
}
