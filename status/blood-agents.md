<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# blood-agents：Antigravity・Qwen Code・代役

## できたこと

- Antigravity と Qwen Code のセッション（ACP。hook・使用量・モデル・許可・質問・画像・再開・Plan・ゴール・引き継ぎ・オーケストレーション）。`codex-acp` の道もこの層を使う（`blood/src/antigravity/`、`daemon/antigravity.blood`）
- `antigravity-hooks`・`antigravity-hook` のコマンド
- `mock-agent` の代役の全部（claude・codex・agy・qwen・senju・login・limits・orchestration・reactions）。シナリオは `daemon/src/mock_agents/` のものをビルドのときに埋め込む（`blood/src/mock_agents/`、`blood/gen-mock.sh`）
- 直したこと（土台とほかの作業の分）：
  - Rust の `std::fs::write` と同じ権限で書く `gasho.util.write_plain`（`core/fs.blood`）。hooks の入れ方・プラグイン・導入の `.bak` が 0600 になっていた
  - 知らない考える深さを、起動の `unapplied` に入れる

## 試験

- `status/tests-agents.tsv`：ported 202、skipped 1
- `status/tests-agents-mock.tsv`：ported 108
- ほかの作業の `tsv` に `unported` で残っていた 3 件（ピン留め、qwen のオーケストレーションの拒否、アカウントを持つ agy の覗き見の写し）を移した

## 確かめたこと

- release のビルド：通り
- 全試験（`GASHO_PROBES` あり）：2318 件中 2317 件が通り、skipped 1（Rust でも `#[ignore]`）、失敗 1。失敗は時間に依る `the hooks before a write have the transcript read 200 ms after the first and after the last` で、単体では 3 回とも通った
- そのあと、上の 3 件の試験を足して単体で通した
- `107ee058`（別のセッションの直し）を取り込んだあと：release のビルドは通り、全試験は 2322 件中 2321 件が通り、skipped 1。失敗 1 は `codex-acp: an older page shows the turns before, …` の 30 秒の時間切れで、単体では通った。取り込んだあとの ASan と突き合わせは流していない
- ASan の全試験（上より前の状態）：2248 件中 2247 件が通り、漏れ・不正なメモリの報告は無し。失敗 1 は ASan で遅くなったときだけの時間の失敗（単体で 2 回通り）
- 突き合わせ（全 331 場面）：328 が一致（そのまま 318、流し直しで 10）

## 突き合わせで違っていた 3 場面（解消）

`agents/antigravity-interrupt`・`agents/codex-interrupt`・`agents/qwen-interrupt` は、返答が通知を追い越していたのが原因だった（下の「仕上げ」）。場面と記録は変えていない。

## 弱いところ

- 代役の試験の待ちは 5 ms。手本の代役も試験では待ちが 0 なので、弱くはなっていない
- 引き継ぎの試験は `resetsAt` の範囲を、既定のアカウントの試験は capabilities も見るようにした
- `codex-acp` を通す、任せる・引き継ぐ試験を足した（`daemon/codex_acp_daemon_tests.blood`）
- 本物の agy・Qwen Code・codex-acp では動かしていない

## ほかの作業の対応表

`status/tests-mcp.tsv` の 8 行は、指している `check_tests.blood` の試験の名前が見つからない（この作業では直していない）。

## unported

`grep -rn "unported:" blood/src` は 0 件。`status/tests-*.tsv` の `unported` の行も無い。

## 追加：TCP の接続の設定を手本にそろえる（ba010c3a の後）

- 手本は WebSocket（tokio-tungstenite）と受け口（tokio）で TCP_NODELAY を付けず、HTTP（ureq）では付ける。Blood の std は接続と受け付けの両方で付けるので、`gasho.c.keep_nagle` で WebSocket と受け口だけ外した。Hub の接続と hooks の受け口の値が手本と同じ 0 になったのは、実行中のソケットを読んで確かめた
- 試験 `gasho.net.`（747）・`gasho.hub.`（653）・`gasho.hooks.`（723）は全部通った
- 場面（hub-client・hub-commands・hub-terminals・hooks・hook-relay・agents・launch、`--jobs 4`）は 79 件中 78 件が通った
- 落ちたままのもの：`agents/codex-interrupt`（5 回とも。代役の最初の出力より先に interrupt が届く。この直しの前の版でも落ちた）
- `launch/409` は 5 回流して 1 度も落ちなかった。`launch/829` はときどき落ちる（2 回目のセッション一覧に model・tokens・lastActivityAt が無い）。この直しの前の版でも同じ

## 追加：`agents/codex-interrupt`（191bf8db の後）

- 原因：Blood の Codex は、`sessions` の変わりをチャネルと中継スレッドで主ループに伝え、コマンドの返答は作業スレッドから直接送っていた。返答が通知を追い越し、手本と順が逆になる（手本は `sessions` の後に `command.result`）。手本は直前の書き込みが ACK されていないので Nagle が返答を約 40 ms 止め、中断が代役の最初の段より後に届く。Blood は止まらず、中断が先に届いていた
- 直し：返答も `Happened.Answer` として同じチャネルに通す。待ち時間は足していない。直したあとの時系列は手本とほぼ同じ（`command.result:r3` は手本 51.8 ms、Blood 51.9 ms）
- 確かめ：`agents/codex-interrupt` は `--jobs 1` で 5 回とも通った。3 つの interrupt を `--jobs 4` で 5 回ずつ流すと、`antigravity-interrupt` が 1 回だけ 2 試行続けて落ち（3 試行目は通った）、その後の 10 回は全部通った。agents 32/32、launch・codex・codex-sessions 48/49（`launch/829` は前から不安定）
- 残り：Antigravity・Qwen の側（`daemon/antigravity.blood` の `result_of`）も、返答が直接届く同じ形。順が入れ替わりうるが、ここでは直していない

## 仕上げ：手本と違うままだった所（2027-01-03）

### 直した

- コマンドの返答を、`sessions` の通知と同じ道に通して順をそろえた（Codex・Antigravity・Qwen。ページ、停止、ターンの通知も）
- Antigravity・Qwen のターンを、最後に始まった 1 つだけでなく手本と同じに伝える
- codex-acp のアカウント用プロセスは、入力を閉じて 3 秒待ってから kill する。呼び出し側は待たない（下の「追加の直し」）
- 中継の Hello の型違いと不正な UTF-8、保存ファイルの任意の欄の型違いを、手本と同じに読み失敗にする
- `antigravity`・`codex` の `Inner.index_of`・`find` を表引きにした（見え方は変わらないので、専用の試験は無い）
- Antigravity のアカウントの一覧を、agy が見つかった時点で伝える（状態を読み終えるまで伝えていなかった）
- `core/listen_tests.blood` の補助関数がコンパイルを拒まれ、試験 1 件が流れていなかったのを直した（ほかの作業の分）

直す前に落ちることを流して確かめたのは、アカウントの一覧（`a new session of Antigravity starts with the default account`）だけ。ほかの足した試験は、直す前の形では流していない。

### 確かめ

- 受け持ちの名前（`-k`）の試験：通常は 550 件すべて通った。`--asan` は 550 件中 1 件が**落ちた**（`a session that cannot be opened with the orchestration tools goes on without them`。`switch_tests.blood:278`。単独で 3 回は通った。原因は調べていない）。漏れ・不正なメモリの報告は出ていない
- `gasho.daemon.codex` の組：通常・`--asan` とも 656 件すべて通った（このとき拒まれた `listen` の 1 件は、直して通常の版で単独で通した）
- 直している途中の組の実行で `a subtask goes on in the mode its giver noted last when the screen of that tells of a limit instead` が 1 回**落ちた**（`"auto" != "manual"`）。単独の 3 回と、後の組では通った。手本で起きるかは確かめていない
- 突き合わせ（agents・codex・codex-sessions・launch・hub-commands の 87 件、3 周）：3 回とも不一致は 0。1 回目に**落ちて**流し直しで一致したのは `launch/829`（1・2 周目）、`hub-commands/settings-messages`（1・3 周目）、`codex-sessions/445`（3 周目）
- interrupt 各 10 回：codex 10、antigravity 10、qwen 9。`agents/qwen-interrupt` の 1 回は 3 試行とも**落ちた**（割り込みの後の `queued` の返事が記録に無い）。ASan の試験と同時に流していたときで、その後に手本と Blood を 20 回ずつ流すとどちらも再現しなかった。負荷で遅れたという推測で、確かめていない

### 残り

- `codex-sessions/445` の揺れ（`thread/name/set` と `thread/status/changed` の順。`blood-final.md`）は、原因を調べていない

## 追加の直し（codex-acp の停止と、1 回ずつ落ちた 2 件）

### codex-acp の停止

- `Rpc.close` は入力を閉じ、子を手放して（`IoChild.detach`）すぐ戻る。待って kill するのは native の層のスレッド（`native/src/reap.rs`）。Blood のスレッドは join が要るので使っていない。プロセスの終わり（`main` と daemon の `exit` の前）では、手本の `kill_on_drop` と同じくすぐ kill して join する
- 試験（`accounts/codex_acp_tests.blood`）：閉じてもすぐ戻り 3 秒後に消える、応じるものは自分で終わる、終わりの `gn_end_drain` で残らない（別のスレッドで閉じた後でも戻る）。直す前の `close` では、3 件のうち前の 2 件が**落ちた**。3 件目は新しい仕組みの試験なので、直す前も通った
- 取り込む前の状態で、`codex acp`・`codex-acp` の 76 件が通った

### 1 回ずつ落ちた 2 件（CPU を 8 本の空回しで埋めて 10 回ずつ）

- `a session that cannot be opened with the orchestration tools goes on without them`：直す前は 10 回中 2 回**落ちた**（`switch_tests.blood:278`）。**試験だけの競争**。待っていた `resume_error` は 1 回目の失敗で立つので、3 回目の起動が終わる前に `wake` を呼ぶことがあり、その失敗を受け取る。`ensure` と `wake` の組み立ては手本と同じで、手本でも起動の最中の `wake` は同じ失敗を受け取る。手本の試験は 1 本のスレッドで動くので起きないと読んだ（実行では確かめていない）。起動が終わる条件を待つように足し、10 回とも通った。製品のコードは変えていない
- `a subtask goes on in the mode its giver noted last …`：10 回とも通り、**再現しなかった**。hook のモードを覚える・捨てる所、transcript と hook の狭い方を取る順は、手本と同じと読んだ。原因は分からない

### 確かめ（取り込みの後）

- `gasho.accounts.`・`gasho.antigravity.`・`codex-acp` の名前の試験：通常・`--asan` とも 236 件すべて通った
- release のビルドは通った。突き合わせは、この直しの後には流していない
