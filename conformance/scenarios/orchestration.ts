// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The orchestration tools of a session started with them: the roster, tasks delegated to sessions of their own (in the
// same folder or a new worktree) and collected, with the Rust mocks as the other agents.
import fs from "node:fs";
import path from "node:path";
import { init, mcp, rpc, tool } from "../lib/mcp.ts";
import { commit, git } from "../lib/git.ts";
import { type Scene, scenario } from "../lib/scenario.ts";
import { mcpOf } from "../lib/sessionmcp.ts";
import { standins } from "../lib/standins.ts";

async function setup(s: Scene, settings?: unknown) {
  const { d, c, g } = await s.connected({}, (d) => standins(d));
  s.condensed = true;
  const work = path.join(d.dir, "work");
  git(d.dir, "init", "-q", "-b", "main", work);
  commit(work, "first");
  if (settings) c.send({ type: "orchestration.settings", settings });
  // In auto mode (the footer says so), where a session may be given subtasks that change files.
  d.claude({ trust: {}, footer: "  ⏵⏵ auto mode on (shift+tab to cycle)" });
  const r = (await c.command({ type: "session.launch", cwd: work, name: "commander", trust: true, orchestration: true }, 60_000)) as { result: { ok: boolean; sessionId?: string } };
  await s.settle(3000);
  const id = r.result.sessionId ?? "none";
  return { d, c, g, id, work };
}

async function call(s: Scene, d: Awaited<ReturnType<typeof setup>>["d"], messages: unknown[]) {
  const server = mcpOf(d);
  s.fact("server", server && { args: server.args, env: Object.keys(server.env).sort() });
  await mcp(s, d, ["--tools", "orchestration"], messages, server?.env ?? {});
  await s.settle(3000);
}

scenario("orchestration:roster", "the roster, and delegations refused: no tasks, too many, unknown agent, model or role", async (s) => {
  const { d } = await setup(s);
  const t = (o: Record<string, unknown>) => ({ tasks: [{ name: "t", prompt: "p", isolation: "read", ...o }] });
  await call(s, d, [init(), rpc(1, "tools/list"), tool(2, "orchestration_roster", {}), tool(3, "orchestration_delegate", { tasks: [] }), tool(4, "orchestration_delegate", { tasks: Array.from({ length: 9 }, () => t({}).tasks[0]) }), tool(5, "orchestration_delegate", t({ agent: "nope" })), tool(6, "orchestration_delegate", t({ agent: "codex", model: "nope" })), tool(7, "orchestration_delegate", t({ role: "nope" })), tool(8, "orchestration_delegate", t({ isolation: "nope" })), tool(9, "orchestration_delegate", {}), tool(10, "orchestration_collect", {}), tool(11, "orchestration_collect", { sessions: ["nope"] })]);
}, { timeout: 180_000 });

scenario("orchestration:delegate-read", "three read tasks to Codex, Antigravity and Qwen, then collected", async (s) => {
  const { d } = await setup(s);
  // One at a time: tasks started together are numbered as they happen to come up.
  for (const [i, [name, agent, model]] of [["a", "codex", "gpt-5.5-codex-mock"], ["b", "antigravity", "gemini-4-mock"], ["c", "qwen", "qwen4-mock"]].entries()) {
    await call(s, d, [tool(10 * i + 1, "orchestration_delegate", { tasks: [{ name, prompt: `hello ${name}`, isolation: "read", agent, model }] })]);
    await call(s, d, [tool(10 * i + 2, "orchestration_collect", { waitSeconds: 40, waitFor: "all" })]);
  }
  await s.cli(d, ["session", "list", "--json"]);
}, { timeout: 200_000 });

scenario("orchestration:delegate-worktree", "a task in a worktree of its own, and one that must wait for a permission", async (s) => {
  const { d, work } = await setup(s);
  fs.writeFileSync(path.join(work, "dirty.txt"), "uncommitted");
  await call(s, d, [tool(1, "orchestration_delegate", { tasks: [{ name: "w", prompt: "/mock:ask", isolation: "worktree", agent: "codex", model: "gpt-5.5-codex-mock" }] }), tool(2, "orchestration_collect", { waitSeconds: 40, waitFor: "all" })]);
  s.fact("worktrees", git(work, "worktree", "list").split("\n").length);
  s.fact("branches", git(work, "branch", "--format=%(refname:short)").split("\n").map((b) => b.replace(/-[0-9a-z]{6}$/, "-X")).sort());
}, { timeout: 200_000 });
