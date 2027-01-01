<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# gasho-daemon（Blood 版）

gasho-daemon を Blood で書き直す実験です（[REWRITE.md](../REWRITE.md)）。

## 要るもの

- Blood 0.0.28（既定は `~/.local/opt/blood-0.0.28/blood`。`BLOOD` で変えられる）
- Rust 1.100 の cargo（`native/` の接着のライブラリ。`CARGO` で変えられる）。依存は `native/Cargo.lock` で固定し、`--offline` で作る

## ビルド

```sh
sh build.sh release   # out/release/ に gasho-daemon・gasho-terminal-host・gasho-plugin-host
sh build.sh dev       # out/dev/
```

x86_64 では `BLOOD_CPU=x86-64-v3` で作ります。`CARGO_TARGET_DIR` を指定すると、接着のライブラリの作業場所を分けられます。

## 試験

```sh
sh test.sh            # 接着のライブラリと試験用の端末ホストを作り、TZ=Asia/Tokyo で blood test を流す
sh test.sh 'gasho.hub.*'
sh test.sh --asan     # メモリーの検査つき
```

プラグインの部品を使う試験は、`GASHO_PROBES`（`daemon.wasm`・`daemon-2-0.wasm`・`daemon-2-1.wasm`・`hub.wasm`・`hub-2-1.wasm` を置いたフォルダー。`wasm-host/probe` と `plugin-host/probe` を wasm32-wasip3 で作ったもの）を指定して流します。無ければ、その試験は落ちます。

## プロトコルの型

`src/proto/generated.blood` は `protocol/schema/protocol.schema.json` から作ります。スキーマが変わったら作り直します。

```sh
blood run gasho.protogen.main -- ../protocol/schema/protocol.schema.json src/proto/generated.blood
```

作り方と決まりは [ARCHITECTURE.md](ARCHITECTURE.md) にあります。
