<!-- SPDX-FileCopyrightText: 2026 4rtofl -->
<!-- SPDX-License-Identifier: MPL-2.0 -->

# zig-final：Zig 版の仕上げの見直し（結果）

## 最後に流した数

| 流したもの | 結果 |
| --- | --- |
| `zig build test`（プラグインの部品つき） | 2,406 件中 2,405 件が通り、skip 1（本物のリリースを取る試験） |
| release=safe・release=fast のビルド | どちらも成功（別のバイナリになることを確認） |
| `zig build check -Dtarget=aarch64-macos` | 成功（コンパイルだけ） |
| 突き合わせ `run.ts check --jobs 4`（safe） | 331 場面中、1 回目で 328、流し直しで 2、**3 回とも落ちた 1** |
| 同じものを Rust 版で 2 回 | 662 件中、`wasm/broken` が 1 回目に 1 度落ちた |

### 落ちたもの（直せていない）

- **`launch/829`：3 回とも落ちた。** Rust 版も、launch・tokens・browser をまとめた並列 4 の 4 回中 2 回、1 回目に落ちた（前の確認では 12 回中 4 回）。差分は同じ（sessions の状態に `lastActivityAt`・`model`・`tokens` が無い）。偽の claude が状態のファイルを書かない場面で、transcript を見つけたあとの読み込みが次の 1 秒の tick になり、場面の 1.5 秒の待ちに間に合うかが tick の位相で変わる。Zig と Rust の順と待ちに違いは見つけられなかった
- **`tokens/26`：1 回目に落ち、流し直しで通った。** 通った回は両版とも約 36 秒、落ちた回は 22 秒。数え直しの tick が busy のうちに当たると「tokens 100」と「idle」の知らせが分かれ、場面が 30 秒の条件（モデル名の一覧を読む）より前に終わる。数え直しの条件は同じ。ほかの Zig の 5 回と Rust の 6 回では出ていない
- **`browser/input`：1 回目に落ち、流し直しで通った。** 開き直したタブで `Page.navigate` と `gasho.rects` の順が入れ替わった。印の位置は screencast の画面が届いたときに問うので、偽の Chromium の画面が届く順に左右される。実装の順の違いは見つけていない。まとめた 4 回では出ていない

## 直したもの

### 落ちる場面

- `question/114`（単独でも 8 回中 4 回落ちた）：画面の読み取りを状態の読み取りの中で行い、後の知らせを出していなかった。`screensLoop` を分け、読んだら知らせるようにした
- codex-sessions（18 場面をまとめた並列 4 で、一度で通るのが 11〜15。Rust は 4 回とも 18/18）：接続直後の `account/rateLimits/read` と `model/list` を、別のタスクが最大 20ms 待って送っていた。呼び出し元の要求を積むのと同じ場所で続けて積むようにした。直した後は 4 回とも 18/18
- 高負荷のときの試験 2 件：1 件は試験の側の待ち漏れ。もう 1 件はアカウントの読み直しとログインの保存の競合 2 つ（`system/accounts.zig`）。後者の競合は Rust の `accounts.rs` の `refresh` にもあるので、ここは Zig の方が直っている。この競合を決まって起こす試験は足していない

### 照らし合わせ

| 範囲 | 直した | 違うまま残すもの・読んでいないもの |
| --- | --- | --- |
| git・GitHub・ファイル | worktree の cwd の末尾の `/`、起動時の読み込みの順、UTF-8 でない名前、mtime の panic、github の合計の下あふれ | 出力の上限での SIGKILL、フォルダーの静かな実行のグループの終了、repos の順次と並列。files の上限の境は試していない |
| 土台・terminal-host | `command.result` の競合、hooks の空の command、log の切り詰め、SUN_LEN の文、画面の空白の削り方、`chat_read` の空の引数 | 設定の誤りの文の NUL の書き方、U+0085/U+FEFF の trim、HTTP 400 と無言の切断。`control.rs` の入口・`core/daemon.zig`・`core/settings.zig` は読んでいない |
| transcript・tokens | 画面の判定の戻り値、題名を付ける呼び出しの環境、読めない記録のページ | serde の文、ASCII だけの小文字化、JS と違う trim、OOM の再試行。tokens・steps・turn_titles・model_catalog の後半は照らし切っていない |
| プラグイン・wasm | 知らせの欠け、共有の値の増え続け、起動待ちの use-after-free、`github.write` の締め切り、`sessionStop`、`operations::changed`、plugin-host が共有の値を失う、部品への知らせの条件（`componentHost`） | 足りない component を読み込み時に拒まない、`(core dumped)` が出ない、`--jq` が手本より厳しい。plugin-host の main/world/send/check、wasm-host の core/tree、`glue.zig`、`parts_host.zig` の大部分は読んでいない |
| g2rusl・visuals・mcp・browser・senju | カードの trim、Chromium の取得の文、`ports` の UTF-8 でない名前、要素の待ちの持ち分、閉じたセッションのタブと画像を放さない | g2rusl の構文・型・評価などは読まず、壊した入力約 2 万件を Rust 版と比べて差 0。本物の Chromium は使っていない |
| codex・acp | `nameLine` の Unicode の空白（試験が落ちていた） | 入力が待つときだけ flush する（意図した違い）。`codex/daemon.zig` の一部と偽の server は読んでいない |
| antigravity・qwen | 画像の UTF-8 の判定、範囲外の時刻で落ちる所、agy の hooks.json の文 | serde の文、版の文字列が少しずつ増える |
| mock_agents | 記録の無い会話への追記、入力を閉じたあとの打ち切り、使えない自動処理の読み込み | `scenario.rs` の後半（試験）と手本の試験は読んでいない。Senju の PNG の圧縮は違う |
| accounts・automations・orchestration・installer・self_update・reactions | 文言、更新の二重の開始、ロックを持ったままの CLI の待ち、agy の調べ直し、`--limit 1_0`、既定のモデル | installer が子の出力を集めてから出す、release の HTTP の文と tar の hardlink、知らない EffortLevel、doctor が順番に確かめる、`logout` の文 |
| インストール | `GASHO_CODE` があると（空でも）`install` が core dump していた。`install.sh` はいつも渡すので、導入がすべて失敗する状態だった | |
| ビルド | `--release=fast`・`small` が safe でビルドされていた | |

## 試験の対応表

- `status/tests-*.tsv` を合わせると、Rust の試験 2,298 件と 1 対 1（ported 2,294、conformance 1、skipped 3）。漏れ 0、重なり 0
- 記録の無かった 40 件は移した（`status/tests-final.tsv`）
- skipped の 3 件は、Zig で意味を持たないもの 2 件（`should_panic` の補助関数、単一スレッドの tokio の poll）と、作りが違うもの 1 件（`tests-system.tsv` の更新の後の試験）
- ported から無作為に 30 件を読んだ：同じ 23、弱かった 7（すべて確認を足した）。wasm の開始時の trap の backtrace は、shim の側（`wasm-shim/tests/host.c`）では確かめていない

## 落ちる入力と、残り続けるもの

各範囲の照らし合わせの中で見た。直したものは上の表のとおり（panic、use-after-free、増え続ける共有の値、閉じたセッションのタブと画像）。外からの入力の入口を網羅した点検や、fd・スレッドの数を測る確認はしていない。

## 確かめていないこと

- 本物の claude・codex・agy でのログインや会話、本物の systemd・launchd、本物の Chromium
- macOS での実行
- release=fast の全試験のうち 6 分野（下の「release=fast の追加の直し」）
- 途中の試験と突き合わせの一部は、本物の `XDG_RUNTIME_DIR` と D-Bus の宛先を試験のプロセスに渡していた（決まりに反していた）。最後の全試験と全場面は、どちらも一時の側にして流した。終わった後、試験が残した unit とプロセスは無かった

## release=fast の追加の直し（0782cabf）

### 原因

fast のバイナリでは、端末の中で何も起動できなかった（`gasho-terminal-host: cannot run /bin/sh`）。コンパイラの不具合ではなく、Zig 0.17.1 の標準ライブラリの型の食い違いだった。

- `std.c.termios` は、Linux ではカーネルの形（44 バイト）。glibc・musl の関数は、自分の `termios`（60 バイト、速度は 52 と 56 の位置）を読み書きする
- `cfsetospeed` が型の外に書いた `B38400`（`0xf`）が、fast の配置ではそこに置かれた子の argv のポインタを壊し、`execve` が失敗した
- safe でも同じ所に書いていた（表に出なかっただけ）。`attach` の `tcgetattr` とモックの claude も同じ形だった

### 直し

- `zig/src/base/termios.zig` に C ライブラリと同じ形の型と関数の宣言を置き、3 か所（`terminal_host/pty.zig`・`session/attach.zig`・`agents/mock/claude.zig`）を置き換えた。大きさは comptime で確かめ、型の後ろを書き換えないことを見る試験を足した
- C に渡すほかの構造体の大きさを glibc と比べた。`rusage` は Zig の側が大きい（溢れない）。`sigset_t`・`sigaction`・時刻・制限・ソケット・pthread の型は一致した
- fork・exec の所（`base/proc.zig`・`base/util.zig`・`visual/browser/process.zig`・`system/accounts/pty.zig`・`plugins/daemon/plugin_host.zig`）は `termios` を渡していない

### 流した結果

- このセッション（直しを入れたバイナリ）：fast の全 331 場面は 326 が 1 回目、5 が流し直しで通り（`agents/antigravity-interrupt`・`browser/input`・`codex-sessions/222`・`control/483`・`managed/595`）、3 回とも落ちた場面は 0。1 回目に落ちた 5 件は順と時機の違い。fast・safe のビルドと `build check -Dtarget=aarch64-macos` は通った
- 別のセッション「Daemon の Zig・Blood 再実装比較計画」の報告（0782cabf をまっさらなワークツリーで流したもの。こちらでは確かめていない）：
  - safe は 331/331（1 回目 330）、fast は 330/331（1 回目 327。`launch/829` が 3 回とも不一致）。`launch/829` と `control/483` は Rust 版でも 5 回中 3 回・2 回、1 回目に同じ所で落ちる
  - `zig build test`（safe）は 2,407 中 2,405 通過、skip 1、「launched within 200 ms」の 1 件が負荷のある状態で落ちた

### release=fast の全試験

全体を 1 つのバイナリにする形では、コンパイルが終わらなかった（50 分・90 分の上限で打ち切り）。`src/tests.zig` を一時に 1 分野ずつにして流した（流したあと元に戻した）。

| 分野 | 結果 | 掛かった時間（ビルドと実行の合計） |
|---|---|---|
| base | 44/44 通過 | 1,080 秒 |
| proto | 30/30 通過 | 626 秒 |
| core | 378/378 通過 | 856 秒 |
| repo | 145/145 通過 | 824 秒 |
| terminal_host | 49/49 通過 | 661 秒 |
| session・codex・agents・plugins・visual・system | 流せていない（コンパイルが 25 分で終わらない） | 各 1,500 秒で打ち切り |

- codex はもう一度 90 分で流したが、テスト用バイナリのコンパイルが 70 分あまりで終わらなかった
- コンパイル中の最大メモリ（30 秒か 2 分ごとの標本）：codex の分野で約 2.6 GB、全体を 1 つにしたときで約 3.3 GB。CPU は 1 つを使い続けていた。どの関数に時間が掛かるかは、`perf` が使えず調べていない
- 掛かった時間には、ほかのセッションのビルドと試験が同時に動いている負荷が含まれる

### fast で消える検査

Zig の fast では、範囲外・あふれの検査が panic にならず、未定義の動作になる（Zig ではもともと panic を捕まえて誤りにはできないので、それに頼る処理は無い）。safe なら panic になる入力が、fast では黙って壊れる。外から入力を受ける daemon を配るなら、safe のほうが安全。
