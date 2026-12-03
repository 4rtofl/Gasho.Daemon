#!/usr/bin/env -S node --disable-warning=ExperimentalWarning
// The fake claude of the parity tests: 4rtofl/Gasho's e2e/harness/bin/claude.ts and run.ts (at ts-daemon/COMMIT),
// with what comparing two gasho-daemons needs besides. Like that one, it answers from a table the scenario writes
// ($HOME/.gasho-e2e/claude.json, read at every call), answers `claude agents --json` and the control requests of
// `claude -p --input-format stream-json`, and run in a terminal of gasho-daemon (`claude --remote-control=<name> …`)
// it is a session that draws a prompt box, is listed by `claude agents` while it runs, and answers what it is sent.
// Besides:
//
// - every call is recorded with its environment, in $HOME/.gasho-e2e/claude.parity.jsonl ({ call }), and so are what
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
  replies?: { text: string; reply: string; delayMs?: number; usage?: Record<string, number> }[];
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
    fs.appendFileSync(path.join(dir, "claude.parity.jsonl"), `${JSON.stringify({ pid: process.pid, ...entry })}\n`);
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
  const write = (role: "user" | "assistant", text: string, usage?: Record<string, number>) => {
    const uuid = randomUUID();
    const message =
      role === "user"
        ? { role, content: text }
        : { role, model: "claude-opus-5-5", content: [{ type: "text", text }], ...(usage ? { id: `msg_${uuid}`, usage } : {}) };
    fs.mkdirSync(path.dirname(transcript), { recursive: true });
    fs.appendFileSync(transcript, `${JSON.stringify({ type: role, uuid, parentUuid: parent, sessionId: row.sessionId, cwd, timestamp: new Date().toISOString(), message })}\n`);
    parent = uuid;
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
  const said: string[] = [];
  let typed = "";
  const draw = () => {
    const screen = screens[0];
    if (screen) {
      const text = screen === "trust" ? trustScreen(onYes, table.trust?.warnings ?? []) : screen === "mcp" ? MCP_SCREEN : CHROME_SCREEN;
      process.stdout.write(`\x1b[H\x1b[2J${text.split("\n").join("\r\n")}`);
      return;
    }
    const box = fold(typed, COLS - 2).map((l, i) => (i === 0 ? `❯ ${l}` : `  ${l}`));
    const name = row.name ? `${"─".repeat(Math.max(0, COLS - row.name.length - 3))} ${row.name} ─` : RULE;
    const footer = ["  ? for shortcuts"];
    const room = Math.max(0, (process.stdout.rows || 50) - box.length - 2 - footer.length - 1);
    const lines = [...said.slice(-room), name, ...box, RULE, ...footer];
    process.stdout.write(`\x1b[H\x1b[2J${lines.join("\r\n")}`);
  };
  const reply = async (text: string) => {
    said.push(...fold(`> ${text}`, COLS));
    row.status = "busy";
    saveRow();
    write("user", text);
    draw();
    const found = readTable().replies?.find((r) => r.text === text);
    const answer = found?.reply ?? `fake claude: ${text}`;
    if (found?.delayMs) await new Promise((r) => setTimeout(r, found.delayMs));
    said.push(...fold(`● ${answer}`, COLS), "");
    write("assistant", answer, found?.usage);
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
          } else if (t === "/clear") {
            // The same Claude Code goes on under a new id, with a new transcript.
            row.sessionId = randomUUID();
            transcript = path.join(path.dirname(transcript), `${row.sessionId}.jsonl`);
            parent = null;
            saveRow();
          } else if (t) void reply(t);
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
