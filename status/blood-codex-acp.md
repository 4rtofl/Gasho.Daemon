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

codex-acp のセッション層は、Antigravity と同じ `gasho.antigravity` の `Sessions` を `.Codex` の Rules と flavor で持ち、`daemon/antigravity.blood` から配線しています。アカウントごとの codex-acp のプロセス（ログイン・状態・利用枠）は `accounts/codex_acp.blood` です。

## unported

- `codex_acp/tests.rs`・`fake.rs` の試験（`tests-codex-acp.tsv` の unported 45 件）と、`tests-codex.tsv`・`tests-session-read.tsv`・`tests-session-run.tsv`・`tests-system.tsv` の codex-acp の試験
- Codex・ACP のセッションのオーケストレーション（サブタスク・引き継ぎ・途中からオンにする）。`daemon/orchestration*.blood` は Claude Code のセッションだけを見ます。`daemon::antigravity::tests` の大半はこれ待ちです
- 途中で切れた Codex のメッセージの全文（`codex.whole_texts`、`daemon/sessions_said.blood`）
- `a_relay_runs_from_the_folder_of_the_version_that_started_it_which_an_update_keeps` の後半（`self_update::versions_in`）

## 突き合わせの場面（agents・mock-agents、46 件）

42 件が通り、4 件が 3 回とも落ちます。

- `agents/codex-toggle`：Codex のセッションに途中からオーケストレーションの道具を渡せません
- `agents/antigravity-interrupt`・`agents/qwen-interrupt`：割り込みが代役の書き出し（150 ms 後）より先に届き、手本にある返事の文がありません。時機の違いと見ていますが、確かめていません
- `agents/codex-interrupt`：同じ場面の Codex 版で、hook の順が手本と違います。原因は調べていません

## Rust 版と違う所

- 接続も中継も、タスクではなく 1 つのスレッドが poll(2) で回します
- 設定が読めないときの `cannot read <ファイル>: <わけ>` の、`<わけ>` の文は serde_json と同じではありません

## 次の作業が知るべきこと

- `spawn`・`over_relay`・`Relays.start` は、聞き手の `std.sync.Sink<Incoming>` を受け取ります（Rust の Handler の代わり）。返る `Conn` のスレッドは、接続が終わったら join します
- `Relays.start` は `std.mem.Arena` が要ります。スレッドの中では `provide { std.mem.Arena }` します
- `CloseOnDrop` は drop が無いので、`keep` か `give_up` を必ず呼びます
- `test.sh` は `out/test/gasho-daemon` も作ります（中継のプログラムの試験）
