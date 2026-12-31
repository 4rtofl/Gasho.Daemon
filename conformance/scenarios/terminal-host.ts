// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-terminal-host: its subcommands (the status line relay and the hooks) and its socket, the screen it keeps of
// what the program writes, keys and paste, viewers and their sizes, and how it ends.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { sleep } from "../lib/record.ts";
import { type Scene, scenario } from "../lib/scenario.ts";
import { hookServer, hostCommand, Terminal } from "../lib/terminal.ts";

/** A folder of the scene's, short enough for its sockets, removed at the end. */
function folder(s: Scene): string {
  const dir = fs.mkdtempSync(path.join(process.env.CONFORMANCE_TMP ?? os.tmpdir(), "t-"));
  s.secret(dir, "<dir>");
  s.afterwards(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

scenario("terminal-host:usage", "no arguments, --version, a config that is not there or broken", async (s) => {
  const d = folder(s);
  s.fact("none", await hostCommand(d, [], ""));
  s.fact("version", await hostCommand(d, ["--version"], ""));
  s.fact("missing", await hostCommand(d, [path.join(d, "no.json")], ""));
  for (const [i, text] of ["{", "[]", "{}", JSON.stringify({ name: "n" }), JSON.stringify({ name: "n", socket: "s", file: "f", cwd: "c", cols: -1, rows: 1 })].entries()) {
    const f = path.join(d, `c${i}.json`);
    fs.writeFileSync(f, text);
    s.fact(`config ${i}`, await hostCommand(d, [f], ""));
  }
  fs.writeFileSync(path.join(d, "nof.json"), JSON.stringify({ name: "n", socket: path.join(d, "s"), file: "/nonexistent", cwd: d, cols: 10, rows: 5 }));
  // It listens and its program ends at about the same time: the lines it prints, in either order.
  const r = await hostCommand(d, [path.join(d, "nof.json")], "");
  // Without their times first: those would decide the order.
  s.fact("no program", { ...r, stdout: r.stdout.split("\n").map((l) => l.replace(/^\S+Z /, "")).sort() });
});

const HOOK_INPUTS = [
  "",
  "not json",
  "{}",
  "[1]",
  JSON.stringify({ hook_event_name: "PreToolUse", session_id: "s", tool_name: "Agent", tool_input: { isolation: "worktree" } }),
  JSON.stringify({ tool_name: "Task", tool_input: { isolation: "worktree" } }),
  JSON.stringify({ tool_name: "EnterWorktree", tool_input: {} }),
  JSON.stringify({ tool_name: "Agent", tool_input: { subagent_type: "Explore" } }),
  JSON.stringify({ tool_name: "Bash", tool_input: { command: "git worktree add ../x" } }),
];

scenario("terminal-host:worktree-guard", "worktree-guard-hook: what it refuses and lets through", async (s) => {
  const d = folder(s);
  for (const [i, stdin] of HOOK_INPUTS.entries()) s.fact(`${i}`, await hostCommand(d, ["worktree-guard-hook"], stdin));
});

scenario("terminal-host:chat-read", "chat-read-hook: only the attached files of the session may be read", async (s) => {
  const d = folder(s);
  const attachments = path.join(d, "att");
  fs.mkdirSync(path.join(attachments, "s1"), { recursive: true });
  fs.mkdirSync(path.join(attachments, "s2"), { recursive: true });
  fs.writeFileSync(path.join(attachments, "s1", "a.txt"), "a");
  fs.writeFileSync(path.join(attachments, "s2", "b.txt"), "b");
  fs.writeFileSync(path.join(d, "secret"), "x");
  fs.symlinkSync(path.join(d, "secret"), path.join(attachments, "s1", "link"));
  fs.mkdirSync(path.join(attachments, "s1", "sub"));
  const call = (session_id: unknown, file_path: unknown, tool_name = "Read") => JSON.stringify({ session_id, tool_name, tool_input: { file_path } });
  const file = (p: string) => path.join(attachments, p);
  const calls = [
    call("s1", file("s1/a.txt")), call("s1", file("s2/b.txt")), call("s1", file("s1/link")), call("s1", file("s1/sub")), call("s1", file("s1/none")),
    call("s1", file("s1/../s2/b.txt")), call("s1", "a.txt"), call("", file("s1/a.txt")), call("../s2", file("s2/b.txt")), call("s1", file("s1/a.txt"), "Bash"),
    call(1, file("s1/a.txt")), call("s1", 2), "", "{}",
  ];
  for (const [i, stdin] of calls.entries()) s.fact(`${i}`, await hostCommand(d, ["chat-read-hook", attachments], stdin));
  s.fact("no argument", await hostCommand(d, ["chat-read-hook"], calls[0]!));
});

const PERMISSION = { session_id: "s", hook_event_name: "PermissionRequest", tool_name: "AskUserQuestion", tool_input: { questions: [{ question: "Which?", header: "h", options: [{ label: "A" }, { label: "B" }] }] } };
const decided = (decision: unknown) => JSON.stringify({ hookSpecificOutput: { hookEventName: "PermissionRequest", decision } });

scenario("terminal-host:question-hook", "question-hook: what it posts, and which answers it prints", async (s) => {
  const d = folder(s);
  const sent = PERMISSION.tool_input;
  const replies = [
    decided({ behavior: "allow", updatedInput: { ...sent, answers: { "Which?": "A" } } }),
    decided({ behavior: "allow", updatedInput: { ...sent, answers: {} } }),
    decided({ behavior: "allow", updatedInput: { ...sent, answers: { nope: "A" } } }),
    decided({ behavior: "allow", updatedInput: { answers: { "Which?": "A" } } }),
    decided({ behavior: "allow", updatedInput: sent }),
    decided({ behavior: "deny" }),
    decided({ behavior: "deny", message: "no", interrupt: true }),
    decided({ behavior: "deny", message: 1, interrupt: "x" }),
    decided({ behavior: "maybe" }),
    JSON.stringify({ hookSpecificOutput: { hookEventName: "Other", decision: { behavior: "deny" } } }),
    "not json",
    "",
  ];
  let next = 0;
  const server = await hookServer(d, () => ({ body: replies[next++] ?? "" }));
  s.afterwards(server.close);
  for (const i of replies.keys()) s.fact(`${i}`, await hostCommand(d, ["question-hook", server.file], JSON.stringify(PERMISSION), i % 2 ? { GASHO_STATUSLINE_SECRET: "shh" } : {}));
  s.fact("not json", await hostCommand(d, ["question-hook", server.file], "oops"));
  s.fact("relative", await hostCommand(d, ["question-hook", "h.sock"], JSON.stringify(PERMISSION)));
  s.fact("nobody", await hostCommand(d, ["question-hook", path.join(d, "none")], JSON.stringify(PERMISSION)));
  s.fact("bad secret", await hostCommand(d, ["question-hook", server.file], JSON.stringify(PERMISSION), { GASHO_STATUSLINE_SECRET: "a\nb" }));
  s.fact("got", server.got);
});

scenario("terminal-host:prompt-hook", "prompt-hook: what it posts and what it tells Claude", async (s) => {
  const d = folder(s);
  const replies: { status?: number; body: string }[] = [
    { body: JSON.stringify({ hookSpecificOutput: { hookEventName: "UserPromptSubmit", additionalContext: "told\n改行", extra: 1 } }) },
    { body: JSON.stringify({ hookSpecificOutput: { hookEventName: "UserPromptSubmit" } }) },
    { body: JSON.stringify({ hookSpecificOutput: { hookEventName: "Other", additionalContext: "x" } }) },
    { body: "{}" },
    { status: 500, body: "{}" },
    { body: "" },
  ];
  let next = 0;
  const server = await hookServer(d, () => replies[next++]);
  s.afterwards(server.close);
  const input = JSON.stringify({ session_id: "s", hook_event_name: "UserPromptSubmit", prompt: "p" });
  for (const i of [...replies.keys(), replies.length]) s.fact(`${i}`, await hostCommand(d, ["prompt-hook", server.file], input, { GASHO_STATUSLINE_SECRET: "k" }));
  s.fact("got", server.got);
});

scenario("terminal-host:statusline-relay", "statusline-relay: what it posts, the user's own command, and how long it waits", async (s) => {
  const d = folder(s);
  const server = await hookServer(d, (_p, body) => (body.includes("slow") ? undefined : { body: "ok" }));
  s.afterwards(server.close);
  const input = JSON.stringify({ session_id: "s", context_window: { used: 1 }, rate_limits: { five_hour: 2 }, model: { id: "m" }, cwd: "/" });
  const env = { GASHO_HOOK_SOCKET: server.file, GASHO_STATUSLINE_SECRET: "shh", GASHO_STATUSLINE_URL: "u" };
  s.fact("plain", await hostCommand(d, ["statusline-relay"], input, env));
  s.fact("command", await hostCommand(d, ["statusline-relay"], input, { ...env, GASHO_STATUSLINE_COMMAND: 'echo "own:$(cat)"; echo "env:${GASHO_HOOK_SOCKET-unset} ${GASHO_STATUSLINE_COMMAND-unset}"; echo err >&2; exit 3' }));
  s.fact("failing command", await hostCommand(d, ["statusline-relay"], input, { ...env, GASHO_STATUSLINE_COMMAND: "kill -TERM $$" }));
  s.fact("not an object", await hostCommand(d, ["statusline-relay"], "[1]", env));
  s.fact("slow", await hostCommand(d, ["statusline-relay"], JSON.stringify({ session_id: "slow" }), { ...env, GASHO_STATUSLINE_SEND_MS: "200" }));
  s.fact("nobody", await hostCommand(d, ["statusline-relay"], input, { GASHO_HOOK_SOCKET: path.join(d, "none") }));
  s.fact("no socket", await hostCommand(d, ["statusline-relay"], input));
  s.fact("got", server.got);
});

/** Programs that write what a screen must keep, then wait. */
const SCREENS: Record<string, string> = {
  text: "printf 'hello\\nworld\\n\\ttab\\n'",
  colors: "printf '\\033[1;31mred\\033[0m \\033[4;38;5;123m256\\033[0m \\033[48;2;10;20;30mrgb\\033[0m \\033[7minv\\033[27m \\033[2;3;9mdim\\033[0m\\n'",
  wide: "printf '日本語の文 abc 全角！\\n絵文字😀👍🏽👨‍👩‍👧 é\\n'",
  wrap: "for i in $(seq 1 30); do printf 'word%d ' $i; done; printf '\\n'",
  scroll: "for i in $(seq 1 40); do echo line $i; done",
  cursor: "printf '\\033[2J\\033[3;5Hhere\\033[1;1Htop\\033[5;10H\\033[K*\\033[s\\033[8;1Hbottom\\033[u!'",
  erase: "printf 'aaaaaaaa\\nbbbbbbbb\\ncccccccc\\n\\033[2;4H\\033[1K\\033[3;3H\\033[J\\033[1;2H\\033[3@\\033[1;9H\\033[2P'",
  region: "printf '\\033[2;5r\\033[5;1Ha\\nb\\nc\\nd\\033[r\\033[L\\033[1M'",
  alt: "printf 'main\\n\\033[?1049h\\033[Halternate'",
  modes: "printf '\\033[?2004h\\033[?1h\\033[?25l\\033[?1000h\\033[?1006h\\033[5 qmodes'",
  charset: "printf '\\033(0lqqk\\033(B\\n\\033]0;title\\007\\033]8;;http://x\\007link\\033]8;;\\007\\n'",
  queries: "printf '\\033[6n\\033[c\\033[>c\\033[5n'; sleep 0.3; stty raw -echo; dd bs=64 count=1 2>/dev/null | od -c | head -3; stty sane",
  bytes: "printf 'a\\377b\\302c\\n\\033[999;999Hz\\033[0Kq'",
};

for (const [name, script] of Object.entries(SCREENS)) {
  scenario(`terminal-host:screen-${name}`, `the screen after writing ${name}: screen, and what a viewer is sent on attaching`, async (s) => {
    const d = folder(s);
    const t = await Terminal.start(d, { args: ["-c", `${script}; sleep 30`] });
    s.afterwards(() => t.stop());
    await sleep(800);
    s.fact("screen", await t.request({ op: "screen" }));
    const v = t.attach(40, 8);
    await sleep(300);
    s.fact("attached", v.joined());
    v.close();
    const small = t.attach(12, 4);
    await sleep(500);
    s.fact("attached small", small.joined());
    s.fact("screen small", await t.request({ op: "screen" }));
    small.close();
  });
}

scenario("terminal-host:requests", "the requests: hello, keys and paste, errors, viewers, resize and redraw, kill", async (s) => {
  const d = folder(s);
  const t = await Terminal.start(d, { args: ["-c", "stty -echo -icanon; printf 'ready\\n'; cat -v"] });
  s.afterwards(() => t.stop());
  await sleep(500);
  const hello = (await t.request({ op: "hello" })) as Record<string, unknown>;
  s.fact("hello", { ...hello, pid: typeof hello.pid, hostPid: typeof hello.hostPid, startedAt: typeof hello.startedAt });
  for (const m of [{ op: "keys", keys: ["a", "Enter", "Up", "Down", "Left", "Right", "Home", "End", "PageUp", "PageDown", "Delete", "Backspace", "Tab", "S-Tab", "Escape", "Space", "C-a", "M-b", "F1", "F12", "日"] }, { op: "keys", keys: ["NoSuchKey"] }, { op: "keys", keys: [1, null] }, { op: "keys" }, { op: "paste", text: "pa\nste\u001b[201~x" }, { op: "paste" }, { op: "paste", text: 5 }, { op: "nope" }, { nop: 1 }, "not json", "  "]) {
    s.fact(`request ${JSON.stringify(m)}`, await (typeof m === "string" && !m.trim() ? Promise.resolve("skipped") : t.request(m)));
  }
  await sleep(600);
  s.fact("screen", await t.request({ op: "screen" }));
  const v = t.attach(30, 6);
  await sleep(200);
  v.send({ in: "typed\n" });
  await sleep(200);
  v.send({ resize: [50, 10] });
  v.send({ resize: [1, 0] });
  v.send({ redraw: true });
  v.send("junk");
  v.send({ op: "hello" });
  await sleep(300);
  const second = t.attach(9, 3);
  await sleep(200);
  const two = (await t.request({ op: "hello" })) as Record<string, unknown>;
  s.fact("viewers", two.viewers);
  second.close();
  await sleep(200);
  s.fact("first viewer", v.joined());
  s.fact("kill", await t.request({ op: "kill" }));
  await v.closed;
  s.fact("viewer end", v.lines.at(-1));
  await t.exited;
  s.fact("files", fs.readdirSync(d).sort());
  s.fact("after", await t.request({ op: "hello" }));
});

scenario("terminal-host:exit", "a program that exits or is signalled: what viewers and requests are told, and the log", async (s) => {
  const d = folder(s);
  for (const [name, script] of [["code", "echo bye; sleep 0.5; exit 7"], ["signal", "sleep 0.5; kill -TERM $$"]]) {
    const t = await Terminal.start(d, { name, args: ["-c", script!] });
    s.afterwards(() => t.stop());
    const v = t.attach(40, 8);
    await sleep(1500);
    s.fact(`${name} viewer`, v.joined());
    const hello = (await t.request({ op: "hello" })) as Record<string, unknown>;
    s.fact(`${name} exited`, hello.exited);
    s.fact(`${name} keys`, await t.request({ op: "keys", keys: ["a"] }));
    s.fact(`${name} paste`, await t.request({ op: "paste", text: "a" }));
    s.fact(`${name} screen`, await t.request({ op: "screen" }));
    s.fact(`${name} log`, t.log.replace(/^\S+ /gm, "").replace(/pid \d+/g, "pid N"));
    await t.stop();
  }
});
