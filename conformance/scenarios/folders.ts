// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/folders.test.ts (P in Gasho.Daemon#31's list of scenes): folders
// made from the launcher (folder.create) and repositories cloned with `gh repo clone` (repo.clone, the fake gh of
// 4rtofl/Gasho's e2e/harness), asked by the Gasho server. The original calls createFolder and cloneRepo with a gh of its
// own; here gasho-daemon is asked, and the fake gh's calls are recorded. The tests at 31 and 49 (names) are R.
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection } from "../lib/gasho.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

/** What the fake gh was run with, in the folder it ran in. */
function ghCalls(s: Scene, d: Daemon): void {
  s.fact("gh", d.calls("gh").map((c) => ({ args: c.args, cwd: c.cwd })));
}

const clone = (c: Connection, parent: string, repo: string, name?: string) => c.command({ type: "repo.clone", parent, repo, ...(name ? { name } : {}) });

scenario("folders.test.ts:69", "a folder is made inside the chosen one; what is there already, a relative or missing folder, is refused", async (s) => {
  const { d, c } = await s.connected();
  const dir = path.join(d.dir, "chosen");
  fs.mkdirSync(dir);
  await c.command({ type: "folder.create", parent: dir, name: "ws" });
  // A trailing slash on the chosen folder is fine.
  await c.command({ type: "folder.create", parent: `${dir}/ws/`, name: "inner" });
  await c.command({ type: "folder.create", parent: dir, name: "ws" });
  fs.writeFileSync(path.join(dir, "file"), "");
  await c.command({ type: "folder.create", parent: dir, name: "file" });
  await c.command({ type: "folder.create", parent: "relative/path", name: "x" });
  await c.command({ type: "folder.create", parent: path.join(dir, "missing"), name: "x" });
  await c.command({ type: "folder.create", parent: dir, name: "a/b" });
  s.fact("folders", { chosen: fs.readdirSync(dir).sort(), ws: fs.readdirSync(path.join(dir, "ws")).sort() });
});

scenario("folders.test.ts:90", "gh repo clone runs in the chosen folder with the folder named, and without prompts", async (s) => {
  const { d, c } = await s.connected();
  d.fake("gh", { answers: [{ args: ["repo", "clone"], stdout: "" }] });
  const parent = path.join(d.dir, "repos");
  fs.mkdirSync(parent);
  await clone(c, parent, "cli/cli");
  await clone(c, parent, "https://github.com/cli/cli.git", "gh-cli");
  ghCalls(s, d);
});

scenario("folders.test.ts:113", "a clone into a folder that is there already, or that runs already, does not start gh", async (s) => {
  const { d, c } = await s.connected();
  d.fake("gh", { answers: [{ args: ["repo", "clone"], delayMs: 500 }] });
  const dir = path.join(d.dir, "repos");
  fs.mkdirSync(path.join(dir, "taken"), { recursive: true });
  await clone(c, dir, "o/taken");
  // Asked twice at once (a double tap): the second is refused while the first runs.
  const first = clone(c, dir, "o/twice");
  await s.settle(100);
  await clone(c, dir, "o/twice");
  await first;
  await clone(c, dir, "o/x", "../escape");
  await clone(c, dir, "--upload-pack=touch /tmp/x");
  ghCalls(s, d);
});

scenario("folders.test.ts:131", "gh's failures are put in words: not found, not logged in, no gh", async (s) => {
  // The original also stops a clone that takes longer than its time limit (300 ms there, minutes in gasho-daemon).
  const { d, c } = await s.connected();
  const dir = path.join(d.dir, "repos");
  fs.mkdirSync(dir);
  d.fake("gh", {
    answers: [
      { args: ["repo", "clone", "o/nope"], stderr: "GraphQL: Could not resolve to a Repository with the name 'o/nope'. (repository)\n", exitCode: 1 },
      { args: ["repo", "clone", "o/r"], stderr: "To get started with GitHub CLI, please run:  gh auth login\n", exitCode: 4 },
      { args: ["repo", "clone", "o/ssh"], stderr: "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.\n", exitCode: 1 },
      { args: ["repo", "clone", "o/odd"], stderr: "Cloning into 'odd'...\nfatal: something odd\n", exitCode: 128 },
    ],
  });
  for (const repo of ["o/nope", "o/r", "o/ssh", "o/odd"]) await clone(c, dir, repo);
  ghCalls(s, d);
  // No gh at all.
  const { d: without, c: c2 } = await s.connected({ env: { GASHO_GH_BIN: path.join(d.dir, "no-gh") } });
  fs.mkdirSync(path.join(without.dir, "repos"));
  await clone(c2, path.join(without.dir, "repos"), "o/r");
});
