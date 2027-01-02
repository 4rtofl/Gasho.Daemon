// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Red–Green (4rtofl/Gasho.Epic#2309): whether the tests a pull request adds or changes failed at the commit that has them
// and not yet the code, and pass at its head. .github/workflows/atdd.yml runs it in the workspace's folder:
//
//   node scripts/atdd/red-green.ts plan   says from the history which commit that is, for each test; writes the summary
//                                         when there is nothing to run, or `run=true` to GITHUB_OUTPUT
//   node scripts/atdd/red-green.ts run    checks both commits out, builds them, runs the tests, and writes the summary
//
// It reports, and fails for nothing it finds. Only a test that failed by itself is Red: what does not build, does not
// run, or was changed once the code was there is said as what it is.
//
// Environment: BASE_SHA and HEAD_SHA (the pull request's), GITHUB_EVENT_PATH, GITHUB_OUTPUT, GITHUB_STEP_SUMMARY;
// ATDD_BUDGET_SECONDS for the tests of this.
import { BROWSER, type Binary, build, errors, left, names, probes, programsOf, type Results, runTests, say } from "./cargo.ts";
import { type Commit, crateOf, git, implemented, kindOf, placeOf, type Pull, pull, show, testsAt } from "./history.ts";
import { code, folded, goOn, inline, outside, reasoned, reasons, summary, table } from "./report.ts";

const HEADING = "Red–Green";
const CONFIRMED = "Red → Green";
const MOST_ROWS = 100;

interface Target {
  file: string;
  name: string;
  /** The commit that has the test and not yet the code. */
  red?: string;
  before?: string;
  after?: string;
  /** How it is judged, once it is. */
  verdict?: string;
  why: string;
  /** What it said when it failed before, or why it did not build. */
  said?: string;
}

/** The files that only tests read, and that hold no test: fixtures and helpers, by their crate. */
function helpers(p: Pull): Map<string, string[]> {
  const out = new Map<string, string[]>();
  for (const file of p.files) {
    const at = show(p.head, file) === undefined ? p.base : p.head;
    const crate = crateOf(p.head, file);
    const kind = kindOf(p.head, file);
    if (crate === undefined || (kind !== "test" && kind !== "rust")) continue;
    const helps = file.endsWith(".rs") ? placeOf(at, file).test && testsAt(at, file).size === 0 : kind === "test";
    if (helps) out.set(crate, [...(out.get(crate) ?? []), file]);
  }
  return out;
}

/** The tests that the pull request adds or changes, each with its commit before the code, or why it has none. */
function targets(p: Pull): Target[] {
  const helping = helpers(p);
  const work = p.commits.filter((c) => !c.merge);
  const codes = new Map<string, boolean>();
  const isCode = (c: Commit): boolean => {
    const known = codes.get(c.sha) ?? implemented(c.parent, c.sha).length > 0;
    codes.set(c.sha, known);
    return known;
  };
  return p.files
    .filter((f) => f.endsWith(".rs") && crateOf(p.head, f) !== undefined)
    .flatMap((file) =>
      [...testsAt(p.head, file)]
        .filter(([name, t]) => testsAt(p.base, file).get(name)?.text !== t.text)
        .map(([name, t]): Target => {
          const target: Target = { file, name, why: "" };
          const judged = (verdict: string, why: string) => Object.assign(target, { verdict, why });
          if (t.off) return judged("未対応環境", "Linux では組まれない（`#[cfg]`）");
          const files = helping.get(crateOf(p.head, file) ?? "") ?? [];
          // The test with all it stands on, at a commit.
          const at = (commit: string): string | undefined => {
            const then = testsAt(commit, file).get(name);
            return then && JSON.stringify([then.text, then.support, ...files.map((f) => show(commit, f) ?? null)]);
          };
          const changes = work.flatMap((c, i) => (at(c.sha) === at(c.parent) ? [] : [i]));
          const [first, last] = [changes[0], changes.at(-1)];
          if (first === undefined || last === undefined) return judged("履歴から判別できない", "試験を変えたコミットが見つからない");
          if (work.slice(first + 1, last + 1).some(isCode)) return judged("試験の変更", "実装のコミットか、そのあとで、試験か、試験だけが使うコード・fixture が変わった");
          if (!work.slice(last + 1).some(isCode)) {
            const any = work.some(isCode);
            return judged(any ? "履歴から判別できない" : "対象外", any ? "試験を実装より先に加えたコミットが無い" : "実装の変更が無い");
          }
          target.red = work[last].sha;
          return target;
        }),
    );
}

/** What is left without a judgement gets this one. */
function rest(list: Target[], verdict: string, why: string, said?: string): void {
  for (const t of list) if (t.verdict === undefined) Object.assign(t, { verdict, why, said: t.said ?? said });
}

/** Checks a commit out, builds it and runs the tests of the list there: gives each to `end`, with what came of it.
 * `when` says which of the two it is. */
async function at(commit: string, when: string, list: Target[], end: (t: Target, state: string | undefined, r?: Results) => void): Promise<void> {
  const short = commit.slice(0, 12);
  if (left() <= 0) return rest(list, "時間切れ", `${when}を流す前に、時間の上限に達した`);
  git("checkout", "-q", "--force", "--detach", commit);
  const built = await build(`${when}（${short}）のビルド`);
  if (built.timedOut) return rest(list, "時間切れ", `${when}のビルドが、時間の上限までに終わらない`);
  if (!built.ok) return rest(list, `${when}のビルド失敗`, "落ちたのは試験ではない", errors(built.log));
  const { env, failed } = await probes([...new Set(list.flatMap((t) => crateOf(commit, t.file) ?? []))]);
  if (failed) return rest(list, failed.timedOut ? "時間切れ" : `${when}のビルド失敗`, "試験の component（scripts/probes.sh）を組めない", errors(failed.stderr));

  // By the program, and the browser's apart.
  const groups = new Map<Binary, Target[]>();
  const listed = new Map<Binary, Set<string>>();
  for (const t of list) {
    for (const b of programsOf(built.binaries, t.file)) {
      if (!listed.has(b)) listed.set(b, await names(b));
      if (!listed.get(b)?.has(t.name)) continue;
      groups.set(b, [...(groups.get(b) ?? []), t]);
      break;
    }
  }
  for (const [binary, of] of groups) {
    for (const browser of [false, true]) {
      const now = of.filter((t) => t.name.startsWith(BROWSER) === browser);
      if (now.length === 0) continue;
      const r = await runTests(binary, ["--exact", ...now.map((t) => t.name)], { env, browser });
      say(`${when}（${short}）の試験：${binary.source}（${r.ended.seconds} 秒）`, `${r.ended.stdout}\n${r.ended.stderr}`);
      for (const t of now) end(t, r.tests.get(t.name) ?? (r.ended.timedOut ? "timeout" : "ended"), r);
    }
  }
  const ran = new Set([...groups.values()].flat());
  for (const t of list) if (!ran.has(t)) end(t, undefined);
}

/** What is the same for both commits: a test that neither passed nor failed. */
function notRun(t: Target, state: string | undefined, when: string): boolean {
  if (state === "ok" || state === "FAILED") return false;
  // Without time, the list of the tests is empty too.
  if (state === "timeout" || (state === undefined && left() <= 0)) Object.assign(t, { verdict: "時間切れ", why: `${when}の試験が、時間の上限までに終わらない` });
  else if (state === undefined) Object.assign(t, { verdict: "流れなかった", why: `${when}の試験の一覧に無い（0 件）` });
  else if (state === "ignored") Object.assign(t, { verdict: "流れなかった", why: "ignore が付いている" });
  else Object.assign(t, { verdict: "途中で終了", why: `${when}の試験のプロセスが、この試験の結果を言わずに終わった` });
  return true;
}

async function run(list: Target[], head: string): Promise<void> {
  const todo = list.filter((t) => t.verdict === undefined);
  const reds = [...new Set(todo.flatMap((t) => t.red ?? []))];
  try {
    for (const red of reds) {
      await at(
        red,
        "実装前",
        todo.filter((t) => t.red === red),
        (t, state, r) => {
          if (notRun(t, state, "実装前")) return;
          t.before = state === "ok" ? "成功" : "失敗";
          if (state === "ok") return void Object.assign(t, { verdict: "実装前から成功", why: "実装が無くても通る。要求を確かめていないか、前から満たしていた" });
          t.said = r?.said.get(t.name) ?? "";
        },
      );
    }
    const green = todo.filter((t) => t.verdict === undefined);
    if (green.length === 0) return;
    await at(head, "実装後", green, (t, state, r) => {
      if (notRun(t, state, "実装後")) return;
      t.after = state === "ok" ? "成功" : "失敗";
      if (state !== "ok") return void Object.assign(t, { verdict: "実装後に失敗", why: "", said: r?.said.get(t.name) });
      const stub = /\bnot (?:yet )?implemented\b/.test(t.said ?? "");
      const message = (t.said ?? "").split("\n").filter((l) => l.trim() !== "" && !/^thread '.*' .*panicked at /.test(l))[0] ?? "";
      Object.assign(t, { verdict: CONFIRMED, why: stub ? "実装前は、スタブ（todo!）で落ちた" : `実装前の失敗：${message.slice(0, 200)}` });
    });
  } finally {
    git("checkout", "-q", "--force", "--detach", head);
  }
}

function report(p: Pull, list: Target[]): void {
  const good = list.filter((t) => t.verdict === CONFIRMED).length;
  const verdict = list.every((t) => t.verdict === "対象外") ? "対象外（試験だけの変更）" : good === list.length ? `確認できた（${good} / ${list.length} 件）` : `確認できない（${good} / ${list.length} 件）`;
  const sha = (s?: string) => (s ? code(s.slice(0, 12)) : "—");
  const later = (t: Target) => t.after !== undefined || t.verdict?.startsWith("実装後") === true;
  const rows = list
    .slice(0, MOST_ROWS)
    .map((t) => [`${code(t.name)}<br>${code(t.file)}`, sha(t.red), t.before ?? "—", later(t) ? sha(p.head) : "—", t.after ?? "—", t.verdict ?? "—", inline(t.why)]);
  const reds = [...new Set(list.flatMap((t) => t.red ?? []))];
  summary(HEADING, verdict, [
    "対象は、この PR が足した・変えた、Rust のワークスペースの試験です（Linux。スクリプトの試験と文書の試験は対象外）。実装前に落ちたわけが想定どおりかは、下の出力で人が確かめます。",
    [...reds.map((r) => `- 実装前（試験を先に加えたコミット）：${code(r)}`), `- 実装後（PR の先頭）：${code(p.head)}`].join("\n"),
    table(["試験", "実装前の SHA", "実装前", "実装後の SHA", "実装後", "判定", "理由"], rows),
    list.length > MOST_ROWS ? `ほか ${list.length - MOST_ROWS} 件は、表に出していません。` : "",
    ...list.filter((t) => t.said).slice(0, 20).map((t) => folded(`${code(t.name)}：${t.verdict === CONFIRMED ? "実装前の失敗" : inline(t.verdict ?? "")}`, t.said ?? "")),
    reasoned(),
  ]);
}

const step = process.argv[2];
const p = pull();
if ("missing" in p) summary(HEADING, "確認できない（履歴不足）", [inline(p.missing), reasoned()]);
else {
  const none = outside(p);
  const list = none ? [] : targets(p);
  if (none) summary(HEADING, none, [reasoned()]);
  else if (list.length === 0) {
    const without = implemented(p.base, p.head, p.files);
    if (without.length === 0) summary(HEADING, "対象外（実装の変更が無い）", [reasoned()]);
    else if (reasons().length > 0) summary(HEADING, "対象外（PR の本文に「試験にしない」の理由がある）", [reasoned()]);
    else summary(HEADING, "確認できない（対象の試験が 0 件）", [`実装を変えましたが、足した・変えた Rust の試験がありません：${without.slice(0, 10).map(code).join("、")}`]);
  } else if (step === "plan" && list.some((t) => t.verdict === undefined)) goOn();
  else {
    await run(list, p.head);
    report(p, list);
  }
}
