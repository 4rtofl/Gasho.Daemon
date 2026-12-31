// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The commands of the Gasho server that the older scenarios do not send: what the daemon answers when they name what
// is not there, and what they do on sessions, folders, repositories, files and GitHub.
import fs from "node:fs";
import path from "node:path";
import type { Connection } from "../lib/gasho.ts";
import { commit, git } from "../lib/git.ts";
import { scenario } from "../lib/scenario.ts";

/** Sends each command and waits for its command.result. */
async function all(c: Connection, commands: Record<string, unknown>[]) {
  for (const m of commands) await c.command(m, 30_000);
}

scenario("hub-commands:unknown-session", "every command that names a session, a permission or a login that is not there", async (s) => {
  const { c } = await s.connected();
  s.condensed = true;
  const id = "00000000-0000-4000-8000-0000000000ff";
  await all(c, [
    { type: "session.input", sessionId: id, text: "x" },
    { type: "session.input", sessionId: id, text: "x", model: "opus", effort: "high", plan: true, fast: true, goal: true, orchestration: true },
    { type: "session.interrupt", sessionId: id },
    { type: "session.cancelInput", sessionId: id, inputId: "i" },
    { type: "session.stopTask", sessionId: id },
    { type: "session.stopTask", sessionId: id, taskId: "t" },
    { type: "session.rename", sessionId: id, name: "n" },
    { type: "session.pin", sessionId: id, pinned: true },
    { type: "session.fork", sessionId: id },
    { type: "session.handoff", sessionId: id, handoff: "h" },
    { type: "session.remove", sessionId: id },
    { type: "session.skills", sessionId: id },
    { type: "session.resume", sessionId: id },
    { type: "session.wake", sessionId: id },
    { type: "session.switchAccount", sessionId: id, account: "home" },
    { type: "session.end", sessionIds: [id] },
    { type: "session.end", sessionIds: [] },
    { type: "permission.answer", sessionId: id, permissionId: "p", decision: "allow" },
    { type: "file.write", sessionId: id, path: "/tmp/x", content: "c" },
    { type: "account.login.code", loginId: "l", code: "c" },
    { type: "account.login.cancel", loginId: "l" },
    { type: "account.logout", agent: "claude", account: "nope" },
    { type: "account.default.set", agent: "claude", account: "nope" },
    { type: "automation.set", id: "nope", enabled: true },
    { type: "automation.runs" },
    { type: "automation.runs", id: "nope", limit: 1 },
    { type: "automation.edit", id: "nope", name: "n" },
    { type: "automation.remove", id: "nope" },
    { type: "automation.run", id: "nope" },
    { type: "automation.chat", id: "nope" },
    { type: "schedule.create", sessionId: id, text: "t", sendAt: 4102444800000 },
    { type: "schedule.edit", id: "nope", sendAt: 4102444800000 },
    { type: "schedule.cancel", id: "nope" },
    { type: "screen.grant", sessionId: id, device: "d", level: "view" },
    { type: "screen.revoke", sessionId: id, device: "d" },
    { type: "worktree.remove", path: "/nonexistent" },
  ]);
  // A type nobody knows is not answered.
  c.send({ type: "nope" });
  await s.settle(1000);
  await s.settle(1500);
}, { timeout: 180_000 });

scenario("hub-commands:repos", "repositories: register, unregister, cloneable, clone, and what is wrong of each; folder.create", async (s) => {
  const { d, c } = await s.connected();
  const root = path.join(d.dir, "repos");
  fs.mkdirSync(root);
  const origin = path.join(root, "origin.git");
  git(root, "init", "-q", "--bare", "-b", "main", origin);
  const repo = path.join(root, "app");
  git(root, "init", "-q", "-b", "main", repo);
  commit(repo, "first");
  git(repo, "remote", "add", "origin", "https://github.com/acme/app.git");
  fs.mkdirSync(path.join(root, "plain"));
  d.fake("gh", {
    answers: [
      { args: ["repo", "list"], stdout: JSON.stringify([{ nameWithOwner: "acme/app", description: "d", isPrivate: true, updatedAt: "2026-01-01T00:00:00Z" }]) },
      { args: ["api"], stdout: JSON.stringify([{ full_name: "acme/app", private: true, description: "d", pushed_at: "2026-01-01T00:00:00Z" }]) },
      { args: ["repo", "clone", "acme/other"], stderr: "no such repository\n", exitCode: 1 },
    ],
  });
  await all(c, [
    { type: "repo.register", path: repo },
    { type: "repo.register", path: repo },
    { type: "repo.register", path: path.join(root, "plain") },
    { type: "repo.register", path: path.join(root, "none") },
    { type: "repo.register", path: "relative" },
    { type: "repo.cloneable" },
    { type: "repo.unregister", path: path.join(root, "none") },
    { type: "repo.unregister", path: repo },
    { type: "repo.clone", parent: root, repo: "acme/other" },
    { type: "repo.clone", parent: path.join(root, "none"), repo: "acme/other" },
    { type: "repo.clone", parent: root, repo: "bad" },
    { type: "repo.clone", parent: root, repo: "acme/app", name: "app" },
    { type: "repo.clone", parent: root, repo: "acme/app", name: "../x" },
    { type: "folder.create", parent: root, name: "made" },
    { type: "folder.create", parent: root, name: "made" },
    { type: "folder.create", parent: root, name: "a/b" },
    { type: "folder.create", parent: root, name: ".." },
    { type: "folder.create", parent: root, name: "" },
    { type: "folder.create", parent: path.join(root, "none"), name: "x" },
  ]);
  await s.settle(2000);
  s.fact("gh", d.calls("gh").map(({ args, cwd }) => ({ args, cwd })));
  s.fact("folders", fs.readdirSync(root).sort());
}, { timeout: 180_000 });

scenario("hub-commands:github-refs", "github.refs: issues and pull requests read from gh, those not there, and too many", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  d.fake("gh", {
    answers: [{ args: ["api", "graphql"], stdout: JSON.stringify({ data: { r0: { issueOrPullRequest: { __typename: "Issue", number: 1, title: "t", state: "OPEN", url: "u" } }, r1: { issueOrPullRequest: { __typename: "PullRequest", number: 2, title: "p", state: "MERGED", url: "u2", isDraft: false } }, r2: null } }) }],
  });
  const ref = (number: number) => ({ owner: "acme", repo: "app", number });
  await all(c, [
    { type: "github.refs", refs: [ref(1), ref(2), ref(3)] },
    { type: "github.refs", refs: [ref(1)] },
    { type: "github.refs", refs: [] },
    { type: "github.refs", refs: [{ owner: "a b", repo: "c", number: 1 }] },
    { type: "github.refs", refs: Array.from({ length: 200 }, (_, i) => ref(i)) },
  ]);
  s.fact("gh", d.calls("gh").map(({ args }) => args.slice(0, 3)));
}, { timeout: 180_000 });

scenario("hub-commands:session", "pin, stopTask, cancelInput, handoff and switchAccount on a session", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  const id = await s.launched(d, c, "one");
  await all(c, [
    { type: "session.pin", sessionId: id, pinned: true },
    { type: "session.pin", sessionId: id, pinned: true },
    { type: "session.pin", sessionId: id, pinned: false },
    { type: "session.cancelInput", sessionId: id, inputId: "nope" },
    { type: "session.stopTask", sessionId: id },
    { type: "session.handoff", sessionId: id, handoff: "nope" },
    { type: "session.switchAccount", sessionId: id, account: "nope" },
    { type: "session.switchAccount", sessionId: id, account: "home" },
    { type: "session.skills", sessionId: id },
    { type: "session.input", sessionId: id, text: "" },
    { type: "session.input", sessionId: id, text: "x", model: "nope nope" },
    { type: "session.input", sessionId: id, text: "x", files: [{ name: "../a", data: "eA==" }] },
    { type: "session.input", sessionId: id, text: "x", files: [{ name: "a", data: "***" }] },
    { type: "session.history", cwd: path.join(d.dir, "work") },
    { type: "session.history", cwd: path.join(d.dir, "work"), subfolders: true },
    { type: "session.end", sessionIds: [id, "nope"] },
  ]);
  await s.settle(3000);
}, { timeout: 180_000 });

scenario("hub-commands:settings-messages", "the messages that tell the daemon settings: features, launch and agent defaults, orchestration, machine name", async (s) => {
  const { d, c, g } = await s.connected();
  c.send({ type: "hub.features", features: ["sessions.changed"] });
  c.send({ type: "launch.defaults", effort: "high", model: "opus" });
  c.send({ type: "agent.defaults", defaults: { claude: { effort: "low", model: "sonnet" }, codex: { model: "gpt-mock" } } });
  c.send({ type: "orchestration.settings", settings: { limits: { maxAgents: 2, maxDepth: 1 } } });
  c.send({ type: "machine.name", name: "new-name" });
  c.send({ type: "machine.name", name: "" });
  c.send({ type: "sessions.get" });
  c.send({ type: "usage.get" });
  c.send({ type: "usage.get", agent: "codex" });
  c.send({ type: "usage.get", agent: "antigravity", account: "nope" });
  c.send({ type: "nope" });
  c.send("not json");
  c.send({ notype: 1 });
  await s.settle(3000);
  s.file(d.credentials);
  const id = await s.launched(d, c, "one");
  await c.command({ type: "session.input", sessionId: id, text: "hello" });
  await s.settle(2000);
  g.ignore.add("usage");
}, { timeout: 180_000 });

scenario("hub-commands:file-write", "file.write: new file, existing one, with a stale hash, outside the folder, and file.get after", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  const id = await s.launched(d, c, "one");
  const work = path.join(d.dir, "work");
  fs.writeFileSync(path.join(work, "a.txt"), "one\n");
  c.send({ type: "file.get", requestId: "g1", sessionId: id, path: "a.txt" });
  const got = (await c.next((m) => m.type === "file" && m.requestId === "g1")) as { file?: { hash?: string } };
  const hash = (got.file as { hash?: string } | undefined)?.hash;
  await all(c, [
    { type: "file.write", sessionId: id, path: "a.txt", content: "two\n", ...(hash ? { baseHash: hash } : {}) },
    { type: "file.write", sessionId: id, path: "a.txt", content: "three\n", baseHash: "0000" },
    { type: "file.write", sessionId: id, path: "new.txt", content: "n\n", create: true },
    { type: "file.write", sessionId: id, path: "new.txt", content: "m\n", create: true },
    { type: "file.write", sessionId: id, path: "none.txt", content: "m\n" },
    { type: "file.write", sessionId: id, path: "/etc/hostname", content: "m\n" },
    { type: "file.write", sessionId: id, path: "../../x", content: "m\n" },
    { type: "file.write", sessionId: id, path: ".", content: "m\n" },
    { type: "file.write", sessionId: id, path: "bin\u0000", content: "m\n" },
  ]);
  s.file(path.join(work, "a.txt"));
  s.file(path.join(work, "new.txt"));
  for (const [n, p] of ["a.txt", "new.txt", "none", "/etc/passwd", "."].entries()) c.send({ type: "file.get", requestId: `r${n}`, sessionId: id, path: p });
  c.send({ type: "file.get", requestId: "e1", sessionId: id, path: "a.txt", encoding: "base64" });
  c.send({ type: "dir.get", requestId: "d1", sessionId: id, path: "." });
  c.send({ type: "dir.get", requestId: "d2", sessionId: id, path: "/etc" });
  c.send({ type: "media.get", requestId: "m1", sessionId: id, path: "a.txt", offset: 0, length: 10 });
  c.send({ type: "git.graph.get", requestId: "gg", sessionId: id });
  c.send({ type: "transcript.get", requestId: "t1", sessionId: id, limit: 10, turns: true });
  await s.settle(3000);
}, { timeout: 180_000 });
