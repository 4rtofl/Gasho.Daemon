// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Automations (Reactions): the CLI and the Gasho server's commands that make and change them, and what fires them.
import fs from "node:fs";
import path from "node:path";
import { commit, git } from "../lib/git.ts";
import { sleep } from "../lib/record.ts";
import { scenario } from "../lib/scenario.ts";

const ids = async (cli: () => Promise<{ stdout: string }>) => {
  const l = JSON.parse((await cli()).stdout) as { automations: { id: string; name: string }[] };
  return new Map(l.automations.map((a) => [a.name, a.id]));
};

scenario("automations:cli", "add each kind, list, edit, pause, resume, runs and remove", async (s) => {
  const { d } = await s.connected();
  s.condensed = true;
  const repo = path.join(d.dir, "repo");
  fs.mkdirSync(repo);
  git(d.dir, "init", "-q", "-b", "main", repo);
  commit(repo, "x");
  git(repo, "remote", "add", "origin", "git@github.com:acme/app.git");
  const add = (name: string, ...rest: string[]) => s.cli(d, ["automation", "add", "--name", name, ...rest, "--prompt", "do {number} {repo} {branch} {url} {author} {title}"], { cwd: repo });
  await add("review", "--on", "review", "--author", "me", "--state", "approved", "--body", "lgtm", "--worktree", "--emoji", "🔍");
  await add("checks", "--on", "checks", "--conclusion", "failure", "--repo", "acme/other", "--worktree", "--chrome");
  await add("comment", "--on", "comment", "--comment-on", "pr", "--author", "a", "--body", "@x", "--worktree");
  await add("request", "--on", "review-request", "--reviewer", "@me", "--author", "b", "--cwd", ".");
  await add("daily", "--on", "schedule", "--at", "09:00", "--days", "mon,fri", "--cwd", repo);
  await add("asks", "--on", "session", "--in", ".", "--state", "question", "--body", "?", "--worktree");
  await add("daily", "--on", "schedule", "--at", "10:00", "--cwd", repo);
  await add("bad-emoji", "--on", "schedule", "--at", "10:00", "--cwd", repo, "--emoji", "ab");
  await add("nocwd", "--on", "schedule", "--at", "10:00", "--cwd", "/nonexistent");
  await s.cli(d, ["automation", "list"]);
  await s.cli(d, ["automation", "edit", "daily", "--at", "23:30", "--days", "", "--emoji", "🌙"]);
  await s.cli(d, ["automation", "edit", "review", "--state", "", "--prompt", "new"]);
  await s.cli(d, ["automation", "edit", "checks", "--chrome=false", "--name", "checks-2"]);
  await s.cli(d, ["automation", "edit", "nope", "--name", "x"]);
  await s.cli(d, ["automation", "edit", "daily", "--name", "comment"]);
  await s.cli(d, ["automation", "pause", "daily"]);
  await s.cli(d, ["automation", "resume", "daily"]);
  await s.cli(d, ["automation", "pause", "nope"]);
  await s.cli(d, ["automation", "runs"]);
  await s.cli(d, ["automation", "runs", "daily", "--limit", "1"]);
  await s.cli(d, ["automation", "remove", "request"]);
  await s.cli(d, ["automation", "remove", "request"]);
  await s.cli(d, ["automation", "list"]);
  s.file(path.join(d.stateDir, "automations.json"));
}, { timeout: 180_000 });

scenario("automations:hub", "create a draft, edit it, chat, run and remove it from the Gasho server", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  d.claude({ trust: {} });
  await c.command({ type: "automation.create", name: "draft", emoji: "✨" }, 30_000);
  await s.settle(1500);
  const list = () => (c.pending().filter((m) => m.type === "automations").at(-1) as { automations?: { id: string }[] } | undefined)?.automations ?? [];
  const id = list()[0]?.id ?? "none";
  await c.command({ type: "automation.edit", id, name: "renamed", emoji: null }, 30_000);
  await c.command({ type: "automation.run", id }, 60_000);
  await s.settle(1500);
  await c.command({ type: "automation.chat", id }, 60_000);
  await s.settle(4000);
  await c.command({ type: "automation.set", id, enabled: true }, 30_000);
  await c.command({ type: "automation.runs", id }, 30_000);
  await c.command({ type: "automation.create", name: "" }, 30_000);
  await c.command({ type: "automation.remove", id }, 30_000);
  await s.settle(3000);
  s.fact("folders", fs.existsSync(path.join(d.stateDir, "reactions")) ? fs.readdirSync(path.join(d.stateDir, "reactions")).length : -1);
}, { timeout: 180_000 });

scenario("automations:run", "an automation run from the Gasho server starts a session in its folder and sends the prompt", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  const work = path.join(d.dir, "work");
  fs.mkdirSync(work, { recursive: true });
  // Claude Code already trusts the folder: an automation answers no question.
  fs.writeFileSync(path.join(d.home, ".claude.json"), JSON.stringify({ projects: { [fs.realpathSync(work)]: { hasTrustDialogAccepted: true } } }));
  await s.cli(d, ["automation", "add", "--name", "n", "--on", "schedule", "--at", "04:00", "--cwd", work, "--prompt", "from automation"]);
  const id = (await ids(() => d.cli(["automation", "list"]))).get("n") ?? "none";
  await c.command({ type: "automation.run", id }, 90_000);
  await d.typed("from automation", 1, 90_000);
  await s.settle(3000);
  await s.cli(d, ["automation", "runs"]);
}, { timeout: 200_000 });

scenario("automations:github-events", "review, checks, comment and review-request events read from gh start sessions", async (s) => {
  const { d, c } = await s.connected({ env: { GASHO_POLL_MS: "1000" } });
  s.condensed = true;
  const work = path.join(d.dir, "work");
  fs.mkdirSync(work, { recursive: true });
  d.claude({ trust: {} });
  d.fake("gh", { answers: [] });
  await s.cli(d, ["automation", "add", "--name", "r", "--on", "review", "--repo", "acme/app", "--cwd", work, "--prompt", "review {number}"]);
  await sleep(5000);
  await s.settle(2000);
  s.fact("gh", d.calls("gh").map((x) => x.args.filter((a) => !/^\d{4}-/.test(a))).slice(0, 4));
}, { timeout: 200_000 });
