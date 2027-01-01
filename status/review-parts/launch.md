<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# zig-review：launch.rs・session_args.rs・starting・session_run の照らし合わせ

手本は `daemon/src/`。「移し先」の無い行は、`zig/src/session/` の同じ名前のファイルです。

## 直した差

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

## 一致（直しの無い関数）

- launch.rs の起動と保存：resume_waiting_for、Launched::new（`launched.create`）、result・error・without・no_goal、parent_now、other_question_open（`input.zig`）、word、flavor_of、save_managed・try_save_managed、tracked_info、load_managed、hibernated_ids、attachments_of・attachments_of_session、start_control（`core/daemon.zig`）、launch_on_ready（`area.onReady`。orchestration の設定は core/system 側）、is_chat_start、launch_defaults、launch_model、has_tables・has_g2rusl（`launch.zig` に展開）、mcp_tools・gasho_mcp、parent_at、wait_screen、answer_trust
- launch.rs の入力（`input.zig`）：cancel_input、input・input_from、send_input、switch_orchestration、save_attachments、current_status、flush_input・flush_next・session_in、unblock_resume、panel_after_command、waits_for_dialog、command_panel_open、saw_work、close_command_panel、type_input、close_picker（`switching.zig`）、close_tasks、waiting_input・waiting_of・attachment_name、Switches::fields
- launch.rs の終了と更新：remove・remove_session、end_claude、remove_claude_tmp、claude_tmp_needed・opening_claude_tmp、sweep_claude_tmp（`state.zig`）、follow_new_ids、after_refresh、refreshed（`state.zig`）、read_managed_screens_of（`input.zig`。入口と呼び出しのみ確認し、本体の 1 行ずつの照合はしていない）、forget_ended_sessions、back_to_hibernation、launched_view
- launch.rs の worktree と制御：remove_worktree・remove_worktree_if・control_remove_worktree（`repo/remove.zig`）、name_worktree、on_control の各 op（`control_session.zig`）、listed_now・files_now、codex_view（`codex/daemon.zig`）、control_sessions
- session_args.rs：system_prompt、codex_instructions、antigravity_instructions、qwen_instructions、acp_instructions、session_commands、shell_quote、command_of、setting_of、user_status_line、status_line_launch、guard_hooks、chat_read_hooks、question_hooks、prompt_hooks、plugin_dir、agent_worktree_args、reaction_args、GashoMcp（with・with_screen・for_start・key・claude_args・add_to_codex・acp）
- daemon/starting.rs：begin、inside（`starting.zig`）
- daemon/session_run.rs：session_agent、session_runnable、plugin_run_wire、plugin_run、run_spec（`session_run.zig`）

## 違うまま残す（持ち主が別）

- Antigravity・Qwen・codex-acp（agents の範囲）：launch_agent の起動（`@panic("unported: …")`）、cancel_input・input・rename・remove・answer の acp 分岐、parent_at・has_tables・attachment_dirs・control_sessions の agents 分、default/antigravity_view、session_run の acpSession（プラグイン側は `noAcp`）
- **prune_attachments は agents のセッションの id を残す対象に入れていない。** agents を移すときに足さないと、Rust 版が残した添付フォルダーを起動時に消す
- remove_worktree_if の inside と control_remove_worktree の names も、agents のセッションは未対応
- `settle_until`・`command_typed`・`worked_at` は、Rust の単調時計でなく壁時計の ms。時計が飛んだときだけ違う（直していない）

## 確かめたこと

- `zig build` が通る
- `zig build test` をフィルターで実行：launch（137 件）、rename、resum、waiting、schedule、control socket、worktree、session list、attachment、status line、the hook、starting、hand、command's name ends、input
- input の 1 回目で `codex.sessions_test_5` の「an input switches the thread to plan and back …」が `index out of bounds: index 1, len 1` で落ちた。単独で 3 回流すと通る（時々落ちる。Codex 側で、直していない）
- 全試験と突き合わせ（conformance）、macOS の交差コンパイルは流していない
