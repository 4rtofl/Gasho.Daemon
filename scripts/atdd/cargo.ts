// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Builds the workspace's tests and runs them, each within what is left of the time, without anything of the runner's
// that could be written to.
import { type ChildProcess, spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { git } from "./history.ts";

const started = Date.now();
/** Less than the jobs' own 30 minutes (atdd.yml), which would end them without a summary. */
const BUDGET = Number(process.env.ATDD_BUDGET_SECONDS ?? 25 * 60);

/** Seconds since this began. */
export const spent = (): number => Math.round((Date.now() - started) / 1000);
/** Seconds left of the time for all of it. */
export const left = (): number => BUDGET - (Date.now() - started) / 1000;

/** The tests with a real Chromium: as ci.yml runs them, fewer at once and apart from the others. */
export const BROWSER = "browser::tests::";

export interface Ended {
  /** The exit code, or null when a signal ended it. */
  status: number | null;
  timedOut: boolean;
  stdout: string;
  stderr: string;
  seconds: number;
}

/** The environment of what the pull request's code runs in: no file that the runner reads back, no token. */
function environment(more: Record<string, string>): NodeJS.ProcessEnv {
  const kept = Object.entries(process.env).filter(([k]) => !/^(?:GITHUB|ACTIONS|ATDD)_|TOKEN|SECRET|PASSWORD/i.test(k));
  return { ...Object.fromEntries(kept), CARGO_TERM_COLOR: "never", CARGO_INCREMENTAL: "1", ...more };
}

/** Runs a program in a process group of its own, and ends the group when the time is over. What it says goes to files:
 * a process it leaves behind would keep a pipe open. */
async function run(program: string, args: string[], { cwd = process.cwd(), env = {}, seconds = left() }: { cwd?: string; env?: Record<string, string>; seconds?: number } = {}): Promise<Ended> {
  const limit = Math.min(seconds, left());
  if (limit <= 0) return { status: null, timedOut: true, stdout: "", stderr: "", seconds: 0 };
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "atdd-out-"));
  const files = ["stdout", "stderr"].map((f) => path.join(dir, f));
  const [stdout, stderr] = files.map((f) => fs.openSync(f, "w"));
  const at = Date.now();
  let timedOut = false;
  const child: ChildProcess = spawn(program, args, { cwd, env: environment(env), stdio: ["ignore", stdout, stderr], detached: true });
  const end = () => {
    try {
      if (child.pid) process.kill(-child.pid, "SIGKILL");
    } catch {
      // It has ended.
    }
  };
  const timer = setTimeout(() => {
    timedOut = true;
    end();
  }, limit * 1000);
  const status = await new Promise<number | null>((resolve, reject) => {
    child.on("error", reject);
    child.on("exit", (code) => resolve(code));
  });
  clearTimeout(timer);
  end();
  fs.closeSync(stdout);
  fs.closeSync(stderr);
  const [out, err] = files.map((f) => fs.readFileSync(f, "utf8"));
  fs.rmSync(dir, { recursive: true, force: true });
  return { status, timedOut, stdout: out, stderr: err, seconds: Math.round((Date.now() - at) / 1000) };
}

/** Writes to the job's log what a program said, with the runner not reading commands in it. */
export function say(title: string, text: string): void {
  const token = randomUUID();
  console.log(`::group::${title.replace(/\s+/g, " ")}\n::stop-commands::${token}\n${text}\n::${token}::\n::endgroup::`);
}

/** A test program: of a crate's library or program, or of a file of tests/. */
export interface Binary {
  file: string;
  /** Its root source, from the workspace's folder. */
  source: string;
  /** The crate's folder, from the workspace's. */
  crate: string;
  env: Record<string, string>;
}

export interface Built {
  ok: boolean;
  timedOut: boolean;
  /** What cargo and rustc said. */
  log: string;
  seconds: number;
  binaries: Binary[];
}

/** Builds every test of the workspace, as CI's do: with the other programs, which some tests start. */
export async function build(title: string): Promise<Built> {
  const root = fs.realpathSync(process.cwd());
  const ended = await run("cargo", ["test", "--workspace", "--locked", "--no-run", "--message-format=json-render-diagnostics"]);
  say(`${title}（${ended.seconds} 秒）`, ended.stderr);
  const binaries = ended.stdout.split("\n").flatMap((line): Binary[] => {
    if (!line.startsWith("{")) return [];
    const m = JSON.parse(line);
    if (m.reason !== "compiler-artifact" || !m.profile.test || !m.executable) return [];
    const crate = path.dirname(m.manifest_path);
    const manifest = fs.readFileSync(m.manifest_path, "utf8");
    const of = (key: string) => new RegExp(`^${key}\\s*=\\s*"(.*)"`, "m").exec(manifest)?.[1] ?? "";
    // As cargo sets them for a test it runs.
    const env = { CARGO_MANIFEST_DIR: crate, CARGO_PKG_NAME: of("name"), CARGO_PKG_VERSION: of("version") };
    return [{ file: m.executable, source: path.relative(root, m.target.src_path), crate: path.relative(root, crate), env }];
  });
  return { ok: ended.status === 0 && !ended.timedOut, timedOut: ended.timedOut, log: ended.stderr, seconds: ended.seconds, binaries };
}

/** The rest of what a build that failed said, from its first error. */
export function errors(log: string): string {
  const at = log.search(/^error/m);
  return at < 0 ? log.slice(-3000) : log.slice(at, at + 3000);
}

/** The plugins' components that the tests of some crates run (scripts/probes.sh, as ci.yml has it), when one of these
 * crates has such tests: where they are, or why there are none. */
export async function probes(crates: string[]): Promise<{ env: Record<string, string>; failed?: Ended }> {
  if (!fs.existsSync("scripts/probes.sh") || crates.length === 0) return { env: {} };
  try {
    git("grep", "-q", "-E", "GASHO_(WASM|HUB)_PROBE", "HEAD", "--", ...crates);
  } catch {
    return { env: {} };
  }
  const ended = await run("sh", ["scripts/probes.sh"]);
  say(`試験の component（${ended.seconds} 秒）`, ended.stderr);
  if (ended.status !== 0 || ended.timedOut) return { env: {}, failed: ended };
  return { env: Object.fromEntries([...ended.stdout.matchAll(/^(GASHO_\w+)=(.*)$/gm)].map((m) => [m[1], m[2]])) };
}

export interface Results {
  ended: Ended;
  /** Each test's end, as the test program says it. */
  tests: Map<string, "ok" | "FAILED" | "ignored">;
  /** What each test that failed said. */
  said: Map<string, string>;
}

/** Runs a test program with the filters, all of its tests without one. */
export async function runTests(binary: Binary, filters: string[], { env = {}, seconds, browser = false }: { env?: Record<string, string>; seconds?: number; browser?: boolean } = {}): Promise<Results> {
  const args = [...filters, `--test-threads=${browser ? 4 : 16}`];
  const ended = await run(binary.file, args, { cwd: path.resolve(binary.crate), env: { ...binary.env, ...env }, seconds });
  const tests = new Map<string, "ok" | "FAILED" | "ignored">();
  for (const m of ended.stdout.matchAll(/^test (\S+)(?: - [^\n]*?)? \.\.\. (ok|FAILED|ignored)/gm)) tests.set(m[1], m[2] as "ok" | "FAILED" | "ignored");
  const said = new Map<string, string>();
  const parts = ended.stdout.split(/^---- (\S+) stdout ----$/m);
  for (let i = 1; i + 1 < parts.length; i += 2) said.set(parts[i], parts[i + 1].replace(/^failures:$[\s\S]*/m, "").replace(/^note: run with `RUST_BACKTRACE.*$/m, "").trim());
  return { ended, tests, said };
}

/** The names of a test program's tests. */
export async function names(binary: Binary): Promise<Set<string>> {
  const ended = await run(binary.file, ["--list", "--format", "terse"], { cwd: path.resolve(binary.crate), env: binary.env });
  return new Set([...ended.stdout.matchAll(/^(\S+): test$/gm)].map((m) => m[1]));
}

/** The test programs a file can be a module of. */
export function programsOf(binaries: Binary[], file: string): Binary[] {
  const own = binaries.filter((b) => b.source === file);
  return own.length > 0 ? own : binaries.filter((b) => file.startsWith(`${path.posix.dirname(b.source)}/`));
}
