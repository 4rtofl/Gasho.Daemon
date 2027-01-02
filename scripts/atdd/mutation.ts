// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The mutation tests (4rtofl/Gasho.Epic#2309): whether the tests find a comparison, on a line the pull request changed,
// that is made another one. .github/workflows/atdd.yml runs it in the workspace's folder:
//
//   node scripts/atdd/mutation.ts plan   looks for what to change; writes the summary when there is nothing, or
//                                        `run=true` to GITHUB_OUTPUT
//   node scripts/atdd/mutation.ts run    runs the workspace's tests, and when they pass, those of the crate with one
//                                        change at a time; writes the summary
//
// It reports, and fails for nothing it finds: a change that lives may be one that changes nothing.
//
// Environment: as red-green.ts's; ATDD_TEST_SECONDS, for the tests of this, is the time one change's tests get.
import fs from "node:fs";
import { BROWSER, type Binary, build, type Built, errors, left, probes, programsOf, type Results, runTests, say, spent } from "./cargo.ts";
import { changedLines, crateOf, implemented, kindOf, placeOf, type Pull, pull, show } from "./history.ts";
import { code, folded, goOn, inline, outside, reasoned, summary, table } from "./report.ts";
import { type Mutant, mutants } from "./rust.ts";

const HEADING = "ミューテーションテスト";
/** How many changes are tried. */
const MOST = 5;

interface Candidate extends Mutant {
  file: string;
  crate: string;
  modules: string[];
}

/** What can be changed, the comparisons at a boundary first, and from each file in turn. */
function candidates(p: Pull): { list: Candidate[]; elsewhere: number } {
  const byFile: Candidate[][] = [];
  let elsewhere = 0;
  for (const [file, lines] of changedLines(p.base, p.head)) {
    const crate = crateOf(p.head, file);
    if (crate === undefined || kindOf(p.head, file) !== "rust" || !file.startsWith(`${crate}/src/`) || file.endsWith("/generated.rs")) continue;
    const place = placeOf(p.head, file);
    if (place.test) continue;
    const m = mutants(show(p.head, file) ?? "", lines);
    elsewhere += m.elsewhere + (place.off ? m.found.length : 0);
    if (!place.off) byFile.push(m.found.map((f) => ({ ...f, file, crate, modules: place.modules })));
  }
  const rank = (c: Candidate) => (/^[<>]/.test(c.from) ? 0 : /=/.test(c.from) ? 1 : 2);
  const turns = byFile.flatMap((list) => list.toSorted((a, b) => rank(a) - rank(b)).map((c, turn) => ({ c, turn })));
  return { list: turns.toSorted((a, b) => rank(a.c) - rank(b.c) || a.turn - b.turn).map((t) => t.c), elsewhere };
}

const ofBrowser = (c: Candidate): boolean => c.modules[0] === "browser";
const failures = (r: Results): string[] => [...r.tests].filter(([, end]) => end === "FAILED").map(([name]) => name);
const passed = (r: Results): boolean => r.ended.status === 0 && !r.ended.timedOut;

/** Runs the tests of the programs, the browser's only if asked for, and apart: up to the first program that does not
 * pass, which it gives. `seconds` is for all of them. */
async function all(binaries: Binary[], env: Record<string, string>, { browser = false, filters = [] as string[], seconds = Number.POSITIVE_INFINITY } = {}): Promise<Results | undefined> {
  const until = spent() + seconds;
  for (const binary of binaries) {
    const r = await runTests(binary, [...filters, "--skip", BROWSER], { env, seconds: until - spent() });
    if (!passed(r)) return r;
  }
  if (!browser) return undefined;
  for (const binary of binaries.filter((b) => b.source === "daemon/src/main.rs")) {
    const r = await runTests(binary, [BROWSER], { env, seconds: until - spent(), browser: true });
    if (!passed(r)) return r;
  }
  return undefined;
}

type End = "検出" | "生存" | "実行不能" | "時間切れ" | "試していない";

interface Tried {
  end: End;
  why: string;
  seconds: number;
}

/** Makes the change, builds, runs the tests of its module and then of its crate, and puts the source back. */
async function attempt(c: Candidate, env: Record<string, string>, seconds: number): Promise<Tried> {
  const from = spent();
  const end = (end: End, why: string): Tried => ({ end, why, seconds: spent() - from });
  const late = (why: string) => (left() <= 0 ? end("試していない", "全体の時間の上限に達した") : end("時間切れ", why));
  const title = `${c.file}:${c.line} ${c.from} → ${c.to}`;
  const source = fs.readFileSync(c.file, "utf8");
  if (source.slice(c.at, c.at + c.from.length) !== c.from) return end("実行不能", "ソースが、見つけたときと違う");
  fs.writeFileSync(c.file, source.slice(0, c.at) + c.to + source.slice(c.at + c.from.length));
  try {
    const built = await build(`変異 ${title} のビルド`);
    if (built.timedOut) return late("ビルドが終わらない");
    if (!built.ok) return end("実行不能", (/^error.*$/m.exec(errors(built.log))?.[0] ?? "ビルドが通らない").slice(0, 200));
    const own = built.binaries.filter((b) => b.crate === c.crate);
    const near = c.modules.length === 0 ? undefined : await all(programsOf(own, c.file), env, { filters: [`${c.modules.join("::")}::`], seconds });
    const r = near ?? (await all(own, env, { browser: ofBrowser(c), seconds }));
    if (!r) return end("生存", `${c.crate} の試験がすべて通った`);
    say(`変異 ${title} の試験`, `${r.ended.stdout}\n${r.ended.stderr}`);
    if (r.ended.timedOut) return late(`試験が ${Math.round(seconds)} 秒で終わらない`);
    const found = failures(r);
    return end("検出", found.length === 0 ? "試験のプロセスが途中で終わった" : found.slice(0, 3).join("、") + (found.length > 3 ? ` ほか ${found.length - 3} 件` : ""));
  } finally {
    fs.writeFileSync(c.file, source);
  }
}

/** The tests as they are: what was built, how long the crates' took, or why no change is tried. */
async function normal(tried: Candidate[]): Promise<{ stop: string; more?: string } | { env: Record<string, string>; seconds: number }> {
  const late = { stop: "時間切れ", more: "通常の試験が、時間の上限までに終わりませんでした。" };
  const built: Built = await build("通常の試験のビルド");
  if (built.timedOut) return late;
  if (!built.ok) return { stop: "ビルドが通らない", more: folded("ビルドの失敗", errors(built.log)) };
  const { env, failed } = await probes([...new Set(built.binaries.map((b) => b.crate))]);
  if (failed) return failed.timedOut ? late : { stop: "ビルドが通らない", more: folded("試験の component（scripts/probes.sh）の失敗", errors(failed.stderr)) };
  const from = spent();
  const r = await all(built.binaries, env, { browser: tried.some(ofBrowser) });
  if (!r) return { env, seconds: spent() - from };
  say("通常の試験", `${r.ended.stdout}\n${r.ended.stderr}`);
  if (r.ended.timedOut) return late;
  const found = failures(r);
  return { stop: "通常の試験が落ちた", more: `落ちた試験：${found.length === 0 ? "（試験のプロセスが途中で終わった）" : found.slice(0, 20).map(code).join("、")}` };
}

async function run(p: Pull, list: Candidate[]): Promise<void> {
  const head = `対象は、PR の先頭 ${code(p.head)} で変わった、Rust の実装の行の比較・論理の演算子です（Linux）。`;
  const tried = list.slice(0, MOST);
  const before = await normal(tried);
  if ("stop" in before) return summary(HEADING, `変異を試していない（${before.stop}）`, [head, before.more ?? "", reasoned()]);
  const seconds = Number(process.env.ATDD_TEST_SECONDS ?? Math.max(120, before.seconds * 2));
  const ends: [Candidate, Tried][] = [];
  for (const c of tried) ends.push([c, left() <= 0 ? { end: "試していない", why: "全体の時間の上限に達した", seconds: 0 } : await attempt(c, before.env, seconds)]);
  const count = (end: End) => ends.filter(([, t]) => t.end === end).length;
  const over = list.length - tried.length;
  const counts = `検出 ${count("検出")}・生存 ${count("生存")}・実行不能 ${count("実行不能")}・時間切れ ${count("時間切れ")}・試していない ${count("試していない") + over}`;
  summary(HEADING, `変異を試した（${counts}）`, [
    `${head}先に通常の試験が通ることを確かめました（${before.seconds} 秒。${tried.some(ofBrowser) ? "ブラウザーの試験も" : "ブラウザーの試験は除く"}）。`,
    table(
      ["場所", "変異", "結果", "試験・理由", "秒"],
      ends.map(([c, t]) => [code(`${c.file}:${c.line}`), code(`${c.from} → ${c.to}`), t.end, inline(t.why), String(t.seconds)]),
    ),
    over > 0 ? `1 回に試すのは ${MOST} 件までで、ほかの ${over} 件は試していません。` : "",
    "「生存」は、変えたクレートの試験がその変異に気づかなかったことを示します。動きの変わらない変異のこともあるので、試験の不備とは断定しません。境界値の試験が抜けていないかを見てください。",
    reasoned(),
  ]);
}

const step = process.argv[2];
const p = pull();
if ("missing" in p) summary(HEADING, "確認できない（履歴不足）", [inline(p.missing), reasoned()]);
else {
  const none = outside(p);
  const { list, elsewhere } = none ? { list: [], elsewhere: 0 } : candidates(p);
  if (none) summary(HEADING, none, [reasoned()]);
  else if (list.length > 0) {
    if (step === "plan") goOn();
    else await run(p, list);
  } else if (implemented(p.base, p.head, p.files).length === 0) summary(HEADING, "対象外（実装の行の変更が無い）", [reasoned()]);
  else if (elsewhere > 0) summary(HEADING, "未対応（変わった演算子は、Linux の試験のビルドに入らないコードだけにある）", [reasoned()]);
  else summary(HEADING, "確認できない（変異できる比較・論理の演算子が 0 件）", ["変わった行に、比較（<code>&lt;</code> など）も論理（<code>&amp;&amp;</code> など）の演算子もありません。", reasoned()]);
}
