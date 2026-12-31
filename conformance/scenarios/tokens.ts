// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/tokens.test.ts (P in Gasho.Daemon#31's list of scenes): the tokens of
// a session started from Gasho, counted from its transcript and its subagents' as they are written, and sent to the
// Gasho server (the session's tokens and tokenHours in `sessions`, and token.days). The original calls TokenCounter and
// the daemon's countTokens; here the fake claude's session works (a reply that takes a while) while the scenario writes
// Claude Code's records of its replies, at times of today (from the start of the hour) within the last 48 hours.
import fs from "node:fs";
import path from "node:path";
import type { Connection } from "../lib/gasho.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const projectDirName = (folder: string) => folder.replace(/[^a-zA-Z0-9]/g, "-");
const HOUR = 3600_000;

/**
 * A record of a reply of Claude Code, `ago` ms before the start of this hour: the hours it is counted in are the same
 * whenever in the hour the scenario runs.
 */
const reply = (id: string, ago: number, usage: Record<string, number>, extra = "") =>
  `${JSON.stringify({ type: "assistant", timestamp: new Date(Math.floor(Date.now() / HOUR) * HOUR - ago).toISOString(), message: { id, model: "claude-opus-5-5", usage, content: [{ type: "text", text: `はい${extra}` }] } })}\n`;

const u = (input: number, output: number, cacheWrite: number, cacheRead: number) => ({
  input_tokens: input,
  output_tokens: output,
  cache_creation_input_tokens: cacheWrite,
  cache_read_input_tokens: cacheRead,
});

/** A session started from Gasho in `<dir>/work` whose reply to "go" is `go`; its id and transcript. */
async function started(s: Scene, go: Record<string, unknown>): Promise<{ c: Connection; sessionId: string; transcript: string }> {
  const { d, c } = await s.connected();
  const folder = path.join(d.dir, "work");
  fs.mkdirSync(folder);
  d.claude({ replies: [{ text: "go", reply: "done", ...go }] });
  const r = (await c.command({ type: "session.launch", cwd: folder, name: "tokens" }, 60_000)) as { result: { sessionId: string } };
  await s.settle(1500);
  const sessionId = r.result.sessionId;
  const transcript = path.join(d.home, ".claude", "projects", projectDirName(folder), `${sessionId}.jsonl`);
  fs.mkdirSync(path.dirname(transcript), { recursive: true });
  return { c, sessionId, transcript };
}

type Row = { sessionId: string; status: string; tokens?: { output?: number } };

/** Waits for the sessions that show `sessionId` so, then for all to be quiet. */
async function shown(s: Scene, c: Connection, sessionId: string, ok: (r: Row) => boolean): Promise<void> {
  await c.next((m) => m.type === "sessions" && (m.sessions as Row[]).some((x) => x.sessionId === sessionId && ok(x)), 20_000);
  await s.settle(1500);
}

scenario("tokens.test.ts:26", "tokens are counted once per reply, across the session's transcript and its subagents', as they are written", async (s) => {
  const { c, sessionId, transcript } = await started(s, { delayMs: 10_000 });
  // Written while it works (after it has written what it was sent), so that each is counted as it is written.
  c.drop("sessions");
  await c.command({ type: "session.input", sessionId, text: "go" }, 30_000);
  await shown(s, c, sessionId, (x) => x.status === "busy");
  const own = transcript.replace(/\.jsonl$/, "");
  const workflow = path.join(own, "subagents", "workflows", "wf_1");
  fs.mkdirSync(workflow, { recursive: true });
  // A reply written as two records (one per content block) repeats its usage.
  fs.appendFileSync(transcript, reply("m1", 2 * HOUR, u(1, 10, 100, 1000)) + reply("m1", 2 * HOUR - 1000, u(1, 10, 100, 1000)));
  fs.writeFileSync(path.join(own, "subagents", "agent-a.jsonl"), reply("a1", HOUR, u(2, 20, 0, 0)));
  fs.writeFileSync(path.join(workflow, "agent-b.jsonl"), reply("b1", HOUR - 30 * 60_000, u(3, 30, 0, 300)));
  await shown(s, c, sessionId, (x) => x.tokens?.output === 60);
  // A reply written in two pieces, split inside a character, counts once the line is whole.
  const more = Buffer.from(reply("m2", 0, u(4, 40, 0, 0), "（続き）"));
  const cut = more.indexOf(Buffer.from("続")) + 1;
  fs.appendFileSync(transcript, more.subarray(0, cut));
  await s.settle(1500);
  fs.appendFileSync(transcript, more.subarray(cut));
  await shown(s, c, sessionId, (x) => x.tokens?.output === 100);
  // Done.
  c.drop("sessions");
  await shown(s, c, sessionId, (x) => x.status === "idle");
});

scenario("tokens.test.ts:251", "the last reply's tokens are sent with the end of the work, without waiting for the next count of an idle session", async (s) => {
  const { c, sessionId, transcript } = await started(s, { delayMs: 3000, usage: { output_tokens: 1800 } });
  fs.appendFileSync(transcript, reply("m1", HOUR, { output_tokens: 10 }));
  c.drop("sessions");
  await c.command({ type: "session.input", sessionId, text: "go" }, 30_000);
  await shown(s, c, sessionId, (x) => x.status === "busy");
  // Less than the 30 seconds after which an idle session is counted again.
  c.drop("sessions");
  await shown(s, c, sessionId, (x) => x.status === "idle");
});
