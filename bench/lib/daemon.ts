// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A gasho-daemon being measured, in a temporary folder of its own (HOME, XDG folders, registration and state, Claude
// Code's and Codex's folders) with a free hook port, registered with a fake Gasho server (hub.ts). The agents are the
// Rust gasho-daemon's mocks (`mock-agent claude`), whichever gasho-daemon is measured. The gasho-daemon of this
// machine and its files are never touched.
import { type ChildProcess, execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { Hub, type Message } from "./hub.ts";
import { processesOf } from "./proc.ts";

export const REPO = path.resolve(import.meta.dirname, "../..");
export const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** Short, under /tmp: the control socket and the terminals' sockets must fit in 100 bytes. */
export const tmp = (prefix: string) => fs.mkdtempSync(path.join(process.env.BENCH_TMP ?? "/tmp", prefix));

export interface Impl {
  name: string;
  /** The folder of gasho-daemon and gasho-terminal-host (and gasho-plugin-host). */
  bin: string;
}

export function parseImpl(s: string): Impl {
  const i = s.indexOf("=");
  if (i < 1) throw new Error(`--impl takes <name>=<folder of the binaries>, not ${s}`);
  const bin = path.resolve(s.slice(i + 1));
  for (const p of ["gasho-daemon", "gasho-terminal-host"]) if (!fs.existsSync(path.join(bin, p))) throw new Error(`no ${p} in ${bin}`);
  return { name: s.slice(0, i), bin };
}

export function mockBin(): string {
  const file = process.env.BENCH_MOCK_BIN ?? path.join(os.homedir(), "repos/Gasho.Daemon-worktrees/exp-target/release/gasho-daemon");
  if (!fs.existsSync(file)) throw new Error(`no Rust gasho-daemon at ${file}: set BENCH_MOCK_BIN (its mock agents are the stand-ins)`);
  return path.resolve(file);
}

export async function freePort(): Promise<number> {
  const s = net.createServer();
  await new Promise<void>((r) => s.listen(0, "127.0.0.1", () => r()));
  const { port } = s.address() as net.AddressInfo;
  await new Promise<void>((r) => s.close(() => r()));
  return port;
}

/** Writes beside `file` and renames onto it, so that no reader sees half of it. */
export function replace(file: string, text: string): void {
  const beside = path.join(path.dirname(path.dirname(file)), `.${path.basename(file)}.new`);
  fs.writeFileSync(beside, text);
  fs.renameSync(beside, file);
}

export interface Options {
  env?: Record<string, string>;
  /** Run it in a systemd user scope of its own, to read the peak of the memory of all it starts. */
  scope?: boolean;
}

/** The daemons not yet disposed of: a measurement that is stopped leaves none of their processes or folders. */
const live = new Set<Daemon>();
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) {
  process.once(signal, () => {
    for (const d of live) {
      for (const p of d.processes()) {
        try {
          process.kill(p.pid, "SIGKILL");
        } catch {
          // already gone
        }
      }
      fs.rmSync(d.dir, { recursive: true, force: true });
    }
    process.exit(130);
  });
}

export class Daemon {
  readonly dir: string;
  readonly env: Record<string, string>;
  readonly hookPort: number;
  proc: ChildProcess | undefined;
  /** What it printed (the last 64 KiB). */
  log = "";
  private opts: Options;
  private sleepers: ChildProcess[] = [];

  private constructor(dir: string, env: Record<string, string>, hookPort: number, opts: Options) {
    this.dir = dir;
    this.env = env;
    this.hookPort = hookPort;
    this.opts = opts;
  }

  static async create(impl: Impl, hub: Hub, opts: Options = {}): Promise<Daemon> {
    const dir = tmp("gb-");
    try {
      const at = (p: string) => path.join(dir, p);
      for (const d of ["home/.gasho-e2e", "data", "cache", "config", "claude-tmp", "codex", "layout/versions", "mock/claude/sessions", "work", "bin"]) {
        fs.mkdirSync(at(d), { recursive: true });
      }
      const version = execFileSync(path.join(impl.bin, "gasho-daemon"), ["version"], { encoding: "utf8", env: { HOME: at("home") } }).trim();
      if (!/^\d+\.\d+\.\d+/.test(version)) throw new Error(`gasho-daemon version printed ${JSON.stringify(version)}`);
      const installed = at(`layout/versions/${version}`);
      fs.mkdirSync(installed);
      for (const p of ["gasho-daemon", "gasho-terminal-host", "gasho-plugin-host"]) {
        const from = path.join(impl.bin, p);
        if (fs.existsSync(from)) fs.copyFileSync(from, path.join(installed, p), fs.constants.COPYFILE_FICLONE);
      }
      const plugin = [path.join(impl.bin, "claude-plugin"), path.join(REPO, "claude-plugin")].find((p) => fs.existsSync(p));
      if (plugin) fs.cpSync(plugin, path.join(installed, "claude-plugin"), { recursive: true });
      fs.symlinkSync(`versions/${version}`, at("layout/current"));
      const mock = at("bin/claude");
      fs.writeFileSync(mock, `#!/bin/sh\nGASHO_MOCK_HOME='${at("mock")}'\nGASHO_MOCK_AGENTS_FOLDER='${at("work")}'\nexport GASHO_MOCK_HOME GASHO_MOCK_AGENTS_FOLDER\nexec '${mockBin()}' mock-agent claude "$@"\n`, { mode: 0o755 });
      const hookPort = await freePort();
      const env: Record<string, string> = {
        PATH: "/usr/local/bin:/usr/bin:/bin",
        HOME: at("home"),
        USER: "bench",
        SHELL: "/bin/sh",
        TZ: "UTC",
        LANG: "C.UTF-8",
        XDG_CONFIG_HOME: at("config"),
        XDG_DATA_HOME: at("data"),
        XDG_CACHE_HOME: at("cache"),
        GASHO_DAEMON_CONFIG: at("state/daemon.json"),
        GASHO_DAEMON_HOME: at("layout"),
        GASHO_DAEMON_RELEASES: "http://127.0.0.1:9/releases",
        GASHO_HOOK_PORT: String(hookPort),
        GASHO_CLAUDE_DIR: at("mock/claude"),
        GASHO_CLAUDE_TMPDIR: at("claude-tmp"),
        CODEX_HOME: at("codex"),
        GASHO_CLAUDE_BIN: mock,
        GASHO_GH_BIN: "/bin/false",
        GASHO_NPM_BIN: "/bin/false",
        GASHO_CODEX_BIN: "/bin/false",
        GASHO_AGY_BIN: "/bin/false",
        GASHO_QWEN_BIN: "/bin/false",
        GASHO_MACHINE: "bench",
        ...opts.env,
      };
      const d = new Daemon(dir, env, hookPort, opts);
      live.add(d);
      const r = await d.cli(["register", "--server", hub.url, "--code", "ABCD-EFGH", "--name", "bench"]);
      if (r.code !== 0) throw new Error(`register ended with ${r.code}: ${r.stderr}${r.stdout}`);
      return d;
    } catch (e) {
      fs.rmSync(dir, { recursive: true, force: true });
      throw e;
    }
  }

  get program(): string {
    return path.join(this.dir, "layout/current/gasho-daemon");
  }
  get stateDir(): string {
    return path.join(this.dir, "state");
  }
  get work(): string {
    return path.join(this.dir, "work");
  }
  get claudeDir(): string {
    return path.join(this.dir, "mock/claude");
  }
  get pid(): number {
    if (!this.proc?.pid) throw new Error("gasho-daemon is not running");
    return this.proc.pid;
  }
  get ended(): boolean {
    return !this.proc || this.proc.exitCode !== null || this.proc.signalCode !== null;
  }

  cli(args: string[], stdin = "", ms = 120_000): Promise<{ code: number | null; stdout: string; stderr: string }> {
    const p = spawn(this.program, args, { cwd: this.dir, env: this.env });
    let stdout = "";
    let stderr = "";
    p.stdout.on("data", (d) => (stdout += String(d)));
    p.stderr.on("data", (d) => (stderr += String(d)));
    p.stdin.on("error", () => undefined);
    p.stdin.end(stdin);
    const timer = setTimeout(() => p.kill("SIGKILL"), ms);
    return new Promise((resolve) => p.on("close", (code) => (clearTimeout(timer), resolve({ code, stdout, stderr }))));
  }

  /** Starts `run` and waits for its hello at `hub`: how long that took, in ms. */
  async start(hub: Hub): Promise<number> {
    // systemd-run --scope execs the command, so the pid stays. The daemon gets no user bus of its own, so it makes no
    // scopes for its terminals.
    const command = this.opts.scope
      ? ["systemd-run", "--user", "--scope", "-q", "--", "env", "-u", "XDG_RUNTIME_DIR", "-u", "DBUS_SESSION_BUS_ADDRESS", this.program, "run"]
      : [this.program, "run"];
    const env = this.opts.scope ? { ...this.env, XDG_RUNTIME_DIR: process.env.XDG_RUNTIME_DIR ?? "" } : this.env;
    const hello = hub.next("hello", 60_000);
    const began = performance.now();
    this.proc = spawn(command[0]!, command.slice(1), { cwd: this.dir, env, stdio: ["ignore", "pipe", "pipe"] });
    const keep = (d: Buffer) => (this.log = (this.log + d.toString()).slice(-65536));
    this.proc.stdout!.on("data", keep);
    this.proc.stderr!.on("data", keep);
    this.proc.on("error", (e) => keep(Buffer.from(String(e))));
    await hello.catch((e) => {
      throw new Error(`${e.message}\n${this.log.slice(-2000)}`);
    });
    return performance.now() - began;
  }

  async stop(signal: NodeJS.Signals = "SIGTERM"): Promise<void> {
    const p = this.proc;
    if (!p || this.ended) return;
    const exit = new Promise<void>((r) => p.once("exit", () => r()));
    p.kill(signal);
    const late = setTimeout(() => p.kill("SIGKILL"), 10_000);
    await exit;
    clearTimeout(late);
  }

  /** A process that only sleeps, to be the pid of a session started outside Gasho. */
  sleeper(): number {
    const p = spawn("sleep", ["86400"], { stdio: "ignore" });
    this.sleepers.push(p);
    return p.pid!;
  }

  /** Lists (or changes) a session as Claude Code's mock does: a file in sessions/. */
  session(row: { pid: number; sessionId: string; status?: string; name?: string; cwd?: string }): void {
    replace(
      path.join(this.claudeDir, "sessions", `${row.pid}.json`),
      JSON.stringify({ cwd: this.work, kind: "interactive", startedAt: 1_700_000_000_000, status: "idle", ...row }),
    );
  }

  /** The processes of this daemon's folder: itself, its terminal hosts and agents. */
  processes() {
    return processesOf(this.dir);
  }

  async dispose(): Promise<void> {
    await this.stop();
    for (const s of this.sleepers) s.kill("SIGKILL");
    for (let i = 0; i < 20; i++) {
      const left = this.processes();
      if (!left.length) break;
      for (const p of left) {
        try {
          process.kill(p.pid, i < 10 ? "SIGTERM" : "SIGKILL");
        } catch {
          // already gone
        }
      }
      await sleep(100);
    }
    fs.rmSync(this.dir, { recursive: true, force: true });
    live.delete(this);
  }
}

/** A hub and a started daemon of `impl`; both are closed after `fn`. */
export async function withDaemon<T>(impl: Impl, opts: Options, fn: (d: Daemon, hub: Hub, startMs: number) => Promise<T>): Promise<T> {
  const hub = await Hub.create();
  let d: Daemon | undefined;
  try {
    d = await Daemon.create(impl, hub, opts);
    const startMs = await d.start(hub);
    // What is changed right after the hello is missed by the Rust gasho-daemon (its first list is not sent again).
    await sleep(2000);
    return await fn(d, hub, startMs);
  } finally {
    await d?.dispose();
    await hub.close();
  }
}

export type { Message };
