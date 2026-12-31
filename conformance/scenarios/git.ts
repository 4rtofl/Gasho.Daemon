// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/git.test.ts (P in Gasho.Daemon#31's list of scenes): the git of a
// session's folder as the Gasho server sees it: the graph of its repository (git.graph.get), the repositories inside a
// folder that is not one, and the worktree each session runs in (both in `sessions`), and the repositories registered
// from a folder (repo.register, `repos`) and offered for the launcher's folders (capabilities). The original calls
// readGitGraph, nestedRepos, worktreeOf, listWorktrees, RegisteredRepos and foldersRepos; here gasho-daemon is asked,
// in real repositories (lib/git.ts). The tests at 24, 39, 46, 74 and 234 (parsing) are R.
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection } from "../lib/gasho.ts";
import { commit, git } from "../lib/git.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

/** A session of Claude Code started outside Gasho in `cwd`, waited for in the sessions `c` is sent. */
async function sessionIn(s: Scene, d: Daemon, c: Connection, sessionId: string, cwd: string): Promise<void> {
  s.pid(d.agent({ sessionId, cwd }), sessionId);
  await c.next((m) => m.type === "sessions" && (m.sessions as { sessionId: string }[]).some((x) => x.sessionId === sessionId), 20_000);
}

const graph = (c: Connection, sessionId: string, repo?: string) => {
  const requestId = `g-${sessionId}-${repo ?? ""}`;
  c.send({ type: "git.graph.get", requestId, sessionId, ...(repo === undefined ? {} : { repo }) });
  return c.next((m) => m.type === "git.graph" && m.requestId === requestId);
};

scenario("git.test.ts:89", "the graph of a real repository: branches, upstream counts, merges and changes", async (s) => {
  const { d, c } = await s.connected();
  const remote = path.join(d.dir, "remote.git");
  const repo = path.join(d.dir, "work");
  fs.mkdirSync(repo);
  git(d.dir, "init", "-q", "--bare", "-b", "main", remote);
  git(repo, "init", "-q", "-b", "main");
  commit(repo, "first");
  git(repo, "remote", "add", "origin", remote);
  git(repo, "push", "-q", "-u", "origin", "main");
  git(repo, "switch", "-q", "-c", "feat");
  commit(repo, "feat work");
  git(repo, "switch", "-q", "main");
  commit(repo, "main work");
  git(repo, "merge", "-q", "--no-ff", "-m", "merge feat", "feat");
  fs.writeFileSync(path.join(repo, "new.txt"), "x");
  await s.session(d, c, { sessionId: "s1" });
  await graph(c, "s1");
});

scenario("git.test.ts:131", "the graph of a folder that is not a repository is refused", async (s) => {
  const { d, c } = await s.connected();
  await s.session(d, c, { sessionId: "s1" });
  await graph(c, "s1");
});

scenario("git.test.ts:140", "the repositories inside a session's folder that is not one, with their branch and GitHub repository", async (s) => {
  const { d, c } = await s.connected();
  const dir = path.join(d.dir, "work");
  for (const p of ["api", "org/web", ".hidden/secret", "node_modules/pkg", "deep/a/b"]) {
    fs.mkdirSync(path.join(dir, p), { recursive: true });
    git(path.join(dir, p), "init", "-q", "-b", p === "api" ? "main" : "dev");
  }
  git(path.join(dir, "api"), "remote", "add", "origin", "git@github.com:4rtofl/zen-api.git");
  fs.mkdirSync(path.join(dir, "notes"));
  // Two levels down at most; hidden folders and node_modules are skipped. A folder inside a repository is that
  // repository, not a workspace; a folder with no repository has none.
  await sessionIn(s, d, c, "s1", dir);
  await sessionIn(s, d, c, "s2", path.join(dir, "api"));
  await sessionIn(s, d, c, "s3", path.join(dir, "notes"));
  await s.settle(1500);
});

scenario("git.test.ts:170", "every worktree of a repository names the same repository, in sessions, registered repositories and the launcher's folders", async (s) => {
  let dir = "";
  let folders: Record<string, string> = {};
  // Made before gasho-daemon starts, in the home folder and trusted (~/.claude.json): the launcher's folders are read
  // when it starts, and none under the temporary folder is offered but those in the home folder.
  const { d, c } = await s.connected({}, (d) => {
    dir = path.join(d.home, "git");
    const main = path.join(dir, "app");
    fs.mkdirSync(path.join(main, "src"), { recursive: true });
    git(main, "init", "-q", "-b", "main");
    commit(main, "first");
    git(main, "worktree", "add", "-q", "-b", "feat/x", path.join(dir, "app-x"));
    git(main, "worktree", "add", "-q", "--detach", path.join(dir, "app-detached"));
    const bare = path.join(dir, "lib.git");
    git(dir, "clone", "-q", "--bare", main, bare);
    git(bare, "worktree", "add", "-q", path.join(dir, "lib-main"), "main");
    fs.mkdirSync(path.join(dir, "notes"));
    // A worktree whose folder was deleted without git (prunable).
    git(main, "worktree", "add", "-q", "-b", "gone", path.join(dir, "app-gone"));
    fs.rmSync(path.join(dir, "app-gone"), { recursive: true });
    // A folder that a repository and its worktrees are kept side by side in.
    const group = path.join(dir, "group");
    fs.mkdirSync(path.join(group, "docs"), { recursive: true });
    git(group, "clone", "-q", main, "web");
    git(path.join(group, "web"), "worktree", "add", "-q", "-b", "feat/y", path.join(group, "web-y"));
    folders = { "app-src": path.join(main, "src"), "app-x": path.join(dir, "app-x"), "app-detached": path.join(dir, "app-detached"), "lib-main": path.join(dir, "lib-main"), notes: path.join(dir, "notes"), group, dir };
    const projects = Object.fromEntries([main, ...Object.values(folders)].map((f) => [f, { hasTrustDialogAccepted: true }]));
    fs.writeFileSync(path.join(d.home, ".claude.json"), JSON.stringify({ projects }));
  });
  // The worktree each session runs in (a bare repository has no main worktree: the repository is its own folder).
  for (const [id, cwd] of Object.entries(folders)) if (id !== "dir") await sessionIn(s, d, c, id, cwd);
  await s.settle(1500);
  // A folder that holds one repository and its worktrees registers it; one that holds several registers none.
  await c.command({ type: "repo.register", path: path.join(dir, "app") });
  await c.command({ type: "repo.register", path: path.join(dir, "lib.git") });
  await c.command({ type: "repo.register", path: path.join(dir, "group") });
  await c.command({ type: "repo.register", path: dir });
  await s.settle(1500);
});

scenario("git.test.ts:245", "the graph of a repository a session's folder holds, and never of a folder it did not find", async (s) => {
  const { d, c } = await s.connected();
  const work = path.join(d.dir, "work");
  const app = path.join(work, "app");
  fs.mkdirSync(app, { recursive: true });
  git(app, "init", "-q", "-b", "main");
  commit(app, "first");
  fs.mkdirSync(path.join(d.dir, "other"));
  await s.session(d, c, { sessionId: "s1" });
  await graph(c, "s1", "app");
  await graph(c, "s1", "../other");
  await graph(c, "s1");
  await graph(c, "s2");
});
