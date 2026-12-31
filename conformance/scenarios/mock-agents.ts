// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The mock agents of the implementation under test (GASHO_MOCK_AGENTS=1): the sample conversations, the accounts and the
// Reactions they set up, and a session of each mock's Claude Code, Codex and Antigravity running scenarios.
import fs from "node:fs";
import path from "node:path";
import { launch, say } from "../lib/standins.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const env = { GASHO_MOCK_AGENTS: "1", GASHO_MOCK_AGENTS_DELAY_MS: "30", GASHO_MOCK_SENJU_HUB: "/nonexistent" };

async function mocked(s: Scene) {
  const r = await s.connected({ env: { ...env } }, (d) => {
    d.env.GASHO_MOCK_AGENTS_FOLDER = path.join(d.dir, "work");
    fs.mkdirSync(path.join(d.dir, "work"), { recursive: true });
  });
  s.condensed = true;
  // A mock's use of its context and its tokens are read at moments of their own.
  s.unsteady = ["context", "tokens", "tokenHours", "costUSD"];
  return r;
}

scenario("mock-agents:start", "what the mocks set up: folders, sample conversations, Reactions, scheduled messages", async (s) => {
  const { d, c } = await mocked(s);
  const state = d.stateDir;
  const walk = (dir: string): string[] => fs.readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? walk(path.join(dir, e.name)) : [path.join(dir, e.name)]));
  s.fact("files", walk(path.join(state, "mock-agents")).map((f) => path.relative(state, f)).filter((f) => !f.includes("logged-out") && !/\/sessions\/\d+\.json/.test(f)).sort());
  for (const f of ["mock-agents/bin/claude", "mock-agents/automations.json", "scheduled-messages.json"]) s.file(path.join(state, f));
  c.send({ type: "session.history", requestId: "h", cwd: path.join(d.dir, "work") });
  await s.settle(2000);
});

for (const agent of ["claude", "codex", "antigravity"]) {
  const ids = agent === "claude" ? ["plain", "error", "long", "steps", "figures", "files", "subagent", "images"] : ["plain", "steps"];
  for (const i of ids) {
    scenario(`mock-agents:${agent}-${i}`, `the mock of ${agent}: /mock:${i}`, async (s) => {
      const { d, c } = await mocked(s);
      const id = await launch(s, d, c, agent);
      // Not say(): a state taken while it is still working is there in one run and not in another.
      await c.command({ type: "session.input", sessionId: id, text: `/mock:${i}` }, 30_000);
      // Until the work, what runs in the background and the reading of the context have all ended.
      await s.settle(i === "background" || i === "subagent" || i === "figures" ? 8000 : 3000);
      c.send({ type: "transcript.get", requestId: "t", sessionId: id, limit: 50, turns: true });
      await s.settle(2000);
    }, { timeout: 120_000 });
  }
}

scenario("mock-agents:login", "account login, code, cancel, default and logout with the mocks", async (s) => {
  const { c } = await mocked(s);
  for (const agent of ["claude", "codex", "antigravity"]) {
    const r = (await c.command({ type: "account.login.start", agent }, 30_000)) as { result: { loginId?: string } };
    await s.settle(1500);
    const loginId = r.result.loginId ?? "none";
    if (agent === "codex") await s.settle(4000);
    else await c.command({ type: "account.login.code", loginId, code: "123456" }, 30_000);
    await s.settle(2000);
    const r2 = (await c.command({ type: "account.login.start", agent }, 30_000)) as { result: { loginId?: string } };
    await c.command({ type: "account.login.cancel", loginId: r2.result.loginId ?? "none" }, 30_000);
    await c.command({ type: "account.login.cancel", loginId: r2.result.loginId ?? "none" }, 30_000);
    await s.settle(1500);
  }
  c.send({ type: "usage.get", agent: "claude" });
  await s.settle(3000);
}, { timeout: 180_000 });
