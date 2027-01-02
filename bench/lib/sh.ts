// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Running commands for the measurements: a clean environment (no GASHO_*, no real HOME or XDG folders), and a systemd
// user scope of its own for each command, to read its CPU time and largest memory and to stop everything it started.
import { type ChildProcess, execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";

/** The user's HOME (for the toolchains and the worktrees): all.sh and prepare.sh point HOME at a temporary folder. */
export const REAL_HOME = process.env.BENCH_REAL_HOME ?? os.homedir();
export const WORKTREES = path.join(REAL_HOME, "repos/Gasho.Daemon-worktrees");
/** Every build's cargo target folder, and the compilers' caches, are under this. */
export const CACHE_ROOT = process.env.BENCH_CACHE_ROOT ?? path.join(WORKTREES, "exp-target-bench");
export const CARGO = path.join(REAL_HOME, ".cargo/bin/cargo");
export const RUSTC = path.join(REAL_HOME, ".cargo/bin/rustc");
export const ZIG = path.join(REAL_HOME, ".local/opt/zig-0.17.1/zig");
export const BLOOD = path.join(REAL_HOME, ".local/opt/blood-0.0.28/blood");
/** The same for all: cargo's, zig build's and Blood's workers, and how many CPUs a build may use. */
export const JOBS = Number(process.env.BENCH_JOBS ?? 3);
export const CPUS = `0-${JOBS - 1}`;
/** The largest memory of one command (BENCH_MEMORY_MAX: less, where the machine has less to give). */
export const MEMORY_MAX = process.env.BENCH_MEMORY_MAX ?? "8G";

/** The CPU all five are built for. */
export const TARGET_CPU = "x86-64-v3";
export const RUSTFLAGS = `-Ctarget-cpu=${TARGET_CPU}`;

/** The environment of a command: nothing of the user's but PATH's system folders and the toolchains. */
export function cleanEnv(home: string, extra: Record<string, string> = {}): Record<string, string> {
  for (const d of ["config", "data", "cache", "state", "tmp"]) fs.mkdirSync(path.join(home, d), { recursive: true });
  return {
    PATH: `${path.join(REAL_HOME, ".cargo/bin")}:${path.dirname(process.execPath)}:/usr/local/bin:/usr/bin:/bin`,
    HOME: home,
    XDG_CONFIG_HOME: path.join(home, "config"),
    XDG_DATA_HOME: path.join(home, "data"),
    XDG_CACHE_HOME: path.join(home, "cache"),
    XDG_STATE_HOME: path.join(home, "state"),
    TMPDIR: path.join(home, "tmp"),
    LANG: "C.UTF-8",
    CARGO_HOME: path.join(REAL_HOME, ".cargo"),
    RUSTUP_HOME: path.join(REAL_HOME, ".rustup"),
    ...extra,
  };
}

/** What builds need on top: the CPU, for rustc and for the C of the crates' build scripts. */
export const buildEnv = (): Record<string, string> => ({
  RUSTFLAGS,
  CFLAGS: `-march=${TARGET_CPU}`,
  CXXFLAGS: `-march=${TARGET_CPU}`,
  BLOOD_CPU: TARGET_CPU,
  CARGO_BUILD_JOBS: String(JOBS),
  BLOOD_JOBS: String(JOBS),
  CARGO: CARGO,
  ZIG: ZIG,
  BLOOD: BLOOD,
  JOBS: String(JOBS),
});

/** What only systemd-run needs of the user's: the bus of the user's systemd. */
export function busEnv(): Record<string, string> {
  const runtime = process.env.BENCH_BUS_RUNTIME ?? process.env.XDG_RUNTIME_DIR ?? `/run/user/${process.getuid!()}`;
  return { PATH: "/usr/bin:/bin", XDG_RUNTIME_DIR: runtime, DBUS_SESSION_BUS_ADDRESS: `unix:path=${runtime}/bus` };
}

export interface Measured {
  seconds: number;
  cpuSeconds: number;
  peakMb: number;
  loadavg: number;
}

export interface Ran extends Measured {
  status: number;
  signal: string | undefined;
  timedOut: boolean;
  /** The end of what it printed. */
  tail: string;
}

export interface RunOptions {
  cwd: string;
  env: Record<string, string>;
  /** Keep the whole output here. */
  log?: string;
  memoryMax?: string;
  /** Restrict to these CPUs (taskset). */
  cpus?: string;
  /** Other properties of the scope, such as CPUQuota=150%. */
  properties?: string[];
  timeoutSecs?: number;
}

const running = new Set<string>();
let unitCount = 0;

/** Stops everything that a scope of this process still runs. */
export function stopScope(unit: string): void {
  try {
    execFileSync("systemctl", ["--user", "stop", unit], { env: busEnv(), stdio: "ignore", timeout: 120_000 });
  } catch {
    // The scope has ended by itself.
  }
  running.delete(unit);
}

export function stopAllScopes(): void {
  for (const unit of [...running]) stopScope(unit);
}

/** Runs `command` in a scope of its own. */
export async function run(command: string[], o: RunOptions): Promise<Ran> {
  const unit = `exp-bench-${process.pid}-${++unitCount}.scope`;
  const stats = path.join(CACHE_ROOT, `.stats-${process.pid}-${unitCount}`);
  fs.mkdirSync(CACHE_ROOT, { recursive: true });
  // The shell stays, to read its cgroup after the command.
  const script = `"$@"; s=$?; cg=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); cat $cg/memory.peak $cg/cpu.stat > '${stats}'; exit $s`;
  const inner = [...(o.cpus ? ["taskset", "-c", o.cpus] : []), ...command];
  const argv = [
    "--user",
    "--scope",
    "-q",
    `--unit=${unit}`,
    "-p",
    `MemoryMax=${o.memoryMax ?? MEMORY_MAX}`,
    "-p",
    "MemorySwapMax=0",
    ...(o.properties ?? []).flatMap((p) => ["-p", p]),
    "--",
    "/usr/bin/env",
    "-i",
    ...Object.entries(o.env).map(([k, v]) => `${k}=${v}`),
    "/bin/sh",
    "-c",
    script,
    "bench",
    ...inner,
  ];
  const log = o.log ? fs.openSync(o.log, "a") : undefined;
  const loadavg = os.loadavg()[0]!;
  const began = performance.now();
  running.add(unit);
  let tail = "";
  let timedOut = false;
  const child: ChildProcess = spawn("systemd-run", argv, { cwd: o.cwd, env: busEnv(), stdio: ["ignore", "pipe", "pipe"] });
  const keep = (d: Buffer) => {
    if (log !== undefined) fs.writeSync(log, d);
    tail = (tail + d.toString()).slice(-4000);
  };
  child.stdout!.on("data", keep);
  child.stderr!.on("data", keep);
  const timer = o.timeoutSecs ? setTimeout(() => ((timedOut = true), stopScope(unit)), o.timeoutSecs * 1000) : undefined;
  const [status, signal] = await new Promise<[number, string | undefined]>((resolve) => {
    child.on("error", (e) => (keep(Buffer.from(String(e))), resolve([127, undefined])));
    child.on("exit", (code, sig) => {
      // The output of processes left behind is not waited for.
      setTimeout(() => resolve([code ?? 128, sig ?? undefined]), 200);
    });
  });
  const seconds = (performance.now() - began) / 1000;
  clearTimeout(timer);
  stopScope(unit);
  child.stdout!.destroy();
  child.stderr!.destroy();
  if (log !== undefined) fs.closeSync(log);
  let peakMb = NaN;
  let cpuSeconds = NaN;
  try {
    const text = fs.readFileSync(stats, "utf8");
    peakMb = Number(text.split("\n")[0]) / 1024 / 1024;
    cpuSeconds = Number(/usage_usec (\d+)/.exec(text)?.[1]) / 1e6;
    fs.rmSync(stats);
  } catch {
    // The shell was killed too.
  }
  return { status, signal, timedOut, tail, seconds, cpuSeconds, peakMb, loadavg };
}

export function git(repo: string, ...args: string[]): string {
  return execFileSync("git", ["-C", repo, ...args], { encoding: "utf8", env: { PATH: "/usr/bin:/bin", HOME: REAL_HOME } }).trim();
}

/** A detached worktree of `commit` at `dir`, made or moved there. */
export function worktree(repo: string, dir: string, commit: string): string {
  const full = git(repo, "rev-parse", "--verify", `${commit}^{commit}`);
  if (!fs.existsSync(path.join(dir, ".git"))) git(repo, "worktree", "add", "--detach", "-q", dir, full);
  else if (git(dir, "rev-parse", "HEAD") !== full) git(dir, "checkout", "-q", "--detach", full);
  const dirty = git(dir, "status", "--porcelain", "--untracked-files=no");
  if (dirty) throw new Error(`${dir} has changes:\n${dirty}`);
  return full;
}

/** Bytes free where the builds go. */
export function freeBytes(dir: string): number {
  const s = fs.statfsSync(dir);
  return s.bavail * s.bsize;
}

export function writeJson(file: string, value: unknown): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(`${file}.new`, `${JSON.stringify(value, null, 2)}\n`);
  fs.renameSync(`${file}.new`, file);
}

export function readJson<T>(file: string): T | undefined {
  try {
    return JSON.parse(fs.readFileSync(file, "utf8")) as T;
  } catch {
    return undefined;
  }
}
