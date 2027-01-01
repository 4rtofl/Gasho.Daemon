<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# zig-visual（G2RUSL・図・MCP・ブラウザー・画面操作）

## できたこと

| 移したもの | 場所（`zig/src/visual/`） |
|---|---|
| G2RUSL（`g2rusl/src/` の全部） | `g2rusl/`、`ticket.zig` |
| `g2.rs`・`g2/`（検査・案内・札・簡略化の指示） | `check.zig`・`guide.zig`・`cards.zig`・`simplify.zig` |
| `visuals.rs`・`visuals/` | `visuals.zig`・`visuals/` |
| `gasho-daemon mcp`（`mcp.rs`） | `mcp.zig`、`main.zig` の振り分け |
| `browser.rs`・`browser/`・`daemon/browser.rs` | `browser/`、`area.zig` |
| `senju.rs`・`senju/` | `senju.zig`・`senju/`（画面の道具の daemon 側は session の作業の `session/screen_tools.zig`） |

- `capabilities` に `canBrowser`・`canSenju` を足した
- `system/orchestration.zig` に、MCP の `tools/list` が要る道具の定義（`NAMES`・`CALL_OP`・`list`）を足した
- `base/json.zig` の読み失敗の文と桁を serde_json に合わせた（途中で終わる JSON、`tru` などの途中、数の誤り、サロゲート）
- `shim/` に URL の読み取り（`url` 2.5.9。`url_shim.rs`）を足した
- 前の作業が残した試験：`screen::` の 9 件（`tests-session-run.tsv`）、返答の札の会話の試験 1 件（`tests-session-read.tsv`）

## 確かめたこと

- `zig build test`（`exp/rewrite-zig` を取り込んだあと）：1329 件中 1210 件が成功、失敗 0、スキップ 119（プラグインの probe が要る試験）
- `zig build --release=safe`、`zig build check -Dtarget=aarch64-macos`：成功
- Rust の試験：`tests-visual.tsv` の 194 件、全部 ported
- `gasho-daemon mcp`：Rust 版と同じ入力（プロトコルの端の場合、各道具、`g2rusl/fixtures` の全部）を 4 通りの `--tools` で流して、出力の差 0 件
- 突き合わせの試験 `mcp`：10 場面すべて一致
- 突き合わせの試験 `browser`・`senju`：9 場面とも不合格。残る差は、`claude auth status` の 2 回目の確認（`system` の accounts）、`automations` の知らせ、ほかの作業の `capabilities` の項目だけで、ほかは記録と全部一致
- メモリの漏れ：試験（testing.allocator）と、debug 版の `mcp`、debug 版の daemon を突き合わせのあと SIGTERM で終えて、報告なし

## unported

`visual/` にはありません。MCP の orchestration の道具が呼ぶ制御ソケットの `orchestration.call` は、`system/orchestration_area.zig` の `@panic("unported: control orchestration.call")` に移しました（オーケストレーションは `system` の作業の分）。

## Rust 版と違う所

- G2RUSL の三角関数などは libm を呼ぶ。確かめた入力では同じ値
- ブラウザーは、終了時に受け箱を空にしてからデータのフォルダーのロックを取る（起動済みの知らせが残っていると止まり得るため）
- 本物の Chromium では一度も動かしていない（偽の CDP と突き合わせの偽 Chromium だけ）
- 画面の道具の引数の誤りの文（serde の形）は、Rust と並べて確かめていない

## 次の作業が知るべきこと

- `browser.open` のセッション探しは `central.trackedSession` なので Claude のセッションだけ。Rust の `plugin_session` は Codex と ACP も見る。`codex`・`agents` の作業ができたら `area.zig` の `openTask` に足す
- `codex`・`agents` は、簡略化の指示に `visual/simplify.zig` の `TOLD`・`note`・`noteOf`・`withoutNote` を使う
- 会話の札は `visual/cards.zig`、文の検査は `visual/check.zig` の `words`
