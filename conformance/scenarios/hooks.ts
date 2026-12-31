// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/hooks.test.ts (P in Gasho.Daemon#31's list of scenes): what the hook
// port takes and refuses, and what it passes on to the Gasho server. The tests at 64 (installHooks) is D, and those at
// 105 (a PreToolUse held until answered) and 152 (installedHookEvents) are R.
import { scenario } from "../lib/scenario.ts";

scenario("hooks.test.ts:14", "summarizeHook keeps the command, the notification type and the last message", async (s) => {
  const { d } = await s.connected();
  await s.hook(d, { hook_event_name: "PreToolUse", session_id: "s1", cwd: "/r", tool_name: "Bash", tool_input: { command: "touch perm-1.txt", description: "Create" } });
  await s.hook(d, { hook_event_name: "Notification", session_id: "s1", notification_type: "permission_prompt", message: "Claude needs your permission" });
  await s.hook(d, { hook_event_name: "Stop", session_id: "s1", last_assistant_message: "了解" });
  // Without an event's name: nothing is passed on.
  await s.hook(d, { session_id: "s1" });
});

scenario("hooks.test.ts:41", "summarizeHook marks the prompts Claude Code submits by itself (#91)", async (s) => {
  const { d } = await s.connected();
  for (const prompt of [
    "<task-notification>\n<task-id>b1</task-id>",
    '<agent-message from="a1">done</agent-message>',
    '<cross-session-message from="uds:/x.sock" from-name="x">hi',
    "テストを流して",
    '\n\n<pasted_content id="ab12">\n<task-notification>',
  ]) {
    await s.hook(d, { hook_event_name: "UserPromptSubmit", session_id: "s1", prompt });
  }
});

scenario("hooks.test.ts:50", "hooksConfig registers http hooks with a literal secret header and leaves out SessionStart", async (s) => {
  const d = await s.daemon();
  await s.cli(d, ["hooks", "print"]);
  await s.cli(d, ["hooks", "print"], { env: { GASHO_HOOK_SECRET: "s3cret" } });
});

scenario("hooks.test.ts:85", "hook server answers 200 at once and rejects a wrong secret", async (s) => {
  const { d } = await s.connected({ env: { GASHO_HOOK_SECRET: "s3cret" } });
  const body = { hook_event_name: "Stop", session_id: "s1" };
  await s.hook(d, body, { headers: { "x-gasho-secret": "nope" } });
  await s.hook(d, body);
  await s.hook(d, body, { headers: { "x-gasho-secret": "s3cret" } });
});

scenario("hooks.test.ts:129", "hook server refuses what a web page in a browser can send: an Origin, or a body that is not JSON (#99)", async (s) => {
  const { d } = await s.connected();
  const body = { hook_event_name: "Notification", session_id: "s1", message: "x" };
  for (const path of ["/hooks", "/statusline"]) {
    await s.hook(d, body, { path, headers: { "content-type": "application/json", origin: "https://example.com" } });
    await s.hook(d, body, { path, headers: { "content-type": "application/json", origin: "null" } });
    await s.hook(d, body, { path, headers: { "content-type": "text/plain" } });
    await s.hook(d, body, { path, headers: { "content-type": "application/x-www-form-urlencoded" } });
  }
  // JSON without Origin, as Claude Code sends it; the type's case and parameters do not matter.
  await s.hook(d, body, { headers: { "content-type": "Application/JSON; charset=utf-8" } });
});

scenario("hooks:tcp", "the hook port takes only what the sessions an older gasho-daemon started send: the rest is refused", async (s) => {
  const { d } = await s.connected();
  for (const p of ["/hooks", "/statusline", "/prompt", "/other"]) {
    await s.hook(d, { hook_event_name: "Stop", session_id: "s1" }, { tcp: true, path: p });
    await s.hook(d, { hook_event_name: "PreToolUse", session_id: "s1", tool_name: "AskUserQuestion", tool_input: {} }, { path: p });
  }
});

scenario("hooks:methods", "only a POST is taken, on the socket and on the port", async (s) => {
  const { d } = await s.connected();
  const body = { hook_event_name: "Stop", session_id: "s1" };
  for (const p of ["/hooks", "/statusline", "/prompt", "/other"]) {
    for (const method of ["GET", "PUT", "DELETE"]) {
      await s.hook(d, body, { path: p, method });
      await s.hook(d, body, { path: p, method, tcp: true });
    }
  }
});
