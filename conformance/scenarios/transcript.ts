// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/transcript.test.ts (P in Gasho.Daemon#31's list of scenes): the
// conversation of a session as the Gasho server reads it (transcript.get, transcript.append) and the past conversations
// of a folder (session.history). The original reads the files with followTranscript and pastConversations; here
// gasho-daemon is asked, with the files where Claude Code keeps them (GASHO_CLAUDE_DIR/projects). The other tests of the
// file (parsing) are R.
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection } from "../lib/gasho.ts";
import { scenario } from "../lib/scenario.ts";

const projectDirName = (folder: string) => folder.replace(/[^a-zA-Z0-9]/g, "-");

/** Where Claude Code keeps the conversation `sessionId` held in `cwd`. */
function transcriptFile(d: Daemon, cwd: string, sessionId: string): string {
  const dir = path.join(d.home, ".claude", "projects", projectDirName(cwd));
  fs.mkdirSync(dir, { recursive: true });
  return path.join(dir, `${sessionId}.jsonl`);
}

/** n messages (u0…), each with a title record after it, long enough that the file is read in several pieces. */
function messages(n: number): string {
  const lines: string[] = [];
  for (let i = 0; i < n; i++) {
    lines.push(JSON.stringify({ type: "user", uuid: `u${i}`, message: { content: `${i} ${"あ".repeat(1000 + (i % 13) * 7)}` } }));
    lines.push(JSON.stringify({ type: "ai-title", aiTitle: `t${i}` }));
  }
  return `${lines.join("\n")}\n`;
}

const page = (c: Connection, sessionId: string, limit: number, before?: number) => {
  const requestId = `t-${sessionId}-${before ?? "latest"}-${limit}`;
  c.send({ type: "transcript.get", requestId, sessionId, limit, ...(before === undefined ? {} : { before }) });
  return c.next((m) => m.type === "transcript.page" && m.requestId === requestId);
};

scenario("transcript.test.ts:184", "a page is read from its entries' lines alone, across the pieces the file was read in", async (s) => {
  s.condensed = true;
  const { d, c } = await s.connected();
  const file = transcriptFile(d, path.join(d.dir, "work"), "s1");
  fs.writeFileSync(file, messages(1000));
  await s.session(d, c, { sessionId: "s1" });
  await s.settle(1500);
  await page(c, "s1", 80);
  for (const before of [920, 400, 330, 80, 30, 0]) await page(c, "s1", 80, before);
  fs.appendFileSync(file, `${JSON.stringify({ type: "user", uuid: "u1000", message: { content: "next" } })}\n`);
  await s.settle(2500);
  await page(c, "s1", 2);
});

scenario("transcript.test.ts:515", "past conversations: a folder's, by the folder their records give, the latest first, with their name or title", async (s) => {
  const { d, c } = await s.connected();
  const write = (folder: string, id: string, records: object[], mtime: number) => {
    const file = transcriptFile(d, folder, id);
    fs.writeFileSync(file, records.map((r) => JSON.stringify(r)).join("\n") + "\n");
    fs.utimesSync(file, mtime, mtime);
  };
  const said = (cwd: string, text: string) => ({ type: "user", cwd, message: { role: "user", content: text } });
  write("/w/app", "named", [said("/w/app", "最初の発言"), { type: "ai-title", aiTitle: "題" }, { type: "custom-title", customTitle: "付けた名前" }], 100);
  write("/w/app", "titled", [said("/w/app", "最初の発言"), { type: "ai-title", aiTitle: "Claude Code の題" }], 300);
  write("/w/app", "untitled", [{ type: "user", cwd: "/w/app", isMeta: true, message: { content: "<command-name>/x</command-name>" } }, said("/w/app", "<b>直して</b> ください")], 200);
  write("/w/app/web", "inside", [said("/w/app/web", "画面")], 400);
  // "/w/app-x" has the same directory name as "/w/app/x": its records tell them apart.
  write("/w/app-x", "other", [said("/w/app-x", "別の worktree")], 500);
  write("/w/app", "empty", [{ type: "file-history-snapshot", cwd: "/w/app" }], 600);
  write("/w/app", "running", [said("/w/app", "動いている")], 700);
  // A conversation that runs is not offered again.
  s.pid(d.agent({ sessionId: "running", cwd: "/w/app" }), "running");
  await c.next((m) => m.type === "sessions" && (m.sessions as { sessionId: string }[]).some((x) => x.sessionId === "running"), 20_000);
  await c.command({ type: "session.history", cwd: "/w/app" });
  await c.command({ type: "session.history", cwd: "/w/app", subfolders: true });
});

scenario("transcript.test.ts:568", "a page of a session not tracked is an error; of a new session without a transcript yet, an empty conversation", async (s) => {
  const { d, c } = await s.connected();
  await s.session(d, c, { sessionId: "new" });
  await page(c, "new", 50);
  await page(c, "gone", 50);
});
