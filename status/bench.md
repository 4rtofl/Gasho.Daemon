<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# bench（bench/）の状態

計測の道具ができました。**本番の計測はしていません**（ほかの作業が動いているためです）。`unported` はありません。使い方と項目の説明は `bench/README.md` です。ブランチは `exp/rewrite-shim` です。

## 使い方

```sh
R=$HOME/repos/Gasho.Daemon-worktrees/exp-target/release   # Rust 版（代役のエージェントもこれ）
node bench/run.ts --impl rust=$R --impl zig=<dir> --impl blood=<dir> --runs 5 --out <file>
node bench/soak.ts --impl zig=<dir> --hours 8
node bench/faults.ts --impl zig=<dir>                      # 期待は Rust 版の記録（faults-expected.json）
node bench/fuzz/fuzz.ts --impl zig=<dir> --iterations 500
node bench/build.ts --runs 3                               # bench/build.json に zig・blood を足してから
```

`<dir>` には `gasho-daemon` と `gasho-terminal-host` を置きます。`wasm` の項目の component は、`wasm-shim/tests/run.sh` を一度流すと `exp-target/shim-test/` にできます。

## 確かめたこと（2027-01-01）

- `run.ts`：同じ Rust 版を 2 つの実装として、全項目を 5 回ずつ（回数と時間は小さくして）流し、失敗した回はなく、すべて「差なし」でした。このあと `transcript10`・`transcript100` の測り方を直し、その 2 つだけを流し直して「差なし」でした
- `faults.ts`：7 つすべて、記録した期待と 2 回目も一致しました
- `fuzz.ts`：Rust 版に 4 対象 × 100 入力で、何も見つかりませんでした
- `soak.ts`：90 秒だけ流して、記録と傾きが出ることを確かめました
- `build.ts`：小さい作り物のコマンドでだけ確かめました。Rust 版の実際のビルドは測っていません

## 本番の計測で気を付けること

- ほかの作業が無いときに流してください。確認のあいだの load average は最大 29 でした
- 既定の量だと、3 実装 × 5 回で何時間もかかります（`idlecpu` 2.5 時間、`load` 1.5 時間）
- `conformance` の偽の Hub は push されていなかったので、`bench/lib/hub.ts` に小さいものを書きました
- Rust 版は、hello の直後に変えたセッションの一覧を送り直さないことがあります。道具は hello の 2 秒後から測ります
- `launch`・`idle20`・`idle100`・`load` は、モックのエージェントと Rust 版の端末ホストではなく、**測る実装の端末ホスト**とモックのエージェントを使います
- `transcript*.openMs` には、daemon がファイルに気づくまでの待ち（最大 0.2 秒ほか）が入ります。読み込みの重さは `cpuMs` で見てください
- `sessions.appear100Ms` は、約 8 秒で、ほとんどが `claude agents --json` を見る間隔です
- `git` は `git.graph.get` だけです（Hub から差分を別に読むメッセージはありません）
- `terminal.MBps` は揺れが大きいです（確認では 14〜43 MiB/s）
- 測る側の event loop の最大が 1.00 なのは、作り物のデータを作る同期の処理を含むためです
- `diskFull` は Docker の image `golang:1.27` を使います（`BENCH_DOCKER_IMAGE` で変える）。無ければ飛ばします

## 本番を 1 つのコマンドで流す道具（2027-01-02、bench-prep）

本番の計測は、まだしていません。下で出た値は、比較にも結論にも使わないでください。

### できたこと

- `sh bench/prepare.sh`：rust-s・rust-3・zig-safe・zig-fast・blood を、専用の worktree と空のキャッシュで、x86-64-v3 にそろえて作る。コミット・コンパイラの版・フラグ・大きさ・sha256・debug 情報の有無を JSON に残す
- `node bench/build.ts`：ビルド時間（初回・3 か所の 1 行変更・検査だけ・最大メモリー・CPU 時間。接着層は別）
- `sh bench/all.sh`：段ごとに流し、終わった手順は飛ばして続きから流せる。速さを見ない段（突き合わせ・障害の注入・fuzz・長く動かす）は並列で、同時に動いていた数を表に出す
- `node bench/report.ts`：4 項目と大きさの Markdown の表

### 確かめたこと

- `prepare`：5 つとも 1 回ずつ作れた（Rust は b67e8f3f、Zig は 0782cabf、Blood は 3d2203eb）。CPU の指定はコンパイラの引数と IR で、zig-safe と zig-fast の違いはビルドの引数と sha256 で確かめた
- `all.sh`：小さい量で全段が最後まで通った。動かない版の Zig fast は、端末と起動の項目が失敗として記録され、先へ進んだ
- `build`：release の初回と中心の 1 行変更は 5 つとも通った。開発用は rust-s・zig-safe・blood で通った。検査だけは rust-s・zig-safe・blood で通った（末端・中心・型の定義の 3 か所）
- 突き合わせの全 331 場面：rust-s を 1 つだけで流すと 13.8 分、1 回目の合格が 330（`plugin-host/calls` は流し直して合格）。rust-s と rust-3 を 2 つ同時に流すと 13.8 分と 13.9 分、1 回目の合格はどちらも 331。同時にしても不一致は増えなかったので、既定は 2 のまま

### 確かめていないこと

- 本番の量の `all.sh`（特に `run` の 5 回、`fuzz` の 1 時間、`soak` の 8 時間、8 GB の上限に当たるかどうか）
- 末端と型の定義の 1 行変更の release・開発用の再ビルド（編集したコードがコンパイルできることは検査だけで確かめた）
- zig-fast の開発用と検査（zig-safe と同じなので、測らない作り）
- `conformance` の同時の数を 3 以上にしたとき

### 言語の間でそろえられないもの・気を付けること

- Rust の標準ライブラリーは配布されたもの（x86-64 v1）を使う
- Rust 版の接着層の crate は opt-level="s"（cranelift は 2）と panic=unwind で、rust-s・rust-3 の設定と違う
- `dev.first` の最大メモリーは rust-s 7.6 GB・zig-safe 7.3 GB で、8 GB の上限に近い
- 道具の側で直した誤り：fuzz の持ち時間が daemon の起動で尽きる、端末の fuzz がソケットのできる前につないで「hung」と数える、`diskFull` が固定のポートを使う

## 1 晩に収める作り直し（2027-01-02）

利用者が「見込み時間が長すぎる」と言ったので、量と測り方を変えました。上の節の量（20 回、8 時間、5 回のビルドなど）と見積もり 48 時間は、古いものです。

- 量：`run` は `load`・`idlecpu` が 3 回・ほかが 5 回、`afterSecs` 60、`idleSecs` 120。`build` は 3 回。突き合わせは 5 つ同時で 5 周。fuzz は 30 分。soak は 2 時間で 20 秒ごと
- `build`：1 行の変更は順に重ねて測り、最後に戻す。release の 1 行は中心だけ。接着層は release を 1 周に 1 度、開発用を 1 度作り、ほかは写す。`wasm-shim` だけの項目は外した
- 表：soak の傾きは最初の 20 分を除き、95 % の幅を付ける。測った量を「測った量」の節に出す。`run` と `build` のあとにも表を作り直す
- 見積もり：約 11.5 時間（段ごとは `bench/README.md`）。目標の 10 時間を少し超える

### 確かめたこと

- `build.ts` の新しい流れ（接着層の写し、写しが作り直されないことの検査、変更の重ねがけと戻し、接着層の表）：作り物の命令の表で 2 回流して意図どおり
- 古い小さい量の結果から、新しい表（傾きの幅、測った量、接着層）が出る
- 本番用の results（`~/repos/Gasho.Daemon-worktrees/bench-results/`）に rust-s・rust-3（b67e8f3f）を作った

### まだしていないこと

- **zig-safe・zig-fast（1c70c11f）の `prepare`**：利用者の Minecraft のためにメモリーを空けるので、zig-safe の途中で止めた。親のセッションの「再開してよい」のあとに、heavy.sh を通して流す
- **5 つ同時の突き合わせの確かめ**（Rust の 1 回目の不一致が 2 つ同時より増えないか）。増えるなら `--conf-parallel 3` に下げて見積もりを書き直す
- 小さい量の通し（`run`・`faults`・`fuzz`・`soak`・`report`）と、本物のコンパイラでの `build`（cargo の接着層の写しが作り直されないこと）

再開の手順：

```sh
H=$HOME/repos/Gasho.Daemon-worktrees/heavy.sh
$H sh bench/all.sh --results $HOME/repos/Gasho.Daemon-worktrees/bench-results --only prepare --impls rust-s,rust-3,zig-safe,zig-fast --zig 1c70c11f --wait-max 0
```

