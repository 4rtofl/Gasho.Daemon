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

## 突き合わせで違う 3 場面

`agents/antigravity-interrupt`・`agents/codex-interrupt`・`agents/qwen-interrupt`。中断が代役の最初の出力（150 ms）より前に届く、時間の違い。代役に 1 秒の遅れを入れた写しを Rust 版で録り直すと一致した。場面と記録は変えていない。

## 弱いところ

- 代役の試験は、待ちを 150 ms から 5 ms に縮めた
- 引き継ぎの試験は `resetsAt` が null でないことだけを見る。既定のアカウントの試験は capabilities を見ない。代役の許可の試験は、部分一致で見る
- `codex-acp` を通す、任せる・引き継ぐ試験は無い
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
