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
```

種（`fuzz/seeds/`）を崩した入力を外から与え、終了と 10〜15 秒の無応答を探します。同じ `--seed` なら、どの実装にも同じ入力が行きます。見つけた入力は `fuzz/.found/` に残します。見つけた所でその対象は止まります。

## ビルドの時間（build.ts）

```sh
node bench/build.ts [--table bench/build.json] [--only rust] [--runs 3]
```

実装ごとのコマンドの表（`build.json`）を読み、ビルドの cache が無い状態の初回、1 行直した後、検査だけの、時間・CPU 時間・最大メモリー（コマンドの cgroup の `memory.peak`）を測ります。依存は先に取っておきます（`fetch`）。コマンドは cache を `$BENCH_CACHE`（回ごとの新しいフォルダー、`~/.cache/gasho-bench/`）に置きます。Zig・Blood の項目は、そのブランチができたら `dir` をその worktree にして足します。
