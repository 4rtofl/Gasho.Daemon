<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# 場面と、確かめているもの

`node conformance/coverage.ts` で作る（type の列は、記録から引く）。場面は 330 件。

## モジュール

| モジュール | 場面 |
|---|---|
| account_cli, accounts, daemon/accounts | session-cli/account, hub-terminals/accounts |
| acp_relay, acp_rpc, antigravity, daemon/antigravity, agy_hooks, agy_usage | agents（antigravity・qwen）, mock-agents, cli, plan-usage |
| asleep, hibernate | hibernate |
| attach | session-cli/attach |
| automation_cli, automations, daemon/automations, daemon/reactions | automations, cli |
| browser, daemon/browser | browser（偽の CDP：fakes/chromium.ts） |
| chat, daemon/conversation, transcript, turns, turn_titles, daemon/said | transcript, launch, managed, control, hooks |
| claude_tmp | claude-tmp |
| codex, codex_acp, codex_limits, codex_map, codex_rpc, codex_sessions, codex_tokens, daemon/codex | codex, codex-sessions, agents（codex）, mock-agents |
| config, env_file, install, installer, release, self_update, update_cli, setup | lifecycle, setup, cli |
| control, sessions, daemon/sessions_sent, daemon/starting, daemon/stopping, daemon/stopped, daemon/awaiting, daemon/answering | control, control-requests, session-cli, question, permissions |
| daemon, daemon/session_run, daemon/reads, daemon/busy, hub_client, machine | hub-client, launch, managed, hub-commands, hub-terminals |
| dialogs, screen, terminal, launch, managed, session_args, shells | launch, typing, permission-dialog, question, managed, terminal-host |
| daemon/ask_copy, daemon/plugin_work, plugin_host, plugin_runs, plugins | plugins |
| wasm_plugins, daemon/wasm_parts | wasm |
| daemon/orchestration, orchestration | orchestration |
| daemon/pins, daemon/scheduled | hub-terminals/sessions, session-cli |
| daemon/screen, senju | senju |
| daemon/trial | lifecycle（常駐させないので、切り替えの確かめの場面は無い：下の「場面の無いもの」） |
| fast_setting, settings, statusline, plan_usage, models, model_catalog, token_days, tokens | cli, claude-status, statusline, plan-usage, tokens |
| files, folders, git, git_graph, github, github_refs, repos, worktrees | files, folders, git, worktrees, agent-worktrees, hub-commands |
| g2, visuals, mcp, steps, tool_hold | mcp |
| hook_relay, hooks | hook-relay, hooks, terminal-host |
| history, media, skills, background（daemon 内） | media, skills, background |
| mock_agents | mock-agents, agents（代役にも使う） |
| js, util, main | （ほかの場面を通して） |
| terminal-host: main, pty, screen | terminal-host, attach, hub-terminals/terminal |
| terminal-host: chat_read, prompt_hook, question_hook, statusline_relay, worktree_guard | terminal-host, statusline |
| gasho-plugin-host, wasm-host | plugin-host, wasm |

## コマンド

| コマンド | 場面 |
|---|---|
| install, service install, service print | lifecycle/install, lifecycle/service |
| register | lifecycle/register |
| run | すべての場面 |
| doctor | lifecycle/doctor, setup |
| hooks print / install / relay | cli, hook-relay, lifecycle/doctor |
| antigravity-hooks print / install / uninstall, antigravity-hook | cli, mock-agents, agents |
| attach | session-cli/attach |
| session launch / list / send / scheduled / unschedule / wait / answer / fork / remove | session-cli, control |
| worktree | worktrees, control |
| automation | automations, cli |
| account | session-cli/account |
| update | lifecycle/update, lifecycle/update-check |
| setting | cli |
| mcp | mcp, senju, orchestration |
| mock-agent | mock-agents, agents |
| wasm-check | wasm/broken |
| version, usage | cli |
| gasho-terminal-host のサブコマンド | terminal-host |
| gasho-plugin-host（--version・check・fd 3） | plugin-host |

## daemon が送る type（DaemonToHub）

| type | 場面 |
|---|---|
| `hello` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 275 件 |
| `sessions` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 275 件 |
| `sessions.changed` | hub-commands/settings-messages |
| `transcript.append` | 無し：区切り方が読む時機で変わるので、そのままは記録せず、セッションごとにまとめた "…:transcripts" として比べる（launch・managed・transcript・control ほか） |
| `transcript.page` | agents/antigravity-error, agents/antigravity-long, agents/antigravity-plain, agents/antigravity-steps ほか 33 件 |
| `transcript.turn` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 72 件 |
| `hook` | agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle, agents/antigravity-long ほか 79 件 |
| `capabilities` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 275 件 |
| `command.result` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 187 件 |
| `repos` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 275 件 |
| `automations` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 275 件 |
| `automationRun` | automations/run |
| `scheduledMessages` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 275 件 |
| `git.graph` | git/131, git/245, git/89, hub-commands/file-write |
| `dir` | files/115, files/130, files/264, files/44 ほか 2 件 |
| `file` | files/130, files/146, files/165, files/192 ほか 4 件 |
| `media` | agents/codex-figures, hub-commands/file-write, media/103, media/137 |
| `plugin.asset` | wasm/ui |
| `plugin.status` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 275 件 |
| `plugin.code.get` | plugins/159, plugins/191, plugins/238, plugins/263 ほか 8 件 |
| `plugin.response` | plugins/159, plugins/238, plugins/263, plugins/280 ほか 5 件 |
| `plugin.event` | plugins/280, plugins/318, plugins/337 |
| `plugin.view.tree` | wasm/ui, wasm/views |
| `plugin.view.result` | 無し：試験の部品（wasm-host/probe）の handle は画面への操作を返さないので、流していない（plugin.view.event を受ける所までは wasm/ui） |
| `plugin.view.invalidate` | wasm/ui |
| `plugin.view.refresh` | wasm/ui |
| `plugin.view.screen` | 無し：試験の部品が画面へ頼む操作を出す入力が無い。限りや順の細かい所は Rust の単体試験が見る |
| `plugin.operation` | 無し：試験の部品の write で操作の記録を残す場面が無い |
| `plugin.shared.set` | wasm/ui |
| `plugin.hub.call` | wasm/ui |
| `memory` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 275 件 |
| `usage` | hub-commands/settings-messages, mock-agents/login, plan-usage/121, plan-usage/90 |
| `token.days` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 275 件 |
| `worktree.name` | control/297, control/340, worktrees/116, worktrees/136 ほか 7 件 |
| `terminal.opened` | hub-terminals/terminal |
| `terminal.output` | hub-terminals/terminal |
| `terminal.exit` | hub-terminals/terminal |
| `screen.request` | senju/ask-allow, senju/ask-always, senju/devices, senju/free |
| `browser.opened` | browser/input, browser/open, browser/refused, browser/tabs |

## daemon が受ける type（HubToDaemon）

| type | 場面 |
|---|---|
| `welcome` | agent-worktrees/61, agents/antigravity-error, agents/antigravity-interrupt, agents/antigravity-lifecycle ほか 275 件 |
| `hub.features` | hub-commands/settings-messages, hub-terminals/settings, wasm/ui |
| `sessions.get` | hub-commands/settings-messages, hub-terminals/settings |
| `launch.defaults` | hub-commands/settings-messages, launch/1063 |
| `agent.defaults` | hub-commands/settings-messages, hub-terminals/settings |
| `orchestration.settings` | hub-commands/settings-messages, hub-terminals/settings |
| `transcript.get` | agents/antigravity-error, agents/antigravity-long, agents/antigravity-plain, agents/antigravity-steps ほか 33 件 |
| `git.graph.get` | git/131, git/245, git/89, hub-commands/file-write |
| `dir.get` | files/115, files/130, files/264, files/44 ほか 2 件 |
| `file.get` | files/130, files/146, files/165, files/192 ほか 4 件 |
| `media.get` | agents/codex-figures, hub-commands/file-write, media/103, media/137 |
| `plugin.asset.get` | wasm/ui |
| `machine.name` | hub-commands/settings-messages, hub-terminals/settings |
| `plugins` | plugins/159, plugins/191, plugins/238, plugins/263 ほか 12 件 |
| `plugin.code` | plugins/159, plugins/191, plugins/238, plugins/263 ほか 8 件 |
| `plugin.request` | plugins/159, plugins/238, plugins/263, plugins/280 ほか 5 件 |
| `plugin.view.render` | wasm/ui, wasm/views |
| `plugin.view.contributions` | wasm/views |
| `plugin.view.event` | wasm/ui, wasm/views |
| `plugin.view.close` | wasm/views |
| `plugin.shared.result` | wasm/ui |
| `plugin.hub.result` | wasm/ui |
| `worktree.name.result` | control/340 |
| `usage.get` | hub-commands/settings-messages, mock-agents/login, plan-usage/121, plan-usage/90 |
| `terminal.open` | hub-terminals/terminal |
| `terminal.input` | hub-terminals/terminal |
| `terminal.resize` | hub-terminals/terminal |
| `terminal.close` | hub-terminals/terminal |
| `terminal.end` | hub-terminals/terminal |
| `terminal.redraw` | hub-terminals/terminal |
| `screen.result` | senju/ask-allow, senju/ask-always, senju/devices, senju/free |
| `senju` | senju/ask-allow, senju/ask-always, senju/ask-deny, senju/devices ほか 1 件 |
| `browser.open` | browser/input, browser/open, browser/refused, browser/tabs |
