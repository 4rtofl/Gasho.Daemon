<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Codex（zig/src/codex/）

## 移したもの

- 下の層：`rpc`・`map`・`limits`・`tokens`・`server`・`codex_acp`・`sessions*`・`acp_rpc`・`acp_relay`・`stdio_rpc`
- daemon 側（`daemon.zig`・`area.zig`）：起動・fork・過去の会話・再開・入力・改名・モデル・使用量・プラグインから見えるセッション・画像・定期の読み直しと休止
- 配線：session・plugins・visual・core の Codex の接続点

## unported（呼ばれると panic）

- 設定 codex-acp が on で codex-acp が見つかったときの道（`agents/codex_acp_sessions.zig`。AgySessions は agents の範囲）

## まだ無いために違うところ

- アカウントは "home" だけ（accounts が未移植）。`canPickCodexAccount` は名乗らない
- orchestration（roster・collect・subtask・仕事の引き継ぎ）は system の範囲で未移植。能力の `features` に `orchestration` は無い

## 試験

- `status/tests-codex-*.tsv`

## 突き合わせ

`codex`（6 場面）と `codex-sessions`（18 場面）を流した。そのままでは 24 場面とも不合格で、違いは次のものだけ。

- `claude auth status` の確認、`capabilities` の未移植の分（`agents.codex` は 30 件とも同じ）、`plugin.status`、`automations`
- `codex-sessions` の 18 場面は、偽の app-server が受けた要求の順が違う（`account/rateLimits/read`・`model/list`・`config/read`）。要求の中身と数は同じ。別々の仕事が送るもの

`codex` の 6 場面は、上を除くと記録と一致する。

## 確かめた結果

`zig build`・`zig build test`・`zig build --release=safe`・`zig build check -Dtarget=aarch64-macos` が通った。
