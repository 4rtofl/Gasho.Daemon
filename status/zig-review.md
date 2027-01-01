<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# zig-review（Zig 版の見直し。統合の前半）

手本は `daemon/src/`。Antigravity・Qwen・codex-acp・mock-agent（`zig/src/agents/` と、その口）は触っていません。

## 確かめた結果

- `zig build test`：1951 件中 1950 件が通り、1 件を飛ばし、失敗 0。`check -Dtarget=aarch64-macos`（型検査まで）と `--release=safe` が通る
- 飛ばしの内訳：120 件のうち 119 件は、プラグインの試験用の component が無いためだった。README の手順で作って渡すと全部通った。残る 1 件は `system/release.zig` の「本物のリリースを取る」試験（ネットワークと `GASHO_DAEMON_CHECK_VERSION` が要る。手本でも `#[ignore]`）。1.27.2 を渡して 1 度流し、通った
- `zig build test` は環境変数を鍵に入れず前の結果を返していたので、毎回流すようにした（`build.zig`）

試験用の component の作り方（`wasm32-wasip3`、`--release --locked`）は CI と同じで、`GASHO_WASM_PROBE`・`_2_0`・`_2_1`・`GASHO_HUB_PROBE`・`_2_1` で渡します。

## 直したこと（下の一覧のほかに、main の作業で）

- `register` の接続エラーの文（`(os error 111)`、知らない scheme、名前が引けないとき、閉じていない `[`）
- `session.skills` に Gasho のプラグインのスキルが出ていなかった
- 1 度だけ落ちた Codex の試験：行列が空でも状態の変化で flush の仕事を起こすため、遅れて走った仕事が次の入力を横取りした。状態を更新するロックの中で、行列があるときだけ起こすようにした（手本の試験は 1 スレッドで順に走るので表に出ない）。6 本同時で 480 回流して失敗 0
- `onReady` が Hub へ送る順番を `on_ready` と同じにした

## 突き合わせ

session まわりの 171 場面を並列 3 で流した。3000 秒の上限で打ち切られ、落ちた場面の流し直しの一部は終わっていない。ほとんどの FAIL は、未移植の Antigravity・Qwen などの `capabilities` の項目だけの差。その項目を除いて落ちた場面の記録を比べると、147 場面が一致し、12 場面が残った。

| 場面 | わけ |
| --- | --- |
| `cli/usage`・`cli/hook-commands` | `antigravity-hook(s)` が未移植（agents） |
| `orchestration/delegate-read`・`delegate-worktree`・`roster` | 場面が Antigravity・Qwen を使う（agents） |
| `codex-sessions/240`・`258`・`475` | 全試験と同時に流したときだけ。流し直すと、上の項目のほかは一致 |
| `codex-sessions/348` | `model/list` と `turn/start` の順。見直し前の版（aa05177f）でも同じ。直していない |
| `question/114` | 画面の読み取りと会話の記録の読み取りの順の競合（下の screen の一覧）。直していない |
| `launch/829`・`hub-terminals/terminal` | 時機で揺れる（`launch/829` は前から。端末の出力は prompt の届く時点の差） |

`hibernate/862` は、単独 10 回と 4 本同時 24 回で一致し、落ちるのを再現できなかった。原因は分からず、直しも入れていない。全場面の流し直しは、agents のあとの作業で行います。

## 残る unported・違い

- `unported`：`antigravity-hook(s)`・`mock-agent`（`main.zig`）、Antigravity・Qwen の起動（`launch.zig`）と利用枠（`orchestration_known.zig` は `@panic`）、`reads.zig`・`reading.zig`・`update_area.zig` の agents の分。いずれも agents の担当
- https・socks のプロキシは使えず、要求の失敗になる（前は daemon が落ちた）
- 保存した handoff・reroute に知らない値があると、読み込みで断る。手本は残すが、Zig は次の保存で上書きする（新しい版から戻したときだけ）
- `methods.call` の関数が無いか型が違う component を、手本は読み込みで断るが、Zig は呼んだときに失敗する

# 照らした関数の一覧

## 起動（launch・session_args・starting・session_run）

手本は `daemon/src/`。「移し先」の無い行は、`zig/src/session/` の同じ名前のファイルです。

### 直した差

| 手本の関数 | Zig 版の違いと直し |
|---|---|
| launch_with_profile / launch_agent | Codex の起動で、オーケストレーションを断る確認がアカウントの確認より先だった。Rust の順にした |
| claude_listed | `claude agents` の行は、その PID で id のある最初の 1 行だけを受け付け判定する。時間切れのログは、画面が読めれば空でも出す。一覧が読めないログにエラーの文を足した |
| start_claude | ログ「status lines and hooks run on …」が無かった |
| answer_resume_question / close_with / flush_in | 失敗の理由（"the cursor did not reach \"Resume\"" など）が捨てられ、asleep 側は固定の別の文だった。Rust の文を返して、ログに出す |
| end | `claude agents` が読めないときのエラーが固定の文だった。list_claude のエラーの文を返す |
| rename | 「could not send /rename to … yet」のログに理由を足した |
| flush_waiting_inputs | 失敗のログがセッションの名前でなく id だった |
| flush_item | `/` コマンドの名前を ASCII の空白だけで切っていた（`split_whitespace` は全角空白でも切る）。試験を足した |
| type_text / told_with_prompt / expired_warning | `str::trim` の所が JavaScript の trim だった |
| control_name_worktree | 同上（trim） |
| control_sessions_with | `session list` の JSON のキー順が `launchedBy`・`cwdMissing` で逆だった |
| attachment_dirs | 確認の順を managed → codex にした |
| prune_attachments | id の形の名前の「ファイル」も消していた（remove_dir_all はフォルダーだけ） |
| on_launch_message（schedule.*） | 予定の作成・変更・取消を別々のタスクで流していて、順が入れ替わり得た。届いた順に、読み取りのタスクで行う（`area.zig`） |
| on_control（daemon.update） | ログ「daemon.update to … from the control socket」が無かった（`system/update_area.zig`） |
| start_options_of（orchestration の引き継ぎ） | 引き継ぎ元が Codex のセッションのとき、tables・g2rusl・noScreen が落ちていた（`system/orchestration_handoff.zig`） |

### 一致（直しの無い関数）

- launch.rs の起動と保存：resume_waiting_for、Launched::new（`launched.create`）、result・error・without・no_goal、parent_now、other_question_open（`input.zig`）、word、flavor_of、save_managed・try_save_managed、tracked_info、load_managed、hibernated_ids、attachments_of・attachments_of_session、start_control（`core/daemon.zig`）、launch_on_ready（`area.onReady`。orchestration の設定は core/system 側）、is_chat_start、launch_defaults、launch_model、has_tables・has_g2rusl（`launch.zig` に展開）、mcp_tools・gasho_mcp、parent_at、wait_screen、answer_trust
- launch.rs の入力（`input.zig`）：cancel_input、input・input_from、send_input、switch_orchestration、save_attachments、current_status、flush_input・flush_next・session_in、unblock_resume、panel_after_command、waits_for_dialog、command_panel_open、saw_work、close_command_panel、type_input、close_picker（`switching.zig`）、close_tasks、waiting_input・waiting_of・attachment_name、Switches::fields
- launch.rs の終了と更新：remove・remove_session、end_claude、remove_claude_tmp、claude_tmp_needed・opening_claude_tmp、sweep_claude_tmp（`state.zig`）、follow_new_ids、after_refresh、refreshed（`state.zig`）、read_managed_screens_of（`input.zig`。入口と呼び出しのみ確認し、本体の 1 行ずつの照合はしていない）、forget_ended_sessions、back_to_hibernation、launched_view
- launch.rs の worktree と制御：remove_worktree・remove_worktree_if・control_remove_worktree（`repo/remove.zig`）、name_worktree、on_control の各 op（`control_session.zig`）、listed_now・files_now、codex_view（`codex/daemon.zig`）、control_sessions
- session_args.rs：system_prompt、codex_instructions、antigravity_instructions、qwen_instructions、acp_instructions、session_commands、shell_quote、command_of、setting_of、user_status_line、status_line_launch、guard_hooks、chat_read_hooks、question_hooks、prompt_hooks、plugin_dir、agent_worktree_args、reaction_args、GashoMcp（with・with_screen・for_start・key・claude_args・add_to_codex・acp）
- daemon/starting.rs：begin、inside（`starting.zig`）
- daemon/session_run.rs：session_agent、session_runnable、plugin_run_wire、plugin_run、run_spec（`session_run.zig`）

### 違うまま残す（持ち主が別）

- Antigravity・Qwen・codex-acp（agents の範囲）：launch_agent の起動（`@panic("unported: …")`）、cancel_input・input・rename・remove・answer の acp 分岐、parent_at・has_tables・attachment_dirs・control_sessions の agents 分、default/antigravity_view、session_run の acpSession（プラグイン側は `noAcp`）
- **prune_attachments は agents のセッションの id を残す対象に入れていない。** agents を移すときに足さないと、Rust 版が残した添付フォルダーを起動時に消す
- remove_worktree_if の inside と control_remove_worktree の names も、agents のセッションは未対応
- `settle_until`・`command_typed`・`worked_at` は、Rust の単調時計でなく壁時計の ms。時計が飛んだときだけ違う（直していない）

### 確かめたこと

- `zig build` が通る
- `zig build test` をフィルターで実行：launch（137 件）、rename、resum、waiting、schedule、control socket、worktree、session list、attachment、status line、the hook、starting、hand、command's name ends、input
- input の 1 回目で `codex.sessions_test_5` の「an input switches the thread to plan and back …」が `index out of bounds: index 1, len 1` で落ちた。単独で 3 回流すと通る（時々落ちる。Codex 側で、直していない）
- 全試験と突き合わせ（conformance）、macOS の交差コンパイルは流していない

## 休止・終了・予定

手本は `daemon/src/`、相手は `zig/src/session/`。Antigravity・Qwen・codex-acp の分岐は agents の作業の範囲なので、直していません。

### 直したもの

| 手本の関数 | Zig 側の直し |
|---|---|
| asleep.rs `hibernate_facts` | `permission_requests` の数え方を `with_permission_requests` と同じにした（開いた質問・届いていない質問・開いた確認も数える）。`claude_at` の変換で、範囲外の値でも落ちないようにした |
| asleep.rs `open_outside` | 一覧が取れないときの理由をログに書く |
| asleep.rs `hibernate_with` | 待っている側は、セッションの一覧の送り直しと、待っていた入力の送り出しのあとで進む |
| asleep.rs `end_to_hibernate` | 取りやめの条件を、時刻だけでなく保存した内容全体の一致にした（`managed.sameHibernated`）。試験を 1 件追加 |
| asleep.rs `wake_failed`・`start_hibernated`・保存の失敗 | ログの理由を手本と同じ文にした |
| scheduled.rs `schedule_create` | 空の文の判定を Rust の `str::trim` と同じにした |
| models.rs `remember_models`（`hibernate/1199`） | /model の一覧を読んでも capabilities に `models`・`modelsAt` が載らなかった。読んだ一覧を `names` に入れるだけで、capabilities が読む `d.models` を書き換えていなかったのが原因。`Daemon.setModels` を足した |

### 一致

- hibernate.rs：`hibernate_after_ms`、`HibernateFacts`、`may_hibernate`、`SWITCH_*` の文、`switch_refused`、`ResumeState`、`resume_model`、`model_flag`、`resume_args`
- managed.rs：`QueuedInput`、`ManagedSession`、`Hibernated`、`profile`・`is_chat`・`forked_at`・`effort`・`set_effort`・`scheduled_at`・`set_scheduled_at`・`new`・`start_options`・`set_start_options`・`saved`・`inputs_read`、`INPUT_EXPIRY_MS`、`InputsIn`、`session_of`、`take_inputs`、`read_saved`、`saved_of`、`ManagedSessions` の全メソッド、`PANEL_COMMANDS`、`BARE_PANEL_COMMANDS`、`refused_command`、`shell_input_problem`、`safe_file_name`、`session_name`、`fork_name`、`handoff_name`、`name_with`、`rename_command`、`is_rename`、`clean_env`・`own_clean_env`、`random_hex`、`random_uuid`、`terminal_name`、`scope_args`・`NO_EXPANSION`、`is_alive`、`signal`
- asleep.rs：定数と文、`asleep_result`、`with_warnings`、`word`・`effort_of`、`sleeping`、`is_waking`、`is_own`、`on_asleep_message`（フォルダーとリポジトリの知らせは repo の区画）、`remember`、`remember_effort`、`read_left_behind`、`hibernated_info`、`settled_asleep`、`settle_hibernated`、`ends_in_time`、`stay_awake`、`track_hibernated`、`hibernated_row`、`facts_base`、`ready_to_hibernate`、`hibernate_idle`（Codex）、`hibernate`、`wake_asked`、`wake`、`wake_interrupted`、`prompt_shown`、`fork`、`history`、`resume`、`still_runs`
- asleep/switch.rs：定数、`switch_account`、`ready_to_switch`、`set_account`
- asleep/orchestrate.rs：`why`、`give_orchestration`、`Daemon::give_orchestration`、`come_back_with_orchestration`
- daemon/stopping.rs：定数、`interrupt`、`stop_handed_on`、`stop_waiting_for_reset`、`forget_stop`、`stop_tasks`、`stop_tasks_in`、`open_tasks`、`select_task_row`、`read_tasks`、`wait_tasks`、`row_of_task`、`kind_of_row`（あわせて launch.rs の `current_status`・`close_tasks`・`wait_screen`）
- daemon/stopped.rs：`text_of`、`starts_on`、`automations_of_stops`（automation 側は system の区画の表を通す）、`stop_event`、`note_ended_turn`、`forget_stopped_turn`、`open_question_now`、`known_question`、`stopped_sessions`、`still_stopped`、保持期間 8 日
- daemon/scheduled.rs：定数、`Scheduled` の `load`・`list`・`add`・`edit`・`cancel`・`rekey`・`take_due`・`failed`・`next_at`・`change`、`fail`、`let_go_of_failed`、`typable`、`schedule_edit`、`schedule_cancel`、`scheduled_messages`、`emit_scheduled`、`scheduled_on_ready`、`start_scheduled`、`send_scheduled`
- launch.rs `load_managed`、`on_launch_message` の `session.launch`・`input`・`stopTask`・`interrupt`・`schedule.*`

### 違うまま残すもの

| 内容 | 理由 |
|---|---|
| Antigravity・Qwen・codex-acp の分岐（`hibernate_idle`、`fork`、`history`、`resume`、`switch_account` の `acp_has`、割り込み） | agents の作業の範囲 |
| 壊れた `managed.json`・`scheduled-messages.json` のログの理由の文（serde の文と Zig のエラー名） | ログだけの違い |
| `stopping` の待ちは壁時計（手本は単調時計） | 時計が飛ばないかぎり同じ動き |
| `Daemon.setModels` は読み直すたびに数百バイトを終了まで持ち続ける | ロックなしで持っている参照を壊さないため。読み直しはまれ |

### 突き合わせと試験

- release（`--release=safe`）で `--only hibernate` の 20 場面を流した。直す前は `hibernate/1199` の `models`・`modelsAt` と、全場面に出る capabilities の Antigravity・Qwen のキー（agents の範囲）だけが違った。このキーがあるので、どの場面も判定は FAIL のまま
- 直したあと、上のキーを除いた比較で、`hibernate/1199` は 3 回中 3 回一致
- `hibernate/862` は、1 本ずつ 10 回、4 本同時で 24 回、すべて一致。落ちるのを再現できず、原因は特定していない。生死の判定（`load_managed`、`settle_hibernated`、`ends_in_time`、`still_runs`、`is_alive`）と端末ホストの子の回収は、手本と同じ。この 862 のための直しは入れていない
- `zig build test` は絞り込み（`hibernat`・`scheduled`・`model`・`capabilit`）で通った。全部の試験と、直したあとの 20 場面の通しは流していない

## 画面・許可・制御

手本（`daemon/src/`）を上から読み、Zig 版と照らした結果です。

### 直した差

| 手本の関数 | 直したこと |
| --- | --- |
| `screen.rs` `read_screen` | zellij の出力が UTF-8 でないと Zig は panic になり得た。手本と同じく U+FFFD に置き換える（`visual/screen_read.zig`、試験を追加） |
| `daemon.rs` `runs_for_plugin` | 聞くための写し（ask copy）のフォルダーの判定が無く、写しの Claude Code がセッションに数えられ得た（`session/state.zig`） |
| `ask_copy.rs` `remove` | 消せないときのログを、OS のエラーの文にした |
| `ask_copy/agy.rs` `clean` | 起動できないときの文を、手本の `Log("…")` の形にした |
| `ask_copy/codex.rs` MCP のサーバー名が読めないとき | JSON の誤りの位置を文に足した |
| `daemon/screen.rs` `save_keys` | 保存できないときのログを、OS のエラーの文にした |
| `permissions/73`・`65`・`288` | hook の処理で保持が解かれると、Zig では解かれた側の応答が、きっかけの hook の応答より先に届いた。処理中の解放は、きっかけの hook に応答してから起こす（`core/hooks.zig` の `Deferred`、試験を追加） |

### 一致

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

### 違うまま残す

- `answer_from_control`：手本は ACP のセッションも断る。Zig は Codex だけを見る。ACP のセッションの移植（agents の担当）の `has` が入るまで、ACP のセッションは存在しない。`session_of_key` の `acp_has` も同じ
- `answer_screen_question`：断りの言葉の前後を削るのが、手本は Rust の `trim`、Zig は JavaScript の `trim`（違いは U+0085 と U+FEFF だけ）
- `picker_option`：小文字にするのが ASCII だけ（手本は Unicode）。モデル名は ASCII
- `question/114`：Rust では、画面の質問（`undelivered:`）が会話の記録の質問より先に一覧に出る。Zig では記録が先に読まれる。会話の記録を 1 秒ごとに読む刻みと、画面の読み取りのどちらが先に当たるかの競合で、読み取りと送信の作りは手本と同じ。手本は 3 回とも合格、Zig は 3 回とも不合格（起動からの時間がそろうので、毎回同じ側になる）。時間を延ばすだけの直しはしない

### 確かめたこと

- `permissions`・`question`・`permission-dialog` の突き合わせ：`capabilities`・`plugin`・`automations` を除いて比べると、`question/114` のほかは記録と一致。除かないと、Antigravity が未移植のため `capabilities` の差で落ちる
- `zig build test`（絞り込み：hook・copy・screen と追加した 2 件）：249 件すべて合格
- 流していないもの：全部の試験、ほかの組の突き合わせ

## 空の実装と握りつぶし

### 探し方（試験と偽物のファイルは除く）

- `unported`・`TODO`・「移していない」「areas are not ported」などのコメント
- 中身が空か、定数を返すだけの関数を機械的に列挙し、`no*` の既定の実装が本番の配線で差し替わるかを確認
- `catch {}` 182 件と `catch return|null|continue|break`・`_ = … catch`。割り当て失敗だけの行を落とし、残りを目で見て Rust の同じ所と照合
- `capabilities`・`daemon.status`・制御ソケットの op・Hub の要求の型の振り分け・`onReady`・定期処理を、Rust（`daemon.rs`）と照合
- プロトコルの欄で、Rust が値を入れて Zig が代入しないもの
- Rust の日本語の文言・ログの文・英語のエラー文のうち、Zig のどこにも無いもの

### 見つけて直した差

1. オーケストレーション：ターンが中断された（`was_turn_cut`）サブタスクを「中断」と扱っていなかった。`said.wasTurnCut` は実装済みだが、どこからも呼ばれていなかった。`orchestration_collect.zig` の `stateAtEnd` と `orchestration_handoff.zig` の `toldSubtasks` で、Rust と同じ順（拒否、中断、エラー）と文言にした
2. プラグインが起動する Claude Code のセッション：既定のアカウントのモデル一覧に無いモデルを指定したときの警告が無かった（`parts_host.zig`。「アカウントは未移植」という古いコメントが理由）。`claude_lists` を移した
3. `asleep.zig` の冒頭の古いコメント（Codex の分岐が無い）を直した。分岐はある

どちらも、Codex やアカウントの偽物が要るので、新しい試験は足していない。

### 残した差

- `plugins/daemon/wasm_plugins.zig`：`gasho:plugin/methods` はあるが `call` が無い・型が違う component を、Rust 版は読み込み時に「component に methods.call がありません。」「methods.call の形が違います：…」で断る。Zig はインターフェイスの有無だけを見て、呼んだときに失敗する。壊れた component だけの端の場合で、直すには shim に関数の一覧が要る
- `core/daemon.zig` の `onReady`：Hub へ送る順番が Rust と違う（Rust はセッション、capabilities、自動処理、予約送信、リポジトリ、トークン、プラグインの順。Zig は区画ごとに送ってから capabilities と自動処理）。送る中身は同じ
- agents の区画に当たるもの（触らない）：ACP のセッションの口（`parts_host.zig` の `noAcp`・`acpHas`）、`update_area.inputsToType` の Antigravity・Qwen・codex-acp の入力、`reads.zig` の Antigravity の利用枠、`canPickAntigravityAccount`・`canReadAntigravityUsage`、`main.zig` の `antigravity-hook(s)`・`mock-agent` の `@panic("unported: …")`、`reading.zig` のモックの古いページ

### 問題が無かったもの

- `catch {}` と `catch return` の類は、上の 2 件以外は、Rust の `let _`・`.ok()` と同じ所か、割り当て失敗・中止だけだった
- `capabilities` の欄と操作の一覧、定期処理と間隔、起動時の処理、制御ソケットの op、Hub の要求の振り分けは、そろっていた

### 確かめたこと

- `zig build` が通る
- `zig build test` の絞り込み：orchestration 132/132、handoff 31/31、subtask 59/59、a plugin 38/38、cut 55/55、asleep 121/121。全部の試験は流していない

## daemon が落ちる所

対象は `zig/src`（`agents/` を除く）。ビルドは既定が ReleaseSafe なので、整数のあふれ・範囲外の参照・`.?`・違うタグの union の参照は、daemon ごと落ちる。

### 調べた入口

- Hub の知らせ：`core/hub.zig` の `messageOf`、`proto/codec.zig` の読み書き、知らない列挙値（`unrecognized`）を保持して書き戻す経路（`json.from`・`mustToJson` の呼び元）
- hooks の HTTP と制御ソケット：本文と行の長さの上限、ヘッダー
- JSON の読み取り（`base/json.zig`）：深さ 127 と UTF-8 の検査あり
- 壊れた UTF-8：`initUnchecked` の反復と、文字の長さを足して切り出す所（ファイル名・SKILL.md は `utf8Lossy` 済み）
- 会話のファイル：ページの指定、範囲の読み取り、トークン数の足し算（`+%` 済み）
- 子プロセスの出力（`claude agents --json`、Codex の RPC、codex-acp、git、CDP）と、保存ファイル（`managed.json`、accounts、pins、orchestration、automations、cards）の型の検査
- 本番コードの `.?`、`@intCast`、`@intFromFloat`、union の直接の参照、`[0]`・`len - N` の添字（grep して、ガードを確かめた）
- G2RUSL の入れ子の上限

### 見つけて直したもの

| 入力 | 落ち方 | 直し方 | 試験（修正前に落ちることを確認） |
|---|---|---|---|
| `orchestration.settings` に知らない effort の段階など | `mustToJson` の `@panic` | `orchestration_state.guide`・`clone` を、JSON を経ない深いコピー（`base/clone.zig`）にした | `settings with an effort this version does not know are gone by` |
| 保存した引き継ぎ・やり直し（handoff・reroute）に知らない値 | 次の書き出しで同じ `@panic` | 読むときに書けるかを確かめ、書けなければ読まない | `a kept handoff or reroute with a value this version cannot write is not read`（修正前は読めてしまうことを確認。書き出しの panic そのものは流していない） |
| `managed.json` の `savedAt` が範囲外に小さい | `now - savedAt` の整数あふれ | Rust と同じ回り込み（`-%`） | `a saved input with a time far out of range is loaded` |
| `ALL_PROXY` などが socks・https | `@panic("unported: …")` | 要求を `error.UnsupportedProxy` で失敗させる（プロキシ自体は未対応のまま） | `a proxy that is not plain http fails the request, not the process`（修正前は流していない。`@panic` なのはコードで明らか） |

同じ形なので直したが、試験を足していないもの：

- ほかの保存ファイルの時刻の引き算：`models.zig`・`repo_side.zig`・`stopped.zig`・`hibernate.zig`・`orchestration_known.zig`・`orchestration_reroute.zig`・`orchestration_collect.zig`・`self_update.zig`
- `installer.trialWait` と、CDP の `lineNumber + 1`（`+|`）
- `session/hibernate.zig` の `hibernateAfterMs` の大きな分数（`lossyCast`）。daemon が使う `core/config.zig` の方は、もともと正しい

### Rust と違うまま残したもの

- handoff・reroute のファイルに知らない値がある場合、Rust は読み込んで書き出しに失敗する（ファイルは残る）。Zig は読まないので、**次の保存でファイルが上書きされ、中身が失われる**。新しい版が書いたあと古い版に戻したときだけ起きる

### 落ちる所が残っているもの（直していない）

agents の作業（別のワークツリー）が書く範囲の未移植で、外からの入力で届き、daemon が落ちる。取り込み後に消えたかを `unported` で確かめること。

- `session/launch.zig`：Antigravity・Qwen Code のセッションの起動（Hub の `session.start`、制御ソケット）
- `system/orchestration_known.zig` の `readUsage`：Antigravity の利用枠（オーケストレーションの道具から）

### 調べていないもの

- `visual/g2rusl`・`visual/senju`・`visual/visuals/check.zig` の中の添字と演算（`check.zig` は union の参照だけ見た）
- プラグインのホストのプロセス（`plugins/host`）と、wasm の木の検査以外の、部品から来る値の演算
- 端末のホスト（`terminal_host`）の中の演算と添字
- 整数の加減算・乗算の全数。grep で拾える形だけを追った
- 確保の失敗（`catch oom()` の `@panic`）と、巨大な入力によるメモリ不足
- Zig の標準ライブラリの HTTP サーバーの中の assert
- 全部の試験は流していない（関わる絞り込みと `build` だけ）
