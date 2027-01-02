// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// When a pull request's CI leaves out the builds and the tests (light.ts), and what ci.yml then runs
// (4rtofl/Gasho.Epic#2221). The judgement is run on repositories made here, by the lines ci.yml runs it with; ci.yml is
// run on paper: which jobs and steps run, on what runner and under what name. node --test scripts/
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test, type TestContext } from "node:test";
import { judge, LIGHT, light } from "./light.ts";
import { ROOT, SOURCES } from "./native.ts";
import { COPIED } from "./next-release.ts";
import { SOURCES as RELEASED } from "./release.ts";
import { type Context, fill, job, jobNames, runs, steps, value } from "./workflow.ts";

const CI = fs.readFileSync(path.join(ROOT, ".github/workflows/ci.yml"), "utf8");
const JUDGE = fs.readFileSync(path.join(ROOT, "scripts/light.ts"), "utf8");

// ---- The judgement ----

/** What main has before the pull request. */
const BEFORE: Record<string, string> = {
  "README.md": "readme\n",
  "docs/install.md": "how to install, in enough words that git takes a moved file for the same one\n",
  "infra/install/src/install.ts": "worker\n",
  "daemon/src/main.rs": "fn main() {} // in enough words that git takes a moved file for the same one\n",
  "scripts/light.ts": JUDGE,
};

interface Change {
  /** Files of the pull request: their text, or null for one it deletes. */
  write?: Record<string, string | null>;
  move?: [from: string, to: string];
  /** Files of main (before), besides BEFORE. */
  main?: Record<string, string | null>;
  /** What is checked out, instead of the merge commit. */
  at?: string;
  depth?: number;
  headSha?: string;
}

/** Runs ci.yml's judgement at the merge commit of a pull request, checked out as actions/checkout does, and gives what
 * the step has for an output, and how it ended. */
function judged(t: TestContext, c: Change): { light: boolean; status: number | null; log: string } {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "light-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const origin = path.join(dir, "origin");
  fs.mkdirSync(origin);
  const gitEnv = { ...process.env, GIT_CONFIG_GLOBAL: os.devNull, GIT_CONFIG_NOSYSTEM: "1" };
  const git = (cwd: string, ...args: string[]) =>
    execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "protocol.file.allow=always", ...args], { cwd, encoding: "utf8", env: gitEnv, stdio: ["ignore", "pipe", "pipe"] }).trim();
  const write = (files: Record<string, string | null>) => {
    for (const [file, text] of Object.entries(files)) {
      const full = path.join(origin, file);
      fs.mkdirSync(path.dirname(full), { recursive: true });
      if (text === null) fs.rmSync(full, { force: true });
      else fs.writeFileSync(full, text);
    }
    git(origin, "add", "-A");
  };
  git(origin, "init", "-q", "-b", "main");
  write({ ...BEFORE, ...c.main });
  git(origin, "commit", "-q", "-m", "main");
  git(origin, "checkout", "-q", "-b", "pr");
  if (c.move) {
    fs.mkdirSync(path.dirname(path.join(origin, c.move[1])), { recursive: true });
    git(origin, "mv", ...c.move);
  }
  write(c.write ?? {});
  git(origin, "commit", "-q", "--allow-empty", "-m", "pr");
  const head = git(origin, "rev-parse", "HEAD");
  // main went on after the pull request branched: what it changed is not the pull request's.
  git(origin, "checkout", "-q", "main");
  write({ "terminal-host/src/later.rs": "later\n" });
  git(origin, "commit", "-q", "-m", "later");
  git(origin, "merge", "-q", "--no-ff", "-m", "merge", "pr");

  const work = path.join(dir, "work");
  git(dir, "clone", "-q", "--depth", String(c.depth ?? 2), "--branch", c.at ?? "main", `file://${origin}`, work);
  const output = path.join(dir, "output");
  fs.writeFileSync(output, "");
  const step = steps(job(CI, "changes")).find((s) => value(s, "id", 8) === "light");
  assert.ok(step, "ci.yml's job changes has the step light");
  const ran = spawnSync("bash", ["-e", "-c", value(step, "run", 8) ?? ""], {
    cwd: work,
    encoding: "utf8",
    env: { ...gitEnv, HEAD_SHA: c.headSha ?? head, RUNNER_TEMP: dir, GITHUB_OUTPUT: output, GITHUB_STEP_SUMMARY: path.join(dir, "summary") },
  });
  const text = fs.readFileSync(output, "utf8");
  assert.ok(text === "" || text === "light=true\n", text);
  return { light: text !== "", status: ran.status, log: `${ran.stdout}${ran.stderr}` };
}

/** Each way into the list, by a file under it. */
const LISTED = [
  "README.md",
  "AGENTS.md",
  "CLAUDE.md",
  "CONTRIBUTING.md",
  "REUSE.toml",
  "docs/install.md",
  "docs/new/picture.png",
  "infra/install/src/install.ts",
  "infra/install/package-lock.json",
  "LICENSES/MPL-2.0.txt",
  ".github/ISSUE_TEMPLATE/config.yml",
  ".github/chusai.json",
  ".github/workflows/chusai.yml",
  ".github/workflows/release.yml",
  ".github/workflows/sub-pr-auto-merge.yml",
];

/** What looks like the list, and is not in it. */
const NOT_LISTED = [
  ".github/workflows/ci.yml",
  ".github/workflows/build.yml",
  ".github/workflows/new.yml",
  ".gitignore",
  "Cargo.lock",
  "Cargo.toml",
  "LICENSE",
  "claude-plugin/skills/launch-gasho-session/SKILL.md",
  "daemon/src/main.rs",
  "daemon/docs/install.md",
  "docs",
  "docs-of/x.md",
  "infra/other/src/index.ts",
  "protocol/README.md",
  "readme.md",
  "rust-toolchain.toml",
  "scripts/install.sh",
  "scripts/light.ts",
  "scripts/README.md",
  "wasm-host/README.md",
];

test("1. only files of the list changed: light", (t) => {
  assert.equal(judged(t, { write: Object.fromEntries(LISTED.map((f) => [f, "changed\n"])) }).light, true);
  for (const file of LISTED) assert.equal(light(file), true, file);
  // Every entry has a file here.
  for (const entry of LIGHT) assert.ok(LISTED.some((f) => f === entry || (entry.endsWith("/") && f.startsWith(entry))), entry);
  // Taken away, and moved within the list.
  assert.equal(judged(t, { write: { "docs/install.md": null } }).light, true);
  assert.equal(judged(t, { move: ["docs/install.md", "infra/install/install.md"] }).light, true);
});

test("2. a file that is not in the list changed, added, deleted or moved into the list: everything", (t) => {
  for (const file of NOT_LISTED) assert.equal(light(file), false, file);
  const readme = { "README.md": "changed\n" };
  for (const change of [
    { write: { ...readme, "daemon/src/main.rs": "changed\n" } },
    { write: { ...readme, "daemon/src/new.rs": "new\n" } },
    { write: { ...readme, "daemon/src/main.rs": null } },
    { move: ["daemon/src/main.rs", "docs/main.rs"] as [string, string] },
    { move: ["docs/install.md", "daemon/src/install.md"] as [string, string] },
  ]) {
    const { light, status, log } = judged(t, change);
    assert.equal(light, false, JSON.stringify(change));
    assert.equal(status, 0);
    assert.match(log, /daemon\/src\//);
  }
});

test("3. what changed cannot be told: everything", (t) => {
  const docs = { write: { "docs/install.md": "changed\n" } };
  assert.equal(judged(t, docs).light, true);
  // Not a merge commit: the head of the pull request itself.
  assert.equal(judged(t, { ...docs, at: "pr" }).light, false);
  // A merge commit of another head.
  assert.equal(judged(t, { ...docs, headSha: "0".repeat(40) }).light, false);
  assert.equal(judged(t, { ...docs, headSha: "" }).light, false);
  // The parents are not there to compare with.
  assert.equal(judged(t, { ...docs, depth: 1 }).light, false);
  // Nothing changed.
  assert.equal(judged(t, {}).light, false);
  // What git says, cut short.
  assert.equal(judge("docs/install.md\0").light, true);
  for (const names of ["", "docs/install.md", "docs/install.md\0docs/a", "docs/install.md\0\0", "\0"]) assert.equal(judge(names).light, false, JSON.stringify(names));
});

test("main's judgement is the one that counts, and without one, or with one that fails, everything", (t) => {
  const always = 'import fs from "node:fs"; fs.appendFileSync(process.env.GITHUB_OUTPUT!, "light=true\\n");\n';
  const docs = { "docs/install.md": "changed\n" };
  // A pull request that rewrites it is judged by main's, which does not have it in its list.
  assert.equal(judged(t, { write: { ...docs, "scripts/light.ts": always } }).light, false);
  assert.equal(judged(t, { write: docs, main: { "scripts/light.ts": always } }).light, true);
  // main has none yet.
  const none = judged(t, { write: { ...docs, "scripts/light.ts": always }, main: { "scripts/light.ts": null } });
  assert.deepEqual([none.light, none.status], [false, 0]);
  // main's fails: the step does too.
  const failing = judged(t, { write: docs, main: { "scripts/light.ts": "process.exit(3);\n" } });
  assert.deepEqual([failing.light, failing.status], [false, 3]);
});

// The list is right only while nothing the left out jobs build or run reads its files.
test("the programs, the release and the Rust sources do not read a file of the list", () => {
  for (const source of [...SOURCES, ...RELEASED, ...COPIED]) {
    assert.equal(light(source), false, source);
    for (const entry of LIGHT) assert.ok(!entry.startsWith(`${source}/`), `${entry} is in ${source}`);
  }
  const rust = execFileSync("git", ["ls-files", "-z", "*.rs"], { cwd: ROOT, encoding: "utf8" }).split("\0").filter(Boolean);
  let included = 0;
  for (const file of rust) {
    for (const [, name] of fs.readFileSync(path.join(ROOT, file), "utf8").matchAll(/\binclude(?:_str|_bytes)?!\(\s*"([^"]+)"/g)) {
      included++;
      const read = path.posix.join(path.posix.dirname(file), name);
      assert.equal(light(read), false, `${file} includes ${read}`);
    }
  }
  assert.ok(included > 0, "no include_str! found");
});

// ---- ci.yml ----

interface Run {
  event?: string;
  draft?: boolean;
  /** The branch the pull request goes into. */
  base?: string;
  /** The judgement: how the job changes ended, and its output. */
  changes?: { result: string; light: string };
}
interface Ran {
  check: string;
  runner: string;
  steps: string[];
}

/** What of ci.yml runs: for each job that is not skipped (each of check's two), its check's name, its runner and its
 * steps, if every step that runs succeeds. */
function simulate({ event = "pull_request", draft = false, base = "main", changes = { result: "success", light: "" } }: Run): Record<string, Ran> {
  const ran: Record<string, Ran> = {};
  const results: Record<string, string> = {};
  const values: Record<string, unknown> = { "github.event_name": event, "github.ref": event === "pull_request" ? "refs/pull/1/merge" : "refs/heads/main" };
  if (event === "pull_request") Object.assign(values, { "github.event.pull_request.draft": draft, "github.base_ref": base });
  for (const name of jobNames(CI)) {
    const lines = job(CI, name);
    const needs = (value(lines, "needs", 4) ?? "").replace(/[[\]\s]/g, "").split(",").filter(Boolean);
    const context: Context = { values: { ...values }, failed: needs.some((n) => results[n] !== "success") };
    for (const n of needs) {
      assert.ok(n in results, `${name} needs ${n}, which is before it`);
      context.values[`needs.${n}.result`] = results[n];
    }
    if (needs.includes("changes")) context.values["needs.changes.outputs.light"] = changes.light;
    // A job that is skipped has no output.
    if (results.changes === "skipped") context.values["needs.changes.outputs.light"] = "";
    results[name] = "skipped";
    if (!runs(value(lines, "if", 4), context)) continue;
    results[name] = name === "changes" ? changes.result : "success";
    for (const command of name === "check" ? ["clippy", "test"] : [""]) {
      const own: Context = { values: { ...context.values, "matrix.command": command } };
      const PR = value(lines, "PR", 6);
      if (PR) own.values["env.PR"] = fill(PR, own);
      const done: string[] = [];
      for (const step of steps(lines)) {
        const id = value(step, "id", 8);
        const does = runs(value(step, "if", 8), own);
        if (id) own.values[`steps.${id}.outcome`] = does ? "success" : "skipped";
        if (does) done.push((value(step, "name", 8) ?? value(step, "run", 8) ?? value(step, "uses", 8) ?? "").replace("${{ matrix.run }}", command));
      }
      const check = fill(value(lines, "name", 4) ?? name, own);
      ran[command || name] = { check, runner: fill(value(lines, "runs-on", 4) ?? "", own), steps: done };
    }
  }
  return ran;
}

const LIGHT_RUN = { result: "success", light: "true" };
/** The checks main's ruleset requires of ci.yml, by the job. */
const REQUIRED = { fmt: "fmt", clippy: "clippy (linux-x64)", test: "test (linux-x64)", darwin: "darwin-arm64", protocol: "protocol" };
/** The jobs (check's two apart) that leave everything out. */
const HEAVY = ["clippy", "test", "log", "darwin", "windows", "native", "package", "tarball", "install"];
const ALWAYS = ["fmt", "install-worker", "protocol"];
const checks = (ran: Record<string, Ran>) => Object.fromEntries(Object.keys(REQUIRED).map((j) => [j, ran[j]?.check]));

/** Every step of the heavy jobs, whatever the run: in a pull request, no step is left out. */
function everything(run: Run): void {
  const ran = simulate(run);
  assert.deepEqual(checks(ran), REQUIRED);
  assert.equal(ran.darwin.runner, "macos-15");
  for (const name of HEAVY) assert.ok(name in ran, name);
  for (const name of ["log", "darwin", "windows", "native", "package", "tarball", "install"]) assert.equal(ran[name].steps.length, steps(job(CI, name)).length, name);
  assert.ok(ran.clippy.steps.includes("clippy"));
  assert.ok(ran.test.steps.includes("the tests' components") && ran.test.steps.includes("test"));
}

test("4. the judgement fails, is cancelled or says nothing: everything runs, and no required check is skipped", () => {
  everything({});
  for (const result of ["failure", "cancelled", "skipped"]) everything({ changes: { result, light: "" } });
  for (const light of ["false", "1", "error"]) everything({ changes: { result: "success", light } });
  // The output is the judgement's alone when it ended well, and nothing hides that it failed.
  const lines = job(CI, "changes");
  const output = value(lines, "light", 6) ?? "";
  const of = (outcome: string, light: string) => fill(output, { values: { "steps.light.outcome": outcome, "steps.light.outputs.light": light } });
  assert.deepEqual([of("success", "true"), of("failure", "true"), of("success", ""), of("skipped", "")], ["true", "", "", ""]);
  assert.ok(!lines.some((l) => l.includes("continue-on-error")));
  // Every job after it says for itself when it runs: without a status function, GitHub skips it after a failure.
  for (const name of jobNames(CI).filter((n) => value(job(CI, n), "needs", 4))) assert.match(value(job(CI, name), "if", 4) ?? "", /!cancelled\(\)/, name);
});

test("5. on main and started by hand, everything runs, whatever the judgement would be", () => {
  const before = { clippy: 3, test: 5, darwin: 6 };
  for (const event of ["push", "workflow_dispatch"]) {
    const ran = simulate({ event });
    assert.ok(!("changes" in ran), "nothing is judged");
    assert.deepEqual(checks(ran), REQUIRED);
    assert.equal(ran.darwin.runner, "macos-15");
    for (const name of [...HEAVY, ...ALWAYS]) assert.ok(name in ran, name);
    // As before the judgement: of macOS, the lints and the tests alone.
    assert.deepEqual(ran.darwin.steps.slice(2), ["clippy", "the tests' components", "actions/setup-node@v4", "test"]);
    for (const [name, count] of Object.entries(before)) assert.equal(ran[name].steps.length, count, name);
  }
  // The judgement is of a pull request's merge commit, with its parent, by main's script.
  const lines = job(CI, "changes");
  assert.equal(value(lines, "fetch-depth", 10), "2");
  assert.ok(lines.some((l) => l.includes("git show HEAD^1:scripts/light.ts")));
  assert.equal(value(lines, "HEAD_SHA", 10), "${{ github.event.pull_request.head.sha }}");
});

// The judgement of a stacked pull request is of what it adds to the one below. Were that one's branch replaced by main as
// its base, before the one below is merged, the checks would stay (GitHub runs CI again for a push, not for a new base)
// for what nothing built.
test("a pull request into another branch than main is not judged, and everything runs", () => {
  for (const base of ["feat/1-below", "main-2", "release/main"]) {
    assert.ok(!("changes" in simulate({ base, changes: LIGHT_RUN })), base);
    everything({ base, changes: LIGHT_RUN });
  }
  assert.ok("changes" in simulate({ base: "main", changes: LIGHT_RUN }));
});

test("6. light: every required check is there, under its name, and leaves out the builds and the tests", () => {
  const ran = simulate({ changes: LIGHT_RUN });
  assert.deepEqual(checks(ran), REQUIRED);
  assert.deepEqual(ran.clippy.steps, []);
  assert.deepEqual(ran.darwin.steps, []);
  // Not required, and they wait for each other's files, if for any: skipped as jobs.
  for (const name of ["log", "windows", "native", "package", "tarball", "install"]) assert.ok(!(name in ran), name);
  // No paths of on: would take the checks away from a pull request.
  assert.doesNotMatch(CI, /^ +paths(-ignore)?:/m);
  // A draft still has no check darwin-arm64, so that it does not merge without macOS's.
  for (const changes of [LIGHT_RUN, { result: "success", light: "" }, { result: "failure", light: "" }]) {
    const draft = simulate({ draft: true, changes });
    assert.ok(!("darwin" in draft));
    assert.deepEqual(checks(draft), { ...REQUIRED, darwin: undefined });
  }
  assert.match(value(job(CI, "darwin"), "name", 4) ?? "", /^\$\{\{ .*'darwin-arm64' \}\}$/);
});

test("7. light: no runner but Linux's", () => {
  for (const draft of [false, true]) {
    for (const [name, { runner }] of Object.entries(simulate({ draft, changes: LIGHT_RUN }))) assert.equal(runner, "ubuntu-latest", name);
  }
});

test("8. light: the format, reuse lint, the Worker's tests, the protocol and scripts/*.test.ts still run", () => {
  for (const draft of [false, true]) {
    const ran = simulate({ draft, changes: LIGHT_RUN });
    for (const name of ALWAYS) assert.equal(ran[name].steps.length, steps(job(CI, name)).length, name);
    assert.ok(ran.fmt.steps.includes("pipx run reuse==6.3.0 lint"));
    assert.ok(ran["install-worker"].steps.includes("npm test"));
    assert.deepEqual(ran.test.steps, ["actions/checkout@v4", "actions/setup-node@v4", "node --test scripts/*.test.ts"]);
  }
});
