<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# blood-system：アカウント・自動処理・オーケストレーション・導入と更新・試し

## できたこと

- アカウント：追加・ログイン・ログアウト・既定の切り替え・API 接続・CVP の判定・モデルの一覧・使用量の上限（`blood/src/accounts/`、`daemon/accounts_flows.blood`）
- codex-acp を使うアカウントの状態・使用量の上限・device code のログインと取り消し・ログアウト（`accounts/codex_acp.blood`、`stdio_rpc.blood` の ACP）
- Codex のアカウント：`home` 以外にもアカウントごとの app-server を起動できる。ログアウトは先に app-server を離れ、セッションは既定のアカウントへ移る（log_codex_out）。使用中なら `force` を要る
- 自動処理と Reactions、オーケストレーション（Claude Code のセッション）
- 導入・更新・試し：`install`・`service`・`doctor`・`update`・`hooks` と自己更新（`blood/src/setup/`、`blood/src/hooks/install.blood`、`daemon/accounts_update.blood`）
- capabilities の Codex の `canLaunch` と `operations` を Rust 版と同じにした

## 確かめたこと

- `sh test.sh --timeout 120`：1856 件すべて通り
- `sh test.sh --asan --timeout 120`：1856 件すべて通り
- `sh build.sh release`：通り
- Rust の試験：`status/tests-system.tsv` の 323 行（ported 321、skipped 1、unported 1）
- 突き合わせ：automations・orchestration・control-requests・cli・hub-commands・lifecycle・managed・tokens・question・session-cli・claude-status・hooks・setup・plan-usage の 57 場面。そのまま通るのは 11（setup の 3 場面を含む）。残り 46 の内訳：
  - 38：違いは Antigravity・Qwen の分（capabilities の `agents.antigravity`・`agents.qwen`・`canReadAntigravityUsage` と、それによる 2 回目の通知）だけ。`tokens/26`・`question/114`・`managed/45`・`managed/184`・`managed/466`・`orchestration/delegate-worktree` はここに入る
  - cli/hooks・hook-commands・usage：`antigravity-hook(s)`・`mock-agent` が未移植（cli/hooks は、Antigravity の hooks のファイルが無くて場面が途中で止まる）
  - orchestration/delegate-read：Antigravity・Qwen に任せる分だけ。Codex に任せる分と `session list` の Codex の行は一致する
  - orchestration/roster：道具の答えの文 1 つ（Antigravity・Qwen のモデルを含む。文はハッシュで記録されるので、Codex の分だけは突き合わせられない）
  - hub-commands/unknown-session：誤りの文の後ろに「（unported: Codex と Antigravity の会話は開き直せません）」が付く（sessions_asleep_flows.blood）
  - hub-commands/settings-messages：`ultracode: false` が出ず、`sessions.changed` が 1 回多い（セッションの側。原因は調べていない）
  - managed/595：下の「Rust 版との違い」（`ultracode: false` が出ない分もある）

## このあと（Codex の残り）

Codex の残り（突き合わせの codex・codex-sessions と、`tests-codex.tsv` の未移植の試験）は、別のセッション exp-blood-codex が続ける。

## unported

自分の範囲の Rust の試験で 1 件：`daemon::automations::tests::the_mocks_samples_of_a_stop_…`（mock_agents が無い）。

ほかの作業を待つ動き：

- ACP のセッション層（AgySessions）が要るもの：オーケストレーションの Antigravity・Qwen・codex-acp（任せる先・まとめる・引き継ぐ・roster のモデル）、ACP のモデルの読み取り（`read_acp_models`）、ACP のセッションのアカウントの移し替えと使用量、`session run`（プラグイン）の ACP のセッションのアカウント
- 設定 `codex-acp` が on のときの Codex の起動（ACP の道）。いまは app-server で起動する

## Codex のオーケストレーション

- Codex のハンドルは主ループだけが持つので、流れは `codex_call`（daemon/sessions_codex.blood）で `Call` を `d.codex.calls` に積み、結果を待つ。`flush` がスレッドで流す
- 起動・入力・名前変更・削除・中断は `session launch/send` などの制御ソケットからも同じ道を通る
- `session.list`（制御ソケット）の Codex の行、指示の取り消し（`session.cancelInput`）、ページのターンの題、題を付けるためのターン（`d.codex.turns`、ターンが終わるたびに写す）もつないだ
- 判定に使うスレッドの値（オーケストレーション・サブタスク・使用量の上限・権限・アカウントなど）は、`d.codex.facts`（`Sessions.facts`）の写し
- 会話は、判定の直前に流れが読み（`Call.Read`、`d.codex.said`）、読めるまでは作業中として扱う。出来事が届くと読んだ分は捨てる

## Rust 版との違い

- `daemon/trial.rs` の panic hook は作れない（Blood は panic でプロセスが止まる）
- `as_it_ends_after_an_update_…` の試験は skipped（主ループを抜けてから確かめるので、その間に出来事が処理されない）
- Codex の使用量：そのアカウントのセッションがあるときだけ、Codex の接続を持つ側で読む。ほかは一時の app-server（Rust は接続の有無で分ける）
- managed/595：fork のあとの `/model` の確認が 30 秒の境目に当たり、Blood は `/model` をもう一度打つ。場面の所要は Rust 32.7 秒、Blood 34.7 秒前後。1 操作ごとの遅れ（前の調査で約 0.3 秒）の積み重ねと見ているが、原因の箇所は特定していない。画面の入力（セッションの側）の話で、この範囲では直していない

## 次の作業が知ること

- Codex の接続（`gasho.codex.sessions.Sessions`）は linear で、`Daemon` に置けない。アカウントからの依頼は `d.codex.tasks` に積み、`flush` が流す
- `git` の呼び出しは主ループの外（daemon/sessions_folders.blood）
- `test.sh` は一時の HOME・XDG を渡す。`gasho.fsx.make_dirs` は `create_dir_all` と同じく失敗する
- codex-acp の代役は `accounts/codex_acp_tests.blood` のシェルスクリプト
