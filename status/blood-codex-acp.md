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

試験は 1 件ずつ `tests-codex-acp.tsv` にあります（ported 62、unported 0）。

codex-acp のセッション層は、Antigravity と同じ `gasho.antigravity` の `Sessions` を `.Codex` の Rules と flavor で持ち、`daemon/antigravity.blood` から配線しています。アカウントごとの codex-acp のプロセス（ログイン・状態・利用枠）は `accounts/codex_acp.blood` です。

設定 `codex-acp` が on のときの道（起動・入力・許可と質問・再起動をまたぐ読み直し・切り替え・アカウント・モデル・過去の会話）はつないであります。代役の codex-acp は `antigravity/fake_codex_tests.blood`、daemon ごとの試験は `daemon/codex_acp_daemon_tests.blood` です。

## unported

- `blood/src` に `unported` は残っていません（`grep -rn unported blood/src` が 0 件）
- ほかの一覧に 3 件残ります：`tests-session-read.tsv` の `a_session_of_qwen_code_or_of_codex_over_codex_acp_is_pinned_and_unpinned` と、`a_chat_and_a_session_of_qwen_code_are_not_started_with_the_orchestration_tools`、`a_copy_runs_with_the_account_of_its_session_and_its_conversation_is_removed_with_it`。理由の欄は古く、ACP のセッションは今はあるので、移せます
- macOS のメモリーとフォルダーの見張り（`gn_memsize`・`gn_watch`）は、型検査だけです。macOS ではビルドも実行もしておらず、`package.blood` に CoreServices のリンクの指定はありません

## 突き合わせ（`--only codex,codex-sessions,agents,mock-agents`、70 場面）

3 回とも落ちるのは 3 件（`agents/antigravity-interrupt`・`qwen-interrupt`・`codex-interrupt`）です。中断が、代役が待ち行列の発言に返す最初の文（30 ms 後）より先に届く、時機の違いです。待ちを足す直しはしていません。直近の実行では、`agents/antigravity-error`・`agents/qwen-lifecycle`・`codex/49` が 1 回目に落ち、流し直しで通りました。残る 64 件は 1 回目で通ります。

## 試験

- 全試験（2307 件、名前空間ごとに 1 回）：3 件が落ちました。Antigravity の `it can be handed on again ...`・`a message sent while agy works joins the turn` は、単独では通りました。`a session of Antigravity is started, answered and removed ...` は知らない effort の扱いが原因で、直しを取り込みました
- `a session that cannot be opened with the orchestration tools goes on without them` は、その前の実行で 1 回落ちました（単独では 3 回とも通る）。原因は調べていません
- 最後の取り込みのあと：`gasho.daemon.` と `gasho.acp.` の 783 件が通ります（`GASHO_PROBES` を指定）。`gasho.codex.`・`gasho.antigravity.` の 325 件は、blood-c の最後の取り込みの前に通りました
- ASan（codex-acp の試験と `gasho.acp.` の 74 件）：73 件が通り、1 件（`an older page shows the turns before ...`）は 60 秒の時間切れ。`--timeout=600` では通りました。メモリーの誤りは出ていません
- `deadlock in <std.rt>` は出ませんでした

## Rust 版と違う所

- 接続も中継も、タスクではなく 1 つのスレッドが poll(2) で回します
- 設定が読めないときの `cannot read <ファイル>: <わけ>` の、`<わけ>` の文は serde_json と同じではありません

## 次の作業が知るべきこと

- `spawn`・`over_relay`・`Relays.start` は、聞き手の `std.sync.Sink<Incoming>` を受け取ります（Rust の Handler の代わり）。返る `Conn` のスレッドは、接続が終わったら join します
- `Relays.start` は `std.mem.Arena` が要ります。スレッドの中では `provide { std.mem.Arena }` します
- `CloseOnDrop` は drop が無いので、`keep` か `give_up` を必ず呼びます
- `test.sh` は `out/test/gasho-daemon` も作ります（中継のプログラムの試験）
