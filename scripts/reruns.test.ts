// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Which jobs of a CI run passed only when they were run again, and what is kept of their failures (reruns.ts,
// 4rtofl/Gasho.Epic#2316), and what its workflow may do. node --test scripts/
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { ROOT } from "./native.ts";
import { Gone, type Job, markdown, record, recovered } from "./reruns.ts";
import { job, jobNames, steps, value } from "./workflow.ts";

const log = (name: string) => fs.readFileSync(path.join(import.meta.dirname, "testdata", `${name}.log`), "utf8");

let ids = 0;
/** A job as GitHub's API has it in an attempt; at: when it started, the same in the next attempt when it did not run again. */
const ran = (name: string, conclusion: string | null, at: string, id = ++ids): Job => ({
  id,
  name,
  conclusion,
  started_at: `2027-01-02T${at}Z`,
  html_url: `https://github.com/4rtofl/Gasho.Daemon/actions/runs/53318718300/job/${id}`,
  steps: [{ name: "Set up job", conclusion: "success" }, { name: "test", conclusion }],
});
const said = (attempts: Job[][]) => recovered(attempts).map((r) => [r.job, r.passed.attempt, r.failures.map((f) => f.attempt)]);

// https://github.com/4rtofl/Gasho.Daemon/actions/runs/53318718300: GitHub has a job that passed before in the next
// attempt too, under another id, and it ran once.
const ATTEMPTS = [
  [ran("fmt", "success", "15:37:59", 165122214060), ran("windows-x64", "failure", "15:38:06", 165122263869), ran("test (linux-x64)", "failure", "15:38:07", 165122263898)],
  [ran("fmt", "success", "15:37:59", 165127723191), ran("windows-x64", "failure", "15:52:39", 165127721732), ran("test (linux-x64)", "success", "15:52:39", 165127722113)],
  [ran("fmt", "success", "15:37:59", 165132582242), ran("windows-x64", "success", "16:05:36", 165132581430), ran("test (linux-x64)", "success", "15:52:39", 165132584145)],
];

test("2. a job that failed first and passed again is there, with each of its failures, once", () => {
  assert.deepEqual(said(ATTEMPTS.slice(0, 1)), []);
  assert.deepEqual(said(ATTEMPTS.slice(0, 2)), [["test (linux-x64)", 2, [1]]]);
  assert.deepEqual(said(ATTEMPTS), [
    ["test (linux-x64)", 2, [1]],
    ["windows-x64", 3, [1, 2]],
  ]);
});

test("3. cancelled, skipped, failed again or not ended: not passed", () => {
  for (const second of ["cancelled", "skipped", "failure", "timed_out", "neutral", "action_required", null]) {
    assert.deepEqual(said([[ran("darwin-arm64", "failure", "10:00:00")], [ran("darwin-arm64", second, "11:00:00")]]), [], String(second));
  }
  // Not there at all, and another job's success.
  assert.deepEqual(said([[ran("darwin-arm64", "failure", "10:00:00")], []]), []);
  assert.deepEqual(said([[ran("darwin-arm64", "failure", "10:00:00")], [ran("fmt", "success", "11:00:00")]]), []);
  // It passes in the end: the cancelled one in between is no failure.
  assert.deepEqual(said([[ran("t", "failure", "10:00:00")], [ran("t", "cancelled", "11:00:00")], [ran("t", "success", "12:00:00")]]), [["t", 3, [1]]]);
  // What was cancelled or skipped first has not failed.
  for (const first of ["cancelled", "skipped"]) assert.deepEqual(said([[ran("t", first, "10:00:00")], [ran("t", "success", "11:00:00")]]), [], first);
});

test("a failure kept in an attempt that ran another job again counts once, and one before a success counts for it alone", () => {
  // `gh run rerun --job`: the others stay as they were.
  assert.deepEqual(said([[ran("t", "failure", "10:00:00")], [ran("t", "failure", "10:00:00")], [ran("t", "success", "12:00:00")]]), [["t", 3, [1]]]);
  // All run again after they passed.
  const again = [[ran("t", "failure", "10:00:00")], [ran("t", "success", "11:00:00")], [ran("t", "failure", "12:00:00")], [ran("t", "success", "13:00:00")]];
  assert.deepEqual(said(again), [
    ["t", 2, [1]],
    ["t", 4, [3]],
  ]);
});

const RUN = { id: 53318718300, run_attempt: 3, head_branch: "feat/489-remove-node-host", head_sha: "36b19fdc", event: "pull_request", html_url: "https://github.com/4rtofl/Gasho.Daemon/actions/runs/53318718300" };
const LOGS: Record<number, string> = { 165122263898: log("linux-failed"), 165127721732: log("windows-failed"), 165122263869: log("linux-not-built") };

test("2. the record has the job's name, the tests that failed and the link to each failure", async () => {
  const kept = await record(RUN, ATTEMPTS, async (id) => LOGS[id]);
  assert.deepEqual(kept.jobs.map((j) => j.job), ["test (linux-x64)", "windows-x64"]);
  const [linux, windows] = kept.jobs;
  assert.deepEqual(linux.passed, { attempt: 2, url: "https://github.com/4rtofl/Gasho.Daemon/actions/runs/53318718300/job/165127722113" });
  assert.deepEqual(linux.failures, [
    {
      attempt: 1,
      url: "https://github.com/4rtofl/Gasho.Daemon/actions/runs/53318718300/job/165122263898",
      steps: ["test"],
      tests: ["wasm_plugins::tests::what_a_part_logs_is_on_stdout_and_not_in_the_files_of_the_log"],
    },
  ]);
  assert.deepEqual(windows.failures[1].tests, ["gasho-daemon::windows a_session_of_codex_answers_and_asks_in_a_folder_with_spaces_and_japanese"]);
  const shown = plain(markdown(kept));
  for (const text of ["test (linux-x64)", linux.failures[0].tests[0], windows.failures[1].tests[0]]) assert.ok(shown.includes(text), text);
  for (const f of [...linux.failures, ...windows.failures]) assert.ok(markdown(kept).includes(`](${f.url})`), f.url);
});

test("4. tests that cannot be read are said to be unread, with the step that failed, and none is named", async () => {
  const kept = await record(RUN, ATTEMPTS, async (id) => LOGS[id]);
  const [failure] = kept.jobs[1].failures;
  assert.deepEqual([failure.tests, failure.steps], [[], ["test"]]);
  assert.match(failure.unread ?? "", /names no failed test/);
  assert.ok(plain(markdown(kept)).includes(`not read: ${failure.unread}`));
  // The log is gone (GitHub keeps it for some days), and the record is made without it.
  const gone = await record(RUN, ATTEMPTS.slice(0, 2), async () => {
    throw new Gone("HTTP 410");
  });
  assert.deepEqual(gone.jobs[0].failures[0].tests, []);
  assert.match(gone.jobs[0].failures[0].unread ?? "", /the log is no longer there: HTTP 410/);
  // GitHub does not give it for the moment: no record, rather than one without the names.
  const busy = record(RUN, ATTEMPTS.slice(0, 2), async () => {
    throw new Error("HTTP 403");
  });
  await assert.rejects(busy, /HTTP 403/);
});

/** The text a reader sees of the summary's. */
const plain = (text: string) => text.replace(/&#(\d+);/g, (_, n) => String.fromCodePoint(Number(n)));

test("what a pull request names its jobs, its branch and its tests stays text", async () => {
  const evil = "x`</code><img src=//e>|[a](//e)\n## h\r::add-mask::y @someone";
  const attempts = [[ran(evil, "failure", "10:00:00")], [ran(evil, "success", "11:00:00")]];
  const kept = await record({ ...RUN, head_branch: evil }, attempts, async () => `running 1 test\nfailures:\n    ${evil.replace(/[\n\r]/g, " ")}\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s`);
  assert.equal(kept.jobs[0].failures[0].tests.length, 1);
  const text = markdown(kept);
  assert.doesNotMatch(text, /<img|\[a\]|^## h|::add-mask|@someone|[\r]/m);
  assert.ok(plain(text).includes("<img src=//e>"));
});

test("a job with very many failed tests keeps the summary small, and says how many more there are", async () => {
  const names = Array.from({ length: 2000 }, (_, i) => `t::${i}::${"n".repeat(200)}`);
  const kept = await record(RUN, [[ran("t", "failure", "10:00:00")], [ran("t", "success", "11:00:00")]], async () => `running 2000 tests\nfailures:\n${names.map((n) => `    ${n}`).join("\n")}\n\ntest result: FAILED. 0 passed; 2000 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s`);
  assert.equal(kept.jobs[0].failures[0].tests.length, 2000);
  assert.ok(markdown(kept).length < 100_000);
  assert.match(markdown(kept), /and 1950 more/);
});

// ---- The workflow ----

test("the workflow reads main's script alone, may write nothing, and gives no text of a pull request to a shell", () => {
  const text = fs.readFileSync(path.join(ROOT, ".github/workflows/reruns.yml"), "utf8");
  const permissions = text.slice(text.indexOf("\npermissions:\n") + 1).split("\n").slice(1);
  assert.deepEqual(permissions.slice(0, permissions.findIndex((l) => !l.startsWith("  "))), ["  actions: read", "  contents: read"]);
  assert.equal(text.match(/permissions:/g)?.length, 1);
  assert.doesNotMatch(text, /secrets\.|pull_request|: write/);
  assert.match(text, /^ {4}workflows: \[CI\]$/m);
  assert.match(text, /^ {4}types: \[completed\]$/m);
  for (const name of jobNames(text)) {
    for (const step of steps(job(text, name))) {
      assert.doesNotMatch(value(step, "run", 8) ?? "", /\$\{\{/);
      // actions/checkout without a ref takes main, in a run that another's end started.
      if (value(step, "uses", 8)?.startsWith("actions/checkout")) assert.equal(value(step, "ref", 10), undefined);
    }
  }
});

test("the workflow's check has the name of none that main requires", () => {
  const names = jobNames(fs.readFileSync(path.join(ROOT, ".github/workflows/reruns.yml"), "utf8"));
  for (const required of ["fmt", "clippy (linux-x64)", "test (linux-x64)", "darwin-arm64", "protocol", "epic-approved"]) assert.ok(!names.includes(required));
});
