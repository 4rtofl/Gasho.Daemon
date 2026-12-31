// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Measures building each implementation of a table of commands (build.json): the first build with no build cache, the
// build after a one-line change, and checking only: time, CPU time and the largest memory (of the command's cgroup).
// The dependencies are fetched before. The commands put their caches in $BENCH_CACHE, a new folder for each run.
//
//   node bench/build.ts [--table bench/build.json] [--only <name>,…] [--runs 3] [--out <file>]
//
// An entry: { "dir": folder of the sources (from the table's folder), "fetch"?, "build", "check"?, "touch": a source
// file of dir that a comment line is added to, and taken away again }.
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { parseArgs } from "node:util";
import { median } from "./lib/stats.ts";

interface Entry {
  dir: string;
  fetch?: string;
  build: string;
  check?: string;
  touch: string;
}

const { values } = parseArgs({
  options: { table: { type: "string", default: path.join(import.meta.dirname, "build.json") }, only: { type: "string" }, runs: { type: "string", default: "3" }, out: { type: "string" } },
});
const table = JSON.parse(fs.readFileSync(values.table, "utf8")) as Record<string, Entry>;
const names = values.only ? values.only.split(",") : Object.keys(table);
const root = path.join(os.homedir(), ".cache/gasho-bench");
fs.mkdirSync(root, { recursive: true });

interface Measured {
  seconds: number;
  cpuSeconds: number;
  peakMb: number;
  loadavg: number;
}

function run(command: string, cwd: string, cache: string): Measured {
  const stats = path.join(cache, ".bench-stats");
  const script = `( ${command} ); s=$?; cg=/sys/fs/cgroup$(cut -d: -f3 /proc/self/cgroup); cat $cg/memory.peak $cg/cpu.stat > "$BENCH_CACHE/.bench-stats"; exit $s`;
  const loadavg = os.loadavg()[0]!;
  const began = performance.now();
  const r = spawnSync("systemd-run", ["--user", "--scope", "-q", "-p", "MemoryMax=4G", "-p", "MemorySwapMax=0", "--", "sh", "-c", script], {
    cwd,
    env: { ...process.env, BENCH_CACHE: cache },
    stdio: ["ignore", "ignore", "pipe"],
    encoding: "utf8",
    maxBuffer: 1 << 28,
  });
  const seconds = (performance.now() - began) / 1000;
  if (r.status !== 0) throw new Error(`${command} ended with ${r.status}: ${r.stderr.slice(-2000)}`);
  const text = fs.readFileSync(stats, "utf8");
  return { seconds, loadavg, peakMb: Number(text.split("\n")[0]) / 1024 / 1024, cpuSeconds: Number(/usage_usec (\d+)/.exec(text)?.[1]) / 1e6 };
}

const results: Record<string, Record<string, Measured[]>> = {};
for (let i = 1; i <= Number(values.runs); i++) {
  for (const name of names) {
    const e = table[name];
    if (!e) throw new Error(`no ${name} in ${values.table}`);
    const cwd = path.resolve(path.dirname(values.table), e.dir);
    const cache = fs.mkdtempSync(path.join(root, "build-"));
    const touched = path.join(cwd, e.touch);
    const text = fs.readFileSync(touched, "utf8");
    try {
      if (e.fetch) run(e.fetch, cwd, cache);
      const got: Record<string, Measured> = { first: run(e.build, cwd, cache) };
      fs.writeFileSync(touched, `${text}// bench: one line changed\n`);
      got.changed = run(e.build, cwd, cache);
      if (e.check) {
        // Once to fill what checking keeps, then after the change.
        fs.writeFileSync(touched, text);
        run(e.check, cwd, cache);
        fs.writeFileSync(touched, `${text}// bench: one line changed\n`);
        got.check = run(e.check, cwd, cache);
      }
      for (const [k, m] of Object.entries(got)) {
        ((results[name] ??= {})[k] ??= []).push(m);
        console.log(`${name} ${k} ${i}/${values.runs}: ${m.seconds.toFixed(1)} s, CPU ${m.cpuSeconds.toFixed(1)} s, ${m.peakMb.toFixed(0)} MB, load ${m.loadavg.toFixed(2)}`);
      }
    } finally {
      fs.writeFileSync(touched, text);
      fs.rmSync(cache, { recursive: true, force: true });
    }
  }
}

const cell = (xs: number[]) => `${median(xs).toFixed(1)}（${Math.min(...xs).toFixed(1)}–${Math.max(...xs).toFixed(1)}）`;
const out = [`| 実装 | 何を | 時間（秒） | CPU 時間（秒） | 最大メモリー（MB） |`, "|---|---|---:|---:|---:|"];
for (const [name, kinds] of Object.entries(results)) {
  for (const [kind, ms] of Object.entries(kinds)) out.push(`| ${name} | ${kind} | ${cell(ms.map((m) => m.seconds))} | ${cell(ms.map((m) => m.cpuSeconds))} | ${cell(ms.map((m) => m.peakMb))} |`);
}
console.log(`\n${out.join("\n")}`);
const file = values.out ?? path.join(import.meta.dirname, ".out", `build-${Date.now()}.json`);
fs.mkdirSync(path.dirname(file), { recursive: true });
fs.writeFileSync(file, `${JSON.stringify(results, null, 2)}\n`);
console.log(file);
