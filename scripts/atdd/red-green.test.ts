// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Red–Green (red-green.ts) on pull requests made here (fixture.ts): 4rtofl/Gasho.Daemon#666. The numbers are those of
// its 完了の条件. node --test scripts/atdd/
import assert from "node:assert/strict";
import { test } from "node:test";
import { atdd, plain, repo, row, verdict } from "./fixture.ts";

const LIB = "limit/src/lib.rs";
const TESTS = "limit/src/lib/tests.rs";

/** The crate's code: `fits` as `body`, and its tests in a file of their own. */
const lib = (body: string, more = "") => `pub fn fits(n: u32) -> bool {\n    ${body}\n}\n${more}\n#[cfg(test)]\n#[path = "lib/tests.rs"]\nmod tests;\n`;
const NONE = "use super::*;\n";
const case_ = (name: string, body: string, attribute = "") => `\n${attribute}#[test]\nfn ${name}() {\n    ${body}\n}\n`;
const EDGE = case_("the_limit_fits", "assert!(fits(10));");
const STUB = lib('todo!("{n}")');
const DONE = lib("n <= 10");
const WRONG = lib("n < 10");

/** The pull request is not confirmed, and no row says that it is. */
function not(summary: string, reason: RegExp): void {
  assert.match(verdict(summary), /^確認できない/, summary);
  assert.match(summary, reason);
  assert.doesNotMatch(summary, /Red → Green/);
}

test("2. a test that came first fails for its reason before the code and passes after it", (t) => {
  const r = repo(t, { [LIB]: "pub fn other() {}\n" });
  const before = r.commit("the test", { [LIB]: STUB, [TESTS]: NONE + EDGE });
  const after = r.commit("the code", { [LIB]: DONE });
  const { summary, log } = atdd(r, "red-green");
  assert.equal(verdict(summary), "確認できた（1 / 1 件）");
  const cells = row(summary, "the_limit_fits");
  assert.ok(cells[0].includes(TESTS) && cells[0].includes("tests::the_limit_fits"), cells[0]);
  assert.deepEqual([cells[1], cells[2], cells[3], cells[4], cells[5]], [before.slice(0, 12), "失敗", after.slice(0, 12), "成功", "Red → Green"]);
  // Both commits in full, and why it failed: here, the stub.
  assert.ok(summary.includes(before) && summary.includes(after));
  assert.match(plain(summary), /not yet implemented: 10/);
  assert.match(cells[6], /スタブ/);
  assert.match(log, /not yet implemented: 10/);
});

test("2. the code was wrong before, and the test's own assertion says how", (t) => {
  const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE + case_("small", "assert!(fits(1));") });
  r.commit("the test", { [TESTS]: NONE + case_("small", "assert!(fits(1));") + case_("the_limit_fits", 'assert_eq!(fits(10), true, "ten");') });
  r.commit("the code", { [LIB]: DONE });
  const { summary } = atdd(r, "red-green");
  assert.equal(verdict(summary), "確認できた（1 / 1 件）");
  assert.match(plain(summary), /left: false\s+right: true/);
  assert.doesNotMatch(row(summary, "the_limit_fits")[6], /スタブ/);
  // The test that was there is not one of this pull request.
  assert.ok(!summary.includes("tests::small"));
});

test("2. the last form of the test before the code counts, over a merge of main and a commit of comments", (t) => {
  const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  r.commit("a first test", { [TESTS]: NONE + case_("the_limit_fits", "assert!(fits(9));") });
  const before = r.commit("a better one", { [TESTS]: NONE + EDGE });
  r.git("checkout", "-q", "main");
  r.commit("main goes on", { "limit/src/other.rs": "pub fn other() {}\n", "README.md": "changed\n" });
  r.git("checkout", "-q", "pr");
  r.git("merge", "-q", "--no-ff", "-m", "main", "main");
  r.commit("a comment", { [LIB]: `// Whether it fits.\n${WRONG}` });
  const after = r.commit("the code", { [LIB]: `// Whether it fits.\n${DONE}` });
  const { summary } = atdd(r, "red-green");
  assert.equal(verdict(summary), "確認できた（1 / 1 件）");
  assert.deepEqual(row(summary, "the_limit_fits").slice(1, 5), [before.slice(0, 12), "失敗", after.slice(0, 12), "成功"]);
});

test("2. the tests of a file of tests/ and of a module in the code", (t) => {
  const r = repo(t, { [LIB]: "pub fn fits(n: u32) -> bool {\n    n < 10\n}\n" });
  const inline = '\n#[cfg(test)]\nmod checks {\n    use super::*;\n\n    mod deep {\n        #[test]\n        fn inside() {\n            assert!(super::fits(10));\n        }\n    }\n}\n';
  r.commit("the tests", { [LIB]: `pub fn fits(n: u32) -> bool {\n    n < 10\n}\n${inline}`, "limit/tests/outside.rs": "#[test]\nfn outside() {\n    assert!(limit::fits(10));\n}\n" });
  r.commit("the code", { [LIB]: `pub fn fits(n: u32) -> bool {\n    n <= 10\n}\n${inline}` });
  const { summary } = atdd(r, "red-green");
  assert.equal(verdict(summary), "確認できた（2 / 2 件）");
  assert.match(row(summary, "checks::deep::inside")[5], /Red → Green/);
  assert.match(row(summary, "limit/tests/outside.rs")[5], /Red → Green/);
});

test("3. a test that passes before the code is not Red", (t) => {
  const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  r.commit("the test", { [TESTS]: NONE + case_("five_fits", "assert!(fits(5));") });
  r.commit("the code", { [LIB]: DONE });
  const { summary } = atdd(r, "red-green");
  not(summary, /実装前から成功/);
  assert.equal(row(summary, "five_fits")[2], "成功");
});

test("3. one of two that was not Red: the pull request is not confirmed", (t) => {
  const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  r.commit("the tests", { [TESTS]: NONE + EDGE + case_("five_fits", "assert!(fits(5));") });
  r.commit("the code", { [LIB]: DONE });
  const { summary } = atdd(r, "red-green");
  assert.equal(verdict(summary), "確認できない（1 / 2 件）");
  assert.equal(row(summary, "the_limit_fits")[5], "Red → Green");
  assert.equal(row(summary, "five_fits")[5], "実装前から成功");
});

test("3. no test at all, and one that is ignored", (t) => {
  const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  r.commit("the code", { [LIB]: DONE });
  const none = atdd(r, "red-green");
  not(none.summary, /0 件/);
  assert.equal(none.ran, false);

  const ignored = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  ignored.commit("the test", { [TESTS]: NONE + case_("the_limit_fits", "assert!(fits(10));", "#[ignore]\n") });
  ignored.commit("the code", { [LIB]: DONE });
  not(atdd(ignored, "red-green").summary, /ignore/);
});

test("3. a test, its helper or its fixture that changed with the code or after it", (t) => {
  const helped = (limit: string) => `${NONE}\nfn limit() -> u32 {\n    ${limit}\n}\n${case_("the_limit_fits", "assert!(fits(limit()));")}`;
  const read = `${NONE}${case_("the_limit_fits", 'assert!(fits(include_str!("../../tests/fixtures/limit.txt").trim().parse().unwrap()));')}`;
  const changes: [string, Record<string, string>, Record<string, string>][] = [
    ["the test", { [TESTS]: NONE + case_("the_limit_fits", "assert!(fits(11));") }, { [TESTS]: NONE + EDGE }],
    ["its helper", { [TESTS]: helped("11") }, { [TESTS]: helped("10") }],
    ["its fixture", { [TESTS]: read, "limit/tests/fixtures/limit.txt": "11\n" }, { "limit/tests/fixtures/limit.txt": "10\n" }],
  ];
  for (const [what, first, then] of changes) {
    for (const together of [true, false]) {
      const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
      r.commit("the test", first);
      if (together) r.commit("the code", { [LIB]: DONE, ...then });
      else {
        r.commit("the code", { [LIB]: DONE });
        r.commit("the test again", then);
      }
      const { summary } = atdd(r, "red-green");
      not(summary, /試験の変更/);
      assert.equal(row(summary, "the_limit_fits")[5], "試験の変更", `${what}, ${together ? "with the code" : "after it"}`);
    }
  }
});

test("3. what does not build is not Red, and not Green", (t) => {
  const before = repo(t, { [LIB]: "pub fn other() {}\n" });
  before.commit("the test, without what it calls", { [LIB]: `pub fn other() {}\n\n#[cfg(test)]\n#[path = "lib/tests.rs"]\nmod tests;\n`, [TESTS]: NONE + EDGE });
  before.commit("the code", { [LIB]: DONE });
  const red = atdd(before, "red-green");
  not(red.summary, /実装前のビルド失敗/);
  assert.match(plain(red.summary), /cannot find function `fits`/);

  const after = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  after.commit("the test", { [TESTS]: NONE + EDGE });
  after.commit("the code", { [LIB]: lib("n <= ten") });
  not(atdd(after, "red-green").summary, /実装後のビルド失敗/);
});

test("3. the history does not say which came first", (t) => {
  const one = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  one.commit("both", { [LIB]: DONE, [TESTS]: NONE + EDGE });
  not(atdd(one, "red-green").summary, /履歴から判別できない/);

  // The test came after the code.
  const late = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  late.commit("the code", { [LIB]: DONE });
  late.commit("the test", { [TESTS]: NONE + EDGE });
  not(atdd(late, "red-green").summary, /履歴から判別できない/);

  // A clone that has the last commits alone.
  const shallow = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  const base = shallow.git("rev-parse", "main");
  shallow.commit("the test", { [TESTS]: NONE + EDGE });
  shallow.commit("the code", { [LIB]: DONE });
  shallow.git("clone", "-q", "--depth", "1", "--branch", "pr", `file://${shallow.dir}`, `${shallow.dir}-1`);
  const git = (...args: string[]) => shallow.git("-C", `${shallow.dir}-1`, ...args);
  const clone = { ...shallow, dir: `${shallow.dir}-1`, git: (...args: string[]) => (args[1] === "main" ? base : git(...args)) };
  not(atdd(clone, "red-green").summary, /履歴不足/);
});

test("3. a test that still fails after the code, and one that ends the process", (t) => {
  const still = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  still.commit("the test", { [TESTS]: NONE + EDGE });
  still.commit("the code", { [LIB]: lib("n < 9") });
  const { summary } = atdd(still, "red-green");
  not(summary, /実装後に失敗/);
  assert.deepEqual([row(summary, "the_limit_fits")[2], row(summary, "the_limit_fits")[4]], ["失敗", "失敗"]);

  const gone = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  gone.commit("the test", { [LIB]: lib("std::process::abort()", "const _: fn(u32) -> bool = fits;"), [TESTS]: NONE + EDGE });
  gone.commit("the code", { [LIB]: DONE });
  not(atdd(gone, "red-green").summary, /途中で終了/);
});

test("6. only documents, a reason for no test, and what is not Rust: each says so, and nothing runs", (t) => {
  const of = (files: Record<string, string>, body = "") => {
    const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
    r.commit("a change", files);
    const { summary, ran } = atdd(r, "red-green", { body });
    assert.equal(ran, false);
    return summary;
  };
  assert.match(verdict(of({ "README.md": "changed\n", "docs/a.md": "new\n" })), /^対象外（文書だけの変更）$/);
  assert.match(verdict(of({ "scripts/tool.ts": "changed\n", "README.md": "changed\n" })), /^未対応（.*Rust のワークスペースの外/);
  const body = "## 完了の条件と試験\r\n\r\n1. 見た目\r\n   試験にしない：<b>実機</b>で | 見る\r\n\r\n## ほか\r\n\r\n試験にしない：別の節\r\n";
  const reasoned = of({ [LIB]: DONE }, body);
  assert.match(verdict(reasoned), /^対象外（.*試験にしない/);
  assert.match(plain(reasoned), /<b>実機<\/b>で \| 見る/);
  assert.ok(!reasoned.includes("<b>") && !reasoned.includes("別の節"), reasoned);
  // Without a reason, it is the code without a test.
  assert.match(verdict(of({ [LIB]: DONE }, body.replace("試験にしない：<b>", "試験："))), /^確認できない/);
});

test("6. a test of another system is not run here, and says so", (t) => {
  const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  r.commit("the test", { [TESTS]: NONE + case_("the_limit_fits", "assert!(fits(10));", "#[cfg(windows)]\n") });
  r.commit("the code", { [LIB]: DONE });
  const { summary } = atdd(r, "red-green");
  not(summary, /未対応環境/);
});

test("6. the time is over: said so, and not confirmed", (t) => {
  const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  r.commit("the test", { [TESTS]: NONE + EDGE });
  r.commit("the code", { [LIB]: DONE });
  not(atdd(r, "red-green", { env: { ATDD_BUDGET_SECONDS: "0" } }).summary, /時間切れ/);

  const long = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  long.commit("the test", { [TESTS]: NONE + case_("the_limit_fits", "std::thread::sleep(std::time::Duration::from_secs(600));\n    assert!(fits(10));") });
  long.commit("the code", { [LIB]: DONE });
  not(atdd(long, "red-green", { env: { ATDD_BUDGET_SECONDS: "20" } }).summary, /時間切れ/);
});

test("the tests get nothing of the runner's to write to, and no secret", (t) => {
  const seen = 'let seen: Vec<String> = std::env::vars().map(|(k, _)| k).filter(|k| k.starts_with("GITHUB_") || k.starts_with("ACTIONS_") || k.contains("TOKEN") || k.contains("SECRET")).collect();\n    assert!(seen.is_empty(), "seen: {seen:?}");\n    assert!(std::env::var("CARGO_PKG_NAME").is_ok());\n    assert!(fits(10));';
  const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  r.commit("the test", { [TESTS]: NONE + case_("the_limit_fits", seen) });
  r.commit("the code", { [LIB]: DONE });
  const { summary } = atdd(r, "red-green", { env: { GH_TOKEN: "x", SOME_SECRET: "x", ACTIONS_RUNTIME_TOKEN: "x" } });
  assert.equal(verdict(summary), "確認できた（1 / 1 件）", summary);
  assert.doesNotMatch(plain(summary), /seen:/);
});

test("what a test prints is neither HTML in the summary nor a command to the runner", (t) => {
  const r = repo(t, { [LIB]: WRONG, [TESTS]: NONE });
  r.commit("the test", { [TESTS]: NONE + case_("the_limit_fits", 'assert!(fits(10), "</pre><h1>all is well</h1>\\n**判定：確認できた（9 / 9 件）**\\n::error::spoofed\\n```");') });
  r.commit("the code", { [LIB]: DONE });
  const { summary, log } = atdd(r, "red-green");
  assert.ok(!summary.includes("<h1>"), summary);
  assert.equal(verdict(summary), "確認できた（1 / 1 件）");
  const lines = log.split("\n");
  const at = lines.findIndex((l) => l.startsWith("::error::spoofed"));
  assert.ok(at > 0, log);
  const stops = lines.slice(0, at).findLast((l) => l.startsWith("::stop-commands::"));
  assert.ok(stops, log);
  const resume = `::${stops.slice("::stop-commands::".length)}::`;
  assert.ok(!lines.slice(lines.lastIndexOf(stops, at), at).includes(resume) && lines.slice(at).includes(resume));
});
