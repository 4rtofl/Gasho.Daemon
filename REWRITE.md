<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# gasho-daemon を Zig と Blood で書き直す実験：共通の決まり

4rtofl/Gasho.Epic#2122 の実験です。Rust 版（基準 `b67e8f3f`、このブランチの元）と同じものを Zig と Blood で**すべて**書き、速度・メモリ量・安定性・ビルド時間を比べます。main には入れません。PR も Issue も作りません。

## 置き場所

| パス | 中身 | ブランチ |
|---|---|---|
| `daemon/`・`terminal-host/`・`wasm-host/`・`plugin-host/`・`g2rusl/`・`protocol/` | 手本の Rust 版。**変えない** | — |
| `conformance/` | 外から動かす突き合わせの試験（TypeScript、Node.js 24） | `exp/rewrite-base` |
| `bench/` | 計測の道具（TypeScript） | `exp/rewrite-base` |
| `wasm-shim/` | wasmtime を呼ぶ部分だけの Rust の接着層（C ABI） | `exp/rewrite-base` |
| `zig/` | Zig 版 | `exp/rewrite-zig` |
| `blood/` | Blood 版 | `exp/rewrite-blood` |
| `status/<作業>.md` | 各作業の進み具合と、残したこと | 各ブランチ |

## 言語の版（固定。途中で上げない）

- Zig 0.17.1：`~/.local/opt/zig-0.17.1/zig`（標準ライブラリの元は同じフォルダーの `lib/std`）
- Blood v0.0.28：`~/.local/opt/blood-0.0.28/blood`（anomalyco/blood。書き方は `share/skill/SKILL.md`・`share/guide/`。`blood guide <topic>`、`blood map --sig`、`blood pkg search`）。`blood update` は使わない
- Rust 1.100.1：`~/.cargo/bin`（rust-toolchain.toml のとおり）

どちらの言語も、知識より新しい版です。覚えている書き方を信じず、手元の標準ライブラリの元と手引きを読んで書きます。

## 実装の決まり

1. 外から見える動き（CLI の引数と出力、終了コード、ソケットと HTTP のやりとり、Hub へ送る JSON、読み書きするファイルの形と場所、環境変数、エラーの文）は Rust 版と同じにする。中の作りは、その言語に合った形でよい
2. 外部のライブラリを使ってよいのは、Rust 版が crate に頼っている所だけ（TLS、端末の画面、正規表現、gzip など）。Gasho のロジックを C や Rust に書かない。wasmtime は `wasm-shim/` を通して使う
3. **空の実装・決め打ちの答え・「あとで」を、できたことにしない。** 書けていない所は、呼ばれたらはっきり失敗する形（Zig は `@panic("unported: …")`、Blood は同じ文の trap）にし、`status/` に書く。文字列 `unported` で数えられるようにする
4. Rust の試験は 1 件ずつ、`status/tests-<作業>.tsv` に `<Rust の試験の名前>⇥<ported|conformance|skipped>⇥<移した先か場面の ID か理由>` で書く
5. macOS の分岐も書く。確かめるのはコンパイルまで（Blood で交差コンパイルができなければ、書くだけでよい）
6. コンパイラの不具合に当たったら、最小の再現を `status/compiler-bugs/<番号>-<名前>/` に残して迂回する。本家には報告しない
7. 同じ所で 3 回やり方を変えても進まなければ、`unported` にして `status/` に書き、次へ進む
8. 性能のための凝った手直しは、この段階ではしない。素直に、その言語らしく書く
9. 実装・設計・確かめは、すべて Claude Sonnet 5.6（effort medium）だけで行う（比べる条件）。advisor の道具や、ほかのモデルの Subagent を使わない。Subagent を使うなら `model: sonnet` にする

## この機械の使い方（8 スレッド・メモリ 23 GB を、ほかの作業と分け合う）

- 手元でビルドし試験してよい（この実験だけの許し。AGENTS.md の「手元で流さない」はここでは当てはまらない）
- 重いコマンドは `systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 -- <コマンド>` で包み、並列は 3 まで（`-j3`、`CARGO_BUILD_JOBS=3`）
- `cargo` の `target/` は 1 か所にまとめる：`CARGO_TARGET_DIR=$HOME/repos/Gasho.Daemon-worktrees/exp-target`（cargo が自分で順番を待つ）
- `/tmp` を埋めない。一時フォルダーは終わったら消す

## 触ってはいけないもの

- この機械で動いている gasho-daemon と、その `~/.config/gasho/`・`~/.local/share/gasho/`・systemd のサービス、ほかの `gasho-*.scope`、`~/.claude`・`~/.codex`。試すときは HOME・XDG・`GASHO_*` を必ず一時フォルダーに向ける
- `install`・`service install`・`update`・`hooks install` を本物の HOME で動かさない（Docker の中か、偽の `systemctl` で）
- 本物の会話の記録やログインを、試験や計測の材料にしない
- `sudo`、ほかの人のプロセスを止めること、`main` への push、Issue・PR の作成

## コミット

- こまめに commit し、作業の区切りで自分のブランチを `git push -u origin HEAD` する（控えのため）。force push はしない
- 文は日本語の「〜する」。末尾に trailer を付ける：`Co-Authored-By: Claude Sonnet 5.6 <noreply@anthropic.com>` と `Claude-Session: <このセッションの URL>`（URL が分からなければ、Co-Authored-By だけ）
- 新しいファイルの頭に SPDX の 2 行（`2026 4rtofl`・`MPL-2.0`）を書く

## 終わるとき

確認は求めず、自分で決めて最後まで進める（決めたことは `status/` に書く）。終わったら `status/<作業>.md` に「できたこと・通した試験の数・`unported` の数と一覧・Rust 版と違う所・次の作業が知るべきこと」を書いて commit・push し、最後の返答で同じ要点を 10 行以内で伝える。
