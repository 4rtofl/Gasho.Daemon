<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# bench

gasho-daemon の実装（Rust・Zig・Blood）を、同じマシンで同じ負荷をかけて比べる道具です（4rtofl/Gasho.Epic#2122 の実験）。Gasho.Hub の `tests/perf/` を手本にしています。Node.js 22.18 以上（`.ts` をそのまま動かせる版。確かめたのは 24）で動き、npm のパッケージは要りません。Linux だけです。

どの道具も、gasho-daemon を外から動かします。一時フォルダー（`/tmp/gb-*`、`BENCH_TMP` で変える）に HOME・XDG・`GASHO_*` を向け、偽の Gasho サーバー（`lib/hub.ts`）に登録します。この機械で動いている gasho-daemon には触りません。代役のエージェントは、どの実装を測るときも、Rust 版のバイナリの `mock-agent claude` です（`BENCH_MOCK_BIN`、既定は `~/repos/Gasho.Daemon-worktrees/exp-target/release/gasho-daemon`）。

`--impl <名前>=<フォルダー>` のフォルダーには、`gasho-daemon` と `gasho-terminal-host`（あれば `gasho-plugin-host`・`claude-plugin/`）を置きます。

## 速さ・メモリー・大きさ（run.ts）

```sh
node bench/run.ts --impl rust=<dir> --impl zig=<dir> --impl blood=<dir> [--only <項目>,…] [--runs 5] [--out <file>]
node bench/compare.ts <file>   # 表を作り直す
```

項目ごとに、A→B→C→A… の順で `--runs` 回ずつ測ります。結果の JSON は回ごとに書き足し（既定は `bench/.out/`）、終わりに Markdown の表（中央値・幅・基準に対する比・判定）を出します。基準は最初の `--impl` です。判定は、回の幅が重なれば「差なし」で、回が 3 より少ないと判定しません。回ごとに、load average・ほかのプロセスが使った CPU・測る側の忙しさも記録します（測る側の event loop の値は、作り物の会話やリポジトリを作る同期の処理を含むので、最大は 1.00 になります）。失敗した回（`unported` など）は、表の下に理由を並べて、続けます。

| 項目 | 何を測る |
|---|---|
| `startup` | `run` から偽の Hub に hello が届くまで、そのあとの CPU 時間とメモリー |
| `hooks` | hooks のソケットへの POST の往復、Hub に届くまで、`hooks relay`（Claude Code が動かす形）の往復。p50・p99 |
| `control` | 制御ソケット（`daemon.status`）の往復 |
| `mcp` | `gasho-daemon mcp` の `tools/list` の往復と、`g2_check`（G2RUSL の検査） |
| `transcript10`・`transcript100` | 10 MB・100 MB の作り物の会話の、開くまで（一覧にあるセッションの会話のファイルを置いてから、最初のページが届くまで。読み込みを含む `openMs`。daemon がファイルに気づくまでの 0.2 秒ごとの見直しの待ちも入る。読み込みの CPU は `cpuMs`）と、古いページ |
| `sessions` | 100 セッションが一覧に出るまでと、状態が 1 つ変わってから一覧が届くまで |
| `launch` | モックのエージェントのセッションの起動（`session.launch`） |
| `git` | 500 コミットと未コミットの変更があるリポジトリの `git.graph.get`（Hub から差分を読むのはこの 1 つ） |
| `terminal` | `gasho-terminal-host` を直に起動して、大量の出力が見る側に届く速さ（MiB/s）とメモリー |
| `wasm` | `plugins` を送ってから component が動くまで（1 回目は compile、2 回目は cache）と、`plugin.request` の往復。component は `--component`（既定は `wasm-shim/tests/run.sh` が作る `wasm-host/probe`） |
| `idle0`・`idle20`・`idle100` | セッションを 0・20・100 起動して落ち着いたあとの PSS。daemon・端末ホスト・エージェントを分ける |
| `load` | 自分の systemd user scope で動かし、混ぜた負荷のあいだの cgroup の `memory.peak` と、止めて 5 分後の PSS |
| `idlecpu` | 20 セッションを見ながら何もしない 10 分の CPU 時間 |
| `sizes` | バイナリの大きさ |

`<項目>.cpuMs` は、決まった量の仕事をするあいだの daemon の CPU 時間（10 ms きざみ）です。

量と時間は、`--count`（往復の回数、3000）・`--warm`（300）・`--launches`（5）・`--terminalMb`（256）・`--settleSecs`（10）・`--loadSecs`（60）・`--afterSecs`（300）・`--idleSecs`（600）で変えます。既定の量で全部を 3 実装 × 5 回流すと、何時間もかかります（`idlecpu` だけで 2.5 時間、`load` で 1.5 時間）。

## 長く動かす（soak.ts）

```sh
node bench/soak.ts --impl zig=<dir> [--hours 8] [--interval 60]
```

hooks・会話のページ・git・セッションの起動と削除・Hub の切断を混ぜて流し続け、`--interval` 秒ごとに daemon の PSS・fd・thread、端末ホストの数と PSS、求めていない終了を記録して、終わりに 1 時間あたりの傾きを出します。

## 壊れた状況（faults.ts）

```sh
node bench/faults.ts --impl zig=<dir> [--only <名前>,…]
```

Hub の切断と遅い Hub、Hub からの壊れた JSON とフレーム、途中で切れた会話、ディスクの満杯（Docker の小さい tmpfs。image は `BENCH_DOCKER_IMAGE`、既定は `golang:1.27`）、daemon の kill -9 からの復帰、エージェントの突然の終了を起こします。期待は、Rust 版がしたことを `faults-expected.json` に記録したもの（`--record`）です。

## fuzz（fuzz/fuzz.ts）

```sh
node bench/fuzz/fuzz.ts --impl zig=<dir> [--target transcript,hub,terminal,g2rusl] [--iterations 500] [--seed 1]
                                          [--seconds <n>] [--out <file>]
```

種（`fuzz/seeds/`）を崩した入力を外から与え、終了と 10〜15 秒の無応答を探します。同じ `--seed` なら、どの実装にも同じ入力が行きます。見つけた入力は `fuzz/.found/` に残します。見つけた所でその対象は止まります。`--seconds` を付けると、対象ごとにその秒数だけ流し、見つけたあとも同じ seed の続きの入力で（新しい gasho-daemon で）流し続けます（見つけるのは対象ごとに 20 件まで）。

## ビルドの時間（build.ts）

```sh
node bench/build.ts --src rust=<worktree> --src zig=<worktree> --src blood=<worktree> --out <file> \
    [--only <項目>,…] [--runs 5] [--profiles release,dev,check] [--edits leaf,central,types]
```

項目と命令の表は `build.json` です。worktree は `all.sh` では `exp-bench-rust`・`exp-bench-zig`・`exp-bench-blood` です（変える行を足すので、ほかの作業のフォルダーは渡さないでください）。

- **初回の全ビルド**（release と開発用）：依存のソースを先に取り（`cargo fetch`）、cargo の target、Zig の global と local の cache、Blood の `XDG_CACHE_HOME` をすべて回ごとの新しいフォルダー（`exp-target-bench/build-*`）にします
- **接着層**：Zig の `shim/` と Blood の `native/`（どちらも `wasm-shim` を含む）は、`glue` として先に別に測ってから、言語のビルドを測ります。表の「接着層込み」は時間と CPU 時間を足し、最大メモリーは大きい方です。Rust 版には接着層が無いので、「接着層なし」の列は、依存を作り済みにして自分の crate だけを作り直した時間（`own`）です。`wasm-shim` だけの初回ビルドも別に測ります（基準の Rust の commit には無いので、Zig の worktree のものを作ります）
- **1 行変えたあと**：役割を対応させた 3 か所を変えて作り直し、元に戻して作り直してから次を測ります。途中で止めても元に戻します（始める前にも `git checkout` で戻します）

  | 場所 | 役割 | Rust | Zig | Blood | 変えること |
  |---|---|---|---|---|---|
  | leaf（末端） | env ファイルを読む小さい部品 | `daemon/src/env_file.rs` | `zig/src/base/env_file.zig` | `blood/src/core/env_file.blood` | `"export "` の文字列を変える |
  | central（中心） | daemon の本体の起動 | `daemon/src/daemon.rs` | `zig/src/core/daemon.zig` | `blood/src/daemon/daemon.blood` | 起動のログの文を変える |
  | types（型の定義） | プロトコルから作る型 | `protocol/src/generated.rs` | `zig/src/proto/generated.zig` | `blood/src/proto/generated.blood` | `DaemonToHub.Hello` の欄の順を入れ替える |

  コメントだけの変更は、コンパイラが再利用できてしまうので使いません
- **検査だけ**：`cargo check`、`zig build check`（`-fno-emit-bin` で 3 つの実行ファイルをコンパイルする段）、`blood check`。Zig と Rust は 3 つの実行ファイルの分だけで、`blood check` はパッケージ全体（試験も含むかは確かめていません）です
- **同じ命令**：rust-3 の開発用と検査は rust-s と、zig-fast の開発用と検査は zig-safe と同じなので、測るのは 1 回だけで、表に「rust-s と同じ」と書きます
- **並列**：`cargo -j`・`zig build -j`・`CARGO_BUILD_JOBS`・`BLOOD_JOBS` はすべて 3（`BENCH_JOBS`。Zig の `build.zig` が接着層を `-j3` で作るので 3）で、コンパイラの中の thread も同じになるように `taskset -c 0-2` で 3 つの CPU に限ります。値は結果の JSON に残ります
- **時間・CPU 時間・最大メモリー**：命令ごとの cgroup の経過時間、`cpu.stat`、`memory.peak`（ページキャッシュを含みます）。上限は 8 GB

## 実装を作る（prepare.sh）

```sh
sh bench/prepare.sh --zig <commit> --blood <commit> [--rust b67e8f3f] --out <dir> [--only rust-s,…]
```

| 名前 | 作り方 |
|---|---|
| `rust-s` | `cargo build --release`（配布の設定：opt-level=s と LTO） |
| `rust-3` | 同じで `--config profile.release.opt-level=3` |
| `zig-safe` | `zig build --release=safe` |
| `zig-fast` | `zig build --release=fast` |
| `blood` | `sh build.sh release` |

言語ごとに worktree（`exp-bench-rust` ほか、detached）と、空の cache で作ります。`<out>/<名前>/` に `gasho-daemon`・`gasho-terminal-host`・`gasho-plugin-host`・`claude-plugin/`、`<out>/<名前>.json` に commit・コンパイラの版・使ったフラグ・大きさ（と strip 後の大きさ）・sha256・debug 情報の有無、`<out>/probe.wasm` に `wasm` の項目の component を置きます。フラグがコンパイラに届いたことは、次で確かめて、満たさなければ失敗にします。

- Rust：`cargo -v` の `rustc` の行に、`-C opt-level=s|3` と `-Ctarget-cpu=x86-64-v3` がある
- Zig：`zig build --verbose` の `build-exe` の行に、`ReleaseSafe`／`ReleaseFast` と `x86_64_v3` がある。あわせて zig-safe と zig-fast の `gasho-daemon` が違うバイナリであること
- Blood：同じ環境で出した LLVM IR の `"target-cpu"` が `x86-64-v3`（Blood はコンパイル先の CPU を表示しないため）

### CPU と、そろえられないもの

- 5 つとも x86-64-v3 です。Rust と接着層の crate は `RUSTFLAGS=-Ctarget-cpu=x86-64-v3`、crate の中の C は `CFLAGS=-march=x86-64-v3`、Zig は `build.zig` の既定、Blood は `BLOOD_CPU=x86-64-v3` です
- **Rust の標準ライブラリは、作り済みの x86-64（v1）のままです**。Zig は標準ライブラリも v3 で作ります
- **接着層の最適化の設定は、Zig・Blood の実装のもの（`shim/`・`native/` の `opt-level = "s"`、`cranelift-codegen`・`regalloc2` は 2、`panic = "unwind"`）で、rust-s（すべて s、`panic = "abort"`）や rust-3（すべて 3）と違います**。zig-fast でも接着層は s です。WebAssembly の `wasm` の項目には効きます
- strip は 5 つともしています（debug 情報と symbol table は無い）

## 全部を流す（all.sh）

```sh
sh bench/all.sh --zig <commit> --blood <commit> [--rust b67e8f3f] [--results <dir>] [--only <段階>,…]
```

段階は `prepare` → `sizes` → `run` → `build` → `conformance` → `faults` → `fuzz` → `soak` → `report` の順です。本番の計測は、ほかの作業を全部止めてから、引数なし（`--zig`・`--blood` の commit だけ）で流してください。

| 段階 | すること | 既定の量 |
|---|---|---|
| `prepare` | 5 つを作る（`<results>/impl/`） | — |
| `sizes` | バイナリの大きさ | 1 回 |
| `run` | `run.ts` を項目ごとに（5 つを交互に） | 5 回 |
| `build` | `build.ts`（`wasm-shim` と 5 つを交互に） | 5 回 |
| `conformance` | 突き合わせの全場面（`--jobs 4`）を、`--conf-parallel`（2）ずつ同時に。1 周ごとに始める実装をずらす。枠ごとの worktree（`exp-bench-conformance`・`-2`、`origin/exp/rewrite-base`）で `npm ci` して流す | 実装ごとに 20 回 |
| `faults` | `faults.ts` を 5 つ同時に | 1 回 |
| `fuzz` | `fuzz.ts` を 5 つ同時に。seed 1、4 対象に時間を割る | 実装ごとに 1 時間 |
| `soak` | `soak.ts` を 5 つ同時に。それぞれ systemd の user scope（`MemoryMax=4G`・`CPUQuota=150%`）で分ける。速さは見ない | 8 時間 |
| `report` | `report.ts` で `<results>/report.md` | — |

- 各手順は `<results>/state/<手順>.json` に、開始・終了・終了コード・load average・前後と間のほかのプロセスの CPU・ログの場所を残します。**終わった手順は飛ばす**ので、Ctrl-C などで止めても同じコマンドで続きから流せます（止めた手順は最初から）。失敗した手順をやり直すには `--retry-failed`
- 1 つが失敗しても先へ進みます。失敗（と、実装のバイナリが無いこと）は state と表に残し、値として 0 や空は出しません
- 手順の前に、ほかのプロセスが使う CPU が `--max-other`（1.0 コア）以下になるのを、最長 `--wait-max` 秒（1800）待ちます。超えたら流して、記録します
- 空きが 40 GB を切ると止まります
- 速さ・メモリー・ビルド時間に響く `prepare`・`run`・`build` は 1 つずつ順に流します。`faults`・`fuzz`・`soak` は 5 つ同時で、それぞれ systemd の user scope（`MemoryMax=4G`・`CPUQuota=150%`）に入れます。`conformance` は同時に `--conf-parallel` 個で、上限は 8 GB ずつです。段どうしは重ねません
- 並列の段では、空きメモリーが 3 GB を切っているあいだ新しい手順を始めません。同時に動いていた数（手順の時間の平均）を state に残し、表の「条件」の行に出します
- `--bin <名前>=<フォルダー>` は、作らずにそのバイナリを使います。`--impls` で実装を選びます
- `--quick` は、全部が通ることを確かめるための小さい量です。**値は比べられません**
- ほかの量：`--items`・`--runs`・`--build-runs`・`--build-only`・`--build-profiles`・`--build-edits`・`--conf-reps`・`--conf-only`・`--conf-jobs`・`--fuzz-secs`・`--soak-hours`

## 結果の表（report.ts）

```sh
node bench/report.ts [--results bench/results] [--out <file>]
```

速度・メモリ量・安定性・ビルド時間の表を、生データから作ります。値は中央値（最小–最大）、rust-s に対する倍率、判定（範囲が重なれば「差なし」、どちらかが 3 回に満たなければ「回が 3 未満」）です。失敗した回は［失敗 k/n］、全部失敗なら「失敗」と書き、表の下に理由を並べます。

## 掛かる時間の見積もり

2027-01-02 に、ほかの作業が動いている機械（i7-4770、8 スレッド）で小さい量を流して測った値から出しました。値は時間の見当にだけ使います。

| 段 | 時間 | 根拠 |
|---|---|---|
| `prepare` | 約 1.2 時間 | 5 つの実装を 1 回ずつ作った時間の合計（71 分） |
| `sizes`・`report` | 1 分未満 | |
| `run`（5 回） | 約 8 時間 | 項目の長さから、実装の 1 回あたり約 19.5 分 × 25。**本番の量では通していません** |
| `build`（5 回） | 約 18.5 時間 | 1 回あたり約 3.7 時間 × 5。中心の 1 行の再ビルドを実測し、末端と型の定義は中心と同じと置いた |
| `conformance`（20 回 × 5、2 つ同時） | 約 11.5 時間 | 全 331 場面 1 回が 13.8 分。1 つだけでも 2 つ同時でも同じ。50 回分 |
| `faults`（5 つ同時） | 約 5 分 | Rust 版が 3.2 分、ほかは 1.3 分 |
| `fuzz`（5 つ同時） | 約 1 時間 | 設定した長さ |
| `soak`（5 つ同時） | 8 時間 | 設定した長さ |
| **合計** | **約 48 時間** | |

`build` の 1 回分の内訳（秒）：wasm-shim 437、rust-s 3658、rust-3 3279、zig-safe 2620、zig-fast 2147、blood 1157。ほかの作業が無ければ短くなるはずですが、測っていません。

### 24 時間を超えるので、減らす案（まだ何も減らしていません）

1. **減らさずに分けて流す**：`all.sh` は終わった手順を飛ばすので、2 晩に分けられます。たとえば 1 晩目に `prepare,sizes,run,build`（約 28 時間）、2 晩目に残り（約 21 時間）
2. **回数を減らす**（合計は約 25 時間）

| 減らすもの | 減る時間 | 失うもの |
|---|---|---|
| `build` を 5 回 → 3 回 | 約 7.4 時間 | ビルド時間の範囲が粗くなる |
| `build` の末端と型の定義の再ビルドを外す（3 回のとき） | 約 3.1 時間 | 変える場所による差 |
| `conformance` を 20 回 → 10 回 | 約 5.8 時間 | まれな揺れを見落としやすい |
| `run` を 5 回 → 3 回 | 約 3.2 時間 | 速さ・メモリーの「差なし」の判定が甘くなる |
| `soak` を 8 時間 → 4 時間 | 4 時間 | ゆっくりした漏れを見落としやすい |

`--conf-parallel 3` にすれば `conformance` はさらに約 3.8 時間減る見込みですが、揺れが増えないかは確かめていません。

