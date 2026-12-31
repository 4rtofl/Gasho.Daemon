// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/hook-relay.test.ts (P in Gasho.Daemon#31's list of scenes): how hooks
// go on to the Gasho server. The others (a Stop that waits for the plugins' answer) need a plugin, and are R.
import { scenario } from "../lib/scenario.ts";

scenario("hook-relay.test.ts:21", "with no plugin to ask, every hook goes at once", async (s) => {
  const { d, c } = await s.connected();
  await s.hook(d, { hook_event_name: "Stop", session_id: "s1" });
  await s.hook(d, { hook_event_name: "UserPromptSubmit", session_id: "s1", prompt: "次" });
  await c.next((m) => m.type === "hook" && (m.event as { event?: string } | undefined)?.event === "UserPromptSubmit");
});
