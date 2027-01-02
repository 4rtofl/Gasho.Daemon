// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tables of a measurement (all.sh's results): speed, memory, stability and build time, in Markdown. For each value
// the median, the range, the ratio to rust-s and a verdict (「差なし」 where the ranges overlap). Fewer than 3 runs or a
// failure is said so; nothing is filled in for what was not measured.
//
// The slopes of soak leave out its first --warmup-min minutes and come with their 95 % intervals. What was measured how
// many times and for how long is listed as it was.
//
//   node bench/report.ts [--results bench/results] [--warmup-min 20] [--out <file>]
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { type Result, type Run, verdict } from "./compare.ts";
import { median, slopeInterval } from "./lib/stats.ts";
import { readJson } from "./lib/sh.ts";
import type { BuildResult, Step } from "./build.ts";
import type { State } from "./all.ts";

const BASE = "rust-s";
const ORDER = ["rust-s", "rust-3", "zig-safe", "zig-fast", "blood"];

const { values } = parseArgs({ options: { results: { type: "string", default: path.join(import.meta.dirname, "results") }, out: { type: "string" }, "warmup-min": { type: "string", default: "20" } } });
const warmupMin = Number(values["warmup-min"]);
const results = path.resolve(values.results);

const json = <T>(dir: string): [string, T][] => {
  const d = path.join(results, dir);
  if (!fs.existsSync(d)) return [];
  return fs
    .readdirSync(d)
    .filter((f) => f.endsWith(".json"))
    .sort()
    .flatMap((f) => {
      const v = readJson<T>(path.join(d, f));
      return v === undefined ? [] : [[f.slice(0, -5), v] as [string, T]];
    });
};

const runFiles = json<Result>("run");
const runs: Run[] = runFiles.flatMap(([, r]) => r.runs);
const metas = ORDER.map((n) => [n, readJson<any>(path.join(results, "impl", `${n}.json`))] as const);
const build = readJson<BuildResult>(path.join(results, "build.json"));
const conformance = json<{ passedFirst: number; passedOnRetry: string[]; failed: string[]; results: unknown[] }>("conformance");
const faults = json<{ results: Record<string, { seen: Record<string, unknown>; matches: boolean }> }>("faults");
const fuzz = json<{ results: Record<string, { inputs: number; seconds: number; findings: { input: number; what: string }[]; error?: string }> }>("fuzz");
const soak = json<{ done: boolean; hours: number; samples: ({ hours: number } & Record<string, number>)[]; errors: string[]; failed?: string; rounds?: number; failedRounds?: number; abnormalExits?: number }>("soak");
const states = json<State>("state").map(([, s]) => s);

const names = ORDER.filter((n) => runs.some((r) => r.impl === n) || metas.some(([m, v]) => m === n && v) || build?.runs[n] || conformance.some(([f]) => f.replace(/-\d+$/, "") === n) || [faults, fuzz, soak].some((l) => l.some(([f]) => f === n)));
const others = names.filter((n) => n !== BASE);

const notes: string[] = [];
const oneLine = (s: string) => s.replace(/\s+/g, " ").slice(0, 300);

const format = (unit: string, x: number) => x.toFixed(unit === "Ms" ? 2 : unit === "s" || unit === "MBps" ? 1 : 0);

interface Sample {
  xs: number[];
  /** Runs that should have given a value, and how many failed. */
  failed: number;
  total: number;
  /** Said in place of a value. */
  instead?: string;
}

/** The cell of one implementation: median (range) with its failures. */
function cell(unit: string, s: Sample): string {
  if (s.instead) return s.instead;
  if (!s.xs.length) return s.failed ? `失敗（${s.failed}/${s.total} 回）` : "—";
  const text = `${format(unit, median(s.xs))}（${format(unit, Math.min(...s.xs))}–${format(unit, Math.max(...s.xs))}）`;
  return `${text}${s.xs.length < 3 ? `［${s.xs.length} 回］` : ""}${s.failed ? `［失敗 ${s.failed}/${s.total}］` : ""}`;
}

/** Ratio and verdict against the base. */
function against(measure: string, base: Sample, other: Sample): string {
  if (!base.xs.length || !other.xs.length) return other.failed ? "測れず（失敗）" : base.failed ? "基準が失敗" : "—";
  const m = median(base.xs);
  const ratio = m === 0 ? "—" : `${(median(other.xs) / m).toFixed(2)}×`;
  const v = base.xs.length < 3 || other.xs.length < 3 ? "回が 3 未満" : verdict(measure, base.xs, other.xs);
  return `${ratio} ${v}`;
}

function table(title: string, unit: string | undefined, rows: { label: string; measure: string; unit: string; of: (impl: string) => Sample }[]): string {
  if (!rows.length) return `## ${title}\n\n（測ったものがありません）`;
  const head = `| 項目 | ${names.map((n) => (n === BASE ? n : `${n} | ${n} の比と判定`)).join(" | ")} |`;
  const line = `|---|${names.map((n) => (n === BASE ? "---:|" : "---:|---|")).join("")}`;
  const body = rows.map((r) => {
    const base = r.of(BASE);
    return `| ${r.label} | ${names.map((n) => (n === BASE ? cell(r.unit, base) : `${cell(r.unit, r.of(n))} | ${against(r.measure, base, r.of(n))}`)).join(" | ")} |`;
  });
  return [`## ${title}${unit ? `（${unit}）` : ""}`, "", head, line, ...body].join("\n");
}

// ---- speed and memory from run.ts ----

const runRuns = runs.filter((r) => r.item !== "sizes");
const itemOf = new Map<string, string>();
for (const r of runRuns) for (const m of Object.keys(r.measures)) itemOf.set(m, r.item);

function runSample(measure: string): (impl: string) => Sample {
  const item = itemOf.get(measure)!;
  return (impl) => {
    const mine = runRuns.filter((r) => r.impl === impl && r.item === item);
    return { xs: mine.filter((r) => measure in r.measures).map((r) => r.measures[measure]!), failed: mine.filter((r) => r.error).length, total: mine.length };
  };
}

const unitOf = (m: string) => /(Ms|Kb|MBps|Bytes)$/.exec(m)?.[1] ?? "";
const measures = [...itemOf.keys()];
const isMemory = (m: string) => /(Kb|Bytes)$/.test(m);
const rowsOf = (list: string[]) => list.map((m) => ({ label: m, measure: m, unit: unitOf(m), of: runSample(m) }));

// An item that failed for every implementation has no measure to name: it is still a row.
const itemRows = [...new Set(runRuns.map((r) => r.item))]
  .filter((item) => !runRuns.some((r) => r.item === item && Object.keys(r.measures).length))
  .map((item) => ({
    label: `${item}（全部失敗）`,
    measure: item,
    unit: "",
    of: (impl: string): Sample => {
      const mine = runRuns.filter((r) => r.impl === impl && r.item === item);
      return { xs: [], failed: mine.length, total: mine.length };
    },
  }));

for (const r of runRuns.filter((x) => x.error)) {
  const key = `${r.item}・${r.impl}：${oneLine(r.error!.split("\n")[0]!)}`;
  if (!notes.includes(key)) notes.push(key);
}

const speed = table("速度", undefined, [...rowsOf(measures.filter((m) => !isMemory(m) && m !== "terminal.sentBytes")), ...itemRows]);
const memory = table("メモリ量", "KiB（PSS など）", rowsOf(measures.filter((m) => isMemory(m) && m !== "terminal.sentBytes")));

// ---- binary sizes ----

const programs = ["gasho-daemon", "gasho-terminal-host", "gasho-plugin-host"];
const sizeRows = programs.flatMap((p) =>
  (["size", "strippedSize"] as const).map((k) => {
    const of = (impl: string) => (metas.find(([n]) => n === impl)?.[1]?.files?.[p]?.[k] ?? readSizes(impl, p, k)) as number | undefined;
    return `| ${p}${k === "strippedSize" ? "（strip 後）" : ""} | ${names
      .map((n) => {
        const v = of(n);
        const b = of(BASE);
        const text = v === undefined ? "—" : String(v);
        return n === BASE ? text : `${text} | ${v !== undefined && b ? `${(v / b).toFixed(2)}×` : "—"}`;
      })
      .join(" | ")} |`;
  }),
);
/** Without prepare's record (binaries given with --bin), what `sizes` measured. */
function readSizes(impl: string, program: string, kind: string): number | undefined {
  if (kind !== "size") return undefined;
  return runs.find((r) => r.impl === impl && r.item === "sizes")?.measures[`sizes.${program}.Bytes`];
}
const sizes = ["### 大きさ（バイト。1 回の値で、判定しない）", "", `| 実行ファイル | ${names.map((n) => (n === BASE ? n : `${n} | 比`)).join(" | ")} |`, `|---|${names.map((n) => (n === BASE ? "---:|" : "---:|---:|")).join("")}`, ...sizeRows].join("\n");

// ---- stability ----

function conformanceRows(): string[] {
  const rows: Record<string, string[]> = { 回: [], "1 回目で合格した場面": [], "流し直して合格した場面（揺れ）": [], "3 回とも不合格の場面（どの回かで）": [], "回によって合否が変わる場面": [] };
  for (const n of names) {
    const mine = conformance.filter(([f]) => f.replace(/-\d+$/, "") === n).map(([, v]) => v);
    const missed = states.filter((s) => s.step.startsWith(`conformance-${n}-`) && s.failed).length;
    const said = `${mine.length} 回${missed ? `［失敗した回 ${missed}］` : ""}`;
    rows["回"]!.push(said);
    if (!mine.length) {
      for (const k of Object.keys(rows).slice(1)) rows[k]!.push("—");
      continue;
    }
    const total = mine[0]!.results.length;
    const firsts = mine.map((v) => v.passedFirst);
    rows["1 回目で合格した場面"]!.push(`${median(firsts)}（${Math.min(...firsts)}–${Math.max(...firsts)}）/ ${total}`);
    const retry = new Set(mine.flatMap((v) => v.passedOnRetry));
    const failed = new Set(mine.flatMap((v) => v.failed));
    const sometimes = [...failed].filter((id) => !mine.every((v) => v.failed.includes(id)));
    rows["流し直して合格した場面（揺れ）"]!.push(String(retry.size));
    rows["3 回とも不合格の場面（どの回かで）"]!.push(String(failed.size));
    rows["回によって合否が変わる場面"]!.push(mine.length < 2 ? "回が 1 つ" : String(new Set([...sometimes, ...retry]).size));
  }
  return Object.entries(rows).map(([k, v]) => `| 突き合わせ：${k} | ${v.join(" | ")} |`);
}

function otherStability(): string[] {
  const per = (label: string, f: (n: string) => string) => `| ${label} | ${names.map(f).join(" | ")} |`;
  const get = <T>(list: [string, T][], n: string) => list.find(([f]) => f === n)?.[1];
  const not = (stage: string, n: string) => states.find((s) => s.step === `${stage}-${n}` && s.failed)?.failed;
  return [
    per("障害の注入：Rust 版の記録と違った数", (n) => {
      const r = get(faults, n);
      if (!r) return not("faults", n) ? "失敗" : "—";
      const entries = Object.entries(r.results);
      const differ = entries.filter(([, v]) => !v.matches).map(([k]) => k);
      const skipped = entries.filter(([, v]) => "skipped" in v.seen).map(([k]) => k);
      return `${differ.length}/${entries.length}${differ.length ? `（${differ.join(", ")}）` : ""}${skipped.length ? `、飛ばした：${skipped.join(", ")}` : ""}`;
    }),
    per("fuzz：見つけた終了・無応答（入力の数）", (n) => {
      const r = get(fuzz, n);
      if (!r) return not("fuzz", n) ? "失敗" : "—";
      return Object.entries(r.results)
        .map(([t, v]) => `${t} ${v.findings.length}（${v.inputs}）${v.error ? "［続けられず］" : ""}`)
        .join("、");
    }),
    ...(["daemonPssKb", "fds", "threads", "hostsPssKb"] as const).map((k) =>
      per(`長く動かす：${k} の 1 時間あたりの傾き ±95 % の幅（最初の ${warmupMin} 分を除く）`, (n) => {
        const r = get(soak, n);
        if (!r) return not("soak", n) ? "失敗" : "—";
        if (r.failed) return "測れず";
        const after = r.samples.filter((s) => s.hours * 60 >= warmupMin);
        const { slope, half } = slopeInterval(after.map((s) => s.hours), after.map((s) => s[k]!));
        if (!Number.isFinite(slope) || !Number.isFinite(half)) return `測れず（除いた後が ${after.length} 点）`;
        const said = slope - half > 0 ? "増え続けている" : slope + half < 0 ? "減っている" : "増え続けているとは言えない";
        return `${slope.toFixed(1)} ± ${half.toFixed(1)}：${said}［${after.length} 点］`;
      }),
    ),
    per("長く動かす：時間・周・失敗した周・求めていない終了", (n) => {
      const r = get(soak, n);
      if (!r) return not("soak", n) ? "失敗" : "—";
      if (r.failed) return `失敗：${oneLine(r.failed)}`;
      const h = r.samples.at(-1)?.hours;
      return r.done ? `${h?.toFixed(2)} h・${r.rounds}・${r.failedRounds}・${r.abnormalExits}` : "途中";
    }),
  ];
}

/** How many of the group ran at once while each implementation's steps did. */
function besideRows(): string[] {
  const stages = [
    ["突き合わせ", "conformance"],
    ["障害の注入", "faults"],
    ["fuzz", "fuzz"],
    ["長く動かす", "soak"],
  ] as const;
  return stages.map(([label, stage]) => {
    const cells = names.map((n) => {
      const xs = states.filter((s) => (s.step === `${stage}-${n}` || new RegExp(`^${stage}-${n}-\\d+$`).test(s.step)) && s.parallel).map((s) => s.parallel!.mean);
      return xs.length ? `${median(xs).toFixed(1)}${xs.length > 1 ? `（${Math.min(...xs).toFixed(1)}–${Math.max(...xs).toFixed(1)}）` : ""}` : "—";
    });
    return `| 条件：${label}で同時に動いていた数（平均） | ${cells.join(" | ")} |`;
  });
}

const stability = ["## 安定性（判定は付けない。数が少ないほど良い）", "", `| 項目 | ${names.join(" | ")} |`, `|---|${names.map(() => "---|").join("")}`, ...conformanceRows(), ...otherStability(), ...besideRows()].join("\n");

// ---- build ----

const KINDS = [
  ["release.first", "初回の全ビルド release"],
  ["release.leaf", "1 行（末端）release"],
  ["release.central", "1 行（中心）release"],
  ["release.types", "1 行（型の定義）release"],
  ["dev.first", "初回の全ビルド 開発用"],
  ["dev.leaf", "1 行（末端）開発用"],
  ["dev.central", "1 行（中心）開発用"],
  ["dev.types", "1 行（型の定義）開発用"],
  ["check.first", "検査だけ（初回）"],
  ["check.leaf", "検査だけ（末端を直したあと）"],
  ["check.central", "検査だけ（中心を直したあと）"],
  ["check.types", "検査だけ（型の定義を直したあと）"],
] as const;

/** What is said in place of a value that is not measured of this implementation. */
const unmeasured = (impl: string, kind: string) => {
  if (impl !== "rust-3" && impl !== "zig-fast") return undefined;
  if (!kind.startsWith("release")) return `${impl === "rust-3" ? "rust-s" : "zig-safe"} と同じ`;
  return kind === "release.first" ? undefined : "測らない";
};

/** `withGlue`: the glue's build added to the language's (seconds and CPU added, memory the larger). */
function buildSample(impl: string, kind: string, field: "seconds" | "cpuSeconds" | "peakMb", withGlue: boolean): Sample {
  const instead = unmeasured(impl, kind);
  if (instead) return { xs: [], failed: 0, total: 0, instead };
  const entry = Object.values(build?.runs[impl] ?? {});
  const [profile, what] = kind.split(".") as [string, string];
  const xs: number[] = [];
  let failed = 0;
  let total = 0;
  for (const run of entry) {
    const step = (k: string): Step | undefined => run.steps[k];
    const main = step(kind) ?? (what === "first" ? undefined : step(`${profile}.first`)?.error ? { error: "first failed" } : undefined);
    if (!main) continue;
    total++;
    const glue = step(`${profile}.glue`);
    if (main.error || (withGlue && what === "first" && glue?.error)) {
      failed++;
      continue;
    }
    let v = main[field]!;
    if (withGlue && what === "first" && glue) v = field === "peakMb" ? Math.max(v, glue.peakMb!) : v + glue[field]!;
    if (Number.isFinite(v)) xs.push(v);
    else failed++;
  }
  return { xs, failed, total };
}

for (const [impl, byRun] of Object.entries(build?.runs ?? {})) {
  for (const run of Object.values(byRun)) {
    for (const [k, s] of Object.entries(run.steps)) {
      if (!s.error) continue;
      const key = `ビルド ${impl}・${k}：${oneLine(s.error)}`;
      if (!notes.includes(key)) notes.push(key);
    }
  }
}

function buildTable(field: "seconds" | "cpuSeconds" | "peakMb", title: string, unit: string): string {
  const u = field === "peakMb" ? "" : "s";
  const rows: { label: string; measure: string; unit: string; of: (impl: string) => Sample }[] = [];
  for (const [kind, label] of KINDS) {
    if (!names.some((n) => buildSample(n, kind, field, true).total)) continue;
    rows.push({ label: kind.endsWith("first") ? `${label}（接着層込み）` : label, measure: "x", unit: u, of: (n) => buildSample(n, kind, field, true) });
    if (kind === "release.first" || kind === "dev.first") {
      rows.push({
        label: `${label}（接着層なし${kind === "release.first" ? "。Rust は依存を作り済みで 1 回" : ""}）`,
        measure: "x",
        unit: u,
        of: (n) => {
          if (!n.startsWith("rust")) return buildSample(n, kind, field, false);
          const own = buildSample(n, kind.replace("first", "own"), field, false);
          return own.total || own.instead ? own : { ...own, instead: "測らない" };
        },
      });
    }
  }
  return table(title, unit, rows);
}

/** The glues alone, as often as they were built (the copies are not counted again). */
function glueTable(): string {
  const rows = (["zig", "blood"] as const).flatMap((lang) =>
    (["release", "dev"] as const).flatMap((profile) => {
      const steps = Object.entries(build?.runs ?? {}).flatMap(([impl, byRun]) => (impl.startsWith(lang) ? Object.values(byRun).flatMap((r) => r.steps[`${profile}.glue`] ?? []) : []));
      const built = steps.filter((s) => !s.copiedFrom);
      if (!built.length) return [];
      const c = (u: string, f: "seconds" | "cpuSeconds" | "peakMb") => cell(u, { xs: built.flatMap((s) => (s.error ? [] : [s[f]!])), failed: built.filter((s) => s.error).length, total: built.length });
      return [`| ${lang} | ${profile === "release" ? "release" : "開発用"} | ${built.length} | ${c("s", "seconds")} | ${c("s", "cpuSeconds")} | ${c("", "peakMb")} |`];
    }),
  );
  if (!rows.length) return "";
  return ["### 接着層だけの初回ビルド（上の「接着層込み」に足してある。写して使った所にも、同じ値を足してある）", "", "| 言語 | 種類 | 測った回数 | 時間（秒） | CPU 時間（秒） | 最大メモリー（MB） |", "|---|---|---:|---:|---:|---:|", ...rows].join("\n");
}

// ---- how much was measured ----

function amounts(): string {
  const lines: string[] = [];
  const count = new Map<string, number>();
  for (const r of runRuns) count.set(r.item, runRuns.filter((x) => x.item === r.item && x.impl === r.impl).length);
  if (count.size) {
    const by = new Map<number, string[]>();
    for (const [item, c] of count) by.set(c, [...(by.get(c) ?? []), item]);
    const config = runFiles.find(([f]) => f !== "sizes")?.[1].config as Record<string, unknown> | undefined;
    lines.push(`速さ・メモリー：${[...by].sort((a, b) => b[0] - a[0]).map(([c, items]) => `${c} 回（${items.join("、")}）`).join("、")}。負荷をかけた後の待ち ${config?.afterSecs} 秒、負荷なしの CPU を測る時間 ${config?.idleSecs} 秒。`);
  }
  if (build) {
    const rounds = Math.max(0, ...Object.values(build.runs).map((r) => Object.values(r).filter((x) => x.done).length));
    lines.push(`ビルド時間：${rounds} 回。1 行の変更は、末端・中心・型の定義の順に重ねる（それぞれ直前の状態からの 1 行）。release は中心だけ。rust-3 と zig-fast は release の初回だけ。Rust の自分の crate だけの作り直しは 1 回。開発用の接着層は 1 回。`);
  }
  const reps = names.map((n) => conformance.filter(([f]) => f.replace(/-\d+$/, "") === n).length);
  if (conformance.length) lines.push(`突き合わせ：実装ごとに ${Math.min(...reps) === Math.max(...reps) ? `${reps[0]}` : `${Math.min(...reps)}–${Math.max(...reps)}`} 回。`);
  const fuzzed = fuzz.map(([, v]) => Object.values(v.results).reduce((a, t) => a + t.seconds, 0) / 60);
  if (fuzzed.length) lines.push(`fuzz：実装ごとに ${median(fuzzed).toFixed(1)} 分。`);
  if (soak.length) {
    const hours = soak.map(([, v]) => v.samples.at(-1)?.hours ?? 0);
    const gaps = soak.flatMap(([, v]) => v.samples.slice(1).map((s, i) => (s.hours - v.samples[i]!.hours) * 3600));
    lines.push(`長く動かす：${Math.min(...hours).toFixed(2)} 時間${gaps.length ? `、${median(gaps).toFixed(0)} 秒ごとに記録` : ""}、傾きは最初の ${warmupMin} 分を除く。`);
  }
  return lines.length ? ["## 測った量", "", ...lines.map((l) => `- ${l}`)].join("\n") : "";
}

const buildTables = build
  ? [
      buildTable("seconds", "ビルド時間", "秒"),
      buildTable("cpuSeconds", "ビルドの CPU 時間", "秒"),
      buildTable("peakMb", "ビルドの最大メモリー", "MB。cgroup の memory.peak。ページキャッシュを含む"),
      glueTable(),
      `並列は ${build.jobs}（CPU ${build.cpus}）、1 コマンドのメモリーの上限は ${build.memoryMax}。元：${Object.entries(build.sources)
        .map(([k, v]) => `${k} \`${v.commit.slice(0, 8)}\``)
        .join("、")}。`,
    ].filter(Boolean)
  : ["## ビルド時間\n\n（測ったものがありません）"];

// ---- what ran ----

const commits = metas.filter(([, v]) => v).map(([n, v]) => `| ${n} | \`${v.commit?.slice(0, 8) ?? "—"}\` | ${v.compiler ?? "—"} | ${v.error ? `作れず：${oneLine(v.error)}` : (v.flags?.command ?? "—")} |`);
const badSteps = states.filter((s) => s.failed);
const load = states.filter((s) => s.loadavgStart).map((s) => Math.max(s.otherCoresBefore ?? 0, s.otherCoresAfter ?? 0, s.otherCoresDuring ?? 0));
const runLoad = runs.map((r) => r.otherCores).filter(Number.isFinite);

const report = [
  `# 計測の結果`,
  "",
  `基準は ${BASE}。値は中央値（最小–最大）。「差なし」は回の幅が重なるとき。［n 回］は 3 回に満たず判定しないもの、［失敗 k/n］は失敗した回です。`,
  ...(commits.length ? ["", "| 実装 | コミット | コンパイラ | コマンド |", "|---|---|---|---|", ...commits] : []),
  "",
  amounts(),
  "",
  speed,
  "",
  memory,
  "",
  sizes,
  "",
  stability,
  "",
  ...buildTables.flatMap((t) => [t, ""]),
  "## 失敗と測定の条件",
  "",
  load.length ? `段階の前後と間の、ほかのプロセスが使った CPU は最大 ${Math.max(...load).toFixed(1)} コア。` : "段階の記録はありません。",
  runLoad.length ? `run.ts の回ごとでは、中央値 ${median(runLoad).toFixed(2)}、最大 ${Math.max(...runLoad).toFixed(2)} コア。` : "",
  "",
  ...(badSteps.length ? ["失敗した段階：", "", ...badSteps.map((s) => `- ${s.step}：${s.failed}`)] : ["失敗した段階はありません。"]),
  ...(notes.length ? ["", "測れなかったもの：", "", ...notes.map((n) => `- ${n}`)] : []),
  "",
].join("\n");

if (values.out) fs.writeFileSync(values.out, report);
console.log(report);
