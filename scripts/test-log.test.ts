// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What test-log.ts reads of the tests in the log of a job. testdata/*.log are lines of this repository's own CI, as
// GitHub gives a job's log, cut down to those that matter: each test names its job. node --test scripts/
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { counts, failedTests } from "./test-log.ts";

const log = (name: string) => fs.readFileSync(path.join(import.meta.dirname, "testdata", `${name}.log`), "utf8");

// https://github.com/4rtofl/Gasho.Daemon/actions/runs/53318718300/job/165122263898
test("cargo test: the failed test is named, and the numbers are those of every program", () => {
  assert.deepEqual(failedTests(log("linux-failed")), { tests: ["wasm_plugins::tests::what_a_part_logs_is_on_stdout_and_not_in_the_files_of_the_log"] });
  assert.deepEqual(counts(log("linux-failed")), { passed: 11 + 2334, failed: 1, ignored: 1 });
});

// https://github.com/4rtofl/Gasho.Daemon/actions/runs/53307818926/job/165103131935: cargo's own line comes before the
// names, as macOS's runner puts what a program says on its two outputs.
test("cargo test on macOS: the failed test is named, whatever the order of the lines around", () => {
  assert.deepEqual(failedTests(log("darwin-failed")), { tests: ["browser::tests::late_acknowledgements_thin_the_pictures_and_the_last_one_arrives"] });
});

// https://github.com/4rtofl/Gasho.Daemon/actions/runs/53318718300/job/165127721732: what the failed test said, a cargo
// test's output of its own, comes with it, and nextest names it again at the end.
test("cargo nextest: the failed test is named once, with its program", () => {
  assert.deepEqual(failedTests(log("windows-failed")), { tests: ["gasho-daemon::windows a_session_of_codex_answers_and_asks_in_a_folder_with_spaces_and_japanese"] });
  assert.deepEqual(counts(log("windows-failed")), { passed: 1180, failed: 1, ignored: 1 });
});

// https://github.com/4rtofl/Gasho.Daemon/actions/jobs/164696047239
test("cargo nextest: one that failed and left a process is named, and one that only left a process is not", () => {
  const { tests, unread } = failedTests(log("windows-leak"));
  assert.equal(unread, undefined);
  assert.deepEqual(tests, [
    "gasho-daemon::windows the_files_and_the_history_of_a_folder_with_spaces_and_japanese_are_shown",
    "gasho-daemon::bin/gasho-daemon antigravity::tests::files_go_as_images_and_links_and_the_conversation_shows_them_as_paths",
    "gasho-daemon::windows a_session_that_is_ended_leaves_no_process",
    "gasho-daemon::bin/gasho-daemon release::tests::a_tarball_is_downloaded_through_the_redirects_and_checked_against_its_size_and_sha_256",
    "gasho-daemon::windows a_session_of_codex_answers_and_asks_in_a_folder_with_spaces_and_japanese",
    "gasho-daemon::windows sessions_go_on_while_gasho_daemon_is_started_again",
  ]);
});

test("cargo nextest: one that took too long, or died, has failed too", () => {
  // As nextest 0.9.155 says them (its documentation, "Reporting test results"): no log of this repository has one.
  const text = ["     Summary [ 180.1s] 3 tests run: 1 passed, 1 failed, 1 timed out, 0 skipped", "     TIMEOUT [ 180.005s] (2/3) a::b hangs", "     SIGSEGV [   0.005s] (3/3) a::b dies"].join("\n");
  assert.deepEqual(failedTests(text), { tests: ["a::b hangs", "a::b dies"] });
});

// https://github.com/4rtofl/Gasho.Daemon/actions/jobs/164645006630
test("node --test: the failed tests are named", () => {
  assert.deepEqual(failedTests(log("node-failed")), {
    tests: [
      "every crate the programs are built with is in both SOURCES: that of the hash, and that of the release",
      "a crate of a path dependency that SOURCES lacks is found, however Cargo.toml says it",
      "next-release.ts copies every crate of the workspace",
    ],
  });
});

// https://github.com/4rtofl/Gasho.Daemon/actions/jobs/164896804097 and /164696047242
test("4. a build that failed and a step that took too long name no test, and that is said", () => {
  for (const name of ["linux-not-built", "windows-timed-out"]) {
    const { tests, unread } = failedTests(log(name));
    assert.deepEqual(tests, [], name);
    assert.match(unread ?? "", /names no failed test/, name);
    assert.equal(counts(log(name)), undefined, name);
  }
});

test("4. a log that ends before the names are whole says so, and nothing is guessed from what ran", () => {
  const whole = log("linux-failed").split("\n");
  // Up to the test that was running last: one failed, and how the program ended is not there.
  const cut = failedTests(whole.slice(0, whole.findIndex((l) => l.includes("... FAILED"))).join("\n"));
  assert.deepEqual(cut.tests, []);
  assert.match(cut.unread ?? "", /ended before its result/);
  // The name is missing from the list, and the result says there is one.
  const unnamed = failedTests(whole.filter((l) => !/Z {5}wasm_plugins/.test(l)).join("\n"));
  assert.deepEqual(unnamed.tests, []);
  assert.match(unnamed.unread ?? "", /1 failed, and names 0/);
  // nextest, ended before its summary: what it named until then stays, and it is said that there may be more.
  const windows = log("windows-failed").split("\n");
  const early = failedTests(windows.slice(0, windows.findIndex((l) => l.includes("Summary ["))).join("\n"));
  assert.equal(early.tests.length, 1);
  assert.match(early.unread ?? "", /ended before its result/);
  assert.match(failedTests("").unread ?? "", /names no failed test/);
});
