// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Compares the implementations of a result of run.ts with the first of them: each measure's median and range, the
// ratio of the medians, and 「差なし」 where the ranges overlap (as Gasho.Hub's tests/perf/compare.ts reads them).
//
//   node bench/compare.ts <result.json>
import fs from "node:fs";
import { median } from "./lib/stats.ts";

export interface Run {
  impl: string;
  item: string;
  measures: Record<string, number>;
  error?: string;
  loadavg: number[];
  /** How many CPU cores the machine's other processes kept busy. */
  otherCores: number;
  ioWait?: number;
  /** The measuring side: the utilization of its event loop, and its CPU time over the run's. */
  elu: number;
  cpuShare: number;
  seconds: number;
}

export interface Result {
  at: string;
  machine: { cpu: string; cpus: number; memoryMb: number; node: string };
  impls: { name: string; bin: string }[];
  config: Record<string, unknown>;
  runs: Run[];
}

/** The measures where more is better. */
const higher = (measure: string) => measure.endsWith("MBps");

const format = (measure: string, n: number) => n.toFixed(measure.endsWith("Ms") ? 2 : measure.endsWith("MBps") ? 1 : 0);

export function verdict(measure: string, base: number[], other: number[]): string {
  // With fewer runs the range says nothing of how much they vary.
  if (base.length < 3 || other.length < 3) return "回が少ない";
  if (Math.min(...other) <= Math.max(...base) && Math.min(...base) <= Math.max(...other)) return "差なし";
  return higher(measure) === median(other) > median(base) ? "良い" : "悪い";
}

export function compare(r: Result): string {
  const names = r.impls.map((i) => i.name);
  const base = names[0]!;
  const measures = [...new Set(r.runs.flatMap((x) => Object.keys(x.measures)))];
  const of = (impl: string, m: string) => r.runs.filter((x) => x.impl === impl && m in x.measures).map((x) => x.measures[m]!);
  const cell = (impl: string, m: string) => {
    const xs = of(impl, m);
    return xs.length ? `${format(m, median(xs))}（${format(m, Math.min(...xs))}–${format(m, Math.max(...xs))}）` : "—";
  };
  const rows = measures.map((m) => {
    const b = of(base, m);
    const others = names.slice(1).map((n) => {
      const xs = of(n, m);
      if (!xs.length || !b.length) return `${cell(n, m)} | — | —`;
      const ratio = median(b) === 0 ? "—" : `${(median(xs) / median(b)).toFixed(2)}×`;
      return `${cell(n, m)} | ${ratio} | ${verdict(m, b, xs)}`;
    });
    return `| ${m} | ${cell(base, m)} | ${others.join(" | ")} |`;
  });
  const side = names.map((n) => {
    const runs = r.runs.filter((x) => x.impl === n);
    const mid = (f: (x: Run) => number) => median(runs.map(f)).toFixed(2);
    const max = (f: (x: Run) => number) => Math.max(...runs.map(f)).toFixed(2);
    return `| ${n} | ${mid((x) => x.loadavg[0]!)}（最大 ${max((x) => x.loadavg[0]!)}） | ${mid((x) => x.otherCores)}（最大 ${max((x) => x.otherCores)}） | ${max((x) => x.elu)} | ${max((x) => x.cpuShare)} |`;
  });
  const errors = r.runs.filter((x) => x.error).map((x) => `- ${x.impl}・${x.item}：${x.error!.split("\n")[0]}`);
  return [
    `${r.impls.map((i) => `${i.name}：\`${i.bin}\``).join("、")}。中央値（いちばん小さい回–大きい回）。基準は ${base}。${r.machine.cpu}（${r.machine.cpus} コア）、${r.machine.memoryMb} MB、Node ${r.machine.node}、${r.at}。`,
    "",
    `| 項目 | ${base} | ${names.slice(1).map((n) => `${n} | 比 | 判定`).join(" | ")} |`,
    `|---|---:|${names.slice(1).map(() => "---:|---:|---|").join("")}`,
    ...rows,
    "",
    "比は、基準の中央値に対する割合。`MBps` は多いほど、ほかは少ないほど良い。「差なし」は、回の幅が重なるとき（回が 3 より少ないと判定しない）。",
    "",
    "| 実装 | load average（1 分、中央値） | ほかのプロセスの CPU（コア） | 測る側の event loop（最大） | 測る側の CPU（コア、最大） |",
    "|---|---:|---:|---:|---:|",
    ...side,
    ...(errors.length ? ["", "測れなかった回：", "", ...errors] : []),
  ].join("\n");
}

if (import.meta.main) {
  const [file] = process.argv.slice(2);
  if (!file) {
    console.error("usage: node bench/compare.ts <result.json>");
    process.exit(2);
  }
  console.log(compare(JSON.parse(fs.readFileSync(file, "utf8")) as Result));
}
