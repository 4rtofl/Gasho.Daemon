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
| `load` | 自分の systemd user scope で動かし、混ぜた負荷のあいだの cgroup の `memory.peak` と、止めて 1 分後の PSS |
| `idlecpu` | 20 セッションを見ながら何もしない 2 分の CPU 時間 |
| `sizes` | バイナリの大きさ |

`<項目>.cpuMs` は、決まった量の仕事をするあいだの daemon の CPU 時間（10 ms きざみ）です。

量と時間は、`--count`（往復の回数、3000）・`--warm`（300）・`--launches`（5）・`--terminalMb`（256）・`--settleSecs`（10）・`--loadSecs`（60）・`--afterSecs`（60）・`--idleSecs`（120）で変えます。

## 長く動かす（soak.ts）

```sh
node bench/soak.ts --impl zig=<dir> [--hours 2] [--interval 20]
```

hooks・会話のページ・git・セッションの起動と削除・Hub の切断を混ぜて流し続け、`--interval` 秒ごとに daemon の PSS・fd・thread、端末ホストの数と PSS、求めていない終了を記録して、終わりに 1 時間あたりの傾きを出します。

`report.ts` の表の傾きは、暖まるまでの最初の 20 分（`--warmup-min`）を除いて出し、95 % の幅を付けます。続けて取った点は独立でないので、残差の 1 つ前との相関の分だけ点の数を少なく数えて幅を広げます。幅が 0 をまたげば「増え続けているとは言えない」と書きます。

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
    [--only <項目>,…] [--runs 3] [--profiles release,dev,check] [--edits leaf,central,types] [--release-edits central]
```

項目と命令の表は `build.json` です。worktree は `all.sh` では `exp-bench-rust`・`exp-bench-zig`・`exp-bench-blood` です（変える行を足すので、ほかの作業のフォルダーは渡さないでください）。

- **初回の全ビルド**（release と開発用）：依存のソースを先に取り（`cargo fetch`）、cargo の target、Zig の global と local の cache、Blood の `XDG_CACHE_HOME` をすべて回ごとの新しいフォルダー（`exp-target-bench/build-*`）にします
- **接着層**：Zig の `shim/` と Blood の `native/`（どちらも `wasm-shim` を含む）は、`glue` として先に別に測ってから、言語のビルドを測ります。表の「接着層込み」は時間と CPU 時間を足し、最大メモリーは大きい方です。release の接着層は Zig と Blood で 1 回の周に 1 度ずつ、開発用の接着層は全部で 1 度ずつ測り、ほかの所では作ったものを写して（`cp -a`）使います（zig-fast の接着層は zig-safe と同じ命令です）。写したものが作り直されたら失敗にします。写した所の「接着層込み」には、元の値を足します。Rust 版には接着層が無いので、「接着層なし」の行は、依存を作り済みにして自分の crate だけを作り直した時間（`own`）です。`own` は rust-s の release で 1 回だけ測り、表に「1 回」と書きます
- **1 行変えたあと**：役割を対応させた 3 か所を、末端 → 中心 → 型の定義の順に**重ねて**変え、それぞれ直前の状態からの 1 行の変更の作り直しを測ります。種類（release・開発用・検査）の終わりにまとめて元に戻します。途中で止めても戻します（始める前にも `git checkout` で戻します）。release は中心だけ、開発用と検査は 3 か所とも測ります

  | 場所 | 役割 | Rust | Zig | Blood | 変えること |
  |---|---|---|---|---|---|
  | leaf（末端） | env ファイルを読む小さい部品 | `daemon/src/env_file.rs` | `zig/src/base/env_file.zig` | `blood/src/core/env_file.blood` | `"export "` の文字列を変える |
  | central（中心） | daemon の本体の起動 | `daemon/src/daemon.rs` | `zig/src/core/daemon.zig` | `blood/src/daemon/daemon.blood` | 起動のログの文を変える |
  | types（型の定義） | プロトコルから作る型 | `protocol/src/generated.rs` | `zig/src/proto/generated.zig` | `blood/src/proto/generated.blood` | `DaemonToHub.Hello` の欄の順を入れ替える |

  コメントだけの変更は、コンパイラが再利用できてしまうので使いません
- **検査だけ**：`cargo check`、`zig build check`（`-fno-emit-bin` で 3 つの実行ファイルをコンパイルする段）、`blood check`。Zig と Rust は 3 つの実行ファイルの分だけで、`blood check` はパッケージ全体（試験も含むかは確かめていません）です
- **release の初回だけ**：rust-3 と zig-fast は release の初回だけを測ります。開発用と検査は rust-s・zig-safe と同じ命令なので、表に「rust-s と同じ」と書き、1 行の変更の release は「測らない」と書きます
- **並列**：`cargo -j`・`zig build -j`・`CARGO_BUILD_JOBS`・`BLOOD_JOBS` はすべて 3（`BENCH_JOBS`。Zig の `build.zig` が接着層を `-j3` で作るので 3）で、コンパイラの中の thread も同じになるように `taskset -c 0-2` で 3 つの CPU に限ります。値は結果の JSON に残ります
- **時間・CPU 時間・最大メモリー**：命令ごとの cgroup の経過時間、`cpu.stat`、`memory.peak`（ページキャッシュを含みます）。上限は 8 GB（`BENCH_MEMORY_MAX` で下げられますが、本番では変えないでください）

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

本番は `--results ~/repos/Gasho.Daemon-worktrees/bench-results` で流します。そこには `prepare` を計測の時間の外で済ませたバイナリ（rust-s・rust-3・zig-safe・zig-fast）があり、`prepare` はそれを飛ばします（`--zig` に同じ commit を渡してください。Blood は commit が決まってから作ります）。`run` と `build` の段のあとにも `report` を作り直すので、途中でも表が読めます。

段階は `prepare` → `sizes` → `run` → `build` → `conformance` → `faults` → `fuzz` → `soak` → `report` の順です。本番の計測は、ほかの作業を全部止めてから、引数なし（`--zig`・`--blood` の commit だけ）で流してください。

| 段階 | すること | 既定の量 |
|---|---|---|
| `prepare` | 5 つを作る（`<results>/impl/`） | — |
| `sizes` | バイナリの大きさ | 1 回 |
| `run` | `run.ts` を項目ごとに（5 つを交互に） | 5 回。`load` と `idlecpu` は 3 回 |
| `build` | `build.ts`（5 つを交互に） | 3 回 |
| `conformance` | 突き合わせの全場面（`--jobs 4`）を、1 周ずつ、5 つ同時に（`--conf-parallel`）。枠ごとの worktree（`exp-bench-conformance`・`-2`…、`origin/exp/rewrite-base`）で `npm ci` して流す | 5 周 |
| `faults` | `faults.ts` を 5 つ同時に | 1 回 |
| `fuzz` | `fuzz.ts` を 5 つ同時に。seed 1、4 対象に時間を割る | 実装ごとに 30 分 |
| `soak` | `soak.ts` を 5 つ同時に。それぞれ systemd の user scope（`MemoryMax=4G`・`CPUQuota=150%`）で分ける。速さは見ない。20 秒ごとに記録 | 2 時間 |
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

### 本番の直前に 1 回：突き合わせを 5 つ同時に流せるかの確かめ

`conformance` を 5 つ同時に流したとき、Rust 版の 1 回目の不一致が増えないかは、まだ確かめていません（2 つ同時では、rust-s・rust-3 とも 331 場面すべてが 1 回目で合格しました）。**Minecraft など、大きいメモリーを使うものを止めてから**、本番の直前に 1 周だけ流してください（約 15 分の見込み）。

```sh
cd ~/repos/Gasho.Daemon-worktrees/exp-shim
B=~/repos/Gasho.Daemon-worktrees
P=$B/bench-results/impl   # blood が無ければ --bin で、いまある版のフォルダーを渡す
$B/heavy.sh sh bench/all.sh --results $B/bench-conf5 --only conformance,report --conf-reps 1 --wait-max 0 \
    --bin rust-s=$P/rust-s --bin rust-3=$P/rust-3 --bin zig-safe=$P/zig-safe --bin zig-fast=$P/zig-fast --bin blood=<dir>
grep -h 'passed at once\|passed when run again\|failed all' $B/bench-conf5/logs/conformance-rust-*.log
```

`rust-s`・`rust-3` の「passed when run again」と「failed all 3 times」が 0（多くて 1 件）なら、そのまま本番を流せます。増えていたら、本番に `--conf-parallel 3` を付けてください（`conformance` は約 1.2 時間から約 2 時間になる見込みです）。`heavy.sh` の 6 GB の上限は、道具が作る scope には掛かりません。

## 結果の表（report.ts）

```sh
node bench/report.ts [--results bench/results] [--out <file>]
```

速度・メモリ量・安定性・ビルド時間の表を、生データから作ります。値は中央値（最小–最大）、rust-s に対する倍率、判定（範囲が重なれば「差なし」、どちらかが 3 回に満たなければ「回が 3 未満」）です。失敗した回は［失敗 k/n］、全部失敗なら「失敗」と書き、表の下に理由を並べます。

## 掛かる時間の見積もり

1 晩（10 時間ほど）に収めるために、2027-01-02 に量を減らしました。下の値は、ほかの作業が動いている機械（i7-4770、8 スレッド）で小さい量を流して測った値から出したもので、時間の見当にだけ使います。`prepare`（約 70 分）は計測の時間の外で済ませます。

| 段 | 前 | 今の量 | 時間 | 根拠 |
|---|---|---|---|---|
| `run` | 約 8 時間 | `load`・`idlecpu` は 3 回、ほかは 5 回。`afterSecs` 60、`idleSecs` 120 | 約 2.4 時間 | 項目の長さから計算。**本番の量では通していません** |
| `build` | 約 18.5 時間 | 3 回。release の 1 行は中心だけ。rust-3・zig-fast は release の初回だけ。`own` と開発用の接着層は 1 回 | 約 5.5 時間 | 小さい量で 1〜2 回流した値の足し算。rust-3 は測らず、rust-s の release の初回と同じくらいと置いた |
| `conformance` | 約 11.5 時間 | 5 周、5 つ同時 | 約 1.2 時間 | 2 つ同時の 1 回 13.8 分から。**5 つ同時は確かめていません** |
| `faults` | 約 5 分 | 同じ | 約 5 分 | 5 つ同時で 3.2 分 |
| `fuzz` | 約 1 時間 | 実装ごとに 30 分 | 約 30 分 | 設定した長さ |
| `soak` | 8 時間 | 2 時間。20 秒ごと | 約 2 時間 | 設定した長さ |
| **合計** | **約 47 時間** | | **約 11.8 時間** | |

目標の 10 時間を少し超えます。超える分の多くは `build` です。値は負荷のある機械で測ったので、ほかの作業が無ければ短くなるかもしれませんが、測っていません。

量を減らして弱くなること：`load`・`idlecpu`・ビルド時間は回の幅が粗くなります。突き合わせは 5 回なので、まれな揺れを見落とします。`soak` は 2 時間（傾きに使うのは 100 分）なので、ゆっくりした漏れは「増え続けているとは言えない」になりえます。

