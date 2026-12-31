// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/worktrees.test.ts (P in Gasho.Daemon#31's list of scenes): removing a
// worktree (worktree.remove from the Gasho server, `gasho-daemon worktree remove`), in real git repositories.
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { commit, git, worktreeRepo } from "../lib/git.ts";
import type { Connection } from "../lib/gasho.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

/** Started from Gasho in `cwd` (trusted), its id. */
async function launched(s: Scene, c: Connection, cwd: string, name: string): Promise<string> {
  const r = (await c.command({ type: "session.launch", cwd, name, trust: true }, 60_000)) as { result: { ok: boolean; sessionId: string } };
  if (!r.result.ok) throw new Error(`the launch of ${name} failed`);
  await s.settle(1500);
  return r.result.sessionId;
}

scenario("worktrees.test.ts:39", "only a worktree that git lists, other than the main one, may be removed", async (s) => {
  const { d } = await s.connected();
  const t = worktreeRepo(path.join(d.dir, "git"));
  fs.mkdirSync(path.join(t.done, "sub"));
  const plain = path.join(t.dir, "plain");
  fs.mkdirSync(plain);
  // Another repository's clone is its own main worktree.
  const other = path.join(t.dir, "other");
  git(t.dir, "clone", "-q", t.remote, other);
  for (const p of [t.repo, path.join(t.done, "sub"), plain, path.join(t.dir, "nothing"), other]) {
    await s.cli(d, ["worktree", "remove", p]);
  }
  s.fact("branches", t.branches());
});

scenario("worktrees.test.ts:60", "a pushed worktree is removed with its branch", async (s) => {
  const { d, c } = await s.connected();
  const t = worktreeRepo(path.join(d.dir, "git"));
  await c.command({ type: "worktree.remove", path: t.done, branch: "feat/done" });
  s.fact("the worktree is there", fs.existsSync(t.done));
  s.fact("branches", t.branches());
  s.fact("worktrees", git(t.repo, "worktree", "list", "--porcelain").split("\n").filter((l) => l.startsWith("worktree ")));
});

scenario("worktrees.test.ts:75", "without deleteBranch the branch stays", async (s) => {
  const { d, c } = await s.connected();
  const t = worktreeRepo(path.join(d.dir, "git"));
  await c.command({ type: "worktree.remove", path: t.done });
  s.fact("the worktree is there", fs.existsSync(t.done));
  s.fact("branches", t.branches());
});

scenario("worktrees.test.ts:88", "uncommitted changes and unpushed commits are counted, and git refuses them without force", async (s) => {
  const { d, c } = await s.connected();
  const t = worktreeRepo(path.join(d.dir, "git"));
  commit(t.wip, "local one");
  commit(t.wip, "local two");
  fs.writeFileSync(path.join(t.wip, "first.txt"), "changed");
  fs.writeFileSync(path.join(t.wip, "new.txt"), "untracked");
  // Ignored files are not changes that would be lost.
  fs.writeFileSync(path.join(t.wip, ".gitignore"), "build/\n");
  fs.mkdirSync(path.join(t.wip, "build"));
  fs.writeFileSync(path.join(t.wip, "build", "out.js"), "x");
  await c.command({ type: "worktree.remove", path: t.wip, branch: "feat/wip" });
  s.fact("the worktree is there", fs.existsSync(t.wip));
  // force removes it with the changes, and -D deletes the branch git sees as not merged.
  await c.command({ type: "worktree.remove", path: t.wip, branch: "feat/wip", force: true });
  s.fact("the worktree is there after force", fs.existsSync(t.wip));
  s.fact("branches", t.branches());
});

scenario("worktrees.test.ts:116", "commits given as pushed (a pull request merged by squashing, its branch deleted) count as pushed", async (s) => {
  const { d, c } = await s.connected();
  const t = worktreeRepo(path.join(d.dir, "git"));
  const first = commit(t.wip, "pr one");
  const head = commit(t.wip, "pr two");
  await c.command({ type: "worktree.remove", path: t.wip });
  await c.command({ type: "worktree.remove", path: t.wip, pushed: [first] });
  // A SHA this clone does not have, or that is no SHA, is ignored.
  await c.command({ type: "worktree.remove", path: t.wip, pushed: ["f".repeat(40), "--all"] });
  // A commit after the pull request's head is still not pushed.
  commit(t.wip, "after merge");
  await c.command({ type: "worktree.remove", path: t.wip, pushed: [head] });
  git(t.wip, "reset", "-q", "--hard", head);
  // The head of the pull request, and those before it; abbreviated SHAs too.
  await c.command({ type: "worktree.remove", path: t.wip, pushed: [head.slice(0, 10)] });
  s.fact("the worktree is there", fs.existsSync(t.wip));
});

scenario("worktrees.test.ts:136", "a branch that cannot be deleted leaves a warning, with the worktree gone", async (s) => {
  const { d, c } = await s.connected();
  const t = worktreeRepo(path.join(d.dir, "git"));
  // git keeps a branch checked out in another worktree. The original asks to delete main; through worktree.remove, a
  // branch the worktree has not checked out is refused first (worktrees.test.ts:206), so feat/done is also checked out
  // in a second worktree (git worktree add -f).
  git(t.repo, "worktree", "add", "-q", "-f", path.join(t.dir, "repo-done-2"), "feat/done");
  await c.command({ type: "worktree.remove", path: t.done, branch: "feat/done" });
  s.fact("the worktree is there", fs.existsSync(t.done));
  s.fact("branches", t.branches());
});

scenario("worktrees.test.ts:241", "with force, gasho-daemon removes a worktree with changes", async (s) => {
  const { d, c } = await s.connected();
  const t = worktreeRepo(path.join(d.dir, "git"));
  commit(t.wip, "local");
  fs.writeFileSync(path.join(t.wip, "new.txt"), "x");
  await c.command({ type: "worktree.remove", path: t.wip, branch: "feat/wip", force: true });
  s.fact("the worktree is there", fs.existsSync(t.wip));
  s.fact("branches", t.branches());
});

scenario("worktrees.test.ts:188", "gasho-daemon ends the sessions in the worktree, those outside Gasho first, then removes it and its branch", async (s) => {
  const { d, c } = await s.connected();
  d.claude({});
  const t = worktreeRepo(path.join(d.dir, "git"));
  fs.mkdirSync(path.join(t.done, "sub"));
  await launched(s, c, t.done, "mine");
  await launched(s, c, path.join(t.done, "sub"), "mine-sub");
  await launched(s, c, t.wip, "elsewhere");
  // One opened outside Gasho (its process ends on SIGTERM).
  const orca = spawn("sleep", ["3600"], { stdio: "ignore" });
  d.agent({ sessionId: "orca", cwd: t.done, pid: orca.pid });
  s.pid(orca.pid, "orca");
  await c.next((m) => m.type === "sessions" && JSON.stringify(m).includes('"orca"'), 20_000);
  await c.command({ type: "worktree.remove", path: t.done, branch: "feat/done" }, 180_000);
  await s.settle(1500);
  s.fact("the worktree is there", fs.existsSync(t.done));
  s.fact("branches", t.branches());
  orca.kill("SIGKILL");
}, { timeout: 300_000 });

scenario("worktrees.test.ts:206", "gasho-daemon refuses changes before ending anything, a branch the worktree has not checked out, and stops at a session that does not end", async (s) => {
  const { d, c } = await s.connected();
  d.claude({});
  const t = worktreeRepo(path.join(d.dir, "git"));
  await launched(s, c, t.wip, "mine");
  // One opened outside Gasho that does not end on SIGTERM (the folder in its arguments, for the clean-up).
  const orca = spawn("sh", ["-c", 'trap "" TERM; while :; do sleep 1; done', d.dir], { stdio: "ignore" });
  d.agent({ sessionId: "orca", cwd: t.wip, pid: orca.pid });
  s.pid(orca.pid, "orca");
  await c.next((m) => m.type === "sessions" && JSON.stringify(m).includes('"orca"'), 20_000);
  const head = commit(t.wip, "pr");
  fs.writeFileSync(path.join(t.wip, "new.txt"), "x");
  await c.command({ type: "worktree.remove", path: t.wip }, 180_000);
  fs.rmSync(path.join(t.wip, "new.txt"));
  await c.command({ type: "worktree.remove", path: t.wip, branch: "main" }, 180_000);
  await c.command({ type: "worktree.remove", path: t.repo }, 180_000);
  await c.command({ type: "worktree.remove", path: t.wip, pushed: [head] }, 180_000);
  s.fact("the worktree is there", fs.existsSync(t.wip));
  orca.kill("SIGKILL");
  await s.settle(2500);
  await c.command({ type: "worktree.remove", path: t.wip, pushed: [head] }, 180_000);
  await s.settle(1500);
  s.fact("the worktree is there at the end", fs.existsSync(t.wip));
  // Without `branch`, the branch stays.
  s.fact("branches", t.branches());
}, { timeout: 300_000 });

scenario("worktrees.test.ts:255", "through the control socket, worktree remove is the screen's removal and session remove takes away one whose folder is gone", async (s) => {
  const { d, c } = await s.connected();
  d.claude({});
  const t = worktreeRepo(path.join(d.dir, "git"));
  await launched(s, c, t.wip, "wip-impl");
  const orca = spawn("sleep", ["3600"], { stdio: "ignore" });
  d.agent({ sessionId: "orca", cwd: t.wip, pid: orca.pid, name: "orca-review" });
  s.pid(orca.pid, "orca");
  await c.next((m) => m.type === "sessions" && JSON.stringify(m).includes('"orca"'), 20_000);
  fs.writeFileSync(path.join(t.wip, "new.txt"), "x");
  await s.cli(d, ["worktree", "remove", t.wip]);
  fs.rmSync(path.join(t.wip, "new.txt"));
  await s.cli(d, ["worktree", "remove", t.wip]);
  s.fact("the worktree is there", fs.existsSync(t.wip));
  // The branch stays, as from the screen.
  s.fact("branches", t.branches());
  // A worktree removed with git: its session stays, and the list says its folder is gone.
  await launched(s, c, t.done, "done-impl");
  git(t.repo, "worktree", "remove", t.done);
  await s.settle(2500);
  await s.cli(d, ["worktree", "remove", t.done]);
  await s.cli(d, ["session", "list", "--json"]);
  await s.cli(d, ["session", "remove", "done-impl"]);
  await s.settle(1500);
  orca.kill("SIGKILL");
}, { timeout: 300_000 });
