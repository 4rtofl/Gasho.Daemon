// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/codex-sessions.test.ts (P in Gasho.Daemon#31's list of scenes):
// sessions of Codex, which are threads of Codex's app-server. The original drives CodexSessions with its FakeAppServer;
// here gasho-daemon runs the fake codex (fakes/codex.ts), which names the same fake app-server, the scene's own
// (lib/codex.ts, recorded as the party "codex"), and is asked from the fake Gasho server (session.launch with agent
// "codex", session.input, session.interrupt, permission.answer, transcript.get, session.remove). What the original
// reads of CodexSessions is in the sessions and the hook events gasho-daemon sends. The tests at 405 and 417 (the
// order of reconnections) and 462 are R, and 429 is I.
import fs from "node:fs";
import path from "node:path";
import { AppServer, FAKE_CODEX, THREAD, until } from "../lib/codex.ts";
import type { Daemon } from "../lib/daemon.ts";
import type { Connection, Gasho } from "../lib/gasho.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

interface Row {
  sessionId: string;
  status: string;
  name?: string;
  pendingInputs?: number;
  permissionRequests?: unknown[];
}

/** gasho-daemon with Codex logged in and its app-server, and a session of Codex (thread-1) started in `<dir>/work`. */
async function launched(s: Scene, name?: string): Promise<{ g: Gasho; d: Daemon; c: Connection; server: AppServer }> {
  let server: AppServer | undefined;
  const { g, d, c } = await s.connected({ env: { GASHO_CODEX_BIN: FAKE_CODEX } }, (d) => {
    server = AppServer.for(s, d);
  });
  const cwd = path.join(d.dir, "work");
  fs.mkdirSync(cwd);
  await c.command({ type: "session.launch", agent: "codex", cwd, ...(name ? { name } : {}) }, 60_000);
  await s.settle(1500);
  return { g, d, c, server: server! };
}

/** Waits for the sessions that show thread-1 so (dropping those told before), then for all to be quiet. */
async function shown(s: Scene, c: Connection, ok: (r: Row) => boolean, ms = 20_000): Promise<void> {
  await c.next((m) => m.type === "sessions" && (m.sessions as Row[]).some((x) => x.sessionId === THREAD && ok(x)), ms);
  await s.settle(1000);
}

const input = (c: Connection, text: string) => c.command({ type: "session.input", sessionId: THREAD, text }, 30_000);

const page = (c: Connection, limit: number, before?: number) => {
  const requestId = `t-${before ?? "latest"}-${limit}`;
  c.send({ type: "transcript.get", requestId, sessionId: THREAD, limit, ...(before === undefined ? {} : { before }) });
  return c.next((m) => m.type === "transcript.page" && m.requestId === requestId);
};

/** Waits for gasho-daemon to tell the hook event `event` of thread-1, then for all to be quiet. */
async function told(s: Scene, c: Connection, event: string, ms = 20_000): Promise<void> {
  await c.next((m) => JSON.stringify(m).includes(`"event":"${event}"`), ms);
  await s.settle(1000);
}

scenario("codex-sessions.test.ts:144", "a session starts with its folder alone, and shows as a session of Codex", async (s) => {
  await launched(s, "調査");
});

scenario("codex-sessions.test.ts:162", "a thread's status follows what Codex says, and the name Codex gives it is taken", async (s) => {
  const { c, server } = await launched(s);
  server.notify("thread/status/changed", { status: { type: "active", activeFlags: ["waitingOnApproval"] } });
  await shown(s, c, (x) => x.status === "waiting");
  server.notify("thread/name/updated", { threadName: "テストの追加" });
  await shown(s, c, (x) => x.name === "テストの追加");
});

scenario("codex-sessions.test.ts:172", "an input to an idle session starts a turn; while it works, inputs wait and go one at a time", async (s) => {
  const { c, server } = await launched(s);
  await input(c, "1つ目");
  await input(c, "2つ目");
  await input(c, "3つ目");
  await shown(s, c, (x) => x.pendingInputs === 2);
  c.drop("sessions");
  server.notify("thread/status/changed", { status: { type: "idle" } });
  await until("the second input", () => server.called("turn/start").length === 2);
  await shown(s, c, (x) => x.pendingInputs === 1);
});

scenario("codex-sessions.test.ts:191", "an input that Codex refuses is said to be refused, and does not wait", async (s) => {
  const { c, server } = await launched(s);
  server.handlers.set("turn/start", () => {
    throw new Error("thread is archived");
  });
  await input(c, "x");
  await s.settle(1500);
});

scenario("codex-sessions.test.ts:203", "when Codex refuses a waiting input, the inputs after it are still sent", async (s) => {
  const { c, server } = await launched(s);
  await input(c, "1つ目");
  await input(c, "2つ目");
  await input(c, "3つ目");
  await s.settle(1500);
  let refused = false;
  server.handlers.set("turn/start", () => {
    if (refused) return { turn: { id: "turn-3", status: "inProgress" } };
    refused = true;
    throw new Error("too long");
  });
  c.drop("sessions");
  server.notify("thread/status/changed", { status: { type: "idle" } });
  await until("the third input", () => server.called("turn/start").length === 3);
  await shown(s, c, (x) => x.pendingInputs === undefined);
});

scenario("codex-sessions.test.ts:222", "when a turn ends before turn/start is answered, the input waiting behind it is sent", async (s) => {
  const { c, server } = await launched(s);
  let second: Promise<unknown> | undefined;
  server.handlers.set("turn/start", async () => {
    const n = server.called("turn/start").length;
    const id = `fast-${n}`;
    // The second input is answered (it waits) before the first turn ends: else which gasho-daemon tells first, that
    // answer or the turn's Stop, depends on when each is done.
    if (n === 1) await second;
    server.notify("thread/status/changed", { status: { type: "active", activeFlags: [] } });
    server.notify("turn/completed", { turn: { id, status: "completed" } });
    server.notify("thread/status/changed", { status: { type: "idle" } });
    return { turn: { id, status: "completed" } };
  });
  const first = input(c, "1つ目");
  second = input(c, "2つ目");
  await Promise.all([first, second]);
  await until("the second input", () => server.called("turn/start").length === 2);
  await s.settle(1500);
});

scenario("codex-sessions.test.ts:240", "the events of a turn are those the Gasho server makes notifications from", async (s) => {
  const { c, server } = await launched(s);
  await input(c, "お願いします");
  await s.settle(1000);
  server.notify("turn/started", { turn: { id: "turn-1", status: "inProgress" } });
  await told(s, c, "UserPromptSubmit");
  server.notify("item/completed", { item: { type: "agentMessage", id: "m1", text: "終わりました" } });
  server.notify("turn/completed", { turn: { id: "turn-1", status: "completed", items: [] } });
  await told(s, c, "Stop");
  server.notify("turn/completed", { turn: { id: "turn-2", status: "failed", error: { message: "上限です" } } });
  await told(s, c, "StopFailure");
});

scenario("codex-sessions.test.ts:258", "an interrupted turn stops by its id, leaves its mark, and is no Stop", async (s) => {
  const { c, server } = await launched(s);
  await input(c, "x");
  await s.settle(1000);
  await c.command({ type: "session.interrupt", sessionId: THREAD });
  await until("the interrupt", () => server.called("turn/interrupt").length === 1);
  server.notify("turn/completed", { turn: { id: "turn-1", status: "interrupted" } });
  await s.settle(1500);
  await c.command({ type: "session.interrupt", sessionId: THREAD });
  await s.settle(1000);
});

scenario("codex-sessions.test.ts:270", "an approval shows until it is answered, and the answer goes back to Codex", async (s) => {
  const { c, server } = await launched(s);
  server.ask(11, "item/commandExecution/requestApproval", { command: "rm a", proposedExecpolicyAmendment: ["rm", "a"] });
  await shown(s, c, (x) => x.permissionRequests?.length === 1);
  c.drop("sessions");
  await c.command({ type: "permission.answer", sessionId: THREAD, permissionId: "codex-11", decision: "always" });
  await until("the answer", () => server.answers.length === 1);
  await shown(s, c, (x) => x.permissionRequests === undefined);
  await c.command({ type: "permission.answer", sessionId: THREAD, permissionId: "codex-11", decision: "allow" });
  await s.settle(1000);
});

scenario("codex-sessions.test.ts:286", "an approval answered elsewhere goes away", async (s) => {
  const { c, server } = await launched(s);
  server.ask(12, "item/commandExecution/requestApproval", { command: "ls" });
  await shown(s, c, (x) => x.permissionRequests?.length === 1);
  c.drop("sessions");
  server.notify("serverRequest/resolved", { requestId: 12 });
  await shown(s, c, (x) => x.permissionRequests === undefined);
});

scenario("codex-sessions.test.ts:296", "what Gasho cannot answer is refused at once; another client's thread is left to that client", async (s) => {
  const { server } = await launched(s);
  server.ask(13, "mcpServer/elicitation/request", {});
  await until("the refusal", () => server.answers.length === 1);
  server.ask(14, "item/commandExecution/requestApproval", { threadId: "someone-elses", command: "ls" });
  server.notify("thread/status/changed", { threadId: "someone-elses", status: { type: "active", activeFlags: [] } });
  await s.settle(1500);
});

scenario("codex-sessions.test.ts:312", "the conversation is read page by page, and what comes later is added once", async (s) => {
  const { c, server } = await launched(s);
  server.handlers.set("thread/turns/list", (p) =>
    p.cursor ? { data: [{ id: "t2", status: "interrupted" }], nextCursor: null } : { data: [{ id: "t1", status: "completed" }], nextCursor: "next-turns" },
  );
  server.handlers.set("thread/items/list", (p) =>
    p.cursor
      ? { data: [{ turnId: "t2", item: { type: "userMessage", id: "u2", content: [{ type: "text", text: "b" }] } }], nextCursor: null }
      : { data: [{ turnId: "t1", item: { type: "userMessage", id: "u1", content: [{ type: "text", text: "a" }] } }], nextCursor: "next-items" },
  );
  await page(c, 2);
  await page(c, 2, 1);
  const item = { type: "agentMessage", id: "m9", text: "c" };
  server.notify("item/completed", { item });
  server.notify("item/completed", { item });
  await s.settle(1500);
  await page(c, 10);
});

scenario("codex-sessions.test.ts:338", "a thread with no message yet has an empty conversation", async (s) => {
  const { c, server } = await launched(s);
  server.handlers.set("thread/turns/list", () => {
    throw new Error("thread thread-1 is not materialized yet; thread/turns/list is unavailable before first user message");
  });
  await page(c, 80);
});

scenario("codex-sessions.test.ts:348", "after the connection ends, it connects again: the thread is loaded, waiting inputs go, and an approval is not told twice", async (s) => {
  const { c, server } = await launched(s);
  server.ask(15, "item/commandExecution/requestApproval", { command: "ls" });
  await shown(s, c, (x) => x.permissionRequests?.length === 1);
  c.drop("sessions");
  server.dropClients();
  await shown(s, c, (x) => x.status === "unknown");
  await input(c, "待っている発言");
  await until("the thread loaded again", () => server.called("thread/resume").length === 1, 15_000);
  await until("the input sent", () => server.called("turn/start").length === 1);
  await until("connected", () => server.clients.size === 1);
  await s.settle(1000);
  c.drop("sessions");
  server.ask(15, "item/commandExecution/requestApproval", { command: "ls" });
  await shown(s, c, (x) => x.permissionRequests?.length === 1);
}, { timeout: 120_000 });

scenario("codex-sessions.test.ts:369", "a turn that ended while the connection was gone is told, and its messages reach the browsers", async (s) => {
  const { c, server } = await launched(s);
  await page(c, 80);
  await input(c, "長い作業");
  await s.settle(1000);
  server.handlers.set("thread/turns/list", () => ({ data: [{ id: "turn-1", status: "completed" }], nextCursor: null }));
  server.handlers.set("thread/items/list", () => ({ data: [{ turnId: "turn-1", item: { type: "agentMessage", id: "m1", text: "終わりました" } }], nextCursor: null }));
  server.dropClients();
  await told(s, c, "Stop");
}, { timeout: 120_000 });

scenario("codex-sessions.test.ts:445", "a thread that could not be loaded is loaded again, and the input waiting for it goes", async (s) => {
  const { d, c, server } = await launched(s);
  let failures = 1;
  // Loaded again only once the input waits for it.
  let sent = () => {};
  const waiting = new Promise<void>((resolve) => {
    sent = resolve;
  });
  server.handlers.set("thread/resume", async (p) => {
    if (failures-- > 0) throw new Error("the thread is busy loading");
    await waiting;
    return { thread: { id: p.threadId, cwd: path.join(d.dir, "work"), status: { type: "idle" }, name: null, createdAt: 100, updatedAt: 200 }, model: "gpt-test" };
  });
  c.drop("sessions");
  server.dropClients();
  await until("the failed load", () => server.called("thread/resume").length === 1, 15_000);
  await shown(s, c, (x) => x.status === "unknown");
  await input(c, "待っている発言");
  sent();
  await until("loaded again", () => server.called("thread/resume").length === 2, 15_000);
  await until("usable", () => server.called("turn/start").length === 1);
  // Its turn ends: what is shown then does not depend on when gasho-daemon told the turn's start.
  server.notify("thread/status/changed", { status: { type: "idle" } });
  await shown(s, c, (x) => x.status === "idle" && x.pendingInputs === undefined);
}, { timeout: 120_000 });

scenario("codex-sessions.test.ts:475", "a thread Codex no longer has is taken off the list", async (s) => {
  const { g, d, server } = await launched(s);
  server.dropClients();
  server.handlers.set("thread/resume", () => {
    throw new Error(`no rollout found for thread id ${THREAD}`);
  });
  await s.settle(1500);
  // Started again, it loads the thread from its file.
  await d.stop();
  d.start();
  const c = await g.welcome(2);
  await c.next((m) => m.type === "sessions" && (m.sessions as Row[]).length === 0, 20_000);
  await s.settle(1500);
}, { timeout: 120_000 });

scenario("codex-sessions.test.ts:488", "removing a session stops its turn and leaves the thread; the conversation stays with Codex", async (s) => {
  const { g, d, c } = await launched(s);
  await input(c, "x");
  await s.settle(1000);
  await c.command({ type: "session.remove", sessionId: THREAD }, 30_000);
  await s.settle(1500);
  s.fact("codex-threads.json", JSON.parse(fs.readFileSync(path.join(d.stateDir, "codex-threads.json"), "utf8")));
  await d.stop();
  d.start();
  await g.welcome(2);
  await s.settle(3000);
}, { timeout: 120_000 });
