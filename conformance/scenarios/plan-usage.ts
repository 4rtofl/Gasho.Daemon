// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/plan-usage.test.ts (P in Gasho.Daemon#31's list of scenes): the
// limits of the person's Claude plan, asked of Claude Code (`claude -p --input-format stream-json`, its get_usage
// control request) when the Gasho server asks for them (usage.get). The original runs askClaude with a shell script for
// Claude Code; here gasho-daemon is asked, and the fake claude records what it was run with and read. The other tests
// of the file (the parsing, the times it waits and stops Claude Code) are R.
import { scenario } from "../lib/scenario.ts";

/** What Claude Code 2.1.325 answered to get_usage on a Claude.ai plan without a 5-hour limit (fields cut down). */
const USAGE = {
  session: { total_cost_usd: 0, model_usage: {} },
  subscription_type: "max",
  rate_limits_available: true,
  rate_limits: {
    five_hour: null,
    seven_day: { utilization: 36, resets_at: "2026-11-18T08:00:00.027769+00:00", limit_dollars: null },
    seven_day_opus: null,
    seven_day_sonnet: null,
    tangelo: null,
    limits: [{ kind: "weekly_all", group: "weekly", percent: 36, resets_at: "2026-11-18T08:00:00.027769+00:00" }],
    model_scoped: [{ display_name: "Fable", utilization: 0, resets_at: "2026-11-18T08:00:00+00:00" }],
  },
  behaviors: null,
};

scenario("plan-usage.test.ts:90", "the requests are what Claude Code's stream-json takes; a Claude Code that cannot say is an error", async (s) => {
  const { d, c } = await s.connected();
  d.claude({ controls: { initialize: { response: { commands: [{ name: "usage" }] } }, get_usage: { error: "Unknown subtype: get_usage" } } });
  c.send({ type: "usage.get" });
  await c.next("usage", 60_000);
  await s.settle(1500);
});

scenario("plan-usage.test.ts:121", "the answer is given once Claude Code prints it, while it still runs, and it is started without hooks", async (s) => {
  const { d, c } = await s.connected();
  d.claude({ controls: { initialize: { response: { commands: [{ name: "usage" }] } }, get_usage: { response: USAGE } } });
  c.send({ type: "usage.get" });
  await c.next("usage", 60_000);
  await s.settle(1500);
});
