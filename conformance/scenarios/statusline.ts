// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/statusline.test.ts (P in Gasho.Daemon#31's list of scenes): the status
// line a session started from Gasho is given (the relay, keeping the user's), and the reports the relay sends to the
// hook port.
import fs from "node:fs";
import path from "node:path";
import type { Connection } from "../lib/gasho.ts";
import { type Scene, scenario } from "../lib/scenario.ts";

/** What Claude Code 2.1.325 passed to the status line after a first reply (a Claude.ai plan without a 5-hour limit). */
const AFTER_REPLY = {
  session_id: "00ac671e-4a2a-4519-a349-923e94127b77",
  cwd: "/home/u/repo",
  model: { id: "claude-haiku-5-5", display_name: "Haiku 5.5" },
  context_window: {
    total_input_tokens: 45615,
    total_output_tokens: 50,
    context_window_size: 1000000,
    current_usage: { input_tokens: 2, output_tokens: 50, cache_creation_input_tokens: 17761, cache_read_input_tokens: 27852 },
    used_percentage: 5,
    remaining_percentage: 95,
  },
  rate_limits: { seven_day: { used_percentage: 35, resets_at: 1794988800 } },
  cost: { total_cost_usd: 0.004 },
};

/** session.launch from the Gasho server in a trusted folder, waited for. */
async function launch(s: Scene, c: Connection, cwd: string, name: string) {
  await c.command({ type: "session.launch", cwd, name, trust: true }, 60_000);
  await s.settle(1500);
}

scenario("statusline.test.ts:59", "userStatusLine takes the folder's local settings, then its shared ones, then the user's", async (s) => {
  const { d, c } = await s.connected();
  const cwd = path.join(d.dir, "repo");
  fs.mkdirSync(path.join(cwd, ".claude"), { recursive: true });
  d.claude({});
  await launch(s, c, cwd, "none");
  fs.writeFileSync(path.join(d.home, ".claude", "settings.json"), JSON.stringify({ statusLine: { type: "command", command: "~/bin/line", padding: 1, refreshInterval: 5 } }));
  await launch(s, c, cwd, "user");
  fs.writeFileSync(path.join(cwd, ".claude", "settings.json"), JSON.stringify({ statusLine: { type: "command", command: "project-line" } }));
  await launch(s, c, cwd, "shared");
  // A local file that is not JSON is passed over, as one without a status line.
  fs.writeFileSync(path.join(cwd, ".claude", "settings.local.json"), "{ not json");
  await launch(s, c, cwd, "broken-local");
  fs.writeFileSync(path.join(cwd, ".claude", "settings.local.json"), JSON.stringify({ statusLine: { type: "command", command: "local-line", hideVimModeIndicator: true } }));
  await launch(s, c, cwd, "local");
}, { timeout: 240_000 });

scenario("statusline.test.ts:81", "statusLineLaunch makes the relay the status line, keeping the user's padding, interval and command", async (s) => {
  const { d, c } = await s.connected({ env: { GASHO_HOOK_SECRET: "s3cret" } });
  const cwd = path.join(d.dir, "repo");
  fs.mkdirSync(cwd);
  d.claude({});
  fs.writeFileSync(path.join(d.home, ".claude", "settings.json"), JSON.stringify({ statusLine: { type: "command", command: "~/bin/line --short", padding: 2, refreshInterval: 10 } }));
  await launch(s, c, cwd, "user");
}, { timeout: 120_000 });

scenario("statusline.test.ts:217", "the hook server passes what the relay sends to onStatusLine, with the same secret", async (s) => {
  const { d, c } = await s.connected({ env: { GASHO_HOOK_SECRET: "s3cret" } });
  await s.session(d, c, { sessionId: AFTER_REPLY.session_id });
  await s.hook(d, { session_id: AFTER_REPLY.session_id, context_window: AFTER_REPLY.context_window }, { path: "/statusline", headers: { "x-gasho-secret": "nope" } });
  await s.hook(d, { session_id: AFTER_REPLY.session_id, context_window: AFTER_REPLY.context_window }, { path: "/statusline", headers: { "x-gasho-secret": "s3cret" } });
  await c.next((m) => m.type === "sessions" && JSON.stringify(m).includes('"context"'), 15_000);
  // A status line update is not a hook.
  await s.hook(d, { session_id: AFTER_REPLY.session_id }, { path: "/other", headers: { "x-gasho-secret": "s3cret" } });
});

scenario("statusline.test.ts:266", "a Claude Code that a plugin runs in its own folder is no session, and its hooks are passed over", async (s) => {
  const { d, c } = await s.connected();
  const usage = path.join(d.dir, "data", "gasho", "plugin-data", "usage");
  fs.mkdirSync(usage, { recursive: true });
  d.agent({ sessionId: "s2", cwd: usage });
  await s.session(d, c, { sessionId: "s1" });
  await s.settle(2500);
  await s.hook(d, { hook_event_name: "SessionEnd", session_id: "s2", cwd: usage });
  await s.hook(d, { hook_event_name: "Stop", session_id: "s1", cwd: path.join(d.dir, "work") });
  await s.hook(d, { hook_event_name: "Stop", session_id: "s1" });
});

scenario("statusline.test.ts:283", "a status line report that changes nothing keeps the time of the reply it came from", async (s) => {
  const { d, c } = await s.connected();
  await s.session(d, c, { sessionId: AFTER_REPLY.session_id });
  const report = (body: unknown) => s.hook(d, body, { path: "/statusline" });
  await report(AFTER_REPLY);
  await s.settle(1500);
  await report(AFTER_REPLY);
  await s.settle(1500);
  // The next reply changes both.
  await report({
    ...AFTER_REPLY,
    context_window: { ...AFTER_REPLY.context_window, total_input_tokens: 60000, used_percentage: 6 },
    rate_limits: { seven_day: { used_percentage: 36, resets_at: 1794988800 } },
  });
  await s.settle(1500);
  // A report of a session gasho-daemon does not follow changes nothing.
  await report({ ...AFTER_REPLY, session_id: "other" });
});
