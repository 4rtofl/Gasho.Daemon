<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# blood-session-read：セッションの「読む・まとめる・伝える」側

## できたこと

- 読み取り（`blood/src/sessions/`）：会話の記録（大きいファイルは全部をメモリに載せない）、ページ、ターンと題、過去の会話、トークン（`token.days`）、status line、プランの使用量、モデル一覧、Claude の一時フォルダー、steps、skills、fast の設定、セッションの一覧と状態、Hub へ送る差分、ピン留め、待ちの表示、権限と質問の保留、画面とダイアログの読み取り
- daemon 側（`blood/src/daemon/sessions*.blood`）：追跡と refresh、sessions フォルダーの監視、hook と status line の受け取り、保留する hook と回答、切り替えの判断、接続のたびに送る状態、`transcript.get`・`session.skills`・`session.history`・`usage.get`・`session.pin`・`permission.answer`、制御の `session.list`・`session.wait`・`session.answer`

## 確かめたこと

- `sh test.sh` と `sh test.sh --asan`：369 件すべて通り
- `sh build.sh release`：通り
- Rust の試験：299 件すべてを `status/tests-session-read.tsv` に記録した。表の行は土台から引き継いだ分を含めて 303（ported 253、unported 47、skipped 3）。`ported` のうち一部は、打ち込みや `managed.json` の保存を確かめていない（3 列目に書いた）
- 突き合わせ：関わる 54 場面を流し、そのまま通るのは 2。残りの差の多くは、ほかの作業の部分による
  - `plugin.status`（移した。`wasmApi` と component の状態だけ未移植）、`scheduledMessages`（起動）、capabilities の `accounts` と `claude auth status`（アカウント）
  - `session.launch`・`session.fork` が要る場面（起動）
  - hooks/50 は `hooks print`（導入と更新）、skills/17 は worktree の判定（git）
  - 起動の担当が入ったら、もう一度流して確かめる

## 時間に依存する試験

`sessions_tests.blood` の「the answer written after the read for an earlier hook is sent 200 ms after its stop」は、負荷が高いと落ちることがある（負荷 約 9.6 で 1 回落ち、単独では通る）。

## unported

`unported` の行は、ほかの作業の部分が無いために呼び口だけを置いた所（`grep -rn unported blood/src/daemon/sessions*.blood`）。

| 持ち主 | 呼び口 |
| --- | --- |
| 起動（launch.rs・managed.rs・asleep.rs・stopping.rs） | 入力の打ち込みと待ち行列の送り出し、`managed.json` の読み書き、画面の定期読み取り、起動・fork・rename、`follow_new_ids`、`after_refresh`、`launched_view`、`wake`、`told_with_prompt`、Claude の一時フォルダーの掃除、Models の確認のための打ち込み |
| git・GitHub・ファイル | `repos.rs`、worktree と GitHub の判定。`dir.get`・`file.get`・`media.get`・git graph・`github.refs`・`file.write` は土台の分担どおり `files.blood` が持つ |
| アカウント・自動処理 | アカウントごとの環境・使用量・モデル一覧、capabilities の `accounts`・`modelCatalog`・`update`、`automations` |
| Codex・ACP・Antigravity | 一覧、ページ、過去の会話、使用量 |
| プラグイン・画面・オーケストレーション | 返答のカード、wasm の component の `plugin.status` と Stop の問い合わせ（daemon.js の分は移した）、screen・browser・subtask・reroute |

`managed.json` を読む処理が無いので、起動の担当が `d.sessions.managed` を埋めるまで、Gasho が起動したセッションの題・トークン・`session.list` は空になる。

## Rust 版との違い

- 会話のファイルを別スレッドで読むのは最初の 1 回だけで、追記の読みは主スレッド
- 会話のロックは無い（状態は主スレッドだけが触る）。最初の読みを待つページは会話側に溜める
- 保留した hook は接続の番号で見分ける。確認画面がどのツール呼び出しかは、記録や画面を読んだ時点で決める
- 回答のキーを打つ間の「結果の無いツール呼び出し」は、頼まれた時点の写しを使う
- sessions フォルダーの監視は Linux だけ（macOS は定期の読み）
- I/O と JSON のエラーの文の後半は、Rust と一字一句同じではない

## 次の作業が知るべきこと

- 端末に打つ・画面を読む副作用は `service Term`・`service Pane`（`sessions_busy_*.blood`）と `service Picker`（`sessions/models.blood`）。本物の layer は起動の作業が書く。`hold_tools` は打ち込みの前に、`note_dialog` は画面を読んだあとに呼ぶ
- `screen.blood`・`dialogs.blood`・`managed.blood` には、busy の判断に要る純粋な関数だけを移した。残りは持ち主が足す
- `sessions/stubs_a.blood`・`stubs_c.blood` は、ほかの持ち主の関数の仮の置き場所（中身は本物）。持ち主のファイルができたら付け替える
- `std.sys.Fs.stat` はリンクをたどらない。`std.sys.Fs.resolve` は無いパスでも成功する
