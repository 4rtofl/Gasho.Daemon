// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Scenarios from 4rtofl/Gasho's apps/daemon/test/permissions.test.ts (P in Gasho.Daemon#31's list of scenes): Claude
// Code's PermissionRequest hooks held at the hook port, listed to the Gasho server with the session, and answered from
// it (permission.answer). The tests at 230 (questionAnswers) and 303 (openQuestionRequest) are R.
import type { Connection } from "../lib/gasho.ts";
import type { Message } from "../lib/record.ts";
import { scenario, type Scene } from "../lib/scenario.ts";
import type { Daemon } from "../lib/daemon.ts";

const request = (extra: Record<string, unknown> = {}) => ({
  hook_event_name: "PermissionRequest",
  session_id: "s1",
  tool_name: "Bash",
  tool_input: { command: "npm test", description: "Run tests" },
  permission_suggestions: [{ type: "addRules", rules: [{ toolName: "Bash", ruleContent: "npm test:*" }], behavior: "allow", destination: "localSettings" }],
  ...extra,
});

type Req = { id: string; summary?: string; toolName: string };
const requestsOf = (m: Message) => ((m.sessions as { sessionId: string; permissionRequests?: Req[] }[]).find((x) => x.sessionId === "s1")?.permissionRequests ?? []);

/** The sessions message that lists `n` requests of s1, waited for. */
const listing = (c: Connection, n: number) => c.next((m) => m.type === "sessions" && requestsOf(m).length === n, 15_000);

/** gasho-daemon, connected, with the session s1 (started outside Gasho) listed. */
async function start(s: Scene): Promise<{ d: Daemon; c: Connection }> {
  const { d, c } = await s.connected();
  await s.session(d, c, { sessionId: "s1" });
  return { d, c };
}

/**
 * Sends a PermissionRequest, held until it is answered, and gives the id it is listed with, once gasho-daemon has also
 * passed the hook on (so that nothing it sends crosses what the scenario sends next).
 */
async function held(s: Scene, d: Daemon, c: Connection, n: number, body: Record<string, unknown>) {
  const reply = s.hook(d, body);
  const [m] = await Promise.all([listing(c, n), passed(c, body)]);
  return { reply, id: requestsOf(m).at(-1)?.id ?? "" };
}

/** The hook event gasho-daemon passes on for `body`, waited for. */
const passed = (c: Connection, body: Record<string, unknown>) =>
  c.next((m) => m.type === "hook" && (m.event as { event: string }).event === body.hook_event_name, 15_000);

/** A hook answered at once, waited for until gasho-daemon has passed it on. */
async function hook(s: Scene, d: Daemon, c: Connection, body: Record<string, unknown>) {
  await s.hook(d, body);
  await passed(c, body);
}

const answer = (c: Connection, permissionId: string, decision: string, extra: Record<string, unknown> = {}) =>
  c.command({ type: "permission.answer", sessionId: "s1", permissionId, decision, ...extra });

scenario("permissions.test.ts:28", "a request is held, listed with its input and what 'always' allows, and answered with Claude Code's decision", async (s) => {
  const { d, c } = await start(s);
  const { reply, id } = await held(s, d, c, 1, request());
  await answer(c, id, "always");
  await reply;
  await listing(c, 0);
  // Answered already: the second answer is an error.
  await answer(c, id, "allow");
});

scenario("permissions.test.ts:52", "allow and deny", async (s) => {
  const { d, c } = await start(s);
  const a = await held(s, d, c, 1, request());
  const b = await held(s, d, c, 2, request());
  // Only the session's own requests.
  await c.command({ type: "permission.answer", sessionId: "other-session", permissionId: a.id, decision: "allow" });
  await answer(c, a.id, "allow");
  await a.reply;
  await answer(c, b.id, "deny");
  await b.reply;
  await listing(c, 0);
});

scenario("permissions.test.ts:65", "'always' cannot be answered without a suggestion", async (s) => {
  const { d, c } = await start(s);
  const { reply, id } = await held(s, d, c, 1, request({ permission_suggestions: undefined }));
  await answer(c, id, "always");
  // Still held: let go of it at the end of the turn.
  await hook(s, d, c, { hook_event_name: "Stop", session_id: "s1" });
  await reply;
  await listing(c, 0);
});

scenario("permissions.test.ts:73", "answered elsewhere: the call's PostToolUse, the end of the turn, or the dialog closing let go of it with no decision", async (s) => {
  const { d, c } = await start(s);
  const a = await held(s, d, c, 1, request());
  const b = await held(s, d, c, 2, request({ tool_input: { command: "ls" } }));
  // Another call of the same tool does not settle it.
  await hook(s, d, c, { hook_event_name: "PostToolUse", session_id: "s1", tool_name: "Bash", tool_input: { command: "pwd" } });
  await hook(s, d, c, { hook_event_name: "PostToolUse", session_id: "s1", tool_name: "Bash", tool_input: { command: "ls" } });
  await b.reply;
  await listing(c, 1);
  await hook(s, d, c, { hook_event_name: "Stop", session_id: "s1" });
  await a.reply;
  await listing(c, 0);
  // The status settles a request only once it has been seen waiting.
  const e = await held(s, d, c, 1, request());
  await s.session(d, c, { sessionId: "s1", status: "busy" });
  await s.settle(1500);
  await s.session(d, c, { sessionId: "s1", status: "waiting" });
  // Busy again after waiting: let go of, in the same list.
  d.agent({ sessionId: "s1", cwd: `${d.dir}/work`, status: "busy" });
  await c.next((m) => m.type === "sessions" && requestsOf(m).length === 0, 15_000);
  await e.reply;
});

scenario("permissions.test.ts:96", "a request whose connection closed is dropped", async (s) => {
  const { d, c } = await start(s);
  const ac = new AbortController();
  const reply = s.hook(d, request(), { signal: ac.signal });
  await Promise.all([listing(c, 1), passed(c, request())]);
  ac.abort();
  await reply;
  await listing(c, 0);
});

scenario("permissions.test.ts:104", "'always' applies only the allow rules Claude Code suggests", async (s) => {
  const { d, c } = await start(s);
  const rule = { type: "addRules", rules: [{ toolName: "Bash", ruleContent: "git log:*" }], behavior: "allow", destination: "localSettings" };
  // As Claude Code sent them for a mkdir: a folder for the session and the edit mode. Neither is offered.
  const folderAndMode = [
    { type: "addDirectories", directories: ["/tmp/x"], destination: "session" },
    { type: "setMode", mode: "acceptEdits", destination: "session" },
  ];
  const a = await held(s, d, c, 1, request({ permission_suggestions: folderAndMode }));
  await answer(c, a.id, "deny");
  await a.reply;
  await listing(c, 0);
  const b = await held(s, d, c, 1, request({ permission_suggestions: [...folderAndMode, rule, { ...rule, behavior: "deny" }] }));
  await answer(c, b.id, "always");
  await b.reply;
  await listing(c, 0);
  const many = await held(s, d, c, 1, request({ permission_suggestions: [{ type: "addRules", rules: [{ toolName: "Read" }, { toolName: "Bash", ruleContent: "ls:*" }], behavior: "allow", destination: "session" }] }));
  await answer(c, many.id, "deny");
  await many.reply;
});

scenario("permissions.test.ts:128", "the hook server holds a PermissionRequest until it is answered, and answers other hooks at once", async (s) => {
  const { d, c } = await start(s);
  await hook(s, d, c, { hook_event_name: "Stop", session_id: "s1" });
  const { reply, id } = await held(s, d, c, 1, request());
  await answer(c, id, "allow");
  await reply;
  await listing(c, 0);
  // Claude Code gives up (closes the connection): the request is dropped.
  const ac = new AbortController();
  const gone = s.hook(d, request(), { signal: ac.signal });
  await Promise.all([listing(c, 1), passed(c, request())]);
  ac.abort();
  await gone;
  await listing(c, 0);
});

// AskUserQuestion's input as Claude Code sent it (2.1.325): the questions, without answers.
const questions = [
  {
    question: "Which color do you like?",
    header: "Color",
    options: [
      { label: "Red", description: "warm" },
      { label: "Blue", description: "cool", preview: "■ blue" },
    ],
    multiSelect: false,
  },
  {
    question: "Which fruits do you eat?",
    header: "Fruits",
    options: [
      { label: "Apple", description: "Apple" },
      { label: "Banana", description: "Banana" },
      { label: "Cherry", description: "Cherry" },
    ],
    multiSelect: true,
  },
];
const ask = () => request({ tool_name: "AskUserQuestion", tool_input: { questions }, permission_suggestions: undefined });

scenario("permissions.test.ts:191", "Claude's questions are listed as such, and answered with the answers in the tool's input", async (s) => {
  const { d, c } = await start(s);
  const { reply, id } = await held(s, d, c, 1, ask());
  // "allow" alone would leave Claude Code's dialog open: it is refused, and the request stays.
  await answer(c, id, "allow");
  await answer(c, id, "allow", { answers: [{ picked: [1] }] });
  await answer(c, id, "allow", { answers: [{ picked: [0, 1] }, { picked: [0] }] });
  await answer(c, id, "allow", { answers: [{ picked: [2] }, { picked: [0] }] });
  await answer(c, id, "always");
  await answer(c, id, "allow", { answers: [{ picked: [1] }, { picked: [2, 0], text: " and plums " }] });
  await reply;
  await listing(c, 0);
});

scenario("permissions.test.ts:244", "questions that are not as Claude Code sends them are a plain request, which cannot be allowed from Gasho", async (s) => {
  const { d, c } = await start(s);
  const { reply, id } = await held(s, d, c, 1, request({ tool_name: "AskUserQuestion", tool_input: { questions: [{ question: "?" }] }, permission_suggestions: undefined }));
  await answer(c, id, "allow", { answers: [{ picked: [0] }] });
  // Denying still works: Claude stops.
  await answer(c, id, "deny");
  await reply;
  await listing(c, 0);
});

scenario("permissions.test.ts:253", "a plan is listed with its title, approved with the plan as Claude Code sent it and the mode to go on in, or sent back", async (s) => {
  const { d, c } = await start(s);
  // As Claude Code sent it (2.1.325): the plan and its file are put into the input; no suggestions.
  const input = { plan: "# Plan: create hello.txt\n\n1. Create `hello.txt`.\n", planFilePath: "/home/u/.claude/plans/x.md" };
  const plan = () => request({ tool_name: "ExitPlanMode", tool_input: input, permission_suggestions: undefined });
  for (const extra of [{ mode: "auto" }, { mode: "bypassPermissions" }]) {
    const { reply, id } = await held(s, d, c, 1, plan());
    await answer(c, id, "allow", extra);
    await reply;
    await listing(c, 0);
  }
  // Sent back with what to change: Claude is told it and plans again, instead of stopping.
  for (const message of [" Name it farewell.txt ", "   "]) {
    const { reply, id } = await held(s, d, c, 1, plan());
    await answer(c, id, "deny", { message });
    await reply;
    await listing(c, 0);
  }
});

scenario("permissions.test.ts:288", "a question or a plan answered in the terminal is let go of at its PostToolUse, which carries the answers or no input", async (s) => {
  const { d, c } = await start(s);
  const q = await held(s, d, c, 1, ask());
  const p = await held(s, d, c, 2, request({ tool_name: "ExitPlanMode", tool_input: { plan: "# P", planFilePath: "/p.md" }, permission_suggestions: undefined }));
  // Another question does not settle it.
  await hook(s, d, c, { hook_event_name: "PostToolUse", session_id: "s1", tool_name: "AskUserQuestion", tool_input: { questions: [questions[0]], answers: {} } });
  await hook(s, d, c, { hook_event_name: "PostToolUse", session_id: "s1", tool_name: "AskUserQuestion", tool_input: { questions, answers: { "Which color do you like?": "Red" } } });
  await q.reply;
  await listing(c, 1);
  await hook(s, d, c, { hook_event_name: "PostToolUse", session_id: "s1", tool_name: "ExitPlanMode", tool_input: {} });
  await p.reply;
  await listing(c, 0);
});
