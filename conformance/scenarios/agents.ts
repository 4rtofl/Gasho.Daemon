// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Sessions of Codex, Antigravity and Qwen Code (their ACP and app-server), with the Rust mocks as stand-ins: what
// gasho-daemon sends of each conversation and state while the mock runs its scenarios.
import path from "node:path";
import { type Agent, launch, say, withStandins } from "../lib/standins.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const AGENTS: Agent[] = ["codex", "antigravity", "qwen"];

/** The scenarios of the mocks' "/mock:<id>" that need no answer of the person's. */
const PLAIN = ["plain", "error", "long", "steps", "background", "turn-done", "turn-ask", "switches"];
const IDS: Record<Agent, string[]> = {
  codex: PLAIN,
  antigravity: PLAIN.filter((i) => i !== "background"),
  qwen: ["plain", "error", "switches"],
};

async function talk(s: Scene, agent: Agent, ids: string[]) {
  const { d, c } = await withStandins(s, [agent]);
  s.condensed = true;
  const id = await launch(s, d, c, agent);
  for (const i of ids) await say(s, c, id, `/mock:${i}`);
  c.send({ type: "transcript.get", requestId: "t", sessionId: id, limit: 50, turns: true });
  await s.settle(2000);
  await c.command({ type: "session.remove", sessionId: id });
  await s.settle(2000);
}

for (const agent of AGENTS) {
  for (const i of IDS[agent]) scenario(`agents:${agent}-${i}`, `${agent}: /mock:${i}`, (s) => talk(s, agent, [i]), { timeout: 120_000 });

  scenario(`agents:${agent}-permission`, `${agent}: a permission asked, allowed, then denied`, async (s) => {
    const { d, c } = await withStandins(s, [agent]);
    s.condensed = true;
    const id = await launch(s, d, c, agent);
    for (const decision of ["allow", "deny"]) {
      await c.command({ type: "session.input", sessionId: id, text: "/mock:ask" }, 30_000);
      const ask = (await c.next((m) => m.type === "hook" && JSON.stringify(m).includes("permission"), 20_000).catch(() => undefined)) as Record<string, unknown> | undefined;
      await s.settle(2000);
      const permissionId = JSON.stringify([ask, ...c.pending()]).match(/"(?:permissionId|id)":"([^"]+)"/)?.[1];
      await c.command({ type: "permission.answer", sessionId: id, permissionId: permissionId ?? "none", decision }, 30_000);
      await s.settle(2500);
    }
  }, { timeout: 120_000 });

  scenario(`agents:${agent}-interrupt`, `${agent}: interrupt and queued input while it writes`, async (s) => {
    const { d, c } = await withStandins(s, [agent]);
    s.condensed = true;
    const id = await launch(s, d, c, agent);
    await c.command({ type: "session.input", sessionId: id, text: "/mock:long" }, 30_000);
    await c.command({ type: "session.input", sessionId: id, text: "queued" }, 30_000);
    await c.command({ type: "session.interrupt", sessionId: id }, 30_000);
    await s.settle(3000);
  }, { timeout: 120_000 });

  scenario(`agents:${agent}-lifecycle`, `${agent}: rename, fork, end, resume, history and skills`, async (s) => {
    const { d, c } = await withStandins(s, [agent]);
    s.condensed = true;
    const id = await launch(s, d, c, agent, { name: "first" });
    await say(s, c, id, "hello");
    await c.command({ type: "session.rename", sessionId: id, name: "renamed" });
    await s.settle(1500);
    await c.command({ type: "session.skills", sessionId: id });
    await c.command({ type: "session.fork", sessionId: id, name: "forked" }, 60_000);
    await s.settle(3000);
    await c.command({ type: "session.end", sessionIds: [id] }, 30_000);
    await s.settle(2000);
    await c.command({ type: "session.history", cwd: path.join(d.dir, "work") }, 30_000);
    await c.command({ type: "session.resume", sessionId: id }, 60_000);
    await s.settle(3000);
    await say(s, c, id, "again");
  }, { timeout: 180_000 });

  scenario(`agents:${agent}-toggle`, `${agent}: effort, model, plan, goal and fast switched from the input`, async (s) => {
    const { d, c } = await withStandins(s, [agent]);
    s.condensed = true;
    const id = await launch(s, d, c, agent, { effort: "high" });
    await say(s, c, id, "/mock:switches", { plan: true, fast: true });
    await say(s, c, id, "/mock:switches", { plan: false, goal: true });
    await say(s, c, id, "/mock:switches", { effort: "low", model: "nope" });
    await say(s, c, id, "/mock:switches", { orchestration: true });
  }, { timeout: 180_000 });
}

scenario("agents:codex-question", "codex: a question, answered", async (s) => {
  const { d, c } = await withStandins(s, ["codex"]);
  s.condensed = true;
  const id = await launch(s, d, c, "codex");
  await c.command({ type: "session.input", sessionId: id, text: "/mock:question" }, 30_000);
  await s.settle(3000);
  await s.cli(d, ["session", "list", "--json"]);
  await s.cli(d, ["session", "answer", id]);
  await s.cli(d, ["session", "answer", id, "--answer", "表"]);
  await s.settle(3000);
}, { timeout: 120_000 });

scenario("agents:codex-figures", "codex: figures, images, files and G2RUSL cards of its replies", async (s) => {
  const { d, c } = await withStandins(s, ["codex"]);
  s.condensed = true;
  const id = await launch(s, d, c, "codex");
  for (const i of ["figures", "images", "g2-choose", "g2-wrong", "wait"]) await say(s, c, id, `/mock:${i}`);
  c.send({ type: "media.get", requestId: "m", sessionId: id, path: path.join(d.dir, "work", "gasho-mock", "mock-image.png"), offset: 0, length: 100 });
  await s.settle(2000);
}, { timeout: 180_000 });
