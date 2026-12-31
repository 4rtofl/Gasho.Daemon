// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/typing.test.ts (P in Gasho.Daemon#31's list of scenes): gasho-daemon
// typing into a session started from Gasho: Claude Code's dim suggestion is not typed text, the /model picker gets
// "s" (this session only), a plain text goes in while Claude works and the rest waits, and a session started without a
// name is named after its first message. The original drives a fake terminal inside the daemon; here the fake claude
// draws Claude Code 2.1.322's prompt box and /model picker (fakes/claude.ts). The other tests of the file (an Enter
// taken late or lost, which only a fake inside the daemon can time) are R.
import fs from "node:fs";
import path from "node:path";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection, Message } from "../lib/gasho.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const RULE = "─".repeat(50);
const SUGGESTION = "前の指示をもう一度";
const FIRST = "セッションの最初のメッセージから、セッション名を自動で変更されるようにしたい。";
const TITLE = "セッション名の自動設定";

type Row = { sessionId: string; status: string; name?: string; pendingInputs?: number };
const rowOf = (m: Message, id: string) => (m.sessions as Row[]).find((x) => x.sessionId === id);
/** The sessions message in which the session `id` is as `ok` says, waited for. */
const until = (c: Connection, id: string, ok: (r: Row) => boolean, ms = 30_000) =>
  c.next((m) => m.type === "sessions" && ((r) => r !== undefined && ok(r))(rowOf(m, id)), ms);
const input = (c: Connection, sessionId: string, text: string, more: Record<string, unknown> = {}) =>
  c.command({ type: "session.input", sessionId, text, ...more }, 60_000);

/** The transcript of the session `id`, in `<dir>/work`. */
const transcript = (d: Daemon, id: string) =>
  path.join(d.home, ".claude", "projects", path.join(d.dir, "work").replace(/[^a-zA-Z0-9]/g, "-"), `${id}.jsonl`);
/** Adds a record to it, as Claude Code adds one of its own (a title). */
const append = (d: Daemon, id: string, r: Record<string, unknown>) => fs.appendFileSync(transcript(d, id), `${JSON.stringify({ sessionId: id, ...r })}\n`);

/** Claude Code's prompt says Claude has begun a turn: what lets gasho-daemon type while it works. */
const began = (s: Scene, d: Daemon, id: string) => s.hook(d, { hook_event_name: "UserPromptSubmit", session_id: id, prompt: "x" });

scenario("typing.test.ts:187", "the dim suggestion in an empty box is not typed text: the input goes in once and is sent", async (s) => {
  const { d, c } = await s.connected();
  const id = await s.launched(d, c, "s", { suggestion: SUGGESTION });
  await input(c, id, "テストを直して");
  await s.settle(2000);
});

scenario("typing.test.ts:238", "an effort level the model lacks is put back, and only the model is switched", async (s) => {
  const { d, c } = await s.connected();
  // Haiku 5.5 has no xHigh.
  const id = await s.launched(d, c, "s", { suggestion: SUGGESTION, picker: { noXHigh: 4 } });
  await input(c, id, "はいと言って", { model: "haiku", effort: "xhigh" });
  await s.settle(2000);
}, { timeout: 180_000 });

scenario("typing.test.ts:252", "effort alone is switched on the model in use, and a question quoted in the conversation changes nothing", async (s) => {
  const { d, c } = await s.connected();
  const id = await s.launched(d, c, "s", {
    suggestion: SUGGESTION,
    replies: [{ text: "確認は？", reply: "確認はこう出ます:\n   ❯ 1. Yes, switch to Haiku 5.5\n     2. No, go back" }],
  });
  await input(c, id, "確認は？");
  await s.settle(4000);
  await input(c, id, "続けて", { effort: "high" });
  await s.settle(6000);
}, { timeout: 180_000 });

scenario("typing.test.ts:335", "while Claude works, a plain text is typed at once; a switch, a file or a command, and the texts behind it, wait until the work has ended", async (s) => {
  const { d, c } = await s.connected();
  const offer = [RULE, " Teach auto mode about your environment?", " 1. Yes", " 2. Not now", " Enter to confirm · Esc to cancel"];
  const id = await s.launched(d, c, "s", {
    sessionFile: true,
    suggestion: SUGGESTION,
    replies: [
      { text: "長い作業", reply: "終わりました", delayMs: 8000 },
      // Claude Code offers to set up auto mode while Claude works: Esc, which would close it, would stop Claude.
      { text: "次の長い作業", reply: "終わりました", delayMs: 6000, above: offer },
    ],
  });
  await input(c, id, "長い作業");
  await until(c, id, (r) => r.status === "busy");
  await began(s, d, id);
  // Typed at once.
  await input(c, id, "ついでに README も直して");
  // Waiting until the work has ended, with the texts behind them.
  const file = { files: [{ name: "a.txt", data: Buffer.from("x").toString("base64") }] };
  for (const [text, more] of [["/compact", {}], ["!git status", {}], ["この画像を見て", file], ["Opus で続けて", { model: "opus" }]] as const) {
    await input(c, id, text, more);
    await input(c, id, "後ろの指示");
  }
  await d.typed("後ろの指示", 4);
  await until(c, id, (r) => r.status === "idle" && !r.pendingInputs);
  await s.settle(3000);

  await input(c, id, "次の長い作業");
  await until(c, id, (r) => r.status === "busy");
  await began(s, d, id);
  await s.settle(1000);
  await input(c, id, "もう一つ");
  await d.typed("もう一つ", 1);
  await until(c, id, (r) => r.status === "idle" && !r.pendingInputs);
  await s.settle(2000);
}, { timeout: 300_000 });

scenario("typing.test.ts:423", "an input reports only its own outcome, not that of an earlier queued input", async (s) => {
  const { d, c } = await s.connected();
  const id = await s.launched(d, c, "s", {
    sessionFile: true,
    suggestion: SUGGESTION,
    // A picker without Fable 5.2.
    picker: { models: ["Default (recommended)  Sonnet 5.5 · Efficient", "Opus 5.5", "Sonnet 5.5", "Haiku 5.5"], model: 2 },
    replies: [{ text: "長い作業", reply: "終わりました", delayMs: 5000 }],
  });
  await input(c, id, "長い作業");
  await until(c, id, (r) => r.status === "busy");
  // An earlier input, with a model the session cannot switch to, waits for the work to end; then this one.
  await input(c, id, "先の指示", { model: "fable" });
  await input(c, id, "後の指示");
  await d.typed("後の指示", 1);
  await until(c, id, (r) => r.status === "idle" && !r.pendingInputs);
  await s.settle(2000);
}, { timeout: 180_000 });

// ---- the name from the first message ----

scenario("typing.test.ts:460", "a session started without a name is named after its first message: in Gasho at once, in Claude Code once idle", async (s) => {
  const { d, c } = await s.connected();
  const id = await s.launched(d, c, undefined, {
    sessionFile: true,
    titled: true,
    suggestion: SUGGESTION,
    replies: [
      { text: FIRST, reply: "はい", delayMs: 5000, records: [{ type: "ai-title", aiTitle: TITLE }] },
      { text: "次", reply: "はい", records: [{ type: "ai-title", aiTitle: "別のタイトル" }] },
    ],
  });
  await input(c, id, FIRST);
  // Named in Gasho while Claude works; /rename waits until it is idle, and is no input of anyone's waiting.
  await until(c, id, (r) => r.name === TITLE && r.status === "busy");
  await until(c, id, (r) => r.status === "idle", 30_000);
  await d.typed("/rename", 1);
  await s.settle(3000);
  // A title after the name was recorded changes nothing.
  await input(c, id, "次");
  await s.settle(3000);
}, { timeout: 180_000 });

scenario("typing.test.ts:499", "the name from the first message never empties a box someone is typing in, and gives way to a name given in the terminal", async (s) => {
  const { d, c } = await s.connected();
  const id = await s.launched(d, c, undefined, {
    sessionFile: true,
    titled: true,
    suggestion: SUGGESTION,
    replies: [{ text: FIRST, reply: "はい", delayMs: 2000, records: [{ type: "ai-title", aiTitle: TITLE }], box: "端末で打っている途中" }],
  });
  await input(c, id, FIRST);
  await until(c, id, (r) => r.name === TITLE);
  await until(c, id, (r) => r.status === "idle");
  await s.settle(4000);
  // Named in the terminal.
  append(d, id, { type: "custom-title", customTitle: "端末で付けた名前" });
  await until(c, id, (r) => r.name === "端末で付けた名前");
  await s.settle(3000);
}, { timeout: 180_000 });

scenario("typing.test.ts:520", "a session renamed from Gasho before its first message keeps that name", async (s) => {
  const { d, c } = await s.connected();
  // An empty list of them is told or not by the moment the conversation is read.
  s.unsteady = ["tokenHours", "tokens"];
  const id = await s.launched(d, c, undefined, {
    sessionFile: true,
    titled: true,
    suggestion: SUGGESTION,
    replies: [{ text: FIRST, reply: "はい", records: [{ type: "ai-title", aiTitle: TITLE }] }],
  });
  await c.command({ type: "session.rename", sessionId: id, name: "自分で付けた名前" }, 30_000);
  await s.settle(5000);
  await input(c, id, FIRST);
  await s.settle(4000);
}, { timeout: 180_000 });

scenario("typing.test.ts:534", "after a restart of gasho-daemon, a /rename lost with the queue is sent again; a name Claude Code recorded ends it", async (s) => {
  const { g, d, c } = await s.connected();
  const id = await s.launched(d, c, undefined, {
    sessionFile: true,
    titled: true,
    suggestion: SUGGESTION,
    replies: [{ text: FIRST, reply: "はい", delayMs: 8000, records: [{ type: "ai-title", aiTitle: TITLE }] }],
  });
  await input(c, id, FIRST);
  // Named in Gasho; the /rename waiting for the work to end is lost with the restart.
  await until(c, id, (r) => r.name === TITLE && r.status === "busy");
  await s.settle(1000);
  await d.stop();
  d.start();
  const c2 = await g.welcome(2);
  await until(c2, id, (r) => r.status === "idle", 30_000);
  await s.settle(4000);
  // Restarted again once Claude Code had recorded the name: nothing is sent.
  await d.stop();
  d.start();
  await g.welcome(3);
  await s.settle(4000);
}, { timeout: 180_000 });
