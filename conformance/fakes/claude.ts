#!/usr/bin/env -S node --disable-warning=ExperimentalWarning
// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The fake claude: 4rtofl/Gasho's e2e/harness/bin/claude.ts and run.ts (at 8720befb),
// with what comparing two gasho-daemons needs besides. Like that one, it answers from a table the scenario writes
// ($HOME/.gasho-e2e/claude.json, read at every call), answers `claude agents --json` and the control requests of
// `claude -p --input-format stream-json`, and run in a terminal of gasho-daemon (`claude --remote-control=<name> …`)
// it is a session that draws a prompt box, is listed by `claude agents` while it runs, and answers what it is sent.
// Besides:
//
// - every call is recorded with its environment, in $HOME/.gasho-e2e/claude.log.jsonl ({ call }), and so are what
//   a session is typed ({ keys }) and the signals it gets ({ signal })
// - a session can first draw the screens Claude Code draws before its prompt box, as launch.test.ts draws them
//   (Claude Code 2.1.323 in a 50-column pane): the trust question (`trust`, with Claude Code's warnings), with the
//   cursor on "No, exit" until Down, and not again in a folder once trusted; the question about the folder's MCP
//   servers after it (`mcp`); the explanation of Claude in Chrome when started with --chrome (`chrome`). Enter on
//   "No, exit", or Esc on the trust question, ends it
// - `exitAtOnce`: the session ends at once with that code, before it is listed (a Claude Code that failed to start)
// - `emptyAgents`: `claude agents --json` prints nothing (as when stopped at its time limit on a busy machine);
//   `sessionFile`: a session writes Claude Code's file of it (~/.claude/sessions/<pid>.json)
// - `listedAs`: a session is listed under that name, not the one --remote-control gave, until /rename (as Claude
//   Code lists a new session under a name of its own)
// - "/clear" typed in a session gives it a new id and a new transcript, in the same process
// - a reply (`replies`) can take a while (`delayMs`, the session working meanwhile) and record tokens (`usage`)
// - the lines `claude -p` reads are recorded too ({ stdin })
// - a reply can instead open a dialog (`ask`): Claude's calls go in the transcript (unless `transcript` is false), the
//   session waits (for `waitingFor`, in its row and file) with `screen` drawn in place of the prompt box, and Esc closes
//   it, as Claude Code stops then. With `hook`, the PermissionRequest hooks the session was started with (--settings)
//   are run on the first call (`times` at once): an answer they print closes the dialog, as Claude Code takes it
// - "/model" opens Claude Code 2.1.322's model picker (`picker`: the model and effort level it starts at, and a model
//   without xHigh, which ←/→ skip; `models`, its rows, if not Claude Code's): ↑/↓ move, ←/→ step the effort level, "s" sets both for this session only (on the
//   screen and in the transcript), Esc closes it; Enter, which would save the default for every session, is recorded
// - an empty box shows Claude Code's suggestion, drawn dim (`suggestion`); `footer` is the line under the box
// - a reply can show `above` right above the prompt box while it works (such as Claude Code's offer to set up auto
//   mode), and add `records` to the transcript after the message (such as Claude Code's title of the conversation);
//   with `titled`, /rename records the name, as Claude Code does; `box`: what someone types into the box meanwhile.
//   A message sent while it works waits until it has ended, and the session stays busy until then
// - "/effort ultracode on|off" switches ultracode for this session, as Claude Code says and records it
// - `dieOnPaste`: the session ends as soon as something is pasted into it (a Claude Code that ended before an input
//   was typed)
// - a reply can first run the hooks the session was started with on what Claude would call (`hooks`): what each prints
//   is recorded ({ hook, stdin, stdout })
import { spawn } from "node:child_process";
import { randomUUID } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";

const FAKES_DIR = ".gasho-e2e";

type ArgPattern = string | { re: string };
interface Answer {
  args: ArgPattern[];
  stdout?: string;
  stderr?: string;
  exitCode?: number;
  delayMs?: number;
}
interface AgentRow {
  pid?: number;
  cwd?: string;
  kind?: string;
  startedAt?: number;
  sessionId?: string;
  name?: string;
  status?: string;
  waitingFor?: string;
}
interface Ask {
  calls: { name: string; input: unknown }[];
  screen: string[];
  waitingFor: string;
  transcript?: boolean;
  hook?: boolean;
  times?: number;
  /** Asked only once this file of $HOME/.gasho-e2e exists (the scene makes it): until then, the session works. */
  after?: string;
  /** The hook is run before the dialog is shown. */
  hookFirst?: boolean;
}
const RULE_ = "─".repeat(50);
function trustScreen(onYes: boolean, warnings: string[]): string {
  return [
    RULE_,
    " Accessing workspace:",
    "",
    ` ${process.cwd()}`,
    "",
    " Quick safety check: Is this a project you",
    " created or one you trust? (Like your own code, a",
    " well-known open source project, or work from",
    " your team). If not, take a moment to review",
    " what's in this folder first.",
    "",
    " Claude Code'll be able to read, edit, and",
    " execute files here.",
    "",
    ...warnings.flatMap((w) => [...w.split("\n"), ""]),
    " Security guide",
    "",
    `${onYes ? "  " : " ❯"} No, exit`,
    `${onYes ? " ❯" : "  "} Yes, I trust this folder`,
    "",
    " Enter to confirm · Esc to cancel",
    "",
    "",
  ].join("\n");
}
const MCP_SCREEN = [
  RULE_,
  "  New MCP server found in this project: demo",
  "  MCP servers may execute code or access system",
  "  resources. All tool calls require approval.",
  "  Learn more in the MCP documentation.",
  "",
  "    Use this MCP server",
  "    Use this and all future MCP servers in this",
  "    project",
  "  ❯ Continue without using this MCP server",
  "",
  "  Enter to confirm · Esc to cancel",
  "",
].join("\n");
const CHROME_SCREEN = [
  RULE_,
  "  Claude in Chrome",
  "",
  "  Claude can use Chrome through its extension: open",
  "  sites, fill forms, take screenshots, record GIFs,",
  "  and read console logs and network requests.",
  "",
  "  Claude Code asks before Claude browses, clicks, or",
  "  types on a site, unless your permission mode or a",
  "  rule in /permissions answers for you. Sites you",
  "  approved in the extension don't carry over.",
  "",
  "  For more info, use /chrome or visit",
  "  https://code.claude.com/docs/en/chrome",
  "",
  "  Enter to continue · Esc to close",
  "",
].join("\n");
interface Table {
  answers?: Answer[];
  agents?: AgentRow[];
  controls?: Record<string, { response: unknown } | { error: string }>;
  /**
   * What it answers when it is sent `text` (by default, it repeats the text): after `delayMs`, working meanwhile, and
   * with the tokens of `usage` in the reply's record (as Claude Code records them).
   */
  replies?: {
    text: string;
    reply: string;
    delayMs?: number;
    usage?: Record<string, number>;
    ask?: Ask;
    hooks?: { event: string; stdin: string }[];
    above?: string[];
    records?: Record<string, unknown>[];
    box?: string;
  }[];
  picker?: { model?: number; effort?: number; noXHigh?: number; models?: string[] };
  suggestion?: string;
  footer?: string;
  titled?: boolean;
  dieOnPaste?: boolean;
  trust?: { warnings?: string[] };
  mcp?: boolean;
  chrome?: boolean;
  exitAtOnce?: number;
  emptyAgents?: boolean;
  sessionFile?: boolean;
  listedAs?: string;
}

const home = os.homedir();
const dir = path.join(home, FAKES_DIR);
const args = process.argv.slice(2);

function readTable(): Table {
  try {
    return JSON.parse(fs.readFileSync(path.join(dir, "claude.json"), "utf8")) as Table;
  } catch {
    return {};
  }
}

/** One line of the record; not made when the folder is not there (the scenario is over, its folder removed). */
function record(entry: Record<string, unknown>): void {
  try {
    fs.appendFileSync(path.join(dir, "claude.log.jsonl"), `${JSON.stringify({ pid: process.pid, ...entry })}\n`);
  } catch {
    // gone
  }
}

const matches = (pattern: ArgPattern[], a: string[]) =>
  pattern.length <= a.length && pattern.every((p, i) => (typeof p === "string" ? p === a[i] : new RegExp(p.re).test(a[i] ?? "")));

/** Where each session the fake runs is listed while it runs, by its pid. */
const sessionsDir = () => path.join(dir, "claude-sessions");

function alive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

function runningSessions(): AgentRow[] {
  const d = sessionsDir();
  const rows: AgentRow[] = [];
  for (const name of fs.existsSync(d) ? fs.readdirSync(d) : []) {
    try {
      const row = JSON.parse(fs.readFileSync(path.join(d, name), "utf8")) as AgentRow;
      if (row.pid && alive(row.pid)) rows.push(row);
    } catch {
      // being written
    }
  }
  return rows;
}

async function controlRequests(table: Table): Promise<number> {
  for await (const line of readline.createInterface({ input: process.stdin })) {
    record({ stdin: line });
    let m: { type?: unknown; request_id?: unknown; request?: { subtype?: unknown } };
    try {
      m = JSON.parse(line) as typeof m;
    } catch {
      continue;
    }
    if (m.type !== "control_request" || typeof m.request_id !== "string") continue;
    const subtype = String(m.request?.subtype);
    const answer = table.controls?.[subtype] ?? (subtype === "initialize" ? { response: {} } : { error: `fake claude: no answer for ${subtype}` });
    const response =
      "error" in answer
        ? { subtype: "error", request_id: m.request_id, error: answer.error }
        : { subtype: "success", request_id: m.request_id, response: answer.response };
    process.stdout.write(`${JSON.stringify({ type: "control_response", response })}\n`);
  }
  return 0;
}

const MODELS = ["Default (recommended)  Sonnet 5.5 · Efficient", "Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5"];
const EFFORTS = ["Low", "Medium", "High", "xHigh", "Max"];
const models = (table: Table) => table.picker?.models ?? MODELS;
const modelName = (table: Table, i: number) => models(table)[i]?.split(/\s{2,}/)[0] ?? "";
const COLS = 50;
const RULE = "─".repeat(COLS);
const WIDE = /[ᄀ-ᅟ⺀-꓏가-힣豈-﫿︰-﹏＀-｠￠-￦]/u;

function fold(text: string, cols: number): string[] {
  const lines: string[] = [];
  let line = "";
  let width = 0;
  for (const ch of text) {
    const w = WIDE.test(ch) ? 2 : 1;
    if (width + w > cols) {
      lines.push(line);
      line = "";
      width = 0;
    }
    line += ch;
    width += w;
  }
  lines.push(line);
  return lines;
}

/** The commands of the hooks on `event` that --settings gave, of those whose matcher takes `tool` (all, without it). */
function hookCommands(event: string, tool?: string): string[] {
  const at = args.indexOf("--settings");
  try {
    const settings = JSON.parse(args[at + 1] ?? "") as { hooks?: Record<string, { matcher?: string; hooks: { command: string }[] }[]> };
    return (settings.hooks?.[event] ?? [])
      .filter((h) => tool === undefined || !h.matcher || new RegExp(`^(?:${h.matcher})$`).test(tool))
      .flatMap((h) => h.hooks.map((x) => x.command));
  } catch {
    return [];
  }
}

/** Runs a hook's command as Claude Code does (with bash, `stdin` on its stdin), and gives what it printed. */
function runHook(command: string, stdin: string): Promise<string> {
  return new Promise((resolve) => {
    const child = spawn("bash", ["-c", command], { stdio: ["pipe", "pipe", "ignore"] });
    let out = "";
    child.stdout.on("data", (b) => (out += b));
    child.on("close", () => resolve(out));
    child.stdin.end(stdin);
  });
}

/** A session in a terminal, until the terminal closes it. */
function session(table: Table): Promise<number> {
  const resume = args.indexOf("--resume") >= 0 ? args[args.indexOf("--resume") + 1] : undefined;
  const sessionId = resume && !args.includes("--fork-session") ? resume : randomUUID();
  const cwd = process.cwd();
  const row: AgentRow = { pid: process.pid, cwd, kind: "interactive", startedAt: 1_700_000_000_000, sessionId, name: table.listedAs ?? args[0]?.slice("--remote-control=".length), status: "idle" };
  const rowFile = path.join(sessionsDir(), `${process.pid}.json`);
  const claudeFile = path.join(home, ".claude", "sessions", `${process.pid}.json`);
  const saveRow = () => {
    fs.mkdirSync(sessionsDir(), { recursive: true });
    fs.writeFileSync(`${rowFile}.tmp`, JSON.stringify(row));
    fs.renameSync(`${rowFile}.tmp`, rowFile);
    if (table.sessionFile) {
      fs.mkdirSync(path.dirname(claudeFile), { recursive: true });
      fs.writeFileSync(`${claudeFile}.tmp`, JSON.stringify(row));
      fs.renameSync(`${claudeFile}.tmp`, claudeFile);
    }
  };
  let transcript = path.join(home, ".claude", "projects", cwd.replace(/[^a-zA-Z0-9]/g, "-"), `${sessionId}.jsonl`);
  let parent: string | null = null;
  const write = (role: "user" | "assistant", text: string | unknown[], usage?: Record<string, number>) => {
    const uuid = randomUUID();
    const message =
      role === "user"
        ? { role, content: text }
        : { role, model: "claude-opus-5-5", content: typeof text === "string" ? [{ type: "text", text }] : text, ...(usage ? { id: `msg_${uuid}`, usage } : {}) };
    fs.mkdirSync(path.dirname(transcript), { recursive: true });
    fs.appendFileSync(transcript, `${JSON.stringify({ type: role, uuid, parentUuid: parent, sessionId: row.sessionId, cwd, timestamp: new Date().toISOString(), message })}\n`);
    parent = uuid;
  };

  /** A record of another type than a message (such as a title), as Claude Code adds them. */
  const write2 = (r: Record<string, unknown>) => {
    fs.mkdirSync(path.dirname(transcript), { recursive: true });
    fs.appendFileSync(transcript, `${JSON.stringify({ ...r, sessionId: row.sessionId })}\n`);
  };
  /** What a command printed, as Claude Code records it with the command. */
  const command = (name: string, out: string) => {
    write("user", `<command-name>${name}</command-name>\n<command-message>${name.slice(1)}</command-message>\n<command-args></command-args>`);
    write("user", `<local-command-stdout>${out}</local-command-stdout>`);
  };

  const screens: ("trust" | "mcp" | "chrome")[] = [];
  // A folder once trusted is not asked about again, as Claude Code keeps it (in ~/.claude.json).
  const trusted = path.join(dir, "trusted", cwd.replace(/[^a-zA-Z0-9]/g, "-"));
  if (table.trust && !fs.existsSync(trusted)) {
    screens.push("trust");
    if (table.mcp) screens.push("mcp");
  }
  if (table.chrome && args.includes("--chrome")) screens.push("chrome");
  let onYes = false;
  /** The dialog open, and the ids of the calls it is about. */
  let dialog: { ask: Ask; ids: string[] } | undefined;
  let calls = 0;
  let above: string[] = [];
  /** The model picker, when it is open: where its cursor is, and the effort level it shows. */
  let picker: { cursor: number; effort: number } | undefined;
  let model = table.picker?.model ?? 3;
  let effort = table.picker?.effort ?? 1;
  const closeDialog = (results: string[], line?: string) => {
    if (!dialog) return;
    const ids = dialog.ids;
    dialog = undefined;
    if (line) said.push(...fold(line, COLS));
    if (ids.length) write("user", ids.map((id, i) => ({ type: "tool_result", tool_use_id: id, content: results[i] ?? results[0] })));
    row.status = "idle";
    delete row.waitingFor;
    saveRow();
    draw();
  };
  const said: string[] = [];
  let typed = "";
  const draw = () => {
    const screen = screens[0];
    if (screen) {
      const text = screen === "trust" ? trustScreen(onYes, table.trust?.warnings ?? []) : screen === "mcp" ? MCP_SCREEN : CHROME_SCREEN;
      process.stdout.write(`\x1b[H\x1b[2J${text.split("\n").join("\r\n")}`);
      return;
    }
    if (dialog) {
      const room = Math.max(0, (process.stdout.rows || 50) - dialog.ask.screen.length - 1);
      process.stdout.write(`\x1b[H\x1b[2J${[...said.slice(-room), RULE, ...dialog.ask.screen].join("\r\n")}`);
      return;
    }
    if (picker) {
      const p = picker;
      const rows = models(table).map((m, i) => {
        const [label, detail] = m.split(/\s{2,}/);
        return `   ${i === p.cursor ? "❯" : " "} ${i + 1}.  ${label}${i === model ? " ✔" : ""}${detail ? `  ${detail}` : ""}`;
      });
      const lines = [
        "▔".repeat(COLS),
        "   Select model",
        ...rows,
        "     ▸   More models",
        `   ◐ ${EFFORTS[p.effort]} effort ←/→ to adjust`,
        "   Enter to set as default · s to use this",
        "   session only · Esc to cancel",
      ];
      const room = Math.max(0, (process.stdout.rows || 50) - lines.length - 1);
      process.stdout.write(`\x1b[H\x1b[2J${[...said.slice(-room), ...lines].join("\r\n")}`);
      return;
    }
    const box =
      !typed && table.suggestion
        ? [`❯ \x1b[2m${table.suggestion}\x1b[22m`]
        : typed
            .split("\n")
            .flatMap((l) => fold(l, COLS - 2))
            .map((l, i) => (i === 0 ? `❯ ${l}` : `  ${l}`));
    const name = row.name ? `${"─".repeat(Math.max(0, COLS - row.name.length - 3))} ${row.name} ─` : RULE;
    const footer = [table.footer ?? "  ? for shortcuts"];
    const room = Math.max(0, (process.stdout.rows || 50) - box.length - 2 - footer.length - 1 - above.length);
    const lines = [...said.slice(-room), ...above, name, ...box, RULE, ...footer];
    process.stdout.write(`\x1b[H\x1b[2J${lines.join("\r\n")}`);
  };
  const inbox: string[] = [];
  let working = false;
  const take = async (text: string) => {
    inbox.push(text);
    if (working) return;
    working = true;
    while (inbox.length > 0 && !dialog) await reply(inbox.shift() ?? "");
    working = false;
  };
  const reply = async (text: string) => {
    said.push(...fold(`> ${text}`, COLS));
    row.status = "busy";
    saveRow();
    write("user", text);
    draw();
    const found = readTable().replies?.find((r) => r.text === text);
    for (const r of found?.records ?? []) write2(r);
    above = found?.above ?? [];
    for (const h of found?.hooks ?? []) {
      for (const command of hookCommands(h.event)) record({ hook: h.event, stdin: h.stdin, stdout: await runHook(command, h.stdin) });
    }
    const ask = found?.ask;
    if (ask?.after) {
      const file = path.join(home, FAKES_DIR, ask.after);
      while (!fs.existsSync(file)) await new Promise((r) => setTimeout(r, 50));
    }
    if (ask) {
      const first = ask.calls[0];
      const hooks = () => {
        if (!ask.hook || !first) return undefined;
        const payload = JSON.stringify({ hook_event_name: "PermissionRequest", session_id: row.sessionId, cwd, tool_name: first.name, tool_input: first.input });
        return Promise.all(
          hookCommands("PermissionRequest", first.name).flatMap((command) => Array.from({ length: ask.times ?? 1 }, () => runHook(command, payload))),
        );
      };
      // gasho-daemon that sees the dialog before the hook has come leaves the question to the terminal: with
      // `hookFirst`, the hook is given the time to reach it, whatever the load.
      const early = ask.hookFirst ? hooks() : undefined;
      if (ask.hookFirst) await new Promise((r) => setTimeout(r, 3000));
      const ids = ask.calls.map(() => `toolu_${++calls}`);
      if (ask.transcript !== false) write("assistant", ask.calls.map((c, i) => ({ type: "tool_use", id: ids[i], name: c.name, input: c.input })));
      dialog = { ask, ids: ask.transcript !== false ? ids : [] };
      row.status = "waiting";
      row.waitingFor = ask.waitingFor;
      saveRow();
      draw();
      const running = early ?? hooks();
      if (!running) return;
      const outs = await running;
      for (const stdout of outs) record({ hook: "PermissionRequest", stdout });
      const decided = outs.map((o) => {
        try {
          return (JSON.parse(o) as { hookSpecificOutput?: { decision?: { behavior?: string; updatedInput?: unknown } } }).hookSpecificOutput?.decision;
        } catch {
          return undefined;
        }
      }).find((x) => x?.behavior);
      if (!decided || dialog?.ask !== ask) return;
      closeDialog([JSON.stringify(decided.updatedInput ?? {})]);
    }
    const answer = found?.reply ?? `fake claude: ${text}`;
    if (found?.delayMs) await new Promise((r) => setTimeout(r, found.delayMs));
    above = [];
    said.push(...answer.split("\n").flatMap((l, i) => fold(i === 0 ? `● ${l}` : l, COLS)), "");
    write("assistant", answer, found?.usage);
    if (found?.box !== undefined) typed = found.box;
    // Busy until the messages sent meanwhile have been answered too.
    if (inbox.length > 0) return;
    row.status = "idle";
    saveRow();
    draw();
  };

  return new Promise((resolve) => {
    const end = (code: number) => {
      fs.rmSync(rowFile, { force: true });
      fs.rmSync(claudeFile, { force: true });
      resolve(code);
    };
    // Listed once past the screens, as Claude Code is once its prompt box is up.
    if (screens.length === 0) saveRow();
    process.stdin.setRawMode(true);
    process.stdout.write("\x1b[?2004h");
    let pending = "";
    process.stdin.on("data", (chunk) => {
      const text = chunk.toString("utf8");
      record({ keys: text });
      if (picker) {
        const p = picker;
        for (const key of text.match(/\x1b\[[A-D]|\x1b|\r|[^]/g) ?? []) {
          if (!picker) break;
          if (key === "\r") {
            record({ event: "Enter in the picker (saves the default for every session)" });
            picker = undefined;
          } else if (key === "s") {
            model = p.cursor;
            effort = p.effort;
            picker = undefined;
            const out = `Set model to ${modelName(table, model)} for this session only with ${EFFORTS[effort]?.toLowerCase()} effort`;
            said.push("❯ /model", ...fold(`  ⎿  ${out}`, COLS));
            command("/model", out);
          } else if (key === "\x1b") {
            picker = undefined;
            said.push("❯ /model", `  ⎿  Kept model as ${modelName(table, model)}`);
            command("/model", `Kept model as \`${modelName(table, model)}\``);
          } else if (key === "\x1b[A") p.cursor = Math.max(0, p.cursor - 1);
          else if (key === "\x1b[B") p.cursor = Math.min(models(table).length - 1, p.cursor + 1);
          else if (key === "\x1b[C" || key === "\x1b[D") {
            const step = key === "\x1b[C" ? 1 : -1;
            let e = p.effort + step;
            if (p.cursor === table.picker?.noXHigh && e === 3) e += step;
            p.effort = Math.max(0, Math.min(4, e));
          } else record({ event: `key ${JSON.stringify(key)} in the picker` });
        }
        draw();
        return;
      }
      if (dialog) {
        // Esc closes the dialog, and Claude stops; the rest is let go.
        if (text === "\x1b") closeDialog(["The user doesn't want to proceed with this tool use."], "● User declined to answer questions");
        return;
      }
      if (screens.length > 0) {
        // Keys, one at a time: Down, Up, Esc, Enter; the rest is let go.
        for (const key of text.match(/\x1b\[[AB]|\x1b|\r|[^]/g) ?? []) {
          const screen = screens[0];
          if (!screen) break;
          if (screen === "trust") {
            if (key === "\x1b[B") onYes = true;
            else if (key === "\x1b[A") onYes = false;
            else if (key === "\x1b" || (key === "\r" && !onYes)) {
              draw();
              return end(1);
            } else if (key === "\r") {
              screens.shift();
              fs.mkdirSync(path.dirname(trusted), { recursive: true });
              fs.writeFileSync(trusted, "");
            }
          } else if (key === "\r" || key === "\x1b") screens.shift();
          if (screens.length === 0) saveRow();
        }
        draw();
        return;
      }
      pending += text;
      for (;;) {
        if (pending.startsWith("\x1b[200~") && table.dieOnPaste) {
          record({ event: "ended on a paste" });
          pending = "";
          end(1);
          return;
        }
        if (pending.startsWith("\x1b[200~")) {
          const e = pending.indexOf("\x1b[201~");
          if (e < 0) break;
          typed += pending.slice(6, e);
          pending = pending.slice(e + 6);
          continue;
        }
        const ch = pending[0];
        if (ch === undefined) break;
        if (ch === "\x1b" && "\x1b[200~".startsWith(pending)) break;
        const seq = /^\x1b(?:\[[0-9;]*[A-Za-z~]|O[A-Za-z])?/.exec(pending)?.[0];
        if (seq) {
          if (seq === "\x1b" && pending.length === 1) pending = "";
          else pending = pending.slice(seq.length);
          continue;
        }
        pending = pending.slice(ch.length);
        if (ch === "\r") {
          const t = typed.trim();
          typed = "";
          const rename = /^\/rename\s+(.+)$/.exec(t);
          if (rename?.[1]) {
            row.name = rename[1];
            saveRow();
            if (table.titled) write2({ type: "custom-title", customTitle: rename[1] });
          } else if (/^\/effort ultracode (on|off)$/.test(t)) {
            const out = `Ultracode ${t.endsWith("on") ? "on" : "off"} (this session only)`;
            said.push(`❯ ${t}`, `  ⎿  ${out}`);
            command("/effort", out);
          } else if (t === "/model") {
            picker = { cursor: model, effort };
          } else if (t === "/clear") {
            // The same Claude Code goes on under a new id, with a new transcript.
            row.sessionId = randomUUID();
            transcript = path.join(path.dirname(transcript), `${row.sessionId}.jsonl`);
            parent = null;
            saveRow();
          } else if (t) void take(t);
        } else if (ch === "\x15") typed = "";
        else if (ch === "\x7f") typed = Array.from(typed).slice(0, -1).join("");
        else if (ch >= " ") typed += ch;
      }
      draw();
    });
    process.stdout.on("resize", draw);
    draw();
    process.stdin.on("end", () => end(0));
    for (const sig of ["SIGTERM", "SIGHUP", "SIGINT"] as const) {
      process.on(sig, () => {
        record({ signal: sig });
        end(0);
      });
    }
  });
}

async function main(): Promise<number> {
  const env = Object.fromEntries(Object.entries(process.env).sort(([a], [b]) => a.localeCompare(b)));
  record({ call: { args, cwd: process.cwd(), env, tty: Boolean(process.stdin.isTTY) } });
  const table = readTable();
  const answer = table.answers?.find((a) => matches(a.args, args));
  if (answer) {
    if (answer.delayMs) await new Promise((r) => setTimeout(r, answer.delayMs));
    if (answer.stdout) process.stdout.write(answer.stdout);
    if (answer.stderr) process.stderr.write(answer.stderr);
    return answer.exitCode ?? 0;
  }
  if (args[0] === "agents" && args.includes("--json")) {
    if (table.emptyAgents) return 0;
    process.stdout.write(`${JSON.stringify([...(table.agents ?? []), ...runningSessions()])}\n`);
    return 0;
  }
  if (args.includes("-p") && args.join(" ").includes("--input-format stream-json")) return controlRequests(table);
  if (args[0]?.startsWith("--remote-control=") && process.stdin.isTTY) {
    if (table.exitAtOnce !== undefined) return table.exitAtOnce;
    return session(table);
  }
  process.stderr.write(`fake claude: no answer for ${JSON.stringify(args)}\n`);
  return 1;
}

const code = await main();
// Ends once what was written has gone out (a pipe takes it in parts).
process.stdout.write("", () => process.stderr.write("", () => process.exit(code)));
