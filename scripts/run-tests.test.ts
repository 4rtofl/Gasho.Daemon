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

// ---- ci.yml and .config/nextest.toml ----

const CI = fs.readFileSync(path.join(ROOT, ".github/workflows/ci.yml"), "utf8");

/** The lines of a job of ci.yml that run tests of the workspace, without what run-tests.ts is given for itself. */
const commands = (name: string) =>
  job(CI, name)
    .filter((l) => /\bcargo (test|nextest run) --workspace /.test(l))
    .map((l) => {
      const m = /^\s*(?:run: )?node scripts\/run-tests\.ts "[^"]+" (cargo .*)$/.exec(l);
      assert.ok(m, `not through run-tests.ts: ${l}`);
      return m[1];
    });

/** What a line of cargo test runs: with libtest, a test whose name has one of the filters, and none of the skipped. */
function selection(command: string): { threads: number; runs: (test: string) => boolean } {
  const m = /^cargo test --workspace --locked(?: (\S+))? -- (.*)$/.exec(command);
  assert.ok(m, command);
  const filters = m[1] ? [m[1]] : [];
  const skipped: string[] = [];
  let threads = 0;
  const args = m[2].split(" ");
  while (args.length > 0) {
    const arg = args.shift()!;
    if (arg === "--skip") skipped.push(args.shift()!);
    else if (arg.startsWith("--test-threads=")) threads = Number(arg.slice("--test-threads=".length));
    else {
      assert.ok(!arg.startsWith("-"), `not an argument this reads: ${arg}`);
      filters.push(arg);
    }
  }
  return { threads, runs: (test) => (filters.length === 0 || filters.some((f) => test.includes(f))) && !skipped.some((s) => test.includes(s)) };
}

test("1. on Linux and macOS, every test runs once, and those that the load slows run few at once", () => {
  assert.deepEqual(commands("check"), commands("darwin"));
  const all = commands("check").map(selection);
  const threads = (name: string) => {
    const by = all.filter((s) => s.runs(name));
    assert.equal(by.length, 1, `${name} runs ${by.length} times`);
    return by[0].threads;
  };
  // Those that take the processor: plugins compiled, and a real Chromium.
  for (const name of ["wasm_plugins::tests::traps_2::a_part_that_panics_is_told_of_in_one_line", "wasm_plugins::files::tests::a", "daemon::wasm_parts::tests::a"]) assert.equal(threads(name), 4, name);
  assert.equal(threads("browser::tests::a_chromium_listens_on_no_port"), 2);
  // Those that wait.
  for (const name of ["hooks::tests::a", "daemon::browser::tools::a", "launch::tests::trust::a", "a_second_gasho_daemon_ends", "limits::a", "src/lib.rs - wasm (line 1)"]) assert.equal(threads(name), 16, name);
});

test("1. on Windows, every test runs, four at once", () => {
  assert.deepEqual(commands("windows"), ["cargo nextest run --workspace --locked --no-fail-fast"]);
  assert.match(fs.readFileSync(path.join(ROOT, ".config/nextest.toml"), "utf8"), /^test-threads = 4$/m);
});

test("run-tests.ts has Node.js 24 before it, in each job that runs it", () => {
  for (const name of ["check", "darwin", "windows"]) {
    const all = steps(job(CI, name));
    const node = all.findIndex((s) => value(s, "uses", 8)?.startsWith("actions/setup-node"));
    const tests = all.findIndex((s) => /run-tests\.ts|matrix\.run/.test(value(s, "run", 8) ?? ""));
    assert.ok(node >= 0 && tests > node, name);
    assert.equal(value(all[node], "node-version", 10), "24");
  }
});
