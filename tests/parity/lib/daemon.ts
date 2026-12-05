// A gasho-daemon under test, in a temporary folder of its own (HOME, XDG folders, its registration and state, Claude
// Code's and Codex's folders) with a free hook port, and with the fake claude, gh and npm of 4rtofl/Gasho's end-to-end
// tests. Which one is chosen by PARITY_IMPL: "ts" (default) runs the TypeScript gasho-daemon fetched by
// ts-daemon/prepare.ts; "rust" runs the program PARITY_DAEMON_BIN (with gasho-terminal-host beside it). Both are
// driven only from outside, with the same environment. The gasho-daemon that runs on this machine, and its
// ~/.config/gasho/ and ~/.local/share/gasho/, are never touched.
//
// Both run as on a working server, from the `current` of a layout (GASHO_DAEMON_HOME) of the scenario's own, whose
// `versions` is a link to .cache/versions/: each sees itself as installed there (install.ts, install.rs), and says so
// to the Gasho server (how it is updated).
import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { FAKE_BIN, prepareDaemon, prepareHarness, prepareRust, VERSION, VERSIONS_DIR } from "../ts-daemon/prepare.ts";
import { sleep } from "./record.ts";

/** The fake claude of the parity tests (fakes/claude.ts); gh and npm are 4rtofl/Gasho's. */
export const FAKE_CLAUDE = path.resolve(import.meta.dirname, "..", "fakes", "claude.ts");

export type Impl = "ts" | "rust";
export const IMPL: Impl = process.env.PARITY_IMPL === "rust" ? "rust" : "ts";

/** The version of `impl` (the one under test by default), in .cache/versions/. */
export function versionOf(impl: Impl = IMPL): string {
  if (impl === "rust") {
    const bin = process.env.PARITY_DAEMON_BIN;
    if (!bin) throw new Error("PARITY_IMPL=rust needs PARITY_DAEMON_BIN, the Rust gasho-daemon to run (gasho-terminal-host beside it)");
    return prepareRust(path.resolve(bin));
  }
  return VERSION;
}

/**
 * The files of the installed version that gasho-daemon hands to Claude Code (in its hooks and settings), where each
 * implementation has them: recorded as the same names, since where a version keeps its files is the install's (D).
 */
export function installFiles(impl: Impl = IMPL): Record<string, string> {
  const dir = path.join(VERSIONS_DIR, versionOf(impl));
  if (impl === "rust") {
    return { [path.join(dir, "gasho-terminal-host")]: "<terminal-host>", [path.join(dir, "claude-plugin")]: "<claude-plugin>" };
  }
  const pkg = path.join(dir, "node_modules", "@4rtofl", "gasho-daemon");
  return {
    [path.join(pkg, "native", "linux-x64", "gasho-terminal-host")]: "<terminal-host>",
    [path.join(pkg, "claude-plugin")]: "<claude-plugin>",
    [path.join(pkg, "lib")]: "<daemon-lib>",
  };
}

/** The command that runs gasho-daemon through the layout's `current`. */
function command(layout: string, impl: Impl): string[] {
  const current = path.join(layout, "current");
  if (impl === "rust") return [path.join(current, "gasho-daemon")];
  return [process.execPath, "--disable-warning=ExperimentalWarning", path.join(current, "node_modules", "@4rtofl", "gasho-daemon", "lib", "cli.js")];
}

export async function freePort(): Promise<number> {
  const s = net.createServer();
  await new Promise<void>((r) => s.listen(0, "127.0.0.1", () => r()));
  const { port } = s.address() as net.AddressInfo;
  await new Promise<void>((r) => s.close(() => r()));
  return port;
}

export interface CliResult {
  code: number | null;
  stdout: string;
  stderr: string;
}

export interface DaemonOptions {
  /** More environment over the defaults below. */
  env?: Record<string, string>;
  /** The implementation to run first (PARITY_IMPL by default); `use` switches to the other (tests/compat/). */
  impl?: Impl;
}

export class Daemon {
  /** Short, under /tmp: the control socket and the terminals' sockets must fit in 104 bytes. */
  readonly dir: string;
  readonly home: string;
  readonly hookPort: number;
  readonly env: Record<string, string>;
  /** The implementation `current` links to, which its command line and `run` are. */
  impl: Impl;
  private proc?: ChildProcess;
  private exited?: Promise<number | null>;
  /** What gasho-daemon printed, for reading when a scenario fails; never compared. */
  log = "";

  private constructor(dir: string, hookPort: number, env: Record<string, string>, impl: Impl) {
    this.impl = impl;
    this.dir = dir;
    this.home = env.HOME ?? "";
    this.hookPort = hookPort;
    this.env = env;
  }

  static async create(opts: DaemonOptions = {}): Promise<Daemon> {
    // The Rust gasho-daemon is compared with the recordings alone: it needs no TypeScript one.
    const impl = opts.impl ?? IMPL;
    if (impl === "ts") prepareDaemon();
    prepareHarness();
    const dir = fs.mkdtempSync("/tmp/gdp-");
    const hookPort = await freePort();
    const home = path.join(dir, "home");
    for (const d of ["home/.claude/sessions", "home/.gasho-e2e", "data", "cache", "config", "claude-tmp", "codex", "layout"]) {
      fs.mkdirSync(path.join(dir, d), { recursive: true });
    }
    fs.symlinkSync(VERSIONS_DIR, path.join(dir, "layout", "versions"));
    fs.symlinkSync(path.join("versions", versionOf(impl)), path.join(dir, "layout", "current"));
    const env: Record<string, string> = {
      // Node.js runs the fakes and the TypeScript gasho-daemon.
      PATH: [path.dirname(process.execPath), "/usr/local/bin", "/usr/bin", "/bin"].join(":"),
      HOME: home,
      USER: "parity",
      SHELL: "/bin/sh",
      TZ: "UTC",
      LANG: "C.UTF-8",
      XDG_CONFIG_HOME: path.join(dir, "config"),
      XDG_DATA_HOME: path.join(dir, "data"),
      XDG_CACHE_HOME: path.join(dir, "cache"),
      GASHO_DAEMON_CONFIG: path.join(dir, "state", "daemon.json"),
      GASHO_DAEMON_HOME: path.join(dir, "layout"),
      GASHO_HOOK_PORT: String(hookPort),
      GASHO_CLAUDE_DIR: path.join(home, ".claude"),
      GASHO_CLAUDE_TMPDIR: path.join(dir, "claude-tmp"),
      CODEX_HOME: path.join(dir, "codex"),
      GASHO_CLAUDE_BIN: FAKE_CLAUDE,
      GASHO_GH_BIN: path.join(FAKE_BIN, "gh.ts"),
      GASHO_NPM_BIN: path.join(FAKE_BIN, "npm.ts"),
      GASHO_CODEX_BIN: "/bin/false",
      GASHO_MACHINE: "ubuntu",
      // How often `claude agents --json` is read (3 s by default), as in 4rtofl/Gasho's end-to-end tests.
      GASHO_POLL_MS: "1000",
      ...opts.env,
    };
    return new Daemon(dir, hookPort, env, impl);
  }

  /**
   * Switches `current` to the version of `impl`, as an update or going back does: what runs next (its command line,
   * `run`) is that one, on the same files. It must not be running.
   */
  use(impl: Impl): void {
    if (this.proc) throw new Error("switched while gasho-daemon runs");
    if (impl === "ts") prepareDaemon();
    const current = path.join(this.layout, "current");
    const tmp = `${current}.switch`;
    fs.rmSync(tmp, { force: true });
    fs.symlinkSync(path.join("versions", versionOf(impl)), tmp);
    fs.renameSync(tmp, current);
    this.impl = impl;
  }

  /** The layout (GASHO_DAEMON_HOME): `versions` (a link to .cache/versions/) and `current`. */
  get layout(): string {
    return this.env.GASHO_DAEMON_HOME ?? "";
  }

  /** The registration file. */
  get credentials(): string {
    return this.env.GASHO_DAEMON_CONFIG ?? "";
  }

  /** Runs a command of its command line (register, doctor, session, version, …) and waits for it to end. */
  cli(args: string[], env: Record<string, string> = {}, stdin?: string, cwd = this.dir): Promise<CliResult> {
    const [bin = "", ...pre] = command(this.layout, this.impl);
    const p = spawn(bin, [...pre, ...args], { cwd, env: { ...this.env, ...env }, stdio: ["pipe", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    p.stdout.on("data", (d) => (stdout += String(d)));
    p.stderr.on("data", (d) => (stderr += String(d)));
    // A command that ends without reading its input closes the pipe first.
    p.stdin.on("error", () => undefined);
    p.stdin.end(stdin ?? "");
    const timer = setTimeout(() => p.kill("SIGKILL"), 60_000);
    return new Promise((resolve) => p.on("close", (code) => {
      clearTimeout(timer);
      resolve({ code, stdout, stderr });
    }));
  }

  /**
   * Gives the fake `name` (claude, gh, npm) its table of answers (4rtofl/Gasho's e2e/harness/fakes.ts), read at every
   * call: $HOME/.gasho-e2e/<name>.json.
   */
  fake(name: "claude" | "gh" | "npm", table: Record<string, unknown>): void {
    this.tables[name] = table;
    const file = path.join(this.home, ".gasho-e2e", `${name}.json`);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(`${file}.tmp`, JSON.stringify(table));
    fs.renameSync(`${file}.tmp`, file);
  }

  /** The rows the fake claude's table lists for `claude agents --json` (Daemon.agent). */
  claudeAgents(): Record<string, unknown>[] {
    return [...((this.tables.claude?.agents as Record<string, unknown>[] | undefined) ?? [])];
  }

  /** Changes some of the fake claude's table (fakes/claude.ts), keeping the rest. */
  claude(patch: Record<string, unknown>): void {
    this.fake("claude", { ...this.tables.claude, ...patch });
  }

  private tables: Record<string, Record<string, unknown>> = {};
  private sleepers: ChildProcess[] = [];

  /**
   * A session of Claude Code that `claude agents --json` lists (the fake claude's table), run by a process that only
   * sleeps: one started outside Gasho, as far as gasho-daemon can tell. Gives its pid. Called again with the same
   * sessionId, it changes the row (its status, say).
   */
  agent(row: { sessionId: string; cwd: string; status?: string; name?: string; pid?: number; waitingFor?: string; state?: string }): number {
    const claude = (this.tables.claude ??= {});
    const rows = ((claude.agents as Record<string, unknown>[] | undefined) ??= []);
    const i = rows.findIndex((r) => r.sessionId === row.sessionId);
    let pid = row.pid ?? (rows[i]?.pid as number | undefined);
    if (pid === undefined) {
      const p = spawn("sleep", ["3600"], { stdio: "ignore" });
      this.sleepers.push(p);
      pid = p.pid ?? 0;
    }
    const full = {
      pid,
      cwd: row.cwd,
      kind: "interactive",
      startedAt: 1_700_000_000_000,
      sessionId: row.sessionId,
      name: row.name,
      // A session in the background reports `state` instead.
      ...(row.state ? { state: row.state } : { status: row.status ?? "idle" }),
      ...(row.waitingFor ? { waitingFor: row.waitingFor } : {}),
    };
    if (i >= 0) rows[i] = full;
    else rows.push(full);
    this.fake("claude", claude);
    return pid;
  }

  /** Waits until the fake claude has been typed `text` `n` times in all (by any of its sessions). */
  async typed(text: string, n = 1, ms = 60_000): Promise<void> {
    const until = Date.now() + ms;
    for (;;) {
      const keys = this.claudeLog()
        .map((e) => (typeof e.keys === "string" ? e.keys : ""))
        .join("");
      if (keys.split(text).length - 1 >= n) return;
      if (Date.now() > until) throw new Error(`${text} was not typed ${n} times in ${ms} ms`);
      await sleep(200);
    }
  }

  /**
   * Waits until gasho-daemon has listed the agents (`claude agents --json`) `n` more times: with 2, once wholly after
   * what the scenario changed before.
   */
  async listedAgain(n = 2, ms = 60_000): Promise<void> {
    const listed = () => this.claudeLog().filter((e) => (e.call as { args?: string[] } | undefined)?.args?.[0] === "agents").length;
    const want = listed() + n;
    const until = Date.now() + ms;
    while (listed() < want) {
      if (Date.now() > until) throw new Error(`the agents were not listed ${n} more times in ${ms} ms`);
      await sleep(200);
    }
  }

  /** The session `sessionId` started outside Gasho (agent) has ended: it is no longer listed, and its process is gone. */
  agentGone(sessionId: string): void {
    const claude = (this.tables.claude ??= {});
    const rows = (claude.agents as Record<string, unknown>[] | undefined) ?? [];
    const row = rows.find((r) => r.sessionId === sessionId);
    claude.agents = rows.filter((r) => r !== row);
    this.fake("claude", claude);
    const sleeper = this.sleepers.find((p) => p.pid === row?.pid);
    sleeper?.kill("SIGKILL");
  }

  /** The calls of the fake gh or npm so far, oldest first: { args, cwd, at }. */
  calls(name: "gh" | "npm"): { args: string[]; cwd: string; at: number }[] {
    const file = path.join(this.home, ".gasho-e2e", `${name}.calls.jsonl`);
    return lines(file).map((l) => JSON.parse(l) as { args: string[]; cwd: string; at: number });
  }

  /** What the fake claude recorded so far (fakes/claude.ts): { pid, call } | { pid, keys } | { pid, signal }. */
  claudeLog(): Record<string, unknown>[] {
    const file = path.join(this.home, ".gasho-e2e", "claude.parity.jsonl");
    return lines(file).map((l) => JSON.parse(l) as Record<string, unknown>);
  }

  /** The state folder: the registration's (GASHO_DAEMON_CONFIG's) folder, where gasho-daemon keeps what it knows. */
  get stateDir(): string {
    return path.dirname(this.credentials);
  }

  /** Starts `run` (it connects to the Gasho server it is registered with). */
  start(): void {
    const [bin = "", ...pre] = command(this.layout, this.impl);
    const proc = spawn(bin, [...pre, "run"], { cwd: this.dir, env: this.env, stdio: ["ignore", "pipe", "pipe"] });
    this.proc = proc;
    proc.stdout?.on("data", (d) => (this.log += String(d)));
    proc.stderr?.on("data", (d) => (this.log += String(d)));
    this.exited = new Promise((r) => proc.on("exit", (code) => r(code)));
  }

  /** Waits until gasho-daemon prints something matching `re`. */
  async waitForLog(re: RegExp, ms = 20_000): Promise<void> {
    const until = Date.now() + ms;
    while (!re.test(this.log)) {
      if (this.proc?.exitCode != null) throw new Error(`gasho-daemon ended with ${this.proc.exitCode}:\n${this.log}`);
      if (Date.now() > until) throw new Error(`gasho-daemon printed no ${re} in ${ms} ms:\n${this.log}`);
      await sleep(50);
    }
  }

  /** Stops it (SIGTERM unless told otherwise) and gives its exit code. */
  async stop(signal: NodeJS.Signals = "SIGTERM"): Promise<number | null> {
    if (!this.proc || !this.exited) return null;
    if (this.proc.exitCode === null) this.proc.kill(signal);
    const code = await this.exited;
    this.proc = undefined;
    return code;
  }

  async dispose(): Promise<void> {
    await this.stop("SIGKILL").catch(() => undefined);
    for (const p of this.sleepers) p.kill("SIGKILL");
    // The sessions' terminals run apart from gasho-daemon, with their sockets in this folder.
    spawn("pkill", ["-KILL", "-f", this.dir], { stdio: "ignore" }).on("error", () => undefined);
    await sleep(100);
    fs.rmSync(this.dir, { recursive: true, force: true });
  }
}

/** The whole lines of a file a fake appends to: not the last one while it is still being written. */
function lines(file: string): string[] {
  const text = fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
  return text.split("\n").slice(0, -1).filter(Boolean);
}
