// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The workflow ATDD (.github/workflows/atdd.yml) and the rules that go with it: 4rtofl/Gasho.Daemon#666.
// node --test scripts/atdd/
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { job, jobNames, steps, value } from "../workflow.ts";

const ROOT = path.join(import.meta.dirname, "../..");
const read = (file: string) => fs.readFileSync(path.join(ROOT, file), "utf8");
const ATDD = read(".github/workflows/atdd.yml");
const code = ATDD.split("\n").filter((l) => !/^\s*#/.test(l));

test("it reads, and nothing more: a pull request, no secret, no credentials left", () => {
  const top = code.join("\n");
  assert.match(top, /^name: ATDD$/m);
  assert.match(top, /^on:\n {2}pull_request:\n {4}types: \[opened, synchronize, reopened\]$/m);
  assert.doesNotMatch(top, /pull_request_target|workflow_run|secrets|github\.token|GITHUB_TOKEN|id-token|: write/);
  assert.equal(top.match(/permissions:/g)?.length, 1);
  assert.match(top, /^permissions:\n {2}contents: read$/m);
  const checkouts = jobNames(ATDD).flatMap((name) => steps(job(ATDD, name)).filter((s) => value(s, "uses", 8)?.startsWith("actions/checkout@")));
  assert.equal(checkouts.length, jobNames(ATDD).length);
  for (const checkout of checkouts) assert.equal(value(checkout, "persist-credentials", 10), "false");
});

test("nothing of the pull request's is put into a shell", () => {
  for (const name of jobNames(ATDD)) for (const step of steps(job(ATDD, name))) assert.doesNotMatch(value(step, "run", 8) ?? "", /\$\{\{/, name);
});

test("every job ends within 30 minutes, and a push ends the run before it", () => {
  assert.deepEqual(jobNames(ATDD), ["scripts", "red-green", "mutation"]);
  for (const name of jobNames(ATDD)) assert.ok(Number(value(job(ATDD, name), "timeout-minutes", 4)) <= 30, name);
  assert.match(code.join("\n"), /^concurrency:\n {2}group: atdd-\$\{\{ github\.event\.pull_request\.number \}\}\n {2}cancel-in-progress: true$/m);
});

test("the cache is the one that the test job of ci.yml saves on main, and is only read", () => {
  const ci = steps(job(read(".github/workflows/ci.yml"), "check")).find((s) => value(s, "uses", 8)?.startsWith("Swatinem/rust-cache@"));
  assert.ok(ci);
  for (const name of ["red-green", "mutation"]) {
    const cache = steps(job(ATDD, name)).find((s) => value(s, "uses", 8)?.startsWith("Swatinem/rust-cache@"));
    assert.ok(cache, name);
    assert.deepEqual([value(cache, "shared-key", 10), value(cache, "save-if", 10)], ["test-check", "false"]);
    assert.equal(value(cache, "workspaces", 10), value(ci, "workspaces", 10));
  }
});

test("1. the rules say when it is done, and how the results are read", () => {
  const rule =
    "- 実装前に、AI が完了の条件ごとの試験案（前提・操作・期待結果）を要求と照らし、境界値・異常系・誤った実装でも通る例を検討します。sub-issue の「## 実装前の試験レビュー」に試験案と指摘・修正を記録し、実装後に試験コードと照合した結果を PR の「## 試験レビュー」に書きます（4rtofl/Gasho.Epic#2309）";
  const agents = read("AGENTS.md");
  const section = agents.slice(agents.indexOf("## ビルドと試験"), agents.indexOf("## 承認を待つ"));
  assert.ok(section.split("\n").includes(rule));
  const contributing = read("CONTRIBUTING.md");
  for (const words of ["## 実装前の試験レビュー", "## 試験レビュー", "Red–Green", "ミューテーションテスト", "todo!()", "実装前から成功", "試験の変更", "履歴不足", "実行不能", "生存"]) assert.ok(contributing.includes(words), words);
});
