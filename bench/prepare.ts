// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Builds the implementations to measure, each from a worktree of its commit (exp-bench-<language>) with empty caches,
// for x86-64-v3: <out>/<name>/ gets gasho-daemon, gasho-terminal-host, gasho-plugin-host and claude-plugin/, and
// <out>/<name>.json what they are (commit, compiler, flags, sizes, sha256, debug information) with how it was checked
// that the flags reached the compiler. <out>/probe.wasm is the component of the `wasm` item. See prepare.sh.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { BLOOD, buildEnv, CACHE_ROOT, CARGO, cleanEnv, CPUS, freeBytes, git, JOBS, run, RUSTC, RUSTFLAGS, TARGET_CPU, worktree, writeJson, ZIG } from "./lib/sh.ts";

const PROGRAMS = ["gasho-daemon", "gasho-terminal-host", "gasho-plugin-host"];
export const NAMES = ["rust-s", "rust-3", "zig-safe", "zig-fast", "blood"] as const;
type Name = (typeof NAMES)[number];
const lang = (n: Name) => n.split("-")[0]!;

const { values } = parseArgs({
  options: { rust: { type: "string", default: "b67e8f3f" }, zig: { type: "string" }, blood: { type: "string" }, out: { type: "string" }, only: { type: "string" } },
});
const names = (values.only ? values.only.split(",") : [...NAMES]) as Name[];
const commits: Record<string, string | undefined> = { rust: values.rust, zig: values.zig, blood: values.blood };
if (!values.out || names.some((n) => !NAMES.includes(n) || !commits[lang(n)])) {
  console.error(`usage: sh bench/prepare.sh --zig <commit> --blood <commit> [--rust b67e8f3f] --out <dir> [--only ${NAMES.join(",")}]`);
  process.exit(2);
}
const out = path.resolve(values.out);
fs.mkdirSync(out, { recursive: true });
const repo = path.resolve(import.meta.dirname, "..");
const home = fs.mkdtempSync("/tmp/gbp-");
process.on("exit", () => fs.rmSync(home, { recursive: true, force: true }));

/** Runs a step of a build and keeps its output in `log`; throws when it fails. */
async function step(command: string[], cwd: string, env: Record<string, string>, log: string): Promise<string> {
  fs.appendFileSync(log, `\n$ ${command.join(" ")}\n`);
  const r = await run(command, { cwd, env, log, timeoutSecs: 3 * 3600 });
  if (r.status !== 0) throw new Error(`${command.slice(0, 3).join(" ")} ended with ${r.status}: ${r.tail.slice(-1500)}`);
  return r.tail;
}

const version = (bin: string, ...args: string[]) => execFileSync(bin, args, { encoding: "utf8", env: cleanEnv(home), cwd: "/" }).trim();

function binary(file: string): Record<string, unknown> {
  const data = fs.readFileSync(file);
  const sections = execFileSync("readelf", ["-SW", file], { encoding: "utf8" });
  const stripped = path.join(home, "stripped");
  execFileSync("strip", ["-o", stripped, file]);
  // BMI2's shifts: a compiler uses them only for a CPU of x86-64-v3 or later (hand-written assembly may also).
  const bmi2 = Number(execFileSync("sh", ["-c", 'objdump -d --no-show-raw-insn "$1" | grep -cwE "shlx|shrx|sarx" || true', "sh", file], { encoding: "utf8", maxBuffer: 1 << 20 }).trim());
  const size = fs.statSync(file).size;
  const strippedSize = fs.statSync(stripped).size;
  fs.rmSync(stripped);
  return { size, strippedSize, sha256: createHash("sha256").update(data).digest("hex"), debugInfo: sections.includes(".debug_info"), symbolTable: sections.includes(".symtab"), bmi2Instructions: bmi2 };
}

/** The lines of the build's log that show the flags reached the compiler. */
function evidence(log: string, pattern: RegExp, cut = 600): string[] {
  return fs
    .readFileSync(log, "utf8")
    .split("\n")
    .filter((l) => pattern.test(l))
    .map((l) => (l.length > cut ? `${l.slice(0, cut)}…` : l));
}

const builders: Record<string, (name: Name, wt: string, cache: string, dest: string, log: string) => Promise<Record<string, unknown>>> = {
  async rust(name, wt, cache, dest, log) {
    const env = cleanEnv(home, { ...buildEnv(), CARGO_TARGET_DIR: cache });
    const opt = name === "rust-3" ? "3" : "s";
    const config = name === "rust-3" ? ["--config", "profile.release.opt-level=3"] : [];
    await step([CARGO, "fetch", "--locked"], wt, env, log);
    await step([CARGO, "build", "--release", "--locked", `-j${JOBS}`, "-v", "-p", "gasho-daemon", "-p", "gasho-terminal-host", "-p", "gasho-plugin-host", ...config], wt, env, log);
    for (const p of PROGRAMS) fs.copyFileSync(path.join(cache, "release", p), path.join(dest, p));
    const lines = evidence(log, /Running `.*rustc --crate-name (gasho_daemon|gasho_terminal_host|gasho_plugin_host) /, 4000);
    const ok = lines.length >= 3 && lines.every((l) => l.includes(`target-cpu=${TARGET_CPU}`) && l.includes(`-C opt-level=${opt}`));
    if (!ok) throw new Error(`rustc was not run with opt-level=${opt} and target-cpu=${TARGET_CPU} (see ${log})`);
    return {
      compiler: `${version(RUSTC, "-V")}; ${version(CARGO, "-V")}`,
      flags: { RUSTFLAGS, CFLAGS: env.CFLAGS, optLevel: opt, jobs: JOBS, command: `cargo build --release --locked ${config.join(" ")}` },
      checked: { rustcOptLevel: opt, targetCpu: TARGET_CPU, lines: lines.map((l) => [...l.matchAll(/--crate-name \S+|-C (opt-level|lto|target-cpu|panic|strip|codegen-units)=?\S*/g)].map((m) => m[0]).join(" ")) },
    };
  },

  async zig(name, wt, cache, dest, log) {
    const mode = name === "zig-safe" ? "safe" : "fast";
    const dir = path.join(wt, "zig");
    const env = cleanEnv(home, { ...buildEnv(), CARGO_TARGET_DIR: path.join(cache, "cargo"), ZIG_GLOBAL_CACHE_DIR: path.join(cache, "zig-global") });
    await step([CARGO, "fetch", "--locked", "--manifest-path", "shim/Cargo.toml"], dir, env, log);
    await step(
      [ZIG, "build", `--release=${mode}`, `-j${JOBS}`, "--verbose", "--cache-dir", path.join(cache, "zig-local"), "--prefix", path.join(cache, "prefix"), `-Dcargo=${CARGO}`, `-Dcargo-target=${path.join(cache, "cargo")}`],
      dir,
      env,
      log,
    );
    for (const p of PROGRAMS) fs.copyFileSync(path.join(cache, "prefix/bin", p), path.join(dest, p));
    const lines = evidence(log, /\bbuild-exe\b.*--name gasho-/, 20_000);
    const want = mode === "safe" ? "ReleaseSafe" : "ReleaseFast";
    const modeOf = (l: string) => /(?:^|\s)-O\s*(\S+)/.exec(l)?.[1];
    const cpuOf = (l: string) => /(?:^|\s)-mcpu[= ](\S+)/.exec(l)?.[1];
    const ok = lines.length >= 3 && lines.every((l) => modeOf(l)?.toLowerCase().includes(mode) && /x86_64_v3/.test(cpuOf(l) ?? ""));
    if (!ok) throw new Error(`zig build-exe was not run with ${want} and x86_64_v3 (modes ${lines.map(modeOf).join(",")}, cpus ${lines.map(cpuOf).join(",")}; see ${log})`);
    return {
      compiler: `zig ${version(ZIG, "version")}; ${version(RUSTC, "-V")} (shim)`,
      flags: { release: mode, RUSTFLAGS: "-Ctarget-cpu=x86-64-v3 (set by zig/build.zig for the shim)", CFLAGS: env.CFLAGS, jobs: JOBS, command: `zig build --release=${mode}` },
      checked: { optimize: lines.map(modeOf), cpu: lines.map(cpuOf), lines: lines.map((l) => [...l.matchAll(/(-O\s*\S+|-mcpu[= ]\S+|-f(?:no-)?strip|--name \S+)/g)].map((m) => m[0]).join(" ")) },
    };
  },

  async blood(_name, wt, cache, dest, log) {
    const dir = path.join(wt, "blood");
    for (const d of ["out", "vendor/lib"]) fs.rmSync(path.join(dir, d), { recursive: true, force: true });
    const env = cleanEnv(home, { ...buildEnv(), CARGO_TARGET_DIR: path.join(cache, "cargo"), XDG_CACHE_HOME: path.join(cache, "xdg") });
    await step([CARGO, "fetch", "--locked", "--manifest-path", "native/Cargo.toml"], dir, env, log);
    await step(["sh", "build.sh", "release"], dir, env, log);
    for (const p of PROGRAMS) fs.copyFileSync(path.join(dir, "out/release", p), path.join(dest, p));
    // Blood says nothing of the CPU it compiles for: the IR of one program, made with the same environment, does.
    const ir = path.join(cache, "ir");
    await step([BLOOD, "build", "gasho.terminalhost.main", "--release", "--offline", "--emit", "ir", "-o", ir], dir, env, log);
    const cpus = new Set<string>();
    for (const f of fs.readdirSync(ir)) for (const m of fs.readFileSync(path.join(ir, f), "utf8").matchAll(/"target-cpu"="([^"]*)"/g)) cpus.add(m[1]!);
    if (cpus.size !== 1 || !cpus.has(TARGET_CPU)) throw new Error(`Blood's IR is for ${[...cpus].join(",") || "no CPU"}, not ${TARGET_CPU}`);
    for (const d of ["out", "vendor/lib"]) fs.rmSync(path.join(dir, d), { recursive: true, force: true });
    return {
      compiler: `blood ${version(BLOOD, "-V")}; ${version(RUSTC, "-V")} (native)`,
      flags: { BLOOD_CPU: TARGET_CPU, RUSTFLAGS, CFLAGS: env.CFLAGS, jobs: JOBS, command: "sh build.sh release" },
      checked: { irTargetCpu: [...cpus] },
    };
  },
};

/** The component of the `wasm` item, built from the Rust worktree. */
async function probe(wt: string): Promise<void> {
  const cache = path.join(CACHE_ROOT, "prepare-probe");
  fs.rmSync(cache, { recursive: true, force: true });
  const env = cleanEnv(home, { CARGO_TARGET_DIR: cache });
  const log = path.join(out, "probe.build.log");
  fs.rmSync(log, { force: true });
  await step([CARGO, "build", "--release", `-j${JOBS}`, "--target", "wasm32-wasip3", "--manifest-path", "wasm-host/probe/Cargo.toml"], wt, env, log);
  fs.copyFileSync(path.join(cache, "wasm32-wasip3/release/gasho_wasm_probe.wasm"), path.join(out, "probe.wasm"));
  fs.rmSync(cache, { recursive: true, force: true });
}

let failed = 0;
for (const name of names) {
  const language = lang(name);
  const dest = path.join(out, name);
  const cache = path.join(CACHE_ROOT, `prepare-${name}`);
  const log = path.join(out, `${name}.build.log`);
  fs.rmSync(log, { force: true });
  fs.rmSync(dest, { recursive: true, force: true });
  fs.rmSync(cache, { recursive: true, force: true });
  fs.mkdirSync(dest, { recursive: true });
  const meta: Record<string, unknown> = { name, at: new Date().toISOString(), cpus: CPUS };
  try {
    if (freeBytes(path.dirname(CACHE_ROOT)) < 45e9) throw new Error("less than 45 GB free");
    const wt = path.join(path.dirname(CACHE_ROOT), `exp-bench-${language}`);
    meta.commit = worktree(repo, wt, commits[language]!);
    meta.commitSubject = git(wt, "log", "-1", "--format=%s");
    Object.assign(meta, await builders[language]!(name, wt, cache, dest, log));
    fs.cpSync(path.join(wt, "claude-plugin"), path.join(dest, "claude-plugin"), { recursive: true });
    meta.files = Object.fromEntries(PROGRAMS.map((p) => [p, binary(path.join(dest, p))]));
    const daemon = execFileSync(path.join(dest, "gasho-daemon"), ["version"], { encoding: "utf8", env: cleanEnv(home) }).trim();
    meta.daemonVersion = daemon;
    if (language === "rust" && !fs.existsSync(path.join(out, "probe.wasm"))) await probe(wt);
    console.log(`${name}: ${meta.commit} ${PROGRAMS.map((p) => `${p} ${(meta.files as any)[p].size}`).join(", ")}`);
  } catch (e) {
    failed++;
    meta.error = e instanceof Error ? e.message : String(e);
    // A half-built folder would be measured.
    fs.rmSync(dest, { recursive: true, force: true });
    console.error(`${name}: failed: ${meta.error}`);
  } finally {
    fs.rmSync(cache, { recursive: true, force: true });
    writeJson(path.join(out, `${name}.json`), meta);
  }
}

// zig-safe and zig-fast must have come out differently (once, `fast` gave `safe`).
const zig = ["zig-safe", "zig-fast"].map((n) => {
  try {
    return JSON.parse(fs.readFileSync(path.join(out, `${n}.json`), "utf8"));
  } catch {
    return undefined;
  }
});
if (zig[0]?.files && zig[1]?.files && zig[0].files["gasho-daemon"].sha256 === zig[1].files["gasho-daemon"].sha256) {
  console.error("zig-safe and zig-fast are the same binary");
  failed++;
}
process.exit(failed ? 1 : 0);
