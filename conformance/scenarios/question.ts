// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/question.test.ts (P in Gasho.Daemon#31's list of scenes): Claude's
// question (AskUserQuestion) in a session started from Gasho, shown from the transcript while the session waits, or
// through the hook the session was started with when the transcript does not have it yet. The original drives a fake
// terminal inside the daemon; here the fake claude draws Claude Code 2.1.325's dialog and runs the session's hooks.
// The other tests of the file are R.
import fs from "node:fs";
import path from "node:path";
import type { Connection, Message } from "../lib/gasho.ts";
import { scenario } from "../lib/scenario.ts";

const RULE = "─".repeat(50);
const QUESTION = "daemon の版をどちらに使いますか？";
const input = {
  questions: [{ question: QUESTION, header: "版の番号", options: [{ label: "PR #9 を 0.11.0 で出す (Recommended)" }, { label: "PR #8 を先に待つ" }], multiSelect: false }],
};
/** Claude Code 2.1.325's dialog of the question, below the rule above it. */
const SCREEN = [
  " ☐ 版の番号",
  "",
  `│ ${QUESTION}`,
  "",
  "❯ 1. PR #9 を 0.11.0 で出す (Recommended)",
  "  2. PR #8 を先に待つ",
  "  3. Type something.",
  RULE,
  "  4. Chat about this",
  "",
  "Enter to select · ↑/↓ to navigate · Esc to cancel",
  "",
];

type Req = { id: string };
const requestsOf = (m: Message, id: string) => (m.sessions as { sessionId: string; permissionRequests?: Req[] }[]).find((x) => x.sessionId === id)?.permissionRequests ?? [];
/** The sessions message in which the session `id` lists `n` requests, waited for. */
const listing = (c: Connection, id: string, n: number) => c.next((m) => m.type === "sessions" && requestsOf(m, id).length === n, 20_000);

scenario("question.test.ts:114", "a question without a hook is shown while the session waits, only for a session started from Gasho", async (s) => {
  const { d, c } = await s.connected();
  const id = await s.launched(d, c, "s", {
    sessionFile: true,
    replies: [{ text: "版の番号を決めて", reply: "はい", ask: { calls: [{ name: "AskUserQuestion", input }], screen: SCREEN, waitingFor: "input needed" } }],
  });
  await c.command({ type: "session.input", sessionId: id, text: "版の番号を決めて" }, 30_000);
  const [r] = requestsOf(await listing(c, id, 1), id);
  await s.settle(1500);

  // A session started outside Gasho, waiting with the same question open in its transcript.
  const cwd = path.join(d.dir, "work");
  const outside = "11111111-2222-3333-4444-555555555555";
  const transcript = path.join(d.home, ".claude", "projects", cwd.replace(/[^a-zA-Z0-9]/g, "-"), `${outside}.jsonl`);
  fs.writeFileSync(
    transcript,
    `${JSON.stringify({ type: "user", uuid: "u1", parentUuid: null, sessionId: outside, cwd, timestamp: "2026-11-14T16:13:40.000Z", message: { role: "user", content: "版の番号を決めて" } })}\n${JSON.stringify({ type: "assistant", uuid: "a1", parentUuid: "u1", sessionId: outside, cwd, timestamp: "2026-11-14T16:13:41.000Z", message: { role: "assistant", model: "claude-opus-5-5", content: [{ type: "tool_use", id: "toolu_9", name: "AskUserQuestion", input }] } })}\n`,
  );
  await s.session(d, c, { sessionId: outside, status: "waiting" });
  await s.settle(2000);

  // Declined from Gasho: the dialog is closed, the session idle, and the question no longer shown.
  await c.command({ type: "permission.answer", sessionId: id, permissionId: r?.id ?? "", decision: "deny" }, 30_000);
  await listing(c, id, 0);
  await s.settle(1500);
}, { timeout: 180_000 });

scenario("question.test.ts:177", "a question the transcript does not have yet is shown and answered through the session's own hook", async (s) => {
  const { d, c } = await s.connected();
  const id = await s.launched(d, c, "s", {
    sessionFile: true,
    // Twice: the person's own hook brings the same question as the session's.
    replies: [
      {
        text: "版の番号を決めて",
        reply: "PR #8 を待ちます",
        // Asked once the input has been answered: else which comes first, that answer or the question's hook, depends
        // on when gasho-daemon sees the message taken.
        ask: { calls: [{ name: "AskUserQuestion", input }], screen: SCREEN, waitingFor: "input needed", transcript: false, hook: true, hookFirst: true, times: 2, after: "ask" },
      },
    ],
  });
  await c.command({ type: "session.input", sessionId: id, text: "版の番号を決めて" }, 30_000);
  fs.writeFileSync(path.join(d.home, ".gasho-e2e", "ask"), "");
  const [r] = requestsOf(await listing(c, id, 1), id);
  await s.settle(5000);
  await c.command({ type: "permission.answer", sessionId: id, permissionId: r?.id ?? "", decision: "allow", answers: [{ picked: [1] }] }, 30_000);
  await listing(c, id, 0);
  await s.settle(2000);
}, { timeout: 180_000 });
