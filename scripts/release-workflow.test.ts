// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tests the release runs (release.yml's job release, cargo test) are CI's: they need the tests' components that CI
// builds first (ci.yml's step "the tests' components", GASHO_WASM_PROBE and GASHO_HUB_PROBE; scripts/probes.sh), built
// the same way, or the tests of wasm_plugins.rs and of gasho-plugin-host fail in the release. So do those that Chusai
// runs on what it resolved (.github/chusai.json). node --test scripts/
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { ROOT } from "./native.ts";

const read = (rel: string) => fs.readFileSync(path.join(ROOT, rel), "utf8");

/** The lines of the job `name` of a workflow, up to the next job. */
function job(workflow: string, name: string): string[] {
  const lines = workflow.split("\n");
  const start = lines.indexOf(`  ${name}:`);
  assert.ok(start >= 0, `no job ${name}`);
  const end = lines.findIndex((l, i) => i > start && /^ {2}\S/.test(l));
  return lines.slice(start, end < 0 ? undefined : end);
}

/** The steps of a job, each as its lines (from its "- " to the next step's), without comments. */
function steps(lines: string[]): string[][] {
  const out: string[][] = [];
  for (const line of lines) {
    if (/^ {6}- /.test(line)) out.push([line]);
    else if (out.length > 0 && !/^\s*#/.test(line)) out[out.length - 1].push(line);
  }
  return out;
}

/** The lines of a step's `run: |`, without their indentation. */
function run(step: string[]): string[] {
  const at = step.findIndex((l) => /^\s*(- )?run: \|$/.test(l));
  assert.ok(at >= 0, `no run: | in ${step.join("\n")}`);
  const body: string[] = [];
  for (const line of step.slice(at + 1)) {
    if (!/^ {10}/.test(line)) break;
    body.push(line.trim());
  }
  return body;
}

/** Runs scripts/probes.sh with a cargo that builds nothing: the arguments of each cargo, and the lines it prints. */
function probes(...command: string[]): { built: string[]; places: string[] } {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "probes-"));
  try {
    const log = path.join(dir, "log");
    fs.writeFileSync(path.join(dir, "cargo"), '#!/bin/sh\necho "$*" >>"$CARGO_LOG"\necho "NOT_A_PLACE=1"\n', { mode: 0o755 });
    const out = execFileSync("sh", [path.join(ROOT, "scripts/probes.sh"), ...command], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
      // One that it does not build, left from elsewhere.
      env: { ...process.env, PATH: `${dir}:${process.env.PATH}`, CARGO_LOG: log, GASHO_HUB_PROBE_2_0: "/old.wasm" },
    });
    const lines = (text: string) => text.trimEnd().split("\n");
    return { built: lines(fs.readFileSync(log, "utf8")), places: lines(out) };
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

const COMPONENT = "name: the tests' components";
const isComponent = (step: string[]) => step.some((l) => l.trim().replace(/^- /, "") === COMPONENT);
// On the line of its run:, or on one of its own under `run: |`.
const isTest = (step: string[]) => step.some((l) => /^\s*(- )?(run: )?cargo test --workspace --locked/.test(l));

test("the release builds the tests' components, and gives them to the tests, before it runs them", () => {
  const release = steps(job(read(".github/workflows/release.yml"), "release"));
  const component = release.findIndex(isComponent);
  const tests = release.findIndex(isTest);
  assert.ok(tests >= 0, "the release runs cargo test");
  assert.ok(component >= 0, "the release has the step \"the tests' components\"");
  assert.ok(component < tests, "the tests' components are built before cargo test");

  const body = run(release[component]);
  assert.ok(body.some((l) => l.includes("--target wasm32-wasip3 --manifest-path wasm-host/probe/Cargo.toml")));
  assert.ok(body.some((l) => /^echo "GASHO_WASM_PROBE=.*" >>"\$GITHUB_ENV"$/.test(l)));
  assert.ok(body.some((l) => /^echo "GASHO_WASM_PROBE_2_0=.*" >>"\$GITHUB_ENV"$/.test(l)));
  assert.ok(body.some((l) => /^echo "GASHO_WASM_PROBE_2_1=.*" >>"\$GITHUB_ENV"$/.test(l)));
  assert.ok(body.some((l) => l.includes("--target wasm32-wasip3 --manifest-path plugin-host/probe/Cargo.toml")));
  assert.ok(body.some((l) => /^echo "GASHO_HUB_PROBE=.*" >>"\$GITHUB_ENV"$/.test(l)));
  assert.ok(body.some((l) => /^echo "GASHO_HUB_PROBE_2_1=.*" >>"\$GITHUB_ENV"$/.test(l)));
});

test("the release builds the tests' components when it runs the tests, and as CI builds them", () => {
  const release = steps(job(read(".github/workflows/release.yml"), "release"));
  const component = release.find(isComponent);
  const tests = release.find(isTest);
  assert.ok(component && tests, "the release has the step \"the tests' components\" and cargo test");
  const when = (step: string[]) => step.map((l) => l.trim().replace(/^- /, "")).find((l) => l.startsWith("if: "));
  assert.equal(when(component), "if: needs.plan.outputs.release == 'true'");
  assert.equal(when(component), when(tests));

  // CI's: the job check (its test (linux-x64)) and darwin.
  const ci = read(".github/workflows/ci.yml");
  const theirs = [...steps(job(ci, "check")), ...steps(job(ci, "darwin"))].filter(isComponent);
  assert.equal(theirs.length, 2);
  for (const step of theirs) assert.ok(step.some((l) => l.trim() === 'run: sh scripts/probes.sh >>"$GITHUB_ENV"'));

  // The release's step has the lines of the script and no other, which could have it build something else.
  const { built, places } = probes();
  const lines = component.map((l) => l.trim()).filter((l) => l !== "");
  assert.deepEqual(lines, [
    "- if: needs.plan.outputs.release == 'true'",
    COMPONENT,
    "run: |",
    ...built.map((args) => `cargo ${args}`),
    ...places.map((place) => `echo "${place.replace(ROOT, "$PWD")}" >>"$GITHUB_ENV"`),
  ]);
});

test("probes.sh prints the places of what it built alone, or gives them to the command", () => {
  const { built, places } = probes();
  assert.equal(built.length, 5);
  assert.deepEqual(
    places.map((place) => place.split("=")[0]),
    ["GASHO_WASM_PROBE", "GASHO_WASM_PROBE_2_0", "GASHO_WASM_PROBE_2_1", "GASHO_HUB_PROBE", "GASHO_HUB_PROBE_2_1"],
  );
  const given = probes("env").places;
  for (const place of places) assert.ok(given.includes(place), place);
});

test("Chusai runs the tests with their components, in the one command", () => {
  const { verify } = JSON.parse(read(".github/chusai.json")) as { verify: string[] };
  const tests = verify.filter((c) => c.includes("cargo test"));
  assert.deepEqual(tests, ["sh scripts/probes.sh cargo test --workspace --locked"]);
});
