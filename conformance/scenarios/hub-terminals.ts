// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The Gasho server's terminals (terminal.*) on a session, and the messages no other scenario sends: hub.features,
// sessions.get, agent.defaults, orchestration.settings, machine.name, repo.*, account.*, session.* and schedule.*.
import { sleep } from "../lib/record.ts";
import { scenario } from "../lib/scenario.ts";

scenario("hub-terminals:terminal", "open, type, resize, redraw, close and end a terminal of a session", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  const id = await s.launched(d, c, "term");
  await s.settle(5000); // The session's screen is drawn.
  const send = async (m: unknown, ms = 1500) => {
    c.send(m);
    await s.settle(ms);
  };
  await send({ type: "terminal.open", terminal: "t1", sessionId: id, cols: 80, rows: 24 }, 3000);
  await send({ type: "terminal.input", terminal: "t1", data: "hi" });
  await send({ type: "terminal.resize", terminal: "t1", cols: 100, rows: 30 });
  await send({ type: "terminal.redraw", terminal: "t1" });
  await send({ type: "terminal.close", terminal: "t1" });
  await send({ type: "terminal.input", terminal: "t1", data: "closed" });
  await send({ type: "terminal.open", terminal: "t2", sessionId: "00000000-0000-4000-8000-0000000000ff", cols: 80, rows: 24 }, 3000);
  await send({ type: "terminal.open", terminal: "t3", sessionId: id, cols: 1, rows: 1 }, 3000);
  await send({ type: "terminal.end", terminal: "t3" }, 3000);
  await send({ type: "terminal.close", terminal: "nope" });
}, { timeout: 180_000 });

scenario("hub-terminals:settings", "hub.features, sessions.get, agent.defaults, orchestration.settings and machine.name", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  await s.launched(d, c, "one");
  for (const m of [
    { type: "hub.features", features: ["sessions.changed", "plugin.hub", "unknown"] },
    { type: "sessions.get" },
    { type: "agent.defaults", defaults: { claude: { model: "sonnet", effort: "high" } } },
    { type: "orchestration.settings", settings: { roles: [] } },
    { type: "machine.name", name: "renamed" },
    { type: "something.new", value: 1 },
    { type: "repo.cloneable" },
  ]) {
    c.send(m);
    await s.settle(2000);
  }
}, { timeout: 180_000 });

scenario("hub-terminals:sessions", "cancelInput, stopTask, pin, handoff and switchAccount, on sessions that are and are not", async (s) => {
  const { d, c } = await s.connected();
  s.condensed = true;
  const id = await s.launched(d, c, "one");
  const nope = "00000000-0000-4000-8000-0000000000ff";
  for (const sessionId of [id, nope]) {
    await c.command({ type: "session.pin", sessionId, pinned: true }, 30_000);
    await c.command({ type: "session.pin", sessionId, pinned: false }, 30_000);
    await c.command({ type: "session.cancelInput", sessionId, inputId: "none" }, 30_000);
    await c.command({ type: "session.stopTask", sessionId }, 30_000);
    await c.command({ type: "session.stopTask", sessionId, taskId: "none" }, 30_000);
    await c.command({ type: "session.switchAccount", sessionId, account: "none" }, 30_000);
    await c.command({ type: "session.handoff", sessionId, handoff: "none" }, 30_000);
  }
  await s.settle(2000);
}, { timeout: 200_000 });

scenario("hub-terminals:accounts", "account login start, code and cancel, logout and default, schedule of a session that is not", async (s) => {
  const { c } = await s.connected();
  s.condensed = true;
  await c.command({ type: "account.login.start", agent: "codex" }, 30_000);
  await c.command({ type: "account.login.code", loginId: "none", code: "x" }, 30_000);
  await c.command({ type: "account.login.cancel", loginId: "none" }, 30_000);
  await c.command({ type: "account.logout", agent: "claude", account: "none" }, 30_000);
  await c.command({ type: "account.default.set", agent: "claude", account: "none" }, 30_000);
  await c.command({ type: "schedule.create", sessionId: "00000000-0000-4000-8000-0000000000ff", text: "x", sendAt: Date.now() + 60_000 }, 30_000);
  await c.command({ type: "schedule.edit", id: "none", sendAt: Date.now() + 60_000 }, 30_000);
  await c.command({ type: "schedule.cancel", id: "none" }, 30_000);
  await sleep(500);
}, { timeout: 200_000 });
