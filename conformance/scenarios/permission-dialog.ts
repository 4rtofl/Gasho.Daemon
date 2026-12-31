// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/permission-dialog.test.ts (P in Gasho.Daemon#31's list of scenes): a
// permission dialog gasho-daemon holds no hook for, shown from the transcript's open tool call while a session started
// from Gasho waits on a permission prompt. The original drives a fake terminal inside the daemon; here the fake claude
// draws Claude Code 2.1.326's dialog for a command, while Claude has made two at once. The other tests of the file
// (answering with the dialog's keys) are R.
import fs from "node:fs";
import path from "node:path";
import type { Connection, Message } from "../lib/gasho.ts";
import { scenario } from "../lib/scenario.ts";

const DASHES = "╌".repeat(50);
const FIRST = "touch first-aaa.txt";
const SECOND = "touch second-bbb.txt";
const CALLS = [FIRST, SECOND].map((command) => ({ name: "Bash", input: { command, description: "Create a file" } }));

/** Claude Code 2.1.326's dialog for `command`, below the rule above it. */
const dialog = (command: string) => [
  " Bash command",
  " Tip: auto mode handles these prompts for you —",
  ' choose "switch to auto mode" below',
  " Create a file",
  DASHES,
  ` ${command}`,
  DASHES,
  " Do you want to proceed?",
  " ❯ 1. Yes",
  "   2. Yes, and always allow access to",
  "      /home/rg/repos/Gasho from this project",
  "   3. Yes, and switch to auto mode · auto mode",
  "      handles these prompts for you",
  "   4. No",
  " Esc to cancel · Tab to amend",
  "",
];

type Req = { id: string };
const requestsOf = (m: Message, id: string) => (m.sessions as { sessionId: string; permissionRequests?: Req[] }[]).find((x) => x.sessionId === id)?.permissionRequests ?? [];
const waiting = (c: Connection, id: string, waitingFor: string) =>
  c.next((m) => m.type === "sessions" && (m.sessions as { sessionId: string; waitingFor?: string }[]).some((x) => x.sessionId === id && x.waitingFor === waitingFor), 20_000);

scenario("permission-dialog.test.ts:303", "the open call is shown while the session waits on a permission prompt, only for a session started from Gasho", async (s) => {
  const { d, c } = await s.connected();
  const ask = (text: string, command: string, waitingFor: string) => ({ text, reply: "はい", ask: { calls: CALLS, screen: dialog(command), waitingFor } });
  const id = await s.launched(d, c, "s", {
    sessionFile: true,
    replies: [ask("ファイルを作って", SECOND, "permission prompt"), ask("もう一度", FIRST, "input needed")],
  });
  // The call the dialog on the screen is about: the second of the two.
  await c.command({ type: "session.input", sessionId: id, text: "ファイルを作って" }, 30_000);
  await waiting(c, id, "permission prompt");
  await c.next((m) => m.type === "sessions" && requestsOf(m, id).length === 1, 20_000);
  await s.settle(2000);

  // Waiting for something else than a permission prompt: nothing shown.
  const other = await s.launched(d, c, "t");
  await c.command({ type: "session.input", sessionId: other, text: "もう一度" }, 30_000);
  await waiting(c, other, "input needed");
  await s.settle(2000);

  // A session started outside Gasho, waiting on a permission prompt with a call open in its transcript.
  const cwd = path.join(d.dir, "work");
  const outside = "11111111-2222-3333-4444-555555555555";
  const line = (type: string, uuid: string, parentUuid: string | null, content: unknown) =>
    JSON.stringify({ type, uuid, parentUuid, sessionId: outside, cwd, timestamp: "2026-11-14T16:13:41.000Z", message: { role: type, model: "claude-opus-5-5", content } });
  fs.writeFileSync(
    path.join(d.home, ".claude", "projects", cwd.replace(/[^a-zA-Z0-9]/g, "-"), `${outside}.jsonl`),
    `${line("user", "u1", null, "ファイルを作って")}\n${line("assistant", "a1", "u1", [{ type: "tool_use", id: "toolu_9", ...CALLS[0] }])}\n`,
  );
  s.pid(d.agent({ sessionId: outside, cwd, status: "waiting", waitingFor: "permission prompt" }), outside);
  await waiting(c, outside, "permission prompt");
  await s.settle(2000);
}, { timeout: 180_000 });
