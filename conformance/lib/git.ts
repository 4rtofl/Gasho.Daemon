// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Git repositories for the scenarios, made the same way every run: no user's configuration, and fixed names and times
// for the commits, so that their SHAs are the same (they are recorded as they are).
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

const ENV = {
  PATH: process.env.PATH ?? "/usr/bin:/bin",
  HOME: "/nonexistent",
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_NOSYSTEM: "1",
  GIT_AUTHOR_NAME: "Ama",
  GIT_AUTHOR_EMAIL: "a@example.com",
  GIT_COMMITTER_NAME: "Ama",
  GIT_COMMITTER_EMAIL: "a@example.com",
  GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z",
  GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z",
};

export const git = (cwd: string, ...args: string[]) => execFileSync("git", args, { cwd, env: ENV, stdio: "pipe" }).toString().trim();

/** Writes a file named after `msg` and commits everything, giving the commit's SHA. */
export function commit(cwd: string, msg: string): string {
  fs.writeFileSync(path.join(cwd, `${msg.replace(/\W/g, "-")}.txt`), msg);
  git(cwd, "add", "-A");
  git(cwd, "commit", "-q", "-m", msg);
  return git(cwd, "rev-parse", "HEAD");
}

/**
 * The repository of worktrees.test.ts, in `dir`: pushed to a bare remote, with two worktrees beside it: "done"
 * (pushed) and "wip".
 */
export function worktreeRepo(dir: string) {
  fs.mkdirSync(dir, { recursive: true });
  const remote = path.join(dir, "remote.git");
  const repo = path.join(dir, "repo");
  git(dir, "init", "-q", "--bare", "-b", "main", remote);
  git(dir, "init", "-q", "-b", "main", repo);
  commit(repo, "first");
  git(repo, "remote", "add", "origin", remote);
  git(repo, "push", "-q", "-u", "origin", "main");
  const done = path.join(dir, "repo-done");
  const wip = path.join(dir, "repo-wip");
  git(repo, "worktree", "add", "-q", "-b", "feat/done", done);
  commit(done, "done work");
  git(done, "push", "-q", "origin", "feat/done");
  git(repo, "worktree", "add", "-q", "-b", "feat/wip", wip);
  const branches = () => git(repo, "branch", "--format=%(refname:short)").split("\n").sort();
  return { dir, repo, remote, done, wip, branches };
}
