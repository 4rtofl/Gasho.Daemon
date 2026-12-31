// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/agent-worktrees.test.ts (P in Gasho.Daemon#31's list of scenes): the
// hook the sessions Gasho starts are given on PreToolUse, which stops a subagent in a worktree and EnterWorktree, and
// prints nothing for the rest. The original runs each of the hook's commands (Node.js, Rust) as Claude Code does; here
// the fake claude runs the one gasho-daemon started the session with, and its output is recorded. The other tests of
// the file are R.
import { sleep } from "../lib/record.ts";
import { scenario } from "../lib/scenario.ts";

const pre = (tool_name: string, tool_input: Record<string, unknown>) => ({ hook_event_name: "PreToolUse", session_id: "s", tool_name, tool_input });
const CALLS = [
  pre("EnterWorktree", {}),
  pre("Agent", { prompt: "do it", isolation: "worktree" }),
  pre("Task", { isolation: "worktree" }),
  pre("Agent", { prompt: "look" }),
  pre("Agent", { isolation: "remote" }),
  pre("Bash", { command: "git worktree add ../x" }),
  { tool_name: "Agent", tool_input: ["isolation"] },
  {},
];

scenario("agent-worktrees.test.ts:61", "the hook prints guardReply's denial for Claude Code, word for word, and nothing for the rest", async (s) => {
  const { d, c } = await s.connected();
  const stdins = [...CALLS.map((call) => JSON.stringify(call)), "not json"];
  const id = await s.launched(d, c, "s", { replies: [{ text: "はじめ", reply: "はい", hooks: stdins.map((stdin) => ({ event: "PreToolUse", stdin })) }] });
  await c.command({ type: "session.input", sessionId: id, text: "はじめ" }, 30_000);
  // Until the fake claude has run them all.
  for (let i = 0; i < 300 && d.claudeLog().filter((e) => e.hook).length < stdins.length; i++) await sleep(100);
  await s.settle(1500);
});
