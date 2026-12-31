<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# 突き合わせの試験（conformance）

gasho-daemon を外から動かし（CLI、制御ソケット、hooks の受け口、MCP、端末、偽の Gasho サーバー、偽の claude・gh・npm・Chromium）、起きたことを手本の Rust 版の記録と比べます。どの実装（Rust・Zig・Blood）も、バイナリのあるフォルダーを指すだけで同じように流せます。Zig 版と Blood 版が「すべてできた」と言えるかは、この試験で決めます。

- 場面：`scenarios/<グループ>.ts`。ID は `<グループ>/<名前>`
- 記録：`recordings/<グループ>/<名前>.json`（Rust 版で録ってコミットしたもの）
- 何を確かめているか：[COVERAGE.md](COVERAGE.md)

## 準備

Node.js 24 が要ります。リポジトリの一番上で：

```sh
npm ci
```

手本の Rust 版（代役のモックに使うので、Zig・Blood を流すときも要る）：

```sh
CARGO_TARGET_DIR=$HOME/repos/Gasho.Daemon-worktrees/exp-target \
systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 -- \
  ~/.cargo/bin/cargo build --profile conf -j3 \
  --config 'profile.conf.inherits="release"' --config 'profile.conf.lto=false' --config 'profile.conf.codegen-units=16'
```

`--release`（LTO あり）は、メモリー 4 GB の枠では OOM で落ちるので、LTO を切った `conf` で作ります。できるのは `$CARGO_TARGET_DIR/conf/` です。

## 流し方

環境変数は 2 つです。

| 変数 | 指すもの |
| --- | --- |
| `CONFORMANCE_BIN_DIR` | 試す実装の `gasho-daemon`・`gasho-terminal-host`・`gasho-plugin-host` があるフォルダー（名前はこのとおり）。必須 |
| `CONFORMANCE_MOCK_BIN` | **Rust 版の** `gasho-daemon`。場面がほかのエージェントの代役（`mock-agent`）に使う。省くと `~/repos/Gasho.Daemon-worktrees/exp-target/{release,conf}/`、`target/release/` の順に探す |

`claude-plugin/` は、`CONFORMANCE_BIN_DIR` にあればそれを、無ければリポジトリの一番上のものを使います。`gasho-daemon version` が `x.y.z` を出さないと、始まる前に止まります。

```sh
export CONFORMANCE_MOCK_BIN=$HOME/repos/Gasho.Daemon-worktrees/exp-target/conf/gasho-daemon

# Rust 版（手本）
export CONFORMANCE_BIN_DIR=$HOME/repos/Gasho.Daemon-worktrees/exp-target/conf
# Zig 版（zig build の出力）
export CONFORMANCE_BIN_DIR=<Zig のワークツリー>/zig/zig-out/bin
# Blood 版（sh build.sh release の出力）
export CONFORMANCE_BIN_DIR=<Blood のワークツリー>/blood/out/release

npm run conformance:check                                # 全件（並列 4）
node conformance/run.ts check --jobs 8                   # 並列を変える
node conformance/run.ts check --only cli/usage           # 1 場面だけ
node conformance/run.ts check --only mcp                 # 1 グループ（フォルダー）だけ
node conformance/run.ts check --only mcp,hooks,cli/usage # まとめて（--only は何度書いてもよい）
node conformance/run.ts check --list                     # 場面の ID と説明の一覧
node conformance/run.ts check --only mcp --out /tmp/x.json
```

`--only` に書けるのは、場面の ID の全体か、グループ名（`/` の前）だけです。`agents/codex` のような名前の途中までは指せません。

このワークツリーの `conformance/` を Zig・Blood のブランチから使うときは、`git merge` か `git checkout origin/exp/rewrite-conformance -- conformance package.json package-lock.json` で持ってきます（記録も一緒に要ります）。

## 結果と差の読み方

- 標準出力：1 場面 1 行（`ok`・`FAIL`、時間、何件目か）。check は、落ちた場面だけを並列 1 で最大 2 回流し直します。最後に「`passed at once`（1 回目で合格）」「`passed when run again`（流し直して合格。場面の名前）」「`failed all 3 times`（3 回とも不合格）」を分けて出します。終了コードは、3 回とも不合格があれば 1 です。流し直して合格した場面は、負荷で揺れた可能性がありますが、実装の時機の不具合かもしれないので確かめてください
- `conformance/.out/results.json`（`--out` で変えられる）：`passedFirst`（件数）、`passedOnRetry`・`failed`（ID の一覧）と、`results[]`。1 件は `{ id, title, pass, ms, first?, error?, attempts?, firstFailure? }`（`attempts` と `firstFailure` は流し直したもの）
  - `first`：最初の違い。`at`（記録の中の位置）、`expected`（Rust 版の記録）、`actual`（試した実装）
  - `error`：場面が最後まで進まなかったとき（待っていたメッセージが来ない、時間切れ、daemon が落ちた）。`gasho-daemon` が出した行の末尾が続きます
- `conformance/.out/check/<グループ>/<名前>.daemon.log`：落ちた場面の gasho-daemon が出した行
- `conformance/.out/check/<グループ>/<名前>.json`：落ちた場面の、試した実装の記録の全体。`recordings/` の同じ名前のファイルと並べて比べます

```sh
diff <(jq -S .parties conformance/recordings/cli/usage.json) <(jq -S .parties conformance/.out/check/cli/usage.json)
```

`at` は `$.<相手>[<何番目>].…` の形です。相手（記録のグループ）は次のとおりです。

| 相手 | 中身 |
| --- | --- |
| `gasho:ws-N in <type>` | gasho-daemon が Gasho サーバーへ送った、その `type` のメッセージ（`out <type>` は偽のサーバーが送ったもの） |
| `gasho:ws-N:sessions`・`:capabilities`・`:plugin.status` | 場面が落ち着いたときの全体の状態（変わったときだけ） |
| `gasho:ws-N:setup …` | つないだ直後のもの（順を問わない） |
| `gasho:http` | HTTP の要求と応答 |
| `cli` | コマンドの引数、標準出力、標準エラー、終了コード |
| `mcp`・`hooks`・`files`・`facts` | MCP の答え、hook の応答、書かれたファイル（権限つき）、場面が調べた事実 |
| `claude`・`claude:probes` | 偽の claude が受けた引数・環境・打たれたキー |
| `daemon` | gasho-daemon が自分で終わった（落ちた）とき |

**WebSocket のメッセージは `type` ごとに分けて比べます。** 種類の違うメッセージどうしの順は問いません。同じ `type` の中の順は比べます（要求への答えは requestId の順に並べ直します）。

毎回変わる値は決まった名前に置き換えてあります（`lib/normalize.ts`・`lib/scenario.ts`）。`<uuid-1>` `<token-1>` `<code-1>` `<time>` `<epoch-ms>` `<pid:…>` `<dir-1>`（場面の一時フォルダー）`<id-1>` `<terminal-1>` `<mock-id-1>` `<daemon-version>` `<terminal-host>` `<claude-plugin>` `<gasho-host>` など。同じ値は、1 つの記録の中では同じ番号です。番号がずれた差は、多くの場合、その前に値が 1 つ多い・少ないことが原因です。

落ちた場面は、まず Rust 版で同じ場面を流して通ることを確かめてから、実装を直してください。

## 記録を録る（Rust 版だけ）

```sh
npm run conformance:record                       # 全件。各場面を 2 回流し、同じでなければ失敗
node conformance/run.ts record --only mcp        # 一部だけ
```

2 回が違うと `.out/record/<ID>.1.json`・`.2.json` が残ります。全件を録ると `times.json`（長いものから始めるための時間）も書き直します。

## わざとの誤り（mutants）

`mutants/*.patch` は Rust 版への小さな誤りで、`mutants/expected.tsv` の場面がそれを落とせることを確かめます。

```sh
conformance/mutants/run.sh              # 全部
conformance/mutants/run.sh <名前>       # 1 つ
```

## 偽のもの

- `fakes/claude.ts`：表（`$HOME/.gasho-e2e/claude.json`）で答え、呼ばれ方と打たれたキーを残し、Claude Code の画面の一部を描く
- `fakes/codex.ts`・`lib/codex.ts`：偽の Codex と app-server
- `fakes/gh.ts`・`fakes/npm.ts`：4rtofl/Gasho の `e2e/harness` から写したもの
- `fakes/chromium.ts`：CDP を fd 3・4 で話す偽の Chromium（IntegratedBrowser）
- `components/*.wasm`：`wasm-host/probe`・`plugin-host/probe` を `wasm32-wasip3` で作ったもの
- ほかのエージェント（Codex・Antigravity・Qwen）の代役は、Rust 版の `gasho-daemon mock-agent`（`lib/standins.ts`）。試す実装自身のモックは `mock-agents/` の場面で確かめる

場面は、HOME・XDG・`GASHO_*` をすべて一時フォルダー（`/tmp/gdc-*`）に向け、本物の gasho-daemon・Claude Code・Codex・Chromium・ネットワークに触れません。終わると、その場面が起こしたプロセスとフォルダーを消します。
