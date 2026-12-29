// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The check that wasm-host/wit is Gasho.Plugins' wit/ (check-wit.ts), on folders made here.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { compare, OURS, ofRepo, type Pull, REPO, witDiff, Wits } from "./check-wit.ts";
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

/** A repository with a branch for each of `branches`, holding its files, and the pull requests of GitHub. */
function repository(branches: Record<string, Record<string, string>>, pulls: Pull[]): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "wit-repo-"));
  const git = (...args: string[]) =>
    execFileSync("git", ["-C", dir, "-c", "user.name=t", "-c", "user.email=t@example.com", ...args], { stdio: "pipe" });
  git("init", "--quiet");
  for (const [branch, files] of Object.entries(branches)) {
    git("checkout", "--quiet", "--orphan", branch);
    git("rm", "-rq", "--cached", "--ignore-unmatch", ".");
    fs.rmSync(path.join(dir, "wit"), { recursive: true, force: true });
    fs.cpSync(tree(files), dir, { recursive: true });
    git("add", "-A");
    git("commit", "--quiet", "-m", branch);
  }
  for (const p of pulls) git("update-ref", `refs/pull/${p.number}/head`, `refs/heads/${p.head.ref}`);
  // Merged, and its branch removed, after the pull requests were listed.
  git("branch", "-D", "feat/2-none");
  return dir;
}

const pull = (number: number, ref: string, repo: string | null = REPO): Pull => ({
  number,
  head: { ref, repo: repo === null ? null : { full_name: repo } },
});

// 4rtofl/Gasho.Daemon#474, 8: the same as main's or as that of an open pull request passes; the same as none fails.
test("the copy is main's wit/, or that of an open pull request", async () => {
  const pulls = [pull(8, "feat/2-none"), pull(9, "feat/1-new")];
  const url = repository(
    {
      main: { "wit/host.wit": "main", README: "a" },
      "feat/2-none": { README: "b" },
      "feat/1-new": { "wit/host.wit": "new", README: "a" },
    },
    pulls,
  );
  const of = async (host: string, open: Pull[]) => {
    const wits = new Wits(url);
    try {
      return await compare(tree({ "host.wit": host }), wits, "main", async () => open);
    } finally {
      wits.remove();
    }
  };
  assert.deepEqual(await of("main", []), { same: "main", problems: [] });
  assert.deepEqual(await of("new", pulls), { same: "#9, feat/1-new", problems: [] });
  assert.deepEqual(await of("new", []), { problems: ["host.wit is not the same"] });
  assert.deepEqual(await of("other", pulls), { problems: ["host.wit is not the same"] });
});

test("a pull request from a fork does not count", () => {
  const ours = pull(1, "a");
  assert.deepEqual(ofRepo([ours, pull(2, "b", "someone/Gasho.Plugins"), pull(3, "c", null)]), [ours]);
});
