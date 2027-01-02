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

## 2 回目（blood-review2）

1 回目の読み残しと、残した差を直した記録です。codex-acp・Antigravity・Qwen・mock-agent の範囲は触っていません。

### 確かめの結果

- 全試験（`sh test.sh --all-reaching`、部品あり）：1942 件中 1941 件が通り、**1 件が落ちた**（`gasho.daemon.components.what is asked of a screen after the handler answered is told once`。負荷で依頼が 2 通に分かれ、1 通 100 件の上限で落ちた分だけ番号が飛んだ。`status/blood-plugins.md` にある差。試験を、番号が昇順なら通すように直した。直した後は単独で通った）。そのあとの直し（Codex の名前の要求）は、`-k codex` の 251 件が通ることだけ確かめた。skip は 1 件（本物のリリースのネットワーク試験）
- 突き合わせ（`--only plugins,plugin-host,wasm,codex,codex-sessions,files,git,media,folders,launch,setup,cli,browser,worktrees`、`--jobs 4`）：113 場面中 10 通り、103 が**落ちた**。記録と結果から `antigravity`・`qwen` の欄を除いて比べると、差が残るのは `cli/hook-commands`・`cli/usage`（`antigravity-hook(s)` が unported）と `cli/hooks`（`~/.gemini/config/hooks.json` が無い）の 3 件だけで、どれも Antigravity の分

### 何もせずに通る試験

- `test.sh` は `GASHO_PROBES`（部品のあるフォルダー）から 5 つの変数を渡す。部品が無い試験は落ちる
- `node` が無いと何もせず通る試験（`have_node`・`which("node")`）は落ちる。本物のリリースの試験は `@skip`。`install` の URL の試験は、変数があると落ちる。`chromium` の Linux だけの試験は `@target(os: "linux")`
- 部品を初めて流して遅いと分かった 64 MB の試験は、`@timeout(ms: 180000)`（dev で単独 20 秒）

### 照らし合わせて直した主なもの

- wasm-host・component の daemon part：起動をあきらめた後の古い再起動、retire の 5 秒、SHA-256 違いの再試行、取得は HTTP 200 だけ、`net/http.blood` は redirect 先に Authorization を持っていかない（前は token が渡った）など
- plugin-host：`plugin.status` の順、shared の当て方、`daemons` の変化の判定、エラー文。screen の待ちの答え、`attach ""`
- Codex：app-server を専用の systemd scope で起動して止める（前は daemon の再起動でターンごと止まりえた）、`codex-app-servers.json` の排他、探し直しの間隔（60 秒 → 5 分）と起動失敗後の探し直し、スレッドを起こせないときの返答
- 残していた差：Codex の待ち入力を更新の前に数える（`Sessions.waiting_inputs` はあったが呼ばれていなかった）、git graph がセッションと同じキャッシュ（github 5 分・nested 60 秒）を使う、`manifest.json` の誤った platform はファイルの順で最初のもの、UTF-8 でない名前の種類（`gn_lstat_kind`）、`launch.listed` を起動の後で捨てる

### 時々起きる失敗

- (a) hub の hello の試験：偽の hub が `sessions.get` を返事を待たずに送り、`sent` との順が決まらなかった。100 ms の sleep を入れると必ず落ちることを確かめ、偽の hub が答えを読んでから送るように直した（試験の不具合）
- (b) `deadlock in <std.rt>`：`sh test.sh gasho.ghrefs --all-reaching`（526 件）を 8 回流し、ほかの作業の負荷もあったが、1 度も出なかった。**原因は分かっていない**
- 同じ繰り返しで `the answer written after the read for an earlier hook …` が 1 回落ちた。手本は paused time。実時間の固定の幅が原因だったので、読み取りが済むのを待ってから答えを書き、Stop からの時間で確かめる形に直した
- (c) codex の突き合わせを `--jobs 12` で 6 回流すと、`codex-sessions/222` が 1 回**落ちた**：`turn/start`（2 つ目）が `thread/name/set`（1 つ目の名前）を追い越した。名前を付ける要求を別スレッドで書いていたため。呼び出し側で先に書くように直し（`Sessions.tell_name`）、直した後は 8 回（24 場面 × 8）とも、`antigravity`・`qwen` 以外の差は無い。`model/list` と `account/rateLimits/read` の入れ替わりは、この繰り返しでは 1 度も出なかった
- (d) `codex/49` の `accounts.codex` の差は、15 回の突き合わせで 1 度も出なかった。**原因は分かっていない**（手本は Codex を探すたびに account の状態を読み直すが、Blood は読み直さない。関係があるかは確かめていない）

### 対応表

重なっていた行（数え直すと 94 件）を 1 件 1 行にした。`tests-shim.tsv` の skipped のうち、試験が `blood/` にあるものは移した先の表だけに残した。

### 違うまま残したもの

- `inputs_to_type` の Antigravity・Qwen・codex-acp：`daemon/accounts_update.blood` の `inputs_to_type` の末尾に、それぞれの部分の待ち入力の数を足す（Codex は `d.codex.waiting_inputs` を `daemon/codex.blood` の `read_sessions` で読む。同じ形）
- `prune_attachments` が起動時に呼ばれない（Antigravity・Qwen の添付を消さないため）。取り込み後に呼ぶ
- Antigravity・Qwen を component が起動したときの既定値と警告（`daemon/plugins_wasm.blood` の `launch_for_plugin`）
- 主スレッドで同期：component の `files.*` の読み、daemon.mjs の保存と古い版の削除、`core/listen.blood` の返答の送信、`read_left_behind`（新しい id に移ったセッションの記録を 1 回読むだけ）
- zellij（0.10 以前）のセッションを kill しても印が残る（スレッドが持つ写しで消しても主の印は消えない。名前は乱数で、再利用されない）
- スレッドを起こせないときの返答：手本は tokio の task で、起こせない道が無い。直す基準が無いので、そのまま
- Codex の検出のたびの account の読み直し、保存から消えたアカウントの app-server の停止、画像の判定でファイル全体を読む（Codex の見直しの報告）
- plugin-host の `check` の tree の変換、終了時の待ち、`attach` の書き込み失敗の文
- request の答えが時間切れの後、retire 中の部品が下の呼び出しの前に閉じうる。`Views.resume` の端の場合、`repo_files` の O_NOFOLLOW

### 読んでいない所

- `components/check.blood` の突き合わせ、`components/process.blood` の stream・wait・poll、`gh_args/table.rs`
- `daemon/src` の Codex 以外のファイルにある Codex のつなぎ（asleep・handoff・launch・reads・said）は grep まで
- 直した多くに専用の試験が無い（`host.blood` の再起動の世代や retire、Codex の scope の停止の文言など）。足した試験は手本には流していない
