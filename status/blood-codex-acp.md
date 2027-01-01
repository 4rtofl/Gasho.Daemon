<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Blood 版：ACP の接続と中継

## できたこと

| 中身 | 場所 |
| --- | --- |
| ACP の接続（`acp_rpc.rs`） | `blood/src/codex/acp_rpc.blood`（`gasho.acp.rpc`） |
| 中継と `gasho-daemon acp-relay <設定>`（`acp_relay.rs`） | `blood/src/codex/acp_relay.blood`（`gasho.acp.relay`） |
| `codex_acp.rs` の純粋な関数 | `blood/src/codex/acp.blood`（`gasho.codex.acp`） |
| `Flavor` と `agy_version_of` | `blood/src/antigravity/flavor.blood`（`gasho.antigravity`） |

試験は 1 件ずつ `tests-codex-acp.tsv` にあります（ported 17、unported 45）。

## unported

- ACP のセッション層（`antigravity.rs` の AgySessions）と、それを使う `codex_acp/tests.rs`・`fake.rs`。入口は `gasho.codex.acp.sessions_unported`
- `a_relay_runs_from_the_folder_of_the_version_that_started_it_which_an_update_keeps` の後半（`self_update::versions_in`）

## Rust 版と違う所

- 接続も中継も、タスクではなく 1 つのスレッドが poll(2) で回します
- 設定が読めないときの `cannot read <ファイル>: <わけ>` の、`<わけ>` の文は serde_json と同じではありません

## 次の作業が知るべきこと

- `spawn`・`over_relay`・`Relays.start` は、聞き手の `std.sync.Sink<Incoming>` を受け取ります（Rust の Handler の代わり）。返る `Conn` のスレッドは、接続が終わったら join します
- `Relays.start` は `std.mem.Arena` が要ります。スレッドの中では `provide { std.mem.Arena }` します
- `CloseOnDrop` は drop が無いので、`keep` か `give_up` を必ず呼びます
- `test.sh` は `out/test/gasho-daemon` も作ります（中継のプログラムの試験）
