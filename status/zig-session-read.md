<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# zig-session-read（セッションの中心の読み取り側）

## 移したもの

- 一覧と状態（`claude agents --json`、`~/.claude/sessions` の監視は Linux の inotify）、hook と status line の受け取り（`PermissionRequest`・`PreToolUse` の保留）、Gasho サーバーへの送信（全体・差分）、ピン、`session wait`、`sessions.get`、`session list`：`session/state.zig`・`sessions_sent.zig`・`pins.zig`・`awaiting.zig`
- 会話のファイルの追いかけ・ページ・題・トークン（日ごとの合計も）：`session/reading.zig`・`transcript*.zig`・`turns.zig`・`turn_titles.zig`・`tokens.zig`・`token_days.zig`
- `transcript.get`・`session.skills`・`usage.get`（Claude の home のアカウント）：`session/reads.zig`
- 保留と質問の記録、権限、ツールの保留、ダイアログと画面の読み取り、モデル・ effort・ultracode・fast・plan の切り替え：`session/busy.zig`・`permissions.zig`・`tool_hold.zig`・`dialogs.zig`・`switching.zig`・`models.zig`、`visual/screen.zig`
- repo 側が読む `session/repo_side.zig`（`worktree_in_use` を含む）、`said.zig`、claude-tmp の掃除、`session.pin` など

## 試験

- `zig build test`：580 件全部通った（repo の作業を取り込んだあと）（全部の宣言を解析する一時的な試験を足して確かめた。漏れの報告は無い）
- `status/tests-session-read.tsv`：269 件、全部 ported（git.rs は repo の作業が移したので、そちらの表にある）
- `zig build --release=safe`、`zig build check -Dtarget=aarch64-macos` が通った
- `conformance/`（`exp/rewrite-conformance` の写し）の transcript・statusline・hooks・hook-relay・claude-status・claude-tmp・plan-usage・skills（32 場面）：全部 FAIL。見た差は、ほかの作業の未移植（`capabilities`・`plugin.status`・`claude auth status` の確認・repos・automations など）と、写しを置いたフォルダーの違いによるパス、下の「Rust 版との違い」。claude-tmp の残るファイルは、掃除を足して Rust 版と一致した

## 記録していない Rust の試験（86 / 283 件。busy 62、conversation 15、ほか 9）

移す相手が Zig に無いため。移す作業が入ったら、そこで移す。

- 書き込み側（起動・入力の送信・停止・権限への回答・hibernate、`managed.json`）が要る：`busy/tests.rs` の 62 件、`conversation/tests.rs` の fork・ページの turn・hibernate したセッションのトークン
- repo の `media.get`・`dir.get`・`file.get`、mock agents、`visual/check.zig` の `words`：`conversation/tests.rs` の残り
- accounts・Codex・agy・Qwen・プラグイン・`plugins/messages.zig`：reads・said・sessions_sent・pins・awaiting の残り

## 残した unported

- `session/write_side.zig`：書き込み側の入り口。起動したセッションが無いときの Rust 版と同じ答えを返す。`managed.json` にセッションがあると、起動時にログに出す
- `session/write_side.zig` の `session.end`・`session.remove`（worktree の削除から呼ばれると panic）
- `session/area.zig`：`session.launch`・`input`・`end` などの書き込みの Hub のメッセージとコントロールの操作（呼ばれると panic）
- `plugins/messages.zig`（6 件）、`system/orchestration.zig` の `claudeError`・`lastSteps`：`said.zig` が使う
- `visual/check.zig` の `words`：**会話の記録に g2_check の呼び出しがあると、読んだ時点で panic して daemon が止まる**。visual の作業が最初に移すこと
- モックが失敗させる古いページ（`mock_agents`）、Codex・Antigravity の使用量

## Rust 版との違い

- 同時に来た複数の `transcript.get` は、返答の順が入れ替わることがある（`std.Io.Mutex` は先着順ではない）。`requestId` で対応するので、画面には影響しない
- macOS にはセッションのフォルダーの監視が無く、ポーリングだけ
- `dialogs.zig`・`models.zig` の一部の小文字化は ASCII だけ
- 小さな関数の写しがある（`OTHER_LOGINS` が `plan_usage` と `system/accounts`、`commandOf` が `core/hooks` と `session_args`）

## 次の作業へ

- 書き込み側は `write_side.zig` の関数を実装に置き換える。`Central`（`state.zig`）の `mutex` を持ったまま待たない。`Conv`（`reading.zig`）のロックを持ったまま `Central.mutex` は取れるが、逆はしない
- 切り替えは `switching.zig` の `Host`（vtable）を実装して呼ぶ。削除したセッションは `reading.countRemoved`
