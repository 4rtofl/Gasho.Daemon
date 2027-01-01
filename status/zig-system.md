<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# zig-system（zig/src/system/）

## 移したもの

- アカウント（`accounts*.zig`・`accounts/`）：足す・ログイン・切り替え・API 接続・CVP の判定・`gasho-daemon account`
- 自動処理（`automations*.zig`）と Reactions（`reactions.zig`）、`gasho-daemon automation`
- オーケストレーション（`orchestration*.zig`）：引き継ぎ・任せる・まとめる・利用枠
- 導入・更新・試しの起動（`install*.zig`・`installer.zig`・`self_update.zig`・`release.zig`・`update_*.zig`）、`setup/`、`doctor`・`service`
- Codex の区画への配線：アカウント（既定・起動・ログアウトでの移し替え・`canPickCodexAccount`）、使用量の上限、オーケストレーション（任せる・引き継ぐ・断る判定）、更新前に待つ入力の数

`system` は `area.zig` が 4 部（accounts・automations・orchestration・update）を呼びます。

## 試験

- Rust の試験は `tests-system.tsv` に 1 件ずつ（ported 309・skipped 1）
- 全部の試験：1943 件中 1822 件が通り、120 件は skip
- Codex の `a thread with work in the background is not loaded again for the orchestration tools`（`codex/sessions_test_5.zig`）は、
  全部を流した 1 回で落ちました。単独では通ります
- `--release=safe` と `check -Dtarget=aarch64-macos` が通ります（macOS はコンパイルまで）
- 導入と更新は、隔離した HOME と偽の `systemctl`・`launchctl`・リリースの server で試しました。本物の HOME とサービスでは動かしていません

## 突き合わせ

- 全 329 場面の 1 回目は、Codex を取り込む前で ok 47・differs 228。不一致の大半は Antigravity・Qwen（agents）と Codex の未移植でした
- Codex を取り込んだあと、関わる 36 場面（`automations`・`cli`・`orchestration`・`hub-commands`・`lifecycle`・`codex` と 4 場面）を流し、
  6 場面が一致。残りの差は Antigravity・Qwen のほかは次のものです
  - `cli/hook-commands`：`antigravity-hooks`（agents）
  - `cli/usage`・`lifecycle/register`：`register` が接続できないときの文の末尾（`(os error 111)` が無い、URL の誤りの文が違う）。
    土台の `base/http.zig` のもので、直していません
  - `hub-commands/session`：Gasho のプラグインのスキルが `session.skills` に出ない（`session` の `skills` の plugin のフォルダー）
  - `permissions/73`（hooks の順）・`hibernate/1199`（`capabilities` の `models` が無い）：`session` の範囲で、原因は調べていません
- 全場面の流し直しは、agents のあとの統合で行います

## unported

- `orchestration_known.zig`：Antigravity の使用量の上限（呼ばれると panic。Antigravity のモデルは今は候補に出ない）
- `update_area.zig`：Antigravity・Qwen・codex-acp の待ち入力の数は数えません
- codex-acp のアカウントの接続と、そのセッションの停止・移し替え（`agents/codex_acp_sessions.zig`）
- `canPickAntigravityAccount`・`canReadAntigravityUsage` は名乗りません。`accounts_area.State.antigravity` に入れれば、ログアウトの移し替えが動きます

## 次の作業が知ること

- agents が Antigravity を移したら、`orchestration_call.zig` の `offered`・`readUnknownModels`・`agentsAvailable` に足してください
- `codex/sessions.zig` に相当する口（`has`・`access`・`subtask`・`stoppedAtLimit`・`setParent`）を持てば、
  `orchestration_*.zig` の Codex の分岐と同じ形で足せます
