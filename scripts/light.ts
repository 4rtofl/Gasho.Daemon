// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Whether a pull request changes only files that neither the programs nor CI's builds and tests read (LIGHT), so that
// its CI leaves those out (4rtofl/Gasho.Epic#2221).
//
// ci.yml's job changes runs it at the merge commit actions/checkout leaves, with the merge commit's parents there
// (fetch-depth: 2). It compares the merge commit with its first parent, main's side: what the merge changes. A file
// that is moved counts under both its names. It writes `light=true` to GITHUB_OUTPUT only when it is sure; anything
// else, a failure too, leaves the output empty, and everything runs.
//
// ci.yml runs main's copy of this file (`git show HEAD^1:scripts/light.ts`), so that a pull request that rewrites it is
// judged by the one before. So it stays in one file, and imports nothing but Node's own modules.
//
// Environment: HEAD_SHA (the pull request's head, the merge commit's second parent), GITHUB_OUTPUT, GITHUB_STEP_SUMMARY.

import { execFileSync } from "node:child_process";
import { appendFileSync } from "node:fs";

/** The files, and the folders (with a / at the end), whose change leaves the builds and the tests out. Only what was
 * looked up and found to be read by none of them goes in: not by include_str! and the like, not by a test, a build.rs
 * or a script they run (light.test.ts looks for some of it). What reads these files runs in every pull request: reuse
 * lint, infra/install's tests and scripts/*.test.ts.
 *
 * Not here, though they look like it: scripts/ (install.sh is released, and read by daemon/tests), claude-plugin/ (its
 * .md files are released), the README.md of the crates (beside what is built), and the workflows that build a pull
 * request (ci.yml, build.yml). */
export const LIGHT = [
  "AGENTS.md",
  "CLAUDE.md",
  "CONTRIBUTING.md",
  "README.md",
  "REUSE.toml",
  "LICENSES/",
  "docs/",
  "infra/install/",
  ".github/CODEOWNERS",
  ".github/ISSUE_TEMPLATE/",
  ".github/chusai.json",
  ".github/workflows/chusai.yml",
  ".github/workflows/release.yml",
  ".github/workflows/sub-pr-auto-merge.yml",
];

/** Whether a file is in the list. */
export const light = (file: string): boolean => LIGHT.some((l) => (l.endsWith("/") ? file.startsWith(l) && file !== l : file === l));

export interface Judgement {
  light: boolean;
  /** Why, in a line for the log. */
  reason: string;
  /** What changed, when light. */
  files: string[];
}

const full = (reason: string): Judgement => ({ light: false, reason, files: [] });

/** `names`: what `git diff-tree -r -z --name-only --no-renames` says of the two commits. */
export function judge(names: string): Judgement {
  if (names === "") return full("no file changed");
  const files = names.split("\0");
  if (files.pop() !== "" || files.includes("")) return full("the list of the changed files is not whole");
  const other = files.find((f) => !light(f));
  if (other !== undefined) return full(`${JSON.stringify(other)} is not in the list`);
  return { light: true, reason: "the pull request changes only files that the builds and the tests do not read", files };
}

function main(): void {
  const git = (...args: string[]) => execFileSync("git", args, { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
  const [, ...parents] = git("rev-list", "--parents", "-n", "1", "HEAD").trim().split(" ");
  const merge = parents.length === 2 && parents[1] === process.env.HEAD_SHA;
  const j = merge ? judge(git("diff-tree", "-r", "-z", "--name-only", "--no-renames", parents[0], "HEAD")) : full("not the merge commit of main and the pull request's head");
  if (!j.light) return console.log(`Everything runs: ${j.reason}`);
  const text = `The builds and the tests are left out: ${j.reason} (scripts/light.ts).`;
  console.log(text);
  if (process.env.GITHUB_STEP_SUMMARY) appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${text}\n\n${j.files.map((f) => `- \`${f}\``).join("\n")}\n`);
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, "light=true\n");
}

if (import.meta.main) main();
