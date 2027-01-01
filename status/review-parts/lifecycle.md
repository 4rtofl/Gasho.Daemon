<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# 照らし合わせ：managed・asleep・hibernate・stopping・stopped・scheduled

手本は `daemon/src/`、相手は `zig/src/session/`。Antigravity・Qwen・codex-acp の分岐は agents の作業の範囲なので、直していません。

## 直したもの

| 手本の関数 | Zig 側の直し |
|---|---|
| asleep.rs `hibernate_facts` | `permission_requests` の数え方を `with_permission_requests` と同じにした（開いた質問・届いていない質問・開いた確認も数える）。`claude_at` の変換で、範囲外の値でも落ちないようにした |
| asleep.rs `open_outside` | 一覧が取れないときの理由をログに書く |
| asleep.rs `hibernate_with` | 待っている側は、セッションの一覧の送り直しと、待っていた入力の送り出しのあとで進む |
| asleep.rs `end_to_hibernate` | 取りやめの条件を、時刻だけでなく保存した内容全体の一致にした（`managed.sameHibernated`）。試験を 1 件追加 |
| asleep.rs `wake_failed`・`start_hibernated`・保存の失敗 | ログの理由を手本と同じ文にした |
| scheduled.rs `schedule_create` | 空の文の判定を Rust の `str::trim` と同じにした |
| models.rs `remember_models`（`hibernate/1199`） | /model の一覧を読んでも capabilities に `models`・`modelsAt` が載らなかった。読んだ一覧を `names` に入れるだけで、capabilities が読む `d.models` を書き換えていなかったのが原因。`Daemon.setModels` を足した |

## 一致

- hibernate.rs：`hibernate_after_ms`、`HibernateFacts`、`may_hibernate`、`SWITCH_*` の文、`switch_refused`、`ResumeState`、`resume_model`、`model_flag`、`resume_args`
- managed.rs：`QueuedInput`、`ManagedSession`、`Hibernated`、`profile`・`is_chat`・`forked_at`・`effort`・`set_effort`・`scheduled_at`・`set_scheduled_at`・`new`・`start_options`・`set_start_options`・`saved`・`inputs_read`、`INPUT_EXPIRY_MS`、`InputsIn`、`session_of`、`take_inputs`、`read_saved`、`saved_of`、`ManagedSessions` の全メソッド、`PANEL_COMMANDS`、`BARE_PANEL_COMMANDS`、`refused_command`、`shell_input_problem`、`safe_file_name`、`session_name`、`fork_name`、`handoff_name`、`name_with`、`rename_command`、`is_rename`、`clean_env`・`own_clean_env`、`random_hex`、`random_uuid`、`terminal_name`、`scope_args`・`NO_EXPANSION`、`is_alive`、`signal`
- asleep.rs：定数と文、`asleep_result`、`with_warnings`、`word`・`effort_of`、`sleeping`、`is_waking`、`is_own`、`on_asleep_message`（フォルダーとリポジトリの知らせは repo の区画）、`remember`、`remember_effort`、`read_left_behind`、`hibernated_info`、`settled_asleep`、`settle_hibernated`、`ends_in_time`、`stay_awake`、`track_hibernated`、`hibernated_row`、`facts_base`、`ready_to_hibernate`、`hibernate_idle`（Codex）、`hibernate`、`wake_asked`、`wake`、`wake_interrupted`、`prompt_shown`、`fork`、`history`、`resume`、`still_runs`
- asleep/switch.rs：定数、`switch_account`、`ready_to_switch`、`set_account`
- asleep/orchestrate.rs：`why`、`give_orchestration`、`Daemon::give_orchestration`、`come_back_with_orchestration`
- daemon/stopping.rs：定数、`interrupt`、`stop_handed_on`、`stop_waiting_for_reset`、`forget_stop`、`stop_tasks`、`stop_tasks_in`、`open_tasks`、`select_task_row`、`read_tasks`、`wait_tasks`、`row_of_task`、`kind_of_row`（あわせて launch.rs の `current_status`・`close_tasks`・`wait_screen`）
- daemon/stopped.rs：`text_of`、`starts_on`、`automations_of_stops`（automation 側は system の区画の表を通す）、`stop_event`、`note_ended_turn`、`forget_stopped_turn`、`open_question_now`、`known_question`、`stopped_sessions`、`still_stopped`、保持期間 8 日
- daemon/scheduled.rs：定数、`Scheduled` の `load`・`list`・`add`・`edit`・`cancel`・`rekey`・`take_due`・`failed`・`next_at`・`change`、`fail`、`let_go_of_failed`、`typable`、`schedule_edit`、`schedule_cancel`、`scheduled_messages`、`emit_scheduled`、`scheduled_on_ready`、`start_scheduled`、`send_scheduled`
- launch.rs `load_managed`、`on_launch_message` の `session.launch`・`input`・`stopTask`・`interrupt`・`schedule.*`

## 違うまま残すもの

| 内容 | 理由 |
|---|---|
| Antigravity・Qwen・codex-acp の分岐（`hibernate_idle`、`fork`、`history`、`resume`、`switch_account` の `acp_has`、割り込み） | agents の作業の範囲 |
| 壊れた `managed.json`・`scheduled-messages.json` のログの理由の文（serde の文と Zig のエラー名） | ログだけの違い |
| `stopping` の待ちは壁時計（手本は単調時計） | 時計が飛ばないかぎり同じ動き |
| `Daemon.setModels` は読み直すたびに数百バイトを終了まで持ち続ける | ロックなしで持っている参照を壊さないため。読み直しはまれ |

## 突き合わせと試験

- release（`--release=safe`）で `--only hibernate` の 20 場面を流した。直す前は `hibernate/1199` の `models`・`modelsAt` と、全場面に出る capabilities の Antigravity・Qwen のキー（agents の範囲）だけが違った。このキーがあるので、どの場面も判定は FAIL のまま
- 直したあと、上のキーを除いた比較で、`hibernate/1199` は 3 回中 3 回一致
- `hibernate/862` は、1 本ずつ 10 回、4 本同時で 24 回、すべて一致。落ちるのを再現できず、原因は特定していない。生死の判定（`load_managed`、`settle_hibernated`、`ends_in_time`、`still_runs`、`is_alive`）と端末ホストの子の回収は、手本と同じ。この 862 のための直しは入れていない
- `zig build test` は絞り込み（`hibernat`・`scheduled`・`model`・`capabilit`）で通った。全部の試験と、直したあとの 20 場面の通しは流していない
