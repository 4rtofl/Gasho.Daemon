<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Zig 版の gasho-daemon

手本は同じリポジトリの Rust 版です。振る舞いは Rust 版と同じにします（`REWRITE.md`）。書き方は `ARCHITECTURE.md`、今の状況は `../status/` にあります。

## 要るもの

- Zig 0.17.1（この機械では `~/.local/opt/zig-0.17.1/zig`）
- Rust 1.100.1（`~/.cargo/bin`）。Rust 版がクレートを使う所（正規表現・NFC・文字コード・端末の画面）の接着層 `shim/` をビルドします
- ネットワークは要りません（`cargo --offline --locked`。CA の束は `vendor/cacert.pem`）

## コマンド

この機械では、重いコマンドを次で包みます（並列は 3 まで）。

```sh
export CARGO_TARGET_DIR=$HOME/repos/Gasho.Daemon-worktrees/exp-target
run() { systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 -- ~/.local/opt/zig-0.17.1/zig "$@" -j3; }

run build                          # 開発用（debug。終了時にメモリの漏れを調べる）。zig-out/bin/ に 3 つ
run build --release=safe           # release（CPU は x86-64-v3。strip する）
run build test                     # 全部の試験
run build test -Dtest-filter=NAME  # 名前で絞る
run build check -Dtarget=aarch64-macos   # macOS の分のコンパイルだけ
run build protogen                 # ../protocol/schema/protocol.schema.json から src/proto/generated.zig を作り直す
```

試験はハングすることがあるので、`timeout` を付けて流します。`-Dcargo-target=DIR` で接着層の出力先を変えられます。

版の番号は `../daemon/src/daemon.rs` の `DAEMON_VERSION` をビルド時に読みます。

## 動かすとき

実物の設定・サービス・会話に触れないように、`HOME`・`XDG_*`・`TMPDIR`・`GASHO_*`（`GASHO_HOOK_PORT`、`GASHO_CLAUDE_BIN` など）をすべて一時の場所に向けます。Unix ソケットのパスは 108 バイトまでなので、短い場所にします。
