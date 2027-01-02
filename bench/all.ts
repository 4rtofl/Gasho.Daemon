// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The whole measurement (all.sh), stage by stage: prepare, sizes, run, build, conformance, faults, fuzz, soak, report.
// Each step of a stage leaves its record in <results>/state/<step>.json (start, end, exit code, load average, other
// processes' CPU, log); a step that ended is not run again (--retry-failed runs again those that failed). A step that
// fails is recorded and the next goes on. Before each step the machine is waited for to be quiet, at most --wait-max
// seconds. See bench/README.md.
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";
import { machineBusyMs } from "./lib/proc.ts";
import { CACHE_ROOT, cleanEnv, freeBytes, git, MEMORY_MAX, readJson, REAL_HOME, run, stopAllScopes, worktree, WORKTREES, writeJson } from "./lib/sh.ts";

const STAGES = ["prepare", "sizes", "run", "build", "conformance", "faults", "fuzz", "soak", "report"] as const;
const IMPLS = ["rust-s", "rust-3", "zig-safe", "zig-fast", "blood"];
const RUN_ITEMS = ["startup", "hooks", "control", "mcp", "transcript10", "transcript100", "sessions", "launch", "git", "terminal", "wasm", "idle0", "idle20", "idle100", "load", "idlecpu"];
const FUZZ_TARGETS = 4;

const { values } = parseArgs({
  options: {
    results: { type: "string", default: path.join(import.meta.dirname, "results") },
    only: { type: "string", multiple: true, default: [] },
    impls: { type: "string", default: IMPLS.join(",") },
    /** <name>=<folder>: these binaries instead of preparing them. */
    bin: { type: "string", multiple: true, default: [] },
    rust: { type: "string", default: "b67e8f3f" },
    zig: { type: "string", default: "origin/exp/rewrite-zig" },
    blood: { type: "string", default: "origin/exp/rewrite-blood" },
    conformance: { type: "string", default: "origin/exp/rewrite-base" },
    quick: { type: "boolean", default: false },
    "retry-failed": { type: "boolean", default: false },
    "wait-max": { type: "string" },
    "max-other": { type: "string", default: "1.0" },
    items: { type: "string" },
    runs: { type: "string" },
    "build-runs": { type: "string" },
    "build-only": { type: "string" },
    "build-profiles": { type: "string" },
    "build-edits": { type: "string" },
    "conf-reps": { type: "string" },
    "conf-only": { type: "string" },
    "conf-jobs": { type: "string", default: "4" },
    "conf-parallel": { type: "string", default: "5" },
    "fuzz-secs": { type: "string" },
    "soak-hours": { type: "string" },
  },
});

// --quick: small amounts, to check that everything goes through. The values say nothing.
const q = values.quick;
const n = (v: string | undefined, quick: number, whole: number) => Number(v ?? (q ? quick : whole));
const runs = n(values.runs, 1, 5);
const buildRuns = n(values["build-runs"], 1, 3);
const confReps = n(values["conf-reps"], 1, 5);
const fuzzSecs = n(values["fuzz-secs"], 40, 1800);
const soakHours = n(values["soak-hours"], 0.02, 2);
const soakInterval = q ? "10" : "20";
/** The first minutes of soak, while the memory still fills, are left out of the slopes. */
const warmupMin = q ? 0.2 : 20;
/** The items of run.ts that take long: this many runs of them at the most. */
const LONG_ITEMS: Record<string, number> = { load: 3, idlecpu: 3 };
const waitMax = n(values["wait-max"], 0, 1800);
const runConfig = q ? ["--count", "50", "--warm", "5", "--terminalMb", "8", "--settleSecs", "2", "--loadSecs", "5", "--afterSecs", "5", "--idleSecs", "10", "--launches", "2"] : [];
const maxOther = Number(values["max-other"]);
const confParallel = Number(values["conf-parallel"]);
/** No further step of a group is started beside the others with less memory than this free. */
const MEMORY_FREE_MB = 3000;
/** Each of the steps that run at once (fuzz, faults, soak) has the same limits. */
const APART = { memoryMax: "4G", properties: ["CPUQuota=150%"] };

const only = values.only.flatMap((s) => s.split(","));
const names = values.impls.split(",");
const unknown = [...only.filter((s) => !(STAGES as readonly string[]).includes(s)), ...names.filter((s) => !IMPLS.includes(s))];
if (unknown.length) {
  console.error(`unknown: ${unknown.join(" ")}\nstages: ${STAGES.join(" ")}\nimplementations: ${IMPLS.join(" ")}`);
  process.exit(2);
}
const wanted = (stage: string) => !only.length || only.includes(stage);

const results = path.resolve(values.results);
const repo = path.resolve(import.meta.dirname, "..");
const bench = import.meta.dirname;
for (const d of ["state", "logs", "run", "conformance", "faults", "fuzz", "soak"]) fs.mkdirSync(path.join(results, d), { recursive: true });

const given = Object.fromEntries(values.bin.map((s) => [s.slice(0, s.indexOf("=")), path.resolve(s.slice(s.indexOf("=") + 1))]));
const dirOf = (name: string) => given[name] ?? path.join(results, "impl", name);
const ready = (name: string) => ["gasho-daemon", "gasho-terminal-host"].every((p) => fs.existsSync(path.join(dirOf(name), p)));
const probe = () => {
  const own = path.join(results, "impl/probe.wasm");
  return fs.existsSync(own) ? own : path.join(WORKTREES, "exp-target/shim-test/daemon/wasm32-wasip3/release/gasho_wasm_probe.wasm");
};

const home = fs.mkdtempSync("/tmp/gba-");
process.on("exit", () => fs.rmSync(home, { recursive: true, force: true }));

export interface State {
  step: string;
  start: string;
  end?: string;
  exit?: number;
  /** It ran to its end (not stopped by the user): not run again. */
  done: boolean;
  failed?: string;
  seconds?: number;
  waitedSecs?: number;
  loadavgStart?: number[];
  loadavgEnd?: number[];
  /** CPU cores the machine's other processes kept busy just before and just after (this measurement idle then). */
  otherCoresBefore?: number;
  otherCoresAfter?: number;
  /** CPU cores busy beside the step's own cgroup while it ran (a step with a cgroup of its own). */
  otherCoresDuring?: number;
  log?: string;
  /** The steps of the group that may run at once, and how many did (with itself) on average over its time. */
  parallel?: { width: number; mean: number };
}

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** Cores the machine keeps busy over 3 s. */
async function busyCores(): Promise<number> {
  const [busy, at] = [machineBusyMs(), performance.now()];
  await sleep(3000);
  return (machineBusyMs() - busy) / (performance.now() - at);
}

async function quiet(): Promise<{ waitedSecs: number; other: number }> {
  const began = Date.now();
  for (;;) {
    const other = await busyCores();
    const waited = (Date.now() - began) / 1000;
    if (other <= maxOther || waited >= waitMax) return { waitedSecs: waited, other };
    console.log(`  waiting for the machine (${other.toFixed(1)} cores busy, ${waited.toFixed(0)}/${waitMax} s)`);
    await sleep(27_000);
  }
}

let stopping = false;
const children = new Set<number>();
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"] as const) {
  process.on(signal, () => {
    stopping = true;
    for (const pid of children) {
      try {
        process.kill(-pid, "SIGTERM");
      } catch {
        // already gone
      }
    }
    stopAllScopes();
    console.error("stopped; the same command goes on with what did not end");
    setTimeout(() => process.exit(130), 15_000).unref();
  });
}

interface Step {
  id: string;
  argv: string[];
  cwd: string;
  env: Record<string, string>;
  /** A step that must leave this file has failed without it. */
  output?: string;
  /** What is missing of what the step should have left (a tool that crashed exits with 1, as one with failures). */
  incomplete?: () => string | undefined;
  timeoutSecs: number;
  /** A scope of its own with these limits; without, the command makes its own scopes. */
  scope?: { memoryMax?: string; properties?: string[] };
  /** The exit codes that are no failure of the step itself (1: it recorded failures of what it measured). */
  ok?: number[];
}

async function unscoped(s: Step, log: string): Promise<{ status: number; timedOut: boolean }> {
  const fd = fs.openSync(log, "a");
  const p = spawn(s.argv[0]!, s.argv.slice(1), { cwd: s.cwd, env: s.env, stdio: ["ignore", fd, fd], detached: true });
  children.add(p.pid!);
  let timedOut = false;
  const timer = setTimeout(() => ((timedOut = true), process.kill(-p.pid!, "SIGTERM")), s.timeoutSecs * 1000);
  const status = await new Promise<number>((resolve) => {
    p.on("error", () => resolve(127));
    p.on("exit", (code) => resolve(code ?? 128));
  });
  clearTimeout(timer);
  children.delete(p.pid!);
  fs.closeSync(fd);
  return { status, timedOut };
}

const stateFile = (id: string) => path.join(results, "state", `${id}.json`);

function record(id: string, state: Omit<State, "step">): void {
  writeJson(stateFile(id), { step: id, ...state });
}

/** What is done or asked of a step that runs beside others (pool()). */
interface Beside {
  width: number;
  /** The average number of steps running at once over this one's time. */
  mean: () => number;
}

async function step(s: Step, waited?: { waitedSecs: number; other: number }, beside?: Beside): Promise<void> {
  if (stopping) return;
  const old = readJson<State>(stateFile(s.id));
  if (old?.done && !(values["retry-failed"] && old.failed)) {
    console.log(`${s.id}: done before, skipped${old.failed ? ` (failed: ${old.failed})` : ""}`);
    return;
  }
  const free = freeBytes(results);
  if (free < 40e9) {
    console.error(`${(free / 1e9).toFixed(0)} GB free: less than 40 GB, stopped`);
    record(s.id, { start: new Date().toISOString(), done: false, failed: "less than 40 GB free" });
    process.exit(3);
  }
  const { waitedSecs, other } = waited ?? (await quiet());
  const log = path.join(results, "logs", `${s.id}.log`);
  fs.writeFileSync(log, `$ ${s.argv.join(" ")}\n`);
  const state: Omit<State, "step"> = { start: new Date().toISOString(), done: false, waitedSecs, loadavgStart: os.loadavg(), otherCoresBefore: beside ? undefined : other, log };
  record(s.id, state);
  console.log(`${s.id}: start (load ${os.loadavg()[0]!.toFixed(2)}, other ${other.toFixed(1)} cores)`);
  const [began, busy] = [performance.now(), machineBusyMs()];
  let status: number;
  let timedOut: boolean;
  if (s.scope) {
    const r = await run(s.argv, { cwd: s.cwd, env: s.env, log, timeoutSecs: s.timeoutSecs, memoryMax: s.scope.memoryMax, properties: s.scope.properties });
    [status, timedOut] = [r.status, r.timedOut];
    if (!beside && Number.isFinite(r.cpuSeconds)) state.otherCoresDuring = Math.max(0, (machineBusyMs() - busy - r.cpuSeconds * 1000) / (performance.now() - began));
  } else ({ status, timedOut } = await unscoped(s, log));
  if (stopping) return;
  state.end = new Date().toISOString();
  state.seconds = (performance.now() - began) / 1000;
  state.exit = status;
  state.done = true;
  state.loadavgEnd = os.loadavg();
  if (beside) state.parallel = { width: beside.width, mean: beside.mean() };
  else state.otherCoresAfter = await busyCores();
  if (timedOut) state.failed = `over the time limit of ${s.timeoutSecs} s`;
  else if (!(s.ok ?? [0]).includes(status)) state.failed = `exit ${status}`;
  else if (s.output && !fs.existsSync(s.output)) state.failed = `left no ${s.output}`;
  else state.failed = s.incomplete?.();
  record(s.id, state);
  console.log(`${s.id}: ${state.failed ? `FAILED (${state.failed}), see ${log}` : `ended with ${status}`} in ${(state.seconds / 60).toFixed(1)} min`);
}

const memoryFreeMb = () => Number(/MemAvailable:\s+(\d+)/.exec(fs.readFileSync("/proc/meminfo", "utf8"))?.[1]) / 1024;

/**
 * Runs the steps in their order, at most `width` at once, each made for the slot (0…width-1) it gets. The machine is
 * waited for once, before the first. While less than 3 GB of memory is free, no step is started beside a running one
 * (alone, it is waited for at most --wait-max and then started).
 */
async function pool(width: number, list: { id: string; make: (slot: number) => Step }[]): Promise<void> {
  const todo = list.filter(({ id }) => {
    const old = readJson<State>(stateFile(id));
    const skip = old?.done && !(values["retry-failed"] && old.failed);
    if (skip) console.log(`${id}: done before, skipped${old!.failed ? ` (failed: ${old!.failed})` : ""}`);
    return !skip;
  });
  if (!todo.length) return;
  const waited = await quiet();
  // The integral of the number of running steps over time, for each step's average.
  let area = 0;
  let last = performance.now();
  const active = new Map<number, Promise<void>>();
  const tick = () => {
    const now = performance.now();
    area += active.size * (now - last);
    last = now;
  };
  for (const { make } of todo) {
    const began = Date.now();
    for (;;) {
      if (stopping) break;
      const short = memoryFreeMb() < MEMORY_FREE_MB;
      if (active.size < width && (!short || (!active.size && Date.now() - began > waitMax * 1000))) break;
      if (short) console.log(`  waiting for memory (${memoryFreeMb().toFixed(0)} MB free, ${active.size} running)`);
      await Promise.race([...active.values(), sleep(short ? 30_000 : 3_600_000)]);
    }
    if (stopping) break;
    let slot = 0;
    while (active.has(slot)) slot++;
    tick();
    const [startArea, startAt] = [area, last];
    const mean = () => {
      tick();
      return (area - startArea) / (last - startAt);
    };
    const running = step(make(slot), waited, { width, mean }).finally(() => {
      tick();
      active.delete(slot);
    });
    active.set(slot, running);
  }
  await Promise.all(active.values());
}

/** Records a step that cannot be run. */
function missing(id: string, why: string): void {
  if (readJson<State>(stateFile(id))?.done) return;
  record(id, { start: new Date().toISOString(), done: false, failed: why });
  console.log(`${id}: cannot run: ${why}`);
}

/** The names whose binaries are there; the others are recorded as failures of the stage. */
function available(stage: string): string[] {
  return names.filter((name) => {
    if (ready(name)) return true;
    missing(`${stage}-${name}`, `no binaries in ${dirOf(name)}`);
    return false;
  });
}

/** Reads what a step left and says what of it is not there. */
const left = <T>(file: string, missing: (v: T) => string | undefined) => () => {
  const v = readJson<T>(file);
  return v === undefined ? `cannot read ${file}` : missing(v);
};
const runsLeft = (file: string, count: number) => left<{ runs: unknown[] }>(file, (v) => (v.runs.length === count ? undefined : `${v.runs.length} of ${count} runs`));

const env = (extra: Record<string, string> = {}) => cleanEnv(path.join(home, "h"), extra);
const node = process.execPath;
const implArgs = (list: string[]) => list.flatMap((name) => ["--impl", `${name}=${dirOf(name)}`]);
/** The Rust gasho-daemon whose mocks stand in for the agents (the same for all implementations). */
const mock = () => path.join(dirOf(ready("rust-s") ? "rust-s" : "rust-3"), "gasho-daemon");
const measuring = (extra: Record<string, string> = {}) => env({ BENCH_MOCK_BIN: mock(), ...extra });
const bus = () => process.env.BENCH_BUS_RUNTIME ?? `/run/user/${process.getuid!()}`;

/** The tables of what there is so far: after run, after build, and at the end. */
async function report(): Promise<void> {
  if (!wanted("report") || stopping) return;
  const out = path.join(results, "report.md");
  fs.rmSync(stateFile("report"), { force: true });
  await step({ id: "report", argv: [node, path.join(bench, "report.ts"), "--results", results, "--warmup-min", String(warmupMin), "--out", out], cwd: repo, env: env(), output: out, timeoutSecs: 600 }, { waitedSecs: 0, other: 0 });
}

if (wanted("prepare")) {
  for (const name of names.filter((x) => !given[x])) {
    const meta = path.join(results, "impl", `${name}.json`);
    // Prepared before with the commit asked for: kept.
    const old = readJson<{ commit?: string; files?: object }>(meta);
    const commit = values[name.split("-")[0] as "rust" | "zig" | "blood"]!;
    if (old?.files && ready(name) && old.commit === git(repo, "rev-parse", `${commit}^{commit}`)) {
      console.log(`prepare-${name}: ${old.commit.slice(0, 8)} is there, skipped`);
      continue;
    }
    fs.rmSync(stateFile(`prepare-${name}`), { force: true });
    await step({
      id: `prepare-${name}`,
      argv: ["/bin/sh", path.join(bench, "prepare.sh"), "--only", name, "--rust", values.rust, "--zig", values.zig, "--blood", values.blood, "--out", path.join(results, "impl")],
      cwd: repo,
      env: env({ BENCH_REAL_HOME: REAL_HOME, BENCH_BUS_RUNTIME: bus(), BENCH_CACHE_ROOT: CACHE_ROOT, BENCH_MEMORY_MAX: MEMORY_MAX }),
      output: meta,
      timeoutSecs: 3 * 3600,
    });
  }
}

if (wanted("sizes")) {
  const list = available("sizes");
  if (list.length) {
    const out = path.join(results, "run/sizes.json");
    await step({ id: "sizes", argv: [node, path.join(bench, "run.ts"), ...implArgs(list), "--only", "sizes", "--runs", "1", "--out", out], cwd: repo, env: measuring(), output: out, incomplete: runsLeft(out, list.length), timeoutSecs: 600, scope: {}, ok: [0, 1] });
  }
}

if (wanted("run")) {
  const list = available("run");
  const items = values.items ? values.items.split(",") : RUN_ITEMS;
  for (const item of list.length ? items : []) {
    const out = path.join(results, "run", `${item}.json`);
    const count = Math.min(runs, LONG_ITEMS[item] ?? runs);
    // Per run and implementation: what the item waits for, and much to spare.
    const each = item === "idlecpu" ? (q ? 60 : 900) : item === "load" ? (q ? 120 : 600) : item === "idle100" ? 900 : 600;
    await step({
      id: `run-${item}`,
      argv: [node, path.join(bench, "run.ts"), ...implArgs(list), "--only", item, "--runs", String(count), "--component", probe(), ...runConfig, "--out", out],
      cwd: repo,
      // The `load` item puts gasho-daemon in a scope of its own.
      env: measuring({ XDG_RUNTIME_DIR: bus() }),
      output: out,
      incomplete: runsLeft(out, count * list.length),
      timeoutSecs: each * count * list.length,
      scope: {},
      ok: [0, 1],
    });
  }
  await report();
}

if (wanted("build")) {
  const out = path.join(results, "build.json");
  const sources = ["rust", "zig", "blood"].filter((s) => names.some((x) => x.startsWith(s)));
  const src: string[] = [];
  for (const s of sources) {
    const dir = path.join(WORKTREES, `exp-bench-${s}`);
    try {
      worktree(repo, dir, values[s as "rust" | "zig" | "blood"]!);
      src.push("--src", `${s}=${dir}`);
    } catch (e) {
      missing(`build-source-${s}`, e instanceof Error ? e.message : String(e));
    }
  }
  const entries = values["build-only"] ?? names.join(",");
  await step({
    id: "build",
    argv: [
      node,
      path.join(bench, "build.ts"),
      ...src,
      "--only",
      entries,
      "--runs",
      String(buildRuns),
      ...(values["build-profiles"] ? ["--profiles", values["build-profiles"]] : []),
      ...(values["build-edits"] ? ["--edits", values["build-edits"]] : []),
      "--out",
      out,
    ],
    cwd: repo,
    env: env({ BENCH_REAL_HOME: REAL_HOME, BENCH_BUS_RUNTIME: bus(), BENCH_CACHE_ROOT: CACHE_ROOT, BENCH_MEMORY_MAX: MEMORY_MAX }),
    output: out,
    incomplete: left<{ runs: Record<string, Record<string, { done: boolean }>> }>(out, (v) => {
      const short = entries.split(",").filter((e) => Object.values(v.runs[e] ?? {}).filter((r) => r.done).length < buildRuns);
      return short.length ? `not all runs of ${short.join(", ")}` : undefined;
    }),
    timeoutSecs: 24 * 3600,
    ok: [0, 1],
  });
  await report();
}

if (wanted("conformance")) {
  const list = available("conformance");
  // A worktree for each that runs at once: the runner keeps the logs of the failed scenarios in its own tree.
  const dirs = Array.from({ length: confParallel }, (_, i) => path.join(WORKTREES, `exp-bench-conformance${i ? `-${i + 1}` : ""}`));
  for (const [i, dir] of list.length ? dirs.entries() : []) {
    try {
      worktree(repo, dir, values.conformance);
    } catch (e) {
      missing(`conformance-setup-${i + 1}`, e instanceof Error ? e.message : String(e));
      continue;
    }
    await step({ id: `conformance-setup-${i + 1}`, argv: [path.join(path.dirname(node), "npm"), "ci", "--no-audit", "--no-fund"], cwd: dir, env: env(), output: path.join(dir, "node_modules/ws"), timeoutSecs: 900, scope: {} });
  }
  // A round at a time, so that every implementation runs beside the same ones.
  for (let rep = 1; rep <= confReps && !stopping; rep++) {
    const round = [];
    // Each round starts with the next one, so that the same two do not always run side by side.
    const from = (rep - 1) % Math.max(1, list.length);
    for (const name of [...list.slice(from), ...list.slice(0, from)]) {
      const out = path.join(results, "conformance", `${name}-${rep}.json`);
      const id = `conformance-${name}-${rep}`;
      round.push({
        id,
        make: (slot: number): Step => ({
          id,
          argv: [node, "conformance/run.ts", "check", "--jobs", values["conf-jobs"], ...(values["conf-only"] ? ["--only", values["conf-only"]] : q ? ["--only", "cli,hooks"] : []), "--out", out],
          cwd: dirs[slot]!,
          env: cleanEnv(path.join(home, `conf-${slot}`), { CONFORMANCE_BIN_DIR: dirOf(name), CONFORMANCE_MOCK_BIN: mock() }),
          output: out,
          incomplete: left<{ results: unknown[] }>(out, (v) => (v.results.length ? undefined : "no scenario ran")),
          timeoutSecs: 3 * 3600,
          scope: {},
          ok: [0, 1],
        }),
      });
    }
    await pool(confParallel, round);
  }
}

if (wanted("faults")) {
  const list = available("faults");
  await pool(
    list.length,
    list.map((name) => {
      const out = path.join(results, "faults", `${name}.json`);
      const id = `faults-${name}`;
      return {
        id,
        make: (slot: number): Step => ({
          id,
          argv: [node, path.join(bench, "faults.ts"), "--impl", `${name}=${dirOf(name)}`, "--out", out],
          cwd: repo,
          env: cleanEnv(path.join(home, `faults-${slot}`), { BENCH_MOCK_BIN: mock() }),
          output: out,
          incomplete: left<{ results: Record<string, unknown> }>(out, (v) => (Object.keys(v.results).length === 7 ? undefined : `${Object.keys(v.results).length} of 7 faults`)),
          timeoutSecs: 1800,
          scope: APART,
          ok: [0, 1],
        }),
      };
    }),
  );
}

if (wanted("fuzz")) {
  const list = available("fuzz");
  await pool(
    list.length,
    list.map((name) => {
      const out = path.join(results, "fuzz", `${name}.json`);
      const id = `fuzz-${name}`;
      return {
        id,
        make: (slot: number): Step => ({
          id,
          argv: [node, path.join(bench, "fuzz/fuzz.ts"), "--impl", `${name}=${dirOf(name)}`, "--seconds", String(Math.ceil(fuzzSecs / FUZZ_TARGETS)), "--seed", "1", "--out", out],
          cwd: repo,
          env: cleanEnv(path.join(home, `fuzz-${slot}`), { BENCH_MOCK_BIN: mock() }),
          output: out,
          incomplete: left<{ results: Record<string, unknown> }>(out, (v) => (Object.keys(v.results).length === FUZZ_TARGETS ? undefined : `${Object.keys(v.results).length} of ${FUZZ_TARGETS} targets`)),
          timeoutSecs: fuzzSecs + 1800,
          scope: APART,
          ok: [0, 1],
        }),
      };
    }),
  );
}

if (wanted("soak")) {
  const list = available("soak");
  // All at once, each in a cgroup that keeps it from the others.
  await pool(
    list.length,
    list.map((name) => {
      const out = path.join(results, "soak", `${name}.json`);
      const id = `soak-${name}`;
      return {
        id,
        make: (slot: number): Step => ({
          id,
          argv: [node, path.join(bench, "soak.ts"), "--impl", `${name}=${dirOf(name)}`, "--hours", String(soakHours), "--interval", soakInterval, "--out", out],
          cwd: repo,
          env: cleanEnv(path.join(home, `soak-${slot}`), { BENCH_MOCK_BIN: mock() }),
          output: out,
          incomplete: left<{ done: boolean; failed?: string }>(out, (v) => (v.failed ? v.failed.split("\n")[0] : v.done ? undefined : "did not get to its end")),
          timeoutSecs: Math.ceil(soakHours * 3600) + 1800,
          scope: APART,
        }),
      };
    }),
  );
}

await report();

const failed = fs
  .readdirSync(path.join(results, "state"))
  .map((f) => readJson<State>(path.join(results, "state", f)))
  .filter((s) => s?.failed);
console.log(failed.length ? `\nfailed steps:\n${failed.map((s) => `  ${s!.step}: ${s!.failed}`).join("\n")}` : "\nno step failed");
process.exit(stopping ? 130 : failed.length ? 1 : 0);
