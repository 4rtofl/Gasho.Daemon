<!--
SPDX-FileCopyrightText: 2026 4rtofl
SPDX-License-Identifier: MPL-2.0
-->

# Blood 版の見直し（blood-review）

書いた人の報告に頼らず、手本の Rust と照らして直した記録です。Codex・codex-acp・Antigravity・Qwen・mock-agent の範囲（`blood/src` の codex・acp・antigravity・qwen・mock_agents と、その status の表）は触っていません。

## 確かめの結果

- 全試験（origin の Codex の分を取り込んだあと）：1931 件すべて通り、落ちた件数は 0
- 取り込む前の全試験：1904 件中 1903 件が通り、1 件が**落ちた**（`gasho.hub.the connection says hello, takes and sends messages, and ends when the machine is rejected`、`src/hub/hub_tests.blood:136`）。単独では 4 回とも通った。原因は調べきれていない（通知の順と時間に左右される試験に見える、という推測まで）
- 途中で担当の Subagent が流した試験でも、200 ms を測る hook の試験が 1 回**落ちた**（単独では通った）
- 突き合わせ（取り込む前、331 場面、`--jobs 4`）：1 回目は 48 通り、283 が**落ちた**。5000 秒の上限で、落ちた場面の流し直しの途中で止まり、結果ファイルは書かれていない
  - 283 のうち 216 は、Antigravity・Qwen のキーと項目を除くと記録と同じ
  - 残り 67：agents 23、codex-sessions 18、mock-agents 14、cli 3、orchestration 3、codex 1、control 1、hub-commands 1、launch 1、managed 1、permissions 1
  - control/209・launch/1053・managed/595・permissions/128 は、単独で流すと Antigravity・Qwen の分だけの差になる（全体で流したときは落ちた）
  - hub-commands/unknown-session は、エラー文に余分な「（unported: …）」が付いていた。直した
  - orchestration の 3 件は Antigravity が無いための差（読んだ限り）。cli の 3 件は `antigravity-hook(s)` が unported
  - codex-sessions の `model/list` と `account/rateLimits/read` の呼び出し順の入れ替わりは、単独でも出る。`status/blood-codex.md` にある差
  - codex/49：2 台目の daemon の capabilities に `accounts.codex` が無い。Codex の範囲なので直していない
- 取り込んだあとの突き合わせは、流していない
- 壊れた入力（Hub の全メッセージ型、hooks、制御ソケット）を乱数で流しても、daemon は落ちなかった（一時の場面で確かめ、commit していない）

## 1. 移していない試験

- `daemon/tests/` の hook_socket・hub_url・registration_code など 38 件を移した（`blood/src/programtests/`、`hub/link_tests.blood`、`daemon/open_files_tests.blood`）。programtests の 23 件は、Blood 版と Rust 版の両方のバイナリで通る
- Codex を起動しない条件と、`hub.call` の 2 件は `daemon/review_tests.blood`
- `status/tests-shim.tsv` の skipped 66 件は、全部がほかの表の ported にあった
- 残るのは Antigravity・Qwen・codex-acp・mock の範囲と、それに触れる数件

## 2. 対応表

- 表の行は 2092。手本の試験（見つかったのは 2294 件）のうち、どの表にも無いのは 311 件で、すべて Antigravity・mock_agents・agy_hooks の範囲
- 2 つの表にまたがって載る試験が 109 件（ほとんどは両方 ported。一部は ported と skipped の組）
- 手本に無い名前の行は 0。ported の行が指す試験は、すべてある
- 無作為の 30 件を読み、6 件が弱かったので足した。実装の差を 1 件直した（selfupdate の confirm が settle_service を呼ぶ）

## 3. 分かっていた差

- `hub-commands/settings-messages`：refresh が画面の読み取りを待ってから数えて送るようにした
- `managed/595`：正規表現を使うたびにコンパイルしていて、主スレッドで約 11 秒かかっていた。native でキャッシュし、32.7 秒（手本と同じ）になった

## 4〜6. 照らし合わせ、落ちる入力、主ループ

直した主なもの：

- 落ちる入力：桁あふれ・添字外・壊れた正規表現で daemon が止まる所（transcript、tokens、token_days、history、git graph、plugins の timeout、ログインの pty 出力、limits の時刻など）
- 条件の違い：symlink で入っているプログラムが「無い」扱いだった（`core/machine.blood`）。control からの回答の id、終了時に写しへの質問を止めない、起動前の Chromium の時限、ログインを諦めたときに要求へ答えない、JSON のエラー文
- 主ループ：古い版の掃除の `ps` を別スレッドへ出した

行ごとに読んで一致した所は、(a)(b) の中心と土台、(c)(d) の読み取り・git・GitHub・ファイル・プラグインの主な流れ、(e)(f) の accounts・automations・orchestration・installer・self_update・browser・MCP・G2RUSL。担当の Subagent の報告に基づく。

読んでいない所：`wasm_plugins.rs` と `wasm_plugins/*`、wasm-host の tree・views・screens・core・watch・streams、plugin-host の parts・imports（文言と定数と桁あふれの検索だけ）。`daemon/stopped.rs`、daemon 側の screen・browser のつなぎ、handoff の last_steps、`terminal_host/attach`。

違うまま残したもの：

- `prune_attachments` が起動時に呼ばれない（Antigravity・Qwen のセッションを読むまでは、その添付を消してしまうため）
- `inputs_to_type` に Codex・Antigravity・Qwen・codex-acp の入力待ちが無い。更新の再起動で失われ得る
- 主スレッドで同期：component の `files.*` の読み、daemon.mjs の保存と古い版の削除、`core/listen.blood` の返答の送信、`read_left_behind`
- git graph は github と nested repos を 60 秒キャッシュしない
- zellij のセッションを kill しても印が残る。`launch.listed` などの項目が消えない
- 不正な UTF-8 のファイル名が `dir.get` で other になる。release の manifest で不正な platform が複数あると、出す名前が違う
- スレッドを起こせないとき、依頼に答えが返らない
- 一部のエラー文に、OS のエラーや詳細が無い

## 確かめていないこと

- 直しの多くに専用の試験が無い（特に timeout の上限、終了時の写しの停止、大きすぎる hook のログ、壊れた正規表現、`ps` を別スレッドにした所）
- `blood/test.sh` は `GASHO_WASM_PROBE*`・`GASHO_HUB_PROBE*` を設定しないので、probe を使う試験は何もせずに通る（`GASHO_HUB_PROBE_2_1` は未ビルド）
- ASan、本物の Gasho サーバーとの接続、実物の Chromium、macOS
