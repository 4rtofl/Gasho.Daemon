// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Measures gasho-daemons under the same load, in turn on the same machine (A, B, C, A, …), so that they can be
// compared (bench/README.md).
//
//   node bench/run.ts --impl <name>=<folder of the binaries> [--impl …] [--only <item>,…] [--runs 5] [--out <file>]
import { performance } from "node:perf_hooks";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { parseArgs } from "node:util";
import { compare, type Result, type Run } from "./compare.ts";
import { type Config, DEFAULTS, ITEMS } from "./items.ts";
import { parseImpl } from "./lib/daemon.ts";
import { cpuMs, ioStallUs, machineBusyMs } from "./lib/proc.ts";

const { values } = parseArgs({
  options: {
    impl: { type: "string", multiple: true, default: [] },
    only: { type: "string", multiple: true, default: [] },
    runs: { type: "string", default: "5" },
    out: { type: "string" },
    component: { type: "string" },
    ...Object.fromEntries(Object.keys(DEFAULTS).filter((k) => k !== "component").map((k) => [k, { type: "string" as const }])),
  },
});
const config: Config = { ...DEFAULTS };
for (const k of Object.keys(DEFAULTS) as (keyof Config)[]) {
  const v = (values as Record<string, unknown>)[k];
  if (typeof v !== "string") continue;
  if (k === "component") config.component = path.resolve(v);
  else config[k] = Number(v);
}
const impls = values.impl.map(parseImpl);
const items = values.only.length ? values.only.flatMap((s) => s.split(",")) : Object.keys(ITEMS);
const unknown = items.filter((i) => !ITEMS[i]);
if (!impls.length || unknown.length || !(Number(values.runs) >= 1) || new Set(impls.map((i) => i.name)).size !== impls.length) {
  console.error(`usage: node bench/run.ts --impl <name>=<folder> [--impl …] [--only <item>,…] [--runs 5] [--out <file>]\nitems: ${Object.keys(ITEMS).join(" ")}\n${unknown.length ? `unknown: ${unknown.join(" ")}` : ""}`);
  process.exit(2);
}

const out = path.resolve(values.out ?? path.join(import.meta.dirname, ".out", `${new Date().toISOString().replace(/[:.]/g, "-")}.json`));
fs.mkdirSync(path.dirname(out), { recursive: true });
const result: Result = {
  at: new Date().toISOString(),
  machine: { cpu: os.cpus()[0]?.model ?? "", cpus: os.cpus().length, memoryMb: Math.round(os.totalmem() / 1024 / 1024), node: process.version },
  impls,
  config: { ...config },
  runs: [],
};

// A promise an item left behind (a message that never came) must not end the measurement of the others.
process.on("unhandledRejection", (e) => console.error(`unhandled rejection: ${e instanceof Error ? e.message : String(e)}`));

for (const item of items) {
  for (let i = 1; i <= Number(values.runs); i++) {
    for (const impl of impls) {
      const loadavg = os.loadavg();
      const began = performance.now();
      const [busy, io, own, elu] = [machineBusyMs(), ioStallUs(), process.cpuUsage(), performance.eventLoopUtilization()];
      // What this process's children used, once they have been waited for.
      const children = cpuMs(process.pid, true) - cpuMs(process.pid);
      let measures: Record<string, number> = {};
      let error: string | undefined;
      try {
        measures = await ITEMS[item]!(impl, config);
        // A value that cannot be is a failure, not a measurement: nothing of a run with one is kept.
        const bad = Object.entries(measures).filter(([k, v]) => !Number.isFinite(v) || v < 0 || (/(Kb|Bytes|MBps)$/.test(k) && v === 0));
        if (bad.length) {
          measures = {};
          throw new Error(`invalid values: ${bad.map(([k, v]) => `${k}=${v}`).join(", ")}`);
        }
      } catch (e) {
        error = e instanceof Error ? e.message : String(e);
      }
      const ms = performance.now() - began;
      const used = process.cpuUsage(own);
      const mine = (used.user + used.system) / 1000;
      const theirs = cpuMs(process.pid, true) - cpuMs(process.pid) - children;
      const ioNow = ioStallUs();
      const run: Run = {
        impl: impl.name,
        item,
        measures,
        error,
        loadavg,
        otherCores: Math.max(0, (machineBusyMs() - busy - mine - theirs) / ms),
        ioWait: io === undefined || ioNow === undefined ? undefined : (ioNow - io) / (ms * 1000),
        elu: performance.eventLoopUtilization(elu).utilization,
        cpuShare: mine / ms,
        seconds: ms / 1000,
      };
      result.runs.push(run);
      fs.writeFileSync(out, `${JSON.stringify(result, null, 2)}\n`);
      const said = error ? `error: ${error}` : Object.entries(measures).map(([k, v]) => `${k}=${+v.toFixed(3)}`).join(" ");
      console.log(`${item} ${impl.name} ${i}/${values.runs} (${run.seconds.toFixed(1)} s, load ${loadavg[0]!.toFixed(2)}, other ${run.otherCores.toFixed(2)}): ${said}`);
    }
  }
}
console.log(`\n${compare(result)}\n\n${out}`);
// Exits rather than waiting for whatever a failed item left open.
process.exit(result.runs.some((r) => r.error) ? 1 : 0);
