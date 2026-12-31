// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/claude-status.test.ts (P in Gasho.Daemon#31's list of scenes):
// whether Claude Code can be used, found by running the fake claude, as the Gasho server is told (capabilities). Email
// and organization details stay out of it. The tests at 22 and 27 (reading what claude prints) are R.
import type { Daemon } from "../lib/daemon.ts";
import { sleep } from "../lib/record.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

const status = (loggedIn: boolean, subscriptionType?: unknown) =>
  JSON.stringify({ loggedIn, subscriptionType, authMethod: "claude.ai", email: "someone@example.com", orgName: "組織" });
const version = (v: string) => ({ args: ["--version"], stdout: `${v} (Claude Code)\n` });

/** Once gasho-daemon has asked the fake claude whether it is logged in, and has told what it found. */
async function asked(s: Scene, d: Daemon): Promise<void> {
  const until = Date.now() + 20_000;
  const ran = (e: Record<string, unknown>) => (e.call as { args?: string[] } | undefined)?.args?.slice(0, 2).join(" ") === "auth status";
  while (!d.claudeLog().some(ran)) {
    if (Date.now() > until) throw new Error("claude auth status was not run in 20000 ms");
    await sleep(100);
  }
  await s.settle(1500);
}

scenario("claude-status.test.ts:38", "logged in: it can be used, and nothing about the person is kept", async (s) => {
  const g = await s.gasho();
  const d = await s.daemon();
  d.fake("claude", { answers: [version("2.1.327"), { args: ["auth", "status"], stdout: status(true, "pro") }] });
  await s.register(d, g);
  d.start();
  await g.welcome(1);
  await asked(s, d);
});

scenario("claude-status.test.ts:42", "not logged in: the command ends with an error, and its output still says so", async (s) => {
  const g = await s.gasho();
  const d = await s.daemon();
  d.fake("claude", { answers: [version("2.1.327"), { args: ["auth", "status"], stdout: status(false), exitCode: 1 }] });
  await s.register(d, g);
  d.start();
  await g.welcome(1);
  await asked(s, d);
});

scenario("claude-status.test.ts:46", "a claude that cannot be run, or too old to say, is in a state not known", async (s) => {
  const g = await s.gasho();
  // Not there at all.
  const missing = await s.daemon({ env: { GASHO_CLAUDE_BIN: "/nonexistent/claude" } });
  await s.register(missing, g);
  missing.start();
  await g.welcome(1);
  await s.settle(1500);
  await missing.stop();
  // Too old to have `auth status`.
  const old = await s.daemon();
  old.fake("claude", { answers: [version("2.0.0"), { args: ["auth", "status"], stderr: "error: unknown command 'auth'\n", exitCode: 1 }] });
  await s.register(old, g);
  old.start();
  await g.welcome(2);
  await asked(s, old);
});

scenario("claude-status.test.ts:51", "refreshClaude sends the model catalog again when the subscription changes", async (s) => {
  // The original reads Claude Code again while running (every 5 minutes); here gasho-daemon is started again instead.
  const g = await s.gasho();
  const d = await s.daemon();
  const options = [{ id: "opus", name: "Opus 5.5" }, { id: "fable", name: "Fable 5.2" }];
  await s.register(d, g);
  // The models as Claude Code's /model picker named them, kept by an earlier run.
  const fs = await import("node:fs");
  const path = await import("node:path");
  fs.writeFileSync(path.join(d.stateDir, "models.json"), `${JSON.stringify({ at: Date.now(), options })}\n`, { mode: 0o600 });
  const answers = (sub: string) => ({ answers: [version("2.1.332"), { args: ["auth", "status"], stdout: status(true, sub) }] });
  // Each time, once it has read Claude Code (it tells the capabilities again then).
  const read = (sub: string) => (m: Record<string, unknown>) => m.type === "capabilities" && m.claudeSubscriptionType === sub;
  d.fake("claude", answers("pro"));
  d.start();
  await (await g.welcome(1)).next(read("pro"), 20_000);
  await s.settle(1500);
  await d.stop();
  d.fake("claude", answers("max"));
  d.start();
  await (await g.welcome(2)).next(read("max"), 20_000);
  await s.settle(1500);
});
