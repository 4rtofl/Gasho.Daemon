// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The mutation tests (mutation.ts) on pull requests made here (fixture.ts): 4rtofl/Gasho.Daemon#666. The numbers are
// those of its 完了の条件. node --test scripts/atdd/
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { atdd, plain, repo, row, verdict } from "./fixture.ts";

const LIB = "limit/src/lib.rs";

/** The crate's code, and its tests: each a name and what it asserts. */
const lib = (code: string, tests: Record<string, string>) =>
  `${code}\n#[cfg(test)]\nmod tests {\n    use super::*;\n${Object.entries(tests)
    .map(([name, says]) => `\n    #[test]\n    fn ${name}() {\n        ${says}\n    }\n`)
    .join("")}}\n`;
const fits = (body: string) => `pub fn fits(n: u32) -> bool {\n    ${body}\n}\n`;
const AROUND = { five_fits: "assert!(fits(5));", twenty_does_not: "assert!(!fits(20));" };
const EDGE = { the_limit_fits: "assert!(fits(10));" };

test("5. the boundary's change is found with the boundary's test, and lives without it", (t) => {
  const of = (tests: Record<string, string>) => {
    const r = repo(t, { [LIB]: lib(fits("n < 10"), {}) });
    r.commit("the code", { [LIB]: lib(fits("n <= 10"), tests) });
    const ran = atdd(r, "mutation");
    // The source is as it was.
    assert.equal(r.git("status", "--porcelain"), "");
    return ran.summary;
  };
  const found = of({ ...AROUND, ...EDGE });
  const lives = of(AROUND);
  assert.match(verdict(found), /検出 1・生存 0・実行不能 0・時間切れ 0・試していない 0/);
  assert.match(verdict(lives), /検出 0・生存 1・実行不能 0・時間切れ 0・試していない 0/);
  const [a, b] = [row(found, `${LIB}:2`), row(lives, `${LIB}:2`)];
  // The same change, at the same place.
  assert.deepEqual([a[0], a[1]], [b[0], b[1]]);
  assert.equal(a[1], "<= → <");
  assert.deepEqual([a[2], b[2]], ["検出", "生存"]);
  assert.match(a[3], /tests::the_limit_fits/);
  // A survivor is something to look at, not a fault.
  assert.match(lives, /断定しません/);
});

test("5. only the lines that changed, and none of the tests, strings, comments and types", (t) => {
  const before = `pub fn old(n: u32) -> bool {\n    n < 3\n}\n\n${fits("n < 10")}`;
  const after = `pub fn old(n: u32) -> bool {\n    n < 3\n}\n\npub fn fits(n: u32) -> bool {\n    // n < 9 && n > 1\n    let _said = "n < 8 || n > 2";\n    let _raw = r#"n "<= 7"#;\n    let _all: Vec<Option<u32>> = Vec::new();\n    let _then = || n;\n    n <= 10\n}\n`;
  const r = repo(t, { [LIB]: lib(before, {}) });
  r.commit("the code", { [LIB]: lib(after, { ...EDGE, compares: "assert!(1 < 2 && fits(3));" }) });
  const { summary } = atdd(r, "mutation");
  assert.match(verdict(summary), /検出 1・生存 0・実行不能 0・時間切れ 0・試していない 0/);
  assert.equal(row(summary, `${LIB}:11`)[2], "検出");
});

test("5. five at most, and the rest is counted", (t) => {
  const code = (op: string) => `pub fn fits(n: u32) -> u32 {\n    let mut c = 0;\n${[1, 2, 3, 4, 5, 6, 7].map((i) => `    if n ${op} ${i} {\n        c += 1;\n    }\n`).join("")}    c\n}\n`;
  const r = repo(t, { [LIB]: lib(code(">"), {}) });
  r.commit("the code", { [LIB]: lib(code(">="), { counts: "assert_eq!(fits(1), 1);" }) });
  const { summary } = atdd(r, "mutation");
  assert.match(verdict(summary), /検出 1・生存 4・実行不能 0・時間切れ 0・試していない 2/);
});

test("5. what does not build and what does not end are not found", (t) => {
  const code = "pub fn down(n: Option<u32>) -> u32 {\n    if let Some(mut n) = n\n        && n < 100\n    {\n        while n > 0 {\n            n = n.saturating_sub(1);\n        }\n        return n;\n    }\n    0\n}\n";
  const r = repo(t, { [LIB]: lib("pub fn down(_: Option<u32>) -> u32 {\n    0\n}\n", {}) });
  r.commit("the code", { [LIB]: lib(code, { down_to_0: "assert_eq!(down(Some(3)), 0);\n        assert_eq!(down(Some(99)), 0);" }) });
  const { summary } = atdd(r, "mutation", { env: { ATDD_TEST_SECONDS: "5" } });
  assert.match(verdict(summary), /検出 0・生存 1・実行不能 1・時間切れ 1・試していない 0/);
  assert.equal(row(summary, "&& → ||")[2], "実行不能");
  assert.equal(row(summary, "> → >=")[2], "時間切れ");
});

test("4. a normal test fails: no mutation is tried", (t) => {
  const r = repo(t, { [LIB]: lib(fits("n < 10"), {}) });
  const head = lib(fits("n <= 10"), { ...EDGE, of_something_else: "assert_eq!(1, 2);" });
  r.commit("the code", { [LIB]: head });
  const { summary } = atdd(r, "mutation");
  assert.match(verdict(summary), /^変異を試していない（通常の試験が落ちた）$/);
  assert.match(summary, /tests::of_something_else/);
  assert.doesNotMatch(summary, /検出 \d|生存 \d/);
  assert.ok(!plain(summary).includes("<= → <"), summary);
  assert.equal(fs.readFileSync(path.join(r.dir, LIB), "utf8"), head);
  // And when it does not build.
  r.commit("more", { [LIB]: lib(fits("n <= ten"), EDGE) });
  assert.match(verdict(atdd(r, "mutation").summary), /^変異を試していない（ビルドが通らない）$/);
});

test("6. nothing to change: each says why, and nothing runs", (t) => {
  const main = lib(fits("n < 10"), {});
  const of = (files: Record<string, string>, body = "") => {
    const r = repo(t, { [LIB]: main });
    r.commit("a change", files);
    const { summary, ran } = atdd(r, "mutation", { body });
    assert.equal(ran, false);
    assert.doesNotMatch(summary, /検出 \d/);
    return verdict(summary);
  };
  assert.match(of({ "README.md": "changed\n" }), /^対象外（文書だけの変更）$/);
  assert.match(of({ "scripts/tool.ts": "a < b;\n" }), /^未対応（.*Rust のワークスペースの外/);
  assert.match(of({ [LIB]: lib(fits("n < 10"), EDGE) }), /^対象外（.*実装の行/);
  assert.match(of({ [LIB]: lib(fits("matches!(n, 0..=10)"), {}) }), /^確認できない（.*0 件/);
  assert.match(of({ [LIB]: `${main}\n#[cfg(windows)]\npub fn more(n: u32) -> bool {\n    n < 3\n}\n` }), /^未対応（.*Linux/);
});

test("6. the time is over: the rest is said not to be tried", (t) => {
  const r = repo(t, { [LIB]: lib(fits("n < 10"), {}) });
  r.commit("the code", { [LIB]: lib(fits("n <= 10"), EDGE) });
  const { summary } = atdd(r, "mutation", { env: { ATDD_BUDGET_SECONDS: "0" } });
  assert.match(verdict(summary), /時間切れ/);
  assert.doesNotMatch(summary, /検出 [1-9]|生存 [1-9]/);
});
