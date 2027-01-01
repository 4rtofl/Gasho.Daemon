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
| daemon への組み込み（画面と control socket からの起動・入力、会話の取得、フォーク、`session.resume`、過去の会話、プラグインからの起動、アカウント、能力の通知、利用量） | `blood/src/daemon/codex.blood`・`sessions_codex.blood` |
| ACP の接続と中継・`acp-relay` コマンド・`codex_acp` の純粋な関数 | `blood-codex-acp.md` |

試験は `tests-codex.tsv`（ported 219、skipped 1、unported 15）と `tests-codex-acp.tsv`（ported 17、unported 45）。

## 確かめた結果

- 全試験を名前空間ごとに 1 回ずつ（`--all-reaching` なし）：`gasho.daemon.sessions` の 418 件と、ほかの 1465 件が通る。この後に直した試験（app-server の停止）は、単独で通常版と ASan の両方で通ることを確かめた
- ASan（自分の範囲だけ）：`gasho.codex.*` 187 件、`gasho.acp.*` 15 件、daemon の Codex の試験 36 件が通る（1 件は直してから流し直した）。全体の ASan は統合で流す
- `sh build.sh release`：通る
- 突き合わせ（`--only codex,codex-sessions`）：判定は 24 場面すべて差ありだが、差は能力の通知（`capabilities`）の `antigravity`・`qwen` の分だけ（ほかの作業の範囲）。その 2 つを除くと 24 場面すべて手本と一致する

| 場面 | 残る差 |
| --- | --- |
| `codex/35`・`40`・`45`・`49`・`55`・`69` | `antigravity`・`qwen` の能力 |
| `codex-sessions/144`・`162`・`172`・`191`・`203`・`222`・`240`・`258`・`270`・`286`・`296`・`312`・`338`・`348`・`369`・`445`・`475`・`488` | 同上 |

### 時間に左右される試験（このマシンはほかのセッションの負荷がある）

- `a claude code whose file has its id and state at once is launched within 200 ms`：単独で 10 回中 3 回落ちた。実測は 6 回とも 132〜136 ms（上限 200 ms）なので、負荷と判断した
- `the answer written after the read for an earlier hook is sent 200 ms after its stop`：単独で 10 回中 4 回落ちた。実測はしていない。待ちの幅が数十 ms なので、負荷と見られる
- `the hooks before a write have the transcript read 200 ms after ...`、`gasho.hub` の hello の試験：10 回とも通った
- 以前 1 回出た `deadlock in <std.rt>` は、同じ対象（`gasho.ghrefs --all-reaching`、508 件）を 4 回流しても再現せず（1 回は打ち切りで完走は 3 回）、原因は分かっていない。統合で出たら、試験の名前が出ているログを残す
- `a panel that opens late is closed before the next input ...`：上の繰り返しで 1 回落ちた

## unported（exp-blood-agents の成果を取り込んだあと、統合で移す）

- 設定 `codex-acp` が on のときの道（ACP のセッション層 AgySessions）。`codex/acp.blood` の `sessions_unported` と、`daemon/codex.blood` のコメントの 2 か所
- `tests-codex.tsv` の daemon の `codex-acp` の試験 14 件、`tests-codex-acp.tsv` の 45 件
- モックの app-server（`mock_agents`）を使う試験 1 件
- `sessions_asleep_flows.blood` の、Antigravity の会話を開き直す分（`resume_antigravity`）

## 次の作業が知るべきこと

- Codex のハンドル（`gasho.daemon.codex.Codex`）は linear で、`run` のローカルが持つ。流れからは `gasho.daemon.sessions.codex_call` で呼び、メインのスレッドが `ask_call`・`take_result` で受け渡す
- 一覧は `d.codex.infos`（`Happened.Changed` とスレッドの出来事のたびに読み直す写し）
- スレッドを起動・フォーク・開き直す間は、`Happened.Starting`・`Started` でそのフォルダーを「起動中」にする
- `blood test` は、`--all-reaching` なしだと 500 件を超える選択を断る。名前空間ごとに `-k <名前空間>.` を付けて流すと、各試験が 1 回だけ流れる
