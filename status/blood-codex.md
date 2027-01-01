<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Blood 版：Codex

## できたこと

| 中身 | 場所 |
| --- | --- |
| app-server の接続・対応づけ・利用量・会話の変換 | `blood/src/codex/`（`rpc`・`server`・`map`・`limits`・`tokens`） |
| スレッドのセッション（起動・入力・待ち行列・許可と質問・画像・モデル・Fast・Plan・ゴール・オーケストレーション・フォーク・休止・再起動をまたぐ読み直し） | `blood/src/codex/sessions*.blood` |
| daemon への組み込み（起動・入力・会話の取得・中断・停止・名前変更・削除・フォーク・一覧・能力の通知・利用量の日ごとの記録） | `blood/src/daemon/codex.blood` |
| ACP の接続と中継・`acp-relay` コマンド・`codex_acp` の純粋な関数 | `blood-codex-acp.md` |

試験は `tests-codex.tsv`（ported 192、skipped 1、unported 42）と `tests-codex-acp.tsv`。

## 確かめた結果

- `sh test.sh --all-reaching --asan`：1465 件がすべて通る
- `sh build.sh release`：通る
- 突き合わせ（`--only codex,codex-sessions`）：24 場面すべて差あり。差には、まだ移されていないアカウント・自動処理の分（能力の通知、`claude` の確認、初期の知らせ）が含まれる。Codex の分は、起動後の app-server への呼び出しの順（`model/list` と `account/rateLimits/read`）が入れ違う場面がある。全場面の差の内訳までは確かめていない

## unported

- daemon の Codex の試験 41 件（`daemon/codex/tests.rs`）：土台は `daemon/codex_daemon_tests.blood` にできた。オーケストレーションと会話の通知の 8 件は移した。残りは移していない（うち codex-acp の道の分は ACP のセッション層が要る）
- モックの app-server（`mock_agents`）を使う試験 1 件
- `session.resume`（読み込んでいないスレッドを開き直す）と、過去の会話の一覧（`session.history`）の Codex の分。`Sessions.reopen`・`history` はあるので、daemon の flow からのつなぎが残り
- ACP の会話の turns（`sessions_ports.agent_turns`）
- 設定 `codex-acp` が on のときの道（ACP のセッション層 AgySessions が次の作業）
- ほかのセッションの ACP 側の残りは `blood-codex-acp.md`

## 次の作業が知るべきこと

- Codex のハンドル（`gasho.daemon.codex.Codex`）は linear で、`run` のローカルが持つ。daemon の状態には置けないので、部分の処理は `d.codex.requests` に積み、`flush` がスレッドで流す
- 一覧は `d.codex.infos`（`Happened.Changed` とスレッドの出来事のたびに読み直す写し）。流れからは `gasho.daemon.sessions.codex_call` で呼ぶ（`blood-system.md`）
- `gasho.hub` の試験 1 件は、負荷で揺れることがある（このブランチの変更の外）
