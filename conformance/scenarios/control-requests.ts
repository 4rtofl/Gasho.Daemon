// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The control socket's requests: each op with every field missing or of the wrong type, and ops that are fine but name
// what is not there.
import { scenario } from "../lib/scenario.ts";

const OPS: Record<string, Record<string, unknown>> = {
  "session.launch": { cwd: "/nonexistent" },
  "session.fork": { sessionId: "s" },
  "session.input": { sessionId: "s", text: "t" },
  "session.rename": { sessionId: "s", name: "n" },
  "session.wait": { sessionId: "s", for: "f", then: "t" },
  "session.answer": { sessionId: "s", id: "i", answers: ["a"] },
  "session.list": {},
  "session.remove": { sessionId: "s" },
  "schedule.create": { sessionId: "s", text: "t", sendAt: 4102444800000 },
  "schedule.list": {},
  "schedule.cancel": { id: "i" },
  "worktree.remove": { path: "/nonexistent" },
  "worktree.name": { path: "/nonexistent", name: "n" },
  "daemon.status": {},
  "daemon.update": { version: "9.9.9" },
  "account.list": {},
  "account.add-api": { name: "n", url: "http://127.0.0.1:1", model: "m", key: "k", contextTokens: 1 },
  "account.remove": { id: "x" },
  "automation.list": {},
  "automation.add": { automation: { name: "n" } },
  "automation.update": { id: "x", automation: { name: "n" } },
  "automation.set": { id: "x", enabled: true },
  "automation.remove": { id: "x" },
  "automation.runs": { id: "x", limit: 1 },
  "screen.call": { tool: "screen_devices", args: {}, key: "k" },
  "orchestration.call": { tool: "orchestration_roster", args: {}, key: "k" },
};

scenario("control-requests:fields", "every op with each field missing and of a wrong type", async (s) => {
  const { d } = await s.connected();
  s.condensed = true;
  for (const [op, fields] of Object.entries(OPS)) {
    for (const k of Object.keys(fields)) {
      const { [k]: _, ...rest } = fields;
      await s.control(d, { op, ...rest });
      await s.control(d, { op, ...fields, [k]: 5.5 });
      if (typeof fields[k] === "string") await s.control(d, { op, ...fields, [k]: "" });
    }
  }
  await s.settle(1000);
}, { timeout: 180_000 });

scenario("control-requests:valid", "every op well formed, naming what is not there", async (s) => {
  const { d } = await s.connected();
  s.condensed = true;
  for (const [op, fields] of Object.entries(OPS)) {
    if (op === "session.launch" || op === "daemon.update") continue;
    await s.control(d, { op, ...fields });
  }
  await s.control(d, undefined, "[]");
  await s.control(d, undefined, "5");
  await s.control(d, undefined, "{}");
  await s.control(d, { op: 7 });
  await s.control(d, undefined, `{"op":"session.list","pad":"${"x".repeat(100_000)}"}`);
  await s.settle(1500);
}, { timeout: 180_000 });
