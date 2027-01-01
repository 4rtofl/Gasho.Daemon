<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# 見直し：screen・dialogs・permissions・tool_hold・control・answering・ask_copy・screen tools

手本（`daemon/src/`）を上から読み、Zig 版と照らした結果です。

## 直した差

| 手本の関数 | 直したこと |
| --- | --- |
| `screen.rs` `read_screen` | zellij の出力が UTF-8 でないと Zig は panic になり得た。手本と同じく U+FFFD に置き換える（`visual/screen_read.zig`、試験を追加） |
| `daemon.rs` `runs_for_plugin` | 聞くための写し（ask copy）のフォルダーの判定が無く、写しの Claude Code がセッションに数えられ得た（`session/state.zig`） |
| `ask_copy.rs` `remove` | 消せないときのログを、OS のエラーの文にした |
| `ask_copy/agy.rs` `clean` | 起動できないときの文を、手本の `Log("…")` の形にした |
| `ask_copy/codex.rs` MCP のサーバー名が読めないとき | JSON の誤りの位置を文に足した |
| `daemon/screen.rs` `save_keys` | 保存できないときのログを、OS のエラーの文にした |
| `permissions/73`・`65`・`288` | hook の処理で保持が解かれると、Zig では解かれた側の応答が、きっかけの hook の応答より先に届いた。処理中の解放は、きっかけの hook に応答してから起こす（`core/hooks.zig` の `Deferred`、試験を追加） |

## 一致

- `screen.rs`：`trust_prompt_re` `permission_prompt_re` `plain_screen` `screen_lines` `squeeze` `bottom_lines` `at_bottom` `question_dialog` `switch_question` `resume_question_open` `idle_resume_question` `resume_question_shown` `trust_question` `home_trust_question` `trust_question_with` `yes_choice` `js_slice` `trust_warnings` `under_trust_heading` `mcp_question_open` `chrome_onboarding_open` `prompt_box` `collapsed_rule` `prompt_box_hidden` `prompt_box_height` `prompt_box_at_bottom` `survey_open` `auto_mode_offer_open` `notice_key` `banner_model` `prompt_rule_ultracode` `prompt_fast` `status_line` `permission_mode_shown` `mode_shown` `prompt_box_lines` `picker_lines` `model_picker_options` `more_models` `dialog_open` `typed_in_box` `prompt_holds` `prompt_in_shell_mode` `clear_prompt_keys` `tasks_dialog_open`。単体試験の数も同じ（42）
- `dialogs.rs`：`permission_dialog` `dialog_choices` `permission_dialog_text` `waiting_for_background` `waits_for_reset` `tasks_item_focused` `agent_row_focused` `tasks_dialog` `task_row_active` `task_row_kind` `task_row_shows` `picker_effort` `picker_matches` `picker_option` `switched_for_session` `title_name`
- `permissions.rs`：`always_suggestions` `always_label` `call_key` `asked_questions` `question_answers` `open_question_request` `file_verbs` `call_kind` `heading_kind` `elsewhere` `is_dashes` `flat` `shows_text` `shown_paths` `input_str` `dialog_shows` `asking` `shown_call` `dialog_call` `open_permission_request` `answers_message` `plan_title`、`PermissionRequests` の `add` `of` `terminal_only` `expired_question` `mark_terminal_only` `forget` `answer` `observe` `status` `settle_session` `dropped` `settle`
- `tool_hold.rs`：`observe` `pre_tool_use` `answered` `hold` `release` `quiet`（待ち時間も）
- `control.rs`：`control_socket_of` `failure` `start_control_server` `serve` `agent_of` `effort_for` `parse_request` `not_running` `control_request` `wait_request` `caller_session_id` `opt` `answer_options` `text_of` `pick` `picked_for_sure` `target_session` `session_command` `worktree_command` `name_command`。`session`・`worktree`・`name` の使い方の文は、両方のバイナリの出力を比べた
- `daemon/busy.rs`（hook の順に関わる分）：`hold_hook` `hook_seen` `saw_status` `sessions_gone` `hold_tools`
- `daemon/answering.rs`：`answer_of` `is_question` `listed_ask` `requests_of` `requests_in` `listed_asks` `question_of` `with_permission_requests` `undelivered_question` `open_question` `open_permission` `answer_permission` `answer_question` `answer_expired` `terminal_only` `close_question` `answer_asleep` `answer_dialog` `settle_after_answer` `answered_log`
- `daemon/ask_copy.rs`：`Halt` `Left` `Job::mark` `is_id` `is_model` `as_argument` `first_line` `not_answered` `new` `holds` `make` `stop_all` `clean_up` `is_project_of` `can_ask_copy` `ask_copy` `copy_model` `agy_homes` `sweep_copies`
- `ask_copy/proc.rs`（`plugin_runs.rs` の停止の順とログを含む）、`ask_copy/claude.rs`、`ask_copy/codex.rs`、`ask_copy/agy.rs`（上の直した分のほか）
- `daemon/screen.rs`：`new` `record` `command_summary` `refusal_words` `screen_ready` `bind_screen_key` `make_screen_key` `session_of_key` `me` `with_screen` `screen_questions` `on_screen_message` `on_senju` `answer_screen_question` `screen_call` `screen_tool` `screen_command` `send_screen_request` `send_record` `devices_text` `DaemonKeys` `refused` `parse_call`

## 違うまま残す

- `answer_from_control`：手本は ACP のセッションも断る。Zig は Codex だけを見る。ACP のセッションの移植（agents の担当）の `has` が入るまで、ACP のセッションは存在しない。`session_of_key` の `acp_has` も同じ
- `answer_screen_question`：断りの言葉の前後を削るのが、手本は Rust の `trim`、Zig は JavaScript の `trim`（違いは U+0085 と U+FEFF だけ）
- `picker_option`：小文字にするのが ASCII だけ（手本は Unicode）。モデル名は ASCII
- `question/114`：Rust では、画面の質問（`undelivered:`）が会話の記録の質問より先に一覧に出る。Zig では記録が先に読まれる。会話の記録を 1 秒ごとに読む刻みと、画面の読み取りのどちらが先に当たるかの競合で、読み取りと送信の作りは手本と同じ。手本は 3 回とも合格、Zig は 3 回とも不合格（起動からの時間がそろうので、毎回同じ側になる）。時間を延ばすだけの直しはしない

## 確かめたこと

- `permissions`・`question`・`permission-dialog` の突き合わせ：`capabilities`・`plugin`・`automations` を除いて比べると、`question/114` のほかは記録と一致。除かないと、Antigravity が未移植のため `capabilities` の差で落ちる
- `zig build test`（絞り込み：hook・copy・screen と追加した 2 件）：249 件すべて合格
- 流していないもの：全部の試験、ほかの組の突き合わせ
