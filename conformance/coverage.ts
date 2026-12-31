// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Writes COVERAGE.md: the modules of gasho-daemon, the message types of the protocol and the commands of the usage,
// each with the scenarios that reach them. The types are looked up in the recordings.
//   node conformance/coverage.ts
import fs from "node:fs";
import path from "node:path";

const ROOT = import.meta.dirname;
const schema = fs.readFileSync(path.join(ROOT, "..", "protocol", "schema", "protocol.ts"), "utf8");

/** The `type`s of the members of a union of protocol.ts. */
function types(name: string): string[] {
  const at = schema.indexOf(`export type ${name} =`);
  const rest = schema.slice(at + 1);
  const end = rest.search(/\n(export |\/\/ )/);
  const body = rest.slice(0, end < 0 ? undefined : end).replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/.*$/gm, "");
  const found = [...body.matchAll(/^\s*\|\s*\(?\{\s*type:\s*"([\w.]+)"/gm)].map((m) => m[1]!);
  const named = [...body.matchAll(/type:\s*"([\w.]+)"\s*\}\s*&/g)].map((m) => m[1]!);
  return [...new Set([...found, ...named])];
}

const recordings = new Map<string, string>();
for (const f of fs.readdirSync(path.join(ROOT, "recordings"), { recursive: true }).map(String)) {
  if (f.endsWith(".json")) recordings.set(f.slice(0, -5), fs.readFileSync(path.join(ROOT, "recordings", f), "utf8"));
}

/** Where a type was sent (`side` "in": gasho-daemon sent it; "out": the Gasho server did). */
const reached = (side: "in" | "out", type: string) => {
  const key = new RegExp(`"${side}": \\{`);
  const t = `"type": "${type}"`;
  return [...recordings]
    .filter(([, text]) => key.test(text) && text.includes(t))
    .filter(([, text]) => side === "in" || JSON.stringify(JSON.parse(text)).includes(`"type":"${type}"`))
    .map(([id]) => id)
    .sort();
};

const few = (ids: string[]) => (ids.length <= 4 ? ids.join(", ") : `${ids.slice(0, 4).join(", ")} ほか ${ids.length - 4} 件`);

/** Why a type has no scenario. */
const REASONS: Record<string, string> = {
  "transcript.append": "区切り方が読む時機で変わるので、そのままは記録せず、セッションごとにまとめた \"…:transcripts\" として比べる（launch・managed・transcript・control ほか）",
  "plugin.view.result": "試験の部品（wasm-host/probe）の handle は画面への操作を返さないので、流していない（plugin.view.event を受ける所までは wasm/ui）",
  "plugin.view.screen": "試験の部品が画面へ頼む操作を出す入力が無い。限りや順の細かい所は Rust の単体試験が見る",
  "plugin.operation": "試験の部品の write で操作の記録を残す場面が無い",
};

/** daemon/src modules (and terminal-host's), and the scenario groups that run them. */
const MODULES: [string, string][] = [
  ["account_cli, accounts, daemon/accounts", "session-cli/account, hub-terminals/accounts"],
  ["acp_relay, acp_rpc, antigravity, daemon/antigravity, agy_hooks, agy_usage", "agents（antigravity・qwen）, mock-agents, cli, plan-usage"],
  ["asleep, hibernate", "hibernate"],
  ["attach", "session-cli/attach"],
  ["automation_cli, automations, daemon/automations, daemon/reactions", "automations, cli"],
  ["browser, daemon/browser", "browser（偽の CDP：fakes/chromium.ts）"],
  ["chat, daemon/conversation, transcript, turns, turn_titles, daemon/said", "transcript, launch, managed, control, hooks"],
  ["claude_tmp", "claude-tmp"],
  ["codex, codex_acp, codex_limits, codex_map, codex_rpc, codex_sessions, codex_tokens, daemon/codex", "codex, codex-sessions, agents（codex）, mock-agents"],
  ["config, env_file, install, installer, release, self_update, update_cli, setup", "lifecycle, setup, cli"],
  ["control, sessions, daemon/sessions_sent, daemon/starting, daemon/stopping, daemon/stopped, daemon/awaiting, daemon/answering", "control, control-requests, session-cli, question, permissions"],
  ["daemon, daemon/session_run, daemon/reads, daemon/busy, hub_client, machine", "hub-client, launch, managed, hub-commands, hub-terminals"],
  ["dialogs, screen, terminal, launch, managed, session_args, shells", "launch, typing, permission-dialog, question, managed, terminal-host"],
  ["daemon/ask_copy, daemon/plugin_work, plugin_host, plugin_runs, plugins", "plugins"],
  ["wasm_plugins, daemon/wasm_parts", "wasm"],
  ["daemon/orchestration, orchestration", "orchestration"],
  ["daemon/pins, daemon/scheduled", "hub-terminals/sessions, session-cli"],
  ["daemon/screen, senju", "senju"],
  ["daemon/trial", "lifecycle（常駐させないので、切り替えの確かめの場面は無い：下の「場面の無いもの」）"],
  ["fast_setting, settings, statusline, plan_usage, models, model_catalog, token_days, tokens", "cli, claude-status, statusline, plan-usage, tokens"],
  ["files, folders, git, git_graph, github, github_refs, repos, worktrees", "files, folders, git, worktrees, agent-worktrees, hub-commands"],
  ["g2, visuals, mcp, steps, tool_hold", "mcp"],
  ["hook_relay, hooks", "hook-relay, hooks, terminal-host"],
  ["history, media, skills, background（daemon 内）", "media, skills, background"],
  ["mock_agents", "mock-agents, agents（代役にも使う）"],
  ["js, util, main", "（ほかの場面を通して）"],
  ["terminal-host: main, pty, screen", "terminal-host, attach, hub-terminals/terminal"],
  ["terminal-host: chat_read, prompt_hook, question_hook, statusline_relay, worktree_guard", "terminal-host, statusline"],
  ["gasho-plugin-host, wasm-host", "plugin-host, wasm"],
];

/** The commands of the usage, and the scenarios that run them. */
const COMMANDS: [string, string][] = [
  ["install, service install, service print", "lifecycle/install, lifecycle/service"],
  ["register", "lifecycle/register"],
  ["run", "すべての場面"],
  ["doctor", "lifecycle/doctor, setup"],
  ["hooks print / install / relay", "cli, hook-relay, lifecycle/doctor"],
  ["antigravity-hooks print / install / uninstall, antigravity-hook", "cli, mock-agents, agents"],
  ["attach", "session-cli/attach"],
  ["session launch / list / send / scheduled / unschedule / wait / answer / fork / remove", "session-cli, control"],
  ["worktree", "worktrees, control"],
  ["automation", "automations, cli"],
  ["account", "session-cli/account"],
  ["update", "lifecycle/update, lifecycle/update-check"],
  ["setting", "cli"],
  ["mcp", "mcp, senju, orchestration"],
  ["mock-agent", "mock-agents, agents"],
  ["wasm-check", "wasm/broken"],
  ["version, usage", "cli"],
  ["gasho-terminal-host のサブコマンド", "terminal-host"],
  ["gasho-plugin-host（--version・check・fd 3）", "plugin-host"],
];

const rows = (head: string, list: string[][]) => [head, head.replace(/[^|]+/g, "---"), ...list.map((r) => `| ${r.join(" | ")} |`)].join("\n");

let missing = 0;
const typeRows = (union: string, side: "in" | "out") =>
  types(union).map((t) => {
    const ids = reached(side, t);
    if (ids.length === 0) missing++;
    return [`\`${t}\``, ids.length ? few(ids) : `無し：${REASONS[t] ?? "（理由を書いていない）"}`];
  });

const md = `<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# 場面と、確かめているもの

\`node conformance/coverage.ts\` で作る（type の列は、記録から引く）。場面は ${recordings.size} 件。

## モジュール

${rows("| モジュール | 場面 |", MODULES)}

## コマンド

${rows("| コマンド | 場面 |", COMMANDS)}

## daemon が送る type（DaemonToHub）

${rows("| type | 場面 |", typeRows("DaemonToHub", "in"))}

## daemon が受ける type（HubToDaemon）

${rows("| type | 場面 |", typeRows("HubToDaemon", "out"))}
`;
fs.writeFileSync(path.join(ROOT, "COVERAGE.md"), md);
console.log(`${recordings.size} recordings, ${missing} types without a scenario`);
