// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The conformance tests of gasho-daemon (README.md):
//
//   node run.ts check|record [--only ID]… [--jobs 4] [--out results.json]
//
// CONFORMANCE_BIN_DIR names the folder of the implementation's programs. Each scenario runs in a process of its own,
// --jobs at once. The results (scenario, pass or not, the first difference) are written as JSON to --out
// (.out/results.json by default). check runs one that did not pass again by itself, at most twice, and tells those that
// passed only then apart. It ends with 1 when a scenario did not pass at all.
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { install, ROOT } from "./lib/impl.ts";
import "./lib/load.ts";
import { type Outcome, registry, type Scenario } from "./lib/scenario.ts";

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: { only: { type: "string", multiple: true }, jobs: { type: "string" }, out: { type: "string" }, list: { type: "boolean" } },
});
if (values.list) {
  for (const s of registry.values()) console.log(`${s.id}\t${s.title}`);
  process.exit(0);
}
const mode = positionals[0];
if (mode !== "check" && mode !== "record") {
  console.error("usage: node run.ts check|record [--only ID]… [--jobs N] [--out FILE] [--list]");
  process.exit(2);
}
const only = values.only?.flatMap((v) => v.split(","));
for (const id of only ?? []) if (![...registry.keys()].some((k) => k === id || k.startsWith(`${id}/`))) throw new Error(`no scenario ${id}`);
const chosen = [...registry.values()].filter((s) => !only || only.some((id) => s.id === id || s.id.startsWith(`${id}/`)));
const jobs = Number(values.jobs ?? 4);
const installed = JSON.stringify(install());

/** How long each took last time, to start the long ones first. */
const timesFile = path.join(ROOT, "times.json");
const times: Record<string, number> = fs.existsSync(timesFile) ? (JSON.parse(fs.readFileSync(timesFile, "utf8")) as Record<string, number>) : {};
chosen.sort((a, b) => (times[b.id] ?? 30_000) - (times[a.id] ?? 30_000));

const running = new Map<number, string>();

/** Ends the worker's process group, and what it started apart (the sessions' terminals), by its folder. */
function endAll(pid: number, tmp: string): void {
  try {
    process.kill(-pid, "SIGKILL");
  } catch {
    // ended
  }
  spawnSync("pkill", ["-KILL", "-f", `${tmp}/`]);
  fs.rmSync(tmp, { recursive: true, force: true });
}

for (const signal of ["SIGINT", "SIGTERM"] as const) {
  process.on(signal, () => {
    for (const [pid, tmp] of running) endAll(pid, tmp);
    process.exit(130);
  });
}

function run(s: Scenario): Promise<Outcome> {
  // Short, under /tmp: the control socket and the terminals' sockets must fit in 104 bytes.
  const tmp = fs.mkdtempSync("/tmp/gdc-");
  const p = spawn(process.execPath, ["--disable-warning=ExperimentalWarning", path.join(ROOT, "lib", "worker.ts"), mode!, s.id], {
    cwd: ROOT,
    detached: true,
    env: { ...process.env, CONFORMANCE_INSTALLED: installed, CONFORMANCE_TMP: tmp },
    stdio: ["ignore", "pipe", "pipe"],
  });
  running.set(p.pid!, tmp);
  let out = "";
  p.stdout.on("data", (d) => (out += String(d)));
  p.stderr.on("data", (d) => (out += String(d)));
  const limit = s.timeout * (mode === "record" ? 2 : 1);
  let late = false;
  const timer = setTimeout(() => {
    late = true;
    endAll(p.pid!, tmp);
  }, limit);
  return new Promise((resolve) => {
    p.on("exit", () => {
      clearTimeout(timer);
      // What it left running would keep its pipes open.
      endAll(p.pid!, tmp);
      running.delete(p.pid!);
    });
    p.on("close", () => {
      const at = out.lastIndexOf("\nOUTCOME ");
      if (at >= 0) resolve(JSON.parse(out.slice(at + 9).split("\n")[0]!) as Outcome);
      else resolve({ id: s.id, title: s.title, pass: false, ms: limit, error: `${late ? `no end in ${limit} ms` : "ended without an outcome"}\n${out.slice(-4000)}` });
    });
  });
}

const started = Date.now();
const results: Outcome[] = [];
let next = 0;
async function lane(): Promise<void> {
  while (next < chosen.length) {
    const s = chosen[next++]!;
    const r = await run(s);
    results.push(r);
    console.log(`${r.pass ? "ok  " : "FAIL"} ${r.id} (${(r.ms / 1000).toFixed(1)}s) [${results.length}/${chosen.length}]`);
    if (!r.pass) console.log((r.error ?? "").split("\n").slice(0, 12).join("\n"));
  }
}
await Promise.all(Array.from({ length: jobs }, lane));

// Under load a scenario can miss by its timing: one that did not pass is run again by itself, at most twice. One that
// passes then is told apart from those that passed at once.
if (mode === "check") {
  for (const [i, failedRun] of [...results].entries()) {
    if (failedRun.pass) continue;
    const s = registry.get(failedRun.id)!;
    let r = failedRun;
    for (let attempt = 2; attempt <= 3 && !r.pass; attempt++) {
      r = await run(s);
      r.attempts = attempt;
      console.log(`${r.pass ? "ok  " : "FAIL"} ${r.id} (attempt ${attempt}, ${(r.ms / 1000).toFixed(1)}s)`);
      if (r.pass) r.firstFailure = { first: failedRun.first, error: failedRun.error };
    }
    results[i] = r;
  }
}

results.sort((a, b) => a.id.localeCompare(b.id));
const atOnce = results.filter((r) => r.pass && !r.attempts).length;
const onRetry = results.filter((r) => r.pass && r.attempts).map((r) => r.id);
const failing = results.filter((r) => !r.pass).map((r) => r.id);
const summary = { mode, total: results.length, passedFirst: atOnce, passedOnRetry: onRetry, failed: failing, seconds: Math.round((Date.now() - started) / 1000), results };
const outFile = path.resolve(values.out ?? path.join(ROOT, ".out", "results.json"));
fs.mkdirSync(path.dirname(outFile), { recursive: true });
fs.writeFileSync(outFile, `${JSON.stringify(summary, null, 2)}\n`);
if (mode === "record" && !only) {
  fs.writeFileSync(timesFile, `${JSON.stringify(Object.fromEntries(results.map((r) => [r.id, Math.round(r.ms / 2)])), null, 2)}\n`);
}
console.log(`passed at once: ${atOnce}/${results.length}`);
console.log(`passed when run again: ${onRetry.length}${onRetry.length ? ` (${onRetry.join(", ")})` : ""}`);
console.log(`${mode === "check" ? "failed all 3 times" : "failed"}: ${failing.length}${failing.length ? ` (${failing.join(", ")})` : ""}`);
console.log(`in ${summary.seconds}s (${outFile})`);
process.exit(failing.length === 0 ? 0 : 1);
