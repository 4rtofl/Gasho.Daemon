<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Blood 版の統合と仕上げの見直し（blood-final）

書いた人の報告に頼らず、手本の Rust と照らして直した記録です。

## 取り込み

- codex-acp（`exp/rewrite-blood-b`）と、Antigravity・Qwen・mock-agent の中身は、このブランチの元に入っていました。`exp/rewrite-blood-c`（手元のブランチ）と `origin/exp/rewrite-blood` に、確かめた時点で新しいコミットはありません。`status/blood-agents.md` はありません

## 残っていた差

- `inputs_to_type` に Antigravity・Qwen・codex-acp の待ち入力の数を足した
- 起動時の `prune_attachments`：保存ファイルを読んで ID を集める形にした（前は、ファイルの文字列に含まれれば残した）
- component が起動した Antigravity・Qwen の、既定値と警告を Codex と同じにした

## 照らし合わせて直した主なもの

- Antigravity・Qwen：日付の数字が長いと桁あふれで止まる、保存ファイルの巨大な値と不正な UTF-8、終わったスレッドが溜まる、読み取りスレッドを起こせないと返らない、モデルを読むだけの起動が中継で動く、止まらないシェルコマンドの記録、質問の順
- ACP の接続と中継：孫プロセスが出力を持つと接続のスレッドが終わらない、u64 の最大値の id、エージェントが出力し続けると期限が効かない、fd と子プロセスの残り
- mock-agent：取り消しと次の prompt の順、道具の呼び出し中にキーと信号を読めない、入力で止まる箇所
- component の子プロセス：捨てた子の fd が残り guest の stream が閉じない、終わった子のグループへのシグナル
- plugin の呼び出しに `SessionWire.run` が無かった。利用上限を、動いている codex-acp から先に読むようにした。logout の `stoppedTurns` に codex-acp のターンを数える
- **`Poll.wait` が期限より前に 0 件で返ると、時間切れにしていた**（`net/conn.blood`）。接続した直後に `hub: nothing came from … for 90 seconds` を出して切り、送るはずのメッセージが届かないことがありました。期限まで待ち直します

## 突き合わせ（331 場面、`--jobs 4`）

- 最後の実行：325 が一度で通り、3 が流し直しで通り（`control/483`・`launch/829`・`tokens/251`）、3 が 3 回とも**落ちた**（`agents/antigravity-interrupt`・`qwen-interrupt`・`codex-interrupt`）
- 中断の 3 場面の原因：手本の Hub の接続は Nagle が有効で、2 つ目の入力の `command.result` が約 40 ms 遅れるため、記録では代役の最初の文（30 ms 後）が中断より先になっています。手本の Rust も、`connect` に `TCP_NODELAY` を付ける共有ライブラリを `LD_PRELOAD` すると 3 回とも落ち、付けなければ 3 件とも通りました（試験の写しに `LD_PRELOAD` を足して確かめた）。待ちを足すだけになるので、Blood 版は変えていません。試験の側の時機への依存です
- 流し直しになった場面は、手本と Blood を同じ条件（`control`・`tokens`・`launch/829`、`--jobs 8`、6 周ずつ）で流しました
  - `control/483`：手本も 1 回落ち、差分は Blood と同じでした（会話の記録を読む前の一覧が送られる）
  - `launch/829`：手本も 1 回落ちました
  - `tokens/251`：**落ちた**のは全場面の実行の 1 回で、6 周では手本も Blood も落ちませんでした。原因は分かっていません
- この前の全場面の実行（待ちの直しの前）では 8 場面が 1 回目に**落ち**（`agents/antigravity-switches`・`background/168`・`browser/open`・`claude-status/46`・`permissions/288`・`session-cli/attach`・`session-cli/schedule-fires`・`typing/423`）、直した後はこの 8 場面が同時 8 本の 3 周とも一度で通りました

## 試験

- **流せていません。** 今回足した 3 件の試験に `assert 条件, "文"`（Blood に無い書き方）があり、構文の誤りで全部が読めなくなります。直して流し直すコマンドと、push 済みの内容を一時フォルダーに展開して流すコマンドは、どちらも auto mode の判定（Destructive or Unwanted Actions）で止まりました
- 直していない 2 ファイル（`blood/src/daemon/antigravity_tests.blood`・`sessions_ask_copy_tests.blood`）の変更は、commit していません
- そのため、**今回の直し全部が、単体の試験では確かめられていません**。全試験、`--asan`、自分のキャッシュを消してからの release ビルドも流していません
- release ビルド（3 つのプログラム）と、`aarch64-apple-darwin` 向けの型の検査（`blood build --emit ir`）は通りました。`blood/native` の macOS 向けの検査はしていません

## 対応表

- Rust の試験 2,294 件（`cargo test --workspace -- --list`。ソースの `#[test]` も 2,294 件）が、`status/tests-*.tsv` に 1 件ずつあります。漏れ 0、重なり 0、`unported` 0。ported 2,280、skipped 13、conformance 1
- 指示の 2,298 件との差 4 件は、数え方の元が分かりません
- `skipped` の 13 件は、ロックや複数スレッドを持たない作りで起きない場面、型の生成元の形だけを見る試験、Rust の試験の道具の確かめです
- 無作為の 30 件を読み、6 件が弱かったので直しました（直した試験は、型も通過も未確認。うち 2 件の直しは、commit していない 2 ファイルにあります）
- `// unported`・空の実装・決め打ちの答えは、`blood/src` の試験以外に見つかりませんでした

## 違うまま残したもの

- Antigravity・Qwen のターンは最後に始まったものだけを持つ。`process` の `run` は出力の上限ですぐ止める。終了の文に ` (core dumped)` が無い
- 保存ファイルの任意の欄の型が違うとき、その欄を無視する（手本はファイル全体を読み失敗にする）
- codex-acp のアカウント用プロセスは、すぐ SIGKILL する（手本は 3 秒待つ）
- 中継の Hello の型違いと不正な UTF-8 を通す
- `status/blood-review.md` の残り（zellij、release の manifest、OS の詳細が無いエラー文、app-server の停止など）

## 確かめていないこと

- 今回直した所の専用の試験（特に usage.get の codex-acp の経路、`SessionWire.run`、`Poll.wait` の待ち直し）
- `wasm-shim/tests/host.c` に足した確認
- 本物の Gasho サーバー、実物の agy・qwen・codex-acp、macOS での実行
- `Poll.wait` が早く返る理由（子の終了のシグナルという推測まで）
