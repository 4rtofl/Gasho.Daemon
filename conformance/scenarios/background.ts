// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/background.test.ts (P in Gasho.Daemon#31's list of scenes): a
// session's state, from what Claude Code's list says (`claude agents --json`) and what Claude Code wrote last in its
// file of the session (~/.claude/sessions/<pid>.json). The original calls sessionStatus and waitingForOf; here the
// fake claude lists sessions started outside Gasho, and the scene writes their files. The other tests of the file (the
// transcript, the screens of the list of background tasks) are R.
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection } from "../lib/gasho.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

interface Case {
  sessionId: string;
  /** The list's row. */
  row: { status?: string; state?: string; waitingFor?: string };
  /** Claude Code's file of the session, if any. */
  file?: Record<string, unknown>;
}

/** The sessions of `cases`, listed and with their files, once gasho-daemon tells them all. */
async function listed(s: Scene, d: Daemon, c: Connection, cases: Case[]): Promise<void> {
  const cwd = path.join(d.dir, "work");
  fs.mkdirSync(cwd, { recursive: true });
  const dir = path.join(d.home, ".claude", "sessions");
  fs.mkdirSync(dir, { recursive: true });
  for (const k of cases) {
    const pid = d.agent({ sessionId: k.sessionId, cwd, ...k.row });
    s.pid(pid, k.sessionId);
    if (k.file) fs.writeFileSync(path.join(dir, `${pid}.json`), JSON.stringify({ pid, sessionId: k.sessionId, cwd, ...k.file }));
  }
  await c.next((m) => m.type === "sessions" && cases.every((k) => (m.sessions as { sessionId: string }[]).some((x) => x.sessionId === k.sessionId)), 20_000);
  await s.settle(2000);
}

scenario("background.test.ts:162", "a session whose turn has ended while only shells run is idle, though Claude Code's list says busy", async (s) => {
  const { d, c } = await s.connected();
  await listed(s, d, c, [
    { sessionId: "shells", row: { status: "busy" }, file: { status: "shell" } },
    { sessionId: "working", row: { status: "busy" }, file: { status: "busy" } },
    { sessionId: "no-file", row: { status: "busy" } },
  ]);
});

scenario("background.test.ts:168", "a session's state is the one Claude Code wrote last in its file, which the list read seconds before on a busy machine", async (s) => {
  const { d, c } = await s.connected();
  await listed(s, d, c, [
    { sessionId: "started", row: { status: "idle" }, file: { status: "busy" } },
    { sessionId: "asks", row: { status: "busy" }, file: { status: "waiting", waitingFor: "permission prompt" } },
    { sessionId: "answered", row: { status: "waiting", waitingFor: "permission prompt" }, file: { status: "busy" } },
    // Without a state in the file (a session in the background writes `state`), the list's.
    { sessionId: "background", row: { state: "blocked" }, file: {} },
    { sessionId: "needs-input", row: { status: "waiting", waitingFor: "input needed" }, file: {} },
  ]);
});
