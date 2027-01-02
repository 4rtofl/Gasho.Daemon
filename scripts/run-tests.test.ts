// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// run-tests.ts runs the tests as they would run without it, and adds how they ended to the job's summary
// (4rtofl/Gasho.Epic#2316); and ci.yml runs every test through it. node --test scripts/
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { ROOT } from "./native.ts";
import { summary } from "./run-tests.ts";
import { job, steps, value } from "./workflow.ts";

/** Runs a program of Node.js through run-tests.ts. */
function run(program: string): { status: number | null; stdout: string; stderr: string; summary: string } {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "run-tests-"));
  try {
    const file = path.join(dir, "summary");
    fs.writeFileSync(file, "");
    const ran = spawnSync(process.execPath, [path.join(ROOT, "scripts/run-tests.ts"), "the tests", process.execPath, "-e", program], { encoding: "utf8", env: { ...process.env, GITHUB_STEP_SUMMARY: file } });
    return { status: ran.status, stdout: ran.stdout, stderr: ran.stderr, summary: fs.readFileSync(file, "utf8") };
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

const RESULT = "test result: ok. 11 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.52s";

test("1. what the tests print passes through, and the summary has their number, their results and their time", () => {
  const ran = run(`console.error("    Finished \`test\` profile"); console.log("running 12 tests\\n\\n${RESULT}\\nrunning 2 tests\\n\\n${RESULT.replace("11", "2").replace("1 ign", "0 ign")}")`);
  assert.equal(ran.status, 0);
  assert.ok(ran.stdout.includes(RESULT));
  assert.ok(ran.stderr.includes("Finished"));
  assert.match(ran.summary, /^- the tests: 14 tests, 13 passed, 0 failed, 1 left out, in \d+ s after \d+ s of building$/m);
});

test("1. tests that fail fail the step, with the same code, and the summary says it", () => {
  const ran = run(`console.log("running 2 tests\\nfailures:\\n    a::b\\n\\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.1s"); process.exitCode = 101`);
  assert.equal(ran.status, 101);
  assert.match(ran.summary, /2 tests, 1 passed, 1 failed, 0 left out/);
});

test("1. tests that did not run, or were killed, do not pass", () => {
  const none = run("process.exitCode = 3");
  assert.equal(none.status, 3);
  assert.match(none.summary, /^- the tests: no result \(ended with 3\)/m);
  if (process.platform !== "win32") assert.notEqual(run('process.kill(process.pid, "SIGKILL")').status, 0);
  const missing = spawnSync(process.execPath, [path.join(ROOT, "scripts/run-tests.ts"), "the tests", "there-is-no-such-program"], { encoding: "utf8", env: { ...process.env, GITHUB_STEP_SUMMARY: "" } });
  assert.notEqual(missing.status, 0);
});

test("a process that a test left behind, with the output open, does not hold the step up", { skip: process.platform === "win32" }, () => {
  const start = Date.now();
  const ran = run(`const left = require("node:child_process").spawn("sleep", ["60"], { stdio: "inherit", detached: true }); left.unref(); console.log("left " + left.pid + "\\nrunning 12 tests\\n\\n${RESULT}")`);
  process.kill(Number(/^left (\d+)$/m.exec(ran.stdout)?.[1]));
  assert.equal(ran.status, 0);
  assert.match(ran.summary, /12 tests, 11 passed/);
  assert.ok(Date.now() - start < 40_000);
});

test("without a build's end in it, the time is the whole", () => {
  assert.equal(summary("x", { passed: 1, failed: 0, ignored: 0 }, 0, 61_400), "- x: 1 tests, 1 passed, 0 failed, 0 left out, in 61 s\n");
});
