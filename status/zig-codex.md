<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Codex（zig/src/codex/）

## 移したもの

- 下の層：`rpc`・`map`・`limits`・`tokens`・`server`・`codex_acp`・`sessions*`・`acp_rpc`・`acp_relay`・`stdio_rpc`
- daemon 側（`daemon.zig`・`area.zig`）：起動・fork・過去の会話・再開・入力・改名・モデル・使用量・プラグインから見えるセッション・画像・定期の読み直しと休止
- 配線：session・plugins・visual・core の Codex の接続点

## unported

ありません。codex-acp の道（`agents.State.codex_acp`、アカウントの読み取りとログイン）と、`system` との結合は移しました（`zig-agents.md`）。

## 試験

- `status/tests-codex-*.tsv`

## 突き合わせ

`codex`（6 場面）と `codex-sessions`（18 場面）を流した。そのままでは 24 場面とも不合格で、違いは次のものだけ。

- `claude auth status` の確認、`capabilities` の未移植の分（`agents.codex` は 30 件とも同じ）、`plugin.status`、`automations`
- `codex-sessions/348` だけ、つなぎ直しの直後に `model/list` と `turn/start`（たまっていた入力）の順が逆。要求の中身と数は同じ。Rust 版は tokio が後に作った仕事を先に走らせる順で、Zig は 2 つの仕事が競う。ほかの 17 場面は app-server への要求の順まで一致する
- 接続直後の裏の読み込み（使用量・モデル）は、呼び出し側の要求のあとに送る（`Rpc.awaitSent`、最長 20 ms 待つ）

上を除くと、`codex` の 6 場面と `codex-sessions` の 17 場面は記録と一致する。

## 確かめた結果

`zig build`・`zig build test`・`zig build --release=safe`・`zig build check -Dtarget=aarch64-macos` が通った（`zig build test` は 1565 件中 1446 件が通り、119 件は skip、失敗 0）。macOS はコンパイルまで。本物の Codex は動かしていない。
