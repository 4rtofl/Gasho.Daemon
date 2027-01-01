<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# zig-session-run（セッションの中心の起動・操作・終了側）

## 移したもの

- 起動と `session list`・`session.launch`：`session/launch.zig`・`launched.zig`・`launch.zig`・`starting.zig`・`session_args.zig`・`start_types.zig`
- 入力・名前の付け直し・割り込み・質問と許可への答え：`session/input.zig`・`answering.zig`・`ask_copy.zig`
- 終了・休止・起こす・再起動後の読み戻し・`managed.json`：`session/stopping.zig`・`stopped.zig`・`hibernate.zig`・`asleep.zig`・`managed.zig`
- 予定した送信：`session/scheduled.zig`・`scheduled_run.zig`
- 画面の道具（Senju の手前まで）：`session/screen_tools.zig`、`session_run.zig`
- `gasho-daemon session` の操作（launch・input・rename・answer・fork・list・remove・予定した送信）と Hub のメッセージ：`session/control_session.zig`・`hub_ops.zig`・`wiring.zig`・`write_side.zig`・`area.zig`

## 試験

- `zig build test`：1004 件通り、119 件は飛ばし、失敗 0（`origin/exp/rewrite-zig` を取り込んだあと）。漏れの報告は無い
- `zig build --release=safe` と `zig build check -Dtarget=aarch64-macos` が通った
- `status/tests-session-run.tsv`：342 件（ported 254、conformance 2、skipped 13、unported 73）
- 突き合わせ：下の節

## 移していないもの（呼ばれると panic）

- home 以外のアカウント（`launch.zig` の 2 か所）：system の accounts
- Antigravity・Qwen の起動（`launch.zig`）。Codex は移した（zig-codex.md）
- `session.handoff`（`hub_ops.zig`）：orchestration
- `resumeCodex`（`wiring.zig`）以外の orchestration・automations への通知は、何もしない（`write_side.zig`）
- `visual/senju.zig` の `Access` と、`gasho-daemon mcp`：visual

unported の試験 73 件は、上の未移植（orchestration・accounts・automations・自己更新・Codex）と、使われていない worktree の削除、プラグインの起動が無いことが理由。プラグインの移植は、この作業の終わりに取り込んだので、plugin が理由の行は移せるかを見直していない。

## Rust 版との違い

- 能力（capabilities）は、移していないものを名乗らない（画面の道具の Senju、orchestration など）。このため、突き合わせの全部の場面は `capabilities` などの差で FAIL になる
- `session.input` 以降の確認の順番が、まれに Rust と入れ替わる（下の「突き合わせ」）

## 突き合わせで見た差

起動・操作に関わる 13 の組を流し、出力が取れた 112 場面のうち 106 場面が一致した。`capabilities`・`plugin`・`automations`・`claude auth status` は除いて比べた（除いたのは移していないもの）。

- `question/114`・`permissions/288`・`65`・`73`：会話の記録と画面の質問、hook の要求が届く順番の差
- `hibernate/862`：kill した直後に再起動する場面。再起動の時点で、終わった Claude Code がまだ生きて見えると、起こし直さずに「もう一度休止」になる。判定は Rust 版と同じで、Zig 版は起動が速いので当たりやすい
- `control/173`・`launch/547`・`829`・`managed/466`：たまに失敗し、流し直すと通る
- `hub-commands/unknown-session`・`session`：未移植の `session.handoff` で落ちる
- `session-cli/account` と、`hub-commands/settings-messages` の `usage.get` のエラーの文：accounts と Codex が未移植

## 直した土台の不具合

- `base/ws.zig`：長さがちょうど 127 バイトのメッセージを 64 ビット長の目印と読み違え、Hub との接続が切れていた
- `base/json.zig`：`not json` の読み違いの列を、serde_json と同じ 2 にした

## 次の作業が知っておくこと

- ロックの順は、`Launched` の mutex を持ったまま `Central` の mutex は取ってよく、逆はしない。`Io.Mutex` は再入できない
- 突き合わせでデーモンが落ちた理由は、出力が切れて見えないことがある。`gasho-daemon run` を、`exec` でエラー出力をファイルに足すスクリプトに差し替えて読む（`exec` しないと再起動の場面が壊れる）
- release ビルドは数分かかる。`timeout` は 590 秒にする
