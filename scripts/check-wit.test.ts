// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The check that wasm-host/wit is Gasho.Plugins' wit/ (check-wit.ts), on folders made here.
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { OURS, witDiff } from "./check-wit.ts";
import { ROOT } from "./native.ts";

function tree(files: Record<string, string>): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "wit-"));
  for (const [p, text] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(dir, p)), { recursive: true });
    fs.writeFileSync(path.join(dir, p), text);
  }
  return dir;
}

test("the same files are no difference; one changed, missing or more is", () => {
  const a = tree({ "host.wit": "a", "deps/cli/x.wit": "b" });
  assert.deepEqual(witDiff(a, tree({ "host.wit": "a", "deps/cli/x.wit": "b" })), []);
  assert.deepEqual(witDiff(a, tree({ "host.wit": "A", "deps/cli/x.wit": "b" })), ["host.wit is not the same"]);
  assert.deepEqual(witDiff(a, tree({ "host.wit": "a" })), ["deps/cli/x.wit is not in Gasho.Plugins' wit/"]);
  assert.deepEqual(witDiff(a, tree({ "host.wit": "a", "deps/cli/x.wit": "b", "ui.wit": "c" })), [`ui.wit is not in ${OURS}`]);
});

// 完了の条件 12: the check fails (CI's job wit) when the copy is not Gasho.Plugins' wit/.
test("the check fails when wasm-host/wit differs from the WIT it is compared with, and passes when it is the same", () => {
  const run = (dir: string) => spawnSync(process.execPath, [path.join(ROOT, "scripts/check-wit.ts"), dir], { encoding: "utf8" });
  const same = fs.mkdtempSync(path.join(os.tmpdir(), "wit-"));
  fs.cpSync(path.join(ROOT, OURS), same, { recursive: true });
  assert.equal(run(same).status, 0, run(same).stderr);
  fs.appendFileSync(path.join(same, "host.wit"), "\n// changed\n");
  const r = run(same);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /host\.wit is not the same/);
});
