<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# blood-stab：原因が分からないまま残った落ち方（2027-01-02〜03）

## 1. `deadlock in <std.rt>`

- 原因：Codex と Antigravity の Sessions は、最後の持ち主が始末のときにスレッドを join する。shutdown の後に足した仕事のスレッドが最後の持ち主になると、自分を join し、この文で落ちる。
- 直し：shutdown の後は、スレッドを起こさない・足さない（`codex/sessions.blood`・`codex/sessions_open.blood`・`antigravity/sessions.blood`・`say.blood`・`load.blood`）。
- 試験：`work asked for after the sessions ended does not join itself`（codex）、`a session asked to wake after the sessions ended does not join itself`（antigravity）。どちらも直す前に同じ文で落ち、直した後に通った。
- 最初に 1 度出たものがこの並びだったかは、分からない（出たときの記録から場所を特定できなかった）。
- ロックの読み合わせ：ロックは Codex と Antigravity だけにある。順は `saving` → `inner` の一方向（名前で呼び出しを追って確かめた範囲）。`inner` を持ったままの `notify`・`respond` は、上限の無いチャネルに積むだけで待たない。

## 2. 突き合わせ `tokens/251`・`codex/49`・`launch/409`

`tokens`・`codex`・`launch` の 33 場面を `--jobs 8` で 20 回ずつ、手本と Blood を同じ回の中で同時に流した。

- `tokens/251`・`codex/49`：手本も Blood も、20 回で 1 度も落ちなかった。前に落ちた原因は分からないまま。
- `launch/409`：1 回目に落ちて流し直すと通った回が、手本 7 回・Blood 5 回。
- ほかの場面も、流し直しで通る落ち方が両方に出た。Blood だけに出たのは `launch/547`・`launch/1053` の各 1 回（原因は調べていない）。手本だけに出たのは `codex/45`・`codex/55`・`launch/296`。3 回とも落ちたのは手本の `launch/829`（2 回）だけ。
- 時機の揺れで 1 度だけ出る差は、20 回では否定できない。

直しを入れる前のビルドで流した（5 の `wait_refresh` の直しより前）。

## 3. 時刻に依る試験

- `the hooks before a write …`・`the answer written after the read …`：手本と同じく、試験が進める時計で確かめる形にした。待ちの値と確かめる中身は手本と同じ。時計のために `native/src/pty.rs` に `gn_paused_clock`、`core/rt.blood` に `next_within` を足した。
- `launched within 200 ms`：この試験は、手本も実時間で確かめる（止めた時計ではない）。同じ時間帯に流すと、手本は 20 回とも通り（ふだん約 108 ms、最大 178 ms）、Blood は 19 回中 1 回落ちた（456 ms）。ふだんも 127〜142 ms と遅かった。内訳を測ると、`wait_refresh` が refresh の終わりを 20 ms おきに聞き直し、毎回約 20 ms 余計に待っていた。1 ms から広げる形に直した。試験は `the launch waits only briefly before it first asks again whether the refresh has ended`（直す前は `20 > 1` で落ちた）。456 ms の 1 回の原因は、分からないまま。

## 4. `a message sent while agy works joins the turn`

- 代役の順：最初の発言の返答（`書きはじめ。`）が届いてから、2 つ目を送るようにした。
- 手本にも同じ競争がある：手本のその行の前に 100 ms の遅れを入れて流すと、同じ順の違いで落ちた。製品コードは変えていない。

## 5. 連続運転の前の確かめ

`origin/exp/rewrite-shim`（4c22e7ff）の bench を、そのまま使った（`wait_refresh` の直しより前の release 版）。

- soak 20 分：異常終了 0、失敗した周 0。fd は 15 のまま、thread は 7 → 9。daemon の PSS は 22.3 → 37.7 MB。
- soak 60 分（手本と Blood を同時に）：どちらも異常終了・失敗した周 0。daemon の PSS は、手本 21.9 → 50.1 MB（24624 周）、Blood 22.1 → 46.3 MB（20103 周）。手本も同じように増え、Blood は最後の 15 分で増えが止まった（49.2 → 46.3 MB）ので、漏れとは判断していない。8 時間で頭打ちになるかは確かめていない。
- fuzz（各 5 分）：transcript 3750・hub 59077・terminal 1877・g2rusl 643608 入力で、見つかったものはない。
- faults 1 周：7 項目とも手本の記録と一致。
- 原因を直すべきもの（異常終了・無応答・増え続け）は、無かった。

## 試験の数

全試験 2325 件を 2 組に分けて同時に流した（`BLOOD_JOBS=1`、`heavy.sh`）。

- 組 A（`gasho.daemon.`）1 回目：773 件中 770 件が通り、**落ちた 3 件**。
- 組 B（残り）：1552 件中 1551 件が通り、**落ちた 1 件**。skipped 1（ネットワークが要る。Rust でも `#[ignore]`）。
- 組 A 2 回目：773 件すべて通った。

落ちた 4 件は、単独で 3 回ずつ流すと全部通った。手本とは比べていないので、時機の揺れとは確定していない。

- `the work goes on in a new session, which is told of it and has its subtasks`：`"" != "done"`。
- `a subtask in another folder that stops at a usage limit …`：`2 != 1`（委任の呼び出しが返る前に、次のモデルの起動が始まった形）。`wait_refresh` を短くすると返るのは早くなる向きなので、この直しが起こしたとは考えにくいが、確かめていない。
- `a subtask of claude code is marked as failed …`：30 秒の時間切れ（単独では約 6 秒）。
- `the answers by the words and the sample conversation are as they were`：30 秒の時間切れ。

`a message sent while agy works joins the turn` の `--asan`：試験が走った 5 回はすべて通り、報告は無い。ほかの 2 回は、試験の前に Blood のコンパイラが `error: inconsistent unit input for 8:3372`（もう 1 回は `8:11703`）で止まった。同じ命令を流し直すと通った。原因（共有のキャッシュを同時に使ったためか、コンパイラの不具合か）は分からない。

`--asan` は、ほかの試験には流していない。

## 違い・気づいたこと

- 未移植のものは足していない。
- `wait_refresh` は、手本と違い、終わったかを聞き直す形のまま（間隔を 1 ms から 20 ms に広げる）。
- 突き合わせ・soak・fuzz・faults は、`wait_refresh` の直しの後には流し直していない。

## 追加の確かめ（2027-01-03）

突き合わせは、c186f756 を含む版（exp-blood-agents の返答と通知の順の直しの後）の release で流した。手本と Blood は、同じ回の中で同時に流した。製品コードと試験は変えていない（原因となる違いが見つからなかった）。

### `codex-sessions/445`

- 単独で 20 回：手本・Blood とも 20 回すべて一度で一致した。
- `codex-sessions` の全場面を `--jobs 8` で 20 回：445 が 1 回目に落ちたのは手本 20 回・Blood 16 回で、3 回とも落ちた回はどちらも無い。Blood の 16 件のうち 2 件は、報告にあった順の入れ替わり（`thread/name/set` より先に `thread/status/changed`）。手本の 20 件の差の表示には出ていない。
- 順を決めているもの：手本（`daemon/src/codex_sessions.rs`）は、`turn/start` の返答を受け、状態を更新し、保存してから、`tell_name` が `thread/name/set` のタスクを起こす。Blood（`codex/sessions_send.blood`）も同じ順。通知は代役の側が送るもので、場面は `turn/start` が届いたかを 10 ms おきに見て、届いていればすぐ送る。順は、この見張りと daemon の送信の競争で決まる。
- `turn/start` の受信から `thread/name/set` の受信まで（突き合わせの写しの代役に時刻の表示を足して測った。場面と記録は変えていない）：
  - 負荷なし：中央値は手本 0.59 ms（21 回、最大 12.70）、Blood 0.60 ms（20 回、最大 1.04）。
  - 全コアを埋めた状態：中央値は手本 0.88 ms（43 回、最大 22.71）、Blood 0.91 ms（45 回、最大 8.07）。
- 送る速さに差は無いので、直していない。手本でこの順の入れ替わりが実際に出るところは、見ていない（測った最大値は見張りの間隔 10 ms を超えているので、起こりうる）。混雑下の Blood の 2 件の原因は、分からないまま。

### `launch/547`・`launch/1053`

20 回ずつ流し、手本・Blood とも 40 件すべて一度で一致した。前の 1 回ずつの失敗は再現しなかった。

### `a subtask in another folder that stops at a usage limit …`（`2 != 1`）

順は手本と同じ。どちらも、一覧を送ると 300 ms 後にサブタスクの終わり方を調べ、使用量の上限で止まっていれば次のモデルで起動する。委任の返答がそれより遅れると、返る前に 2 回目が起動する。手本の委任の返答の直前に 600 ms の遅れを入れて流すと、手本の試験が同じ所で `left: 2 / right: 1` で落ちた。時機の競争として、直していない。
