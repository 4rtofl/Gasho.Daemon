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
