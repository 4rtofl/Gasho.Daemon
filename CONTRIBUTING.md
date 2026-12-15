<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Gasho.Daemon への貢献

貢献の決まり（Issue の立て方、ブランチ、PR、レビューとマージ、リリース）は、Gasho のすべてのリポジトリで共通で、[Gasho.Epic の CONTRIBUTING.md](https://github.com/4rtofl/Gasho.Epic/blob/main/CONTRIBUTING.md) にあります。ここには、このリポジトリだけのことを書きます。

## 必須のチェック

main のルールセットは、PR に次のチェックを求めます。すべて通らないと、マージできません。

- `fmt`（`reuse lint` も流す。下の「著作権とライセンスの表示」）
- `clippy (linux-x64)`
- `test (linux-x64)`
- `darwin-arm64`
- `protocol`（`protocol/generate.sh` で作り直した `protocol/schema/protocol.schema.json` と `protocol/src/generated.rs` が、リポジトリにあるものと同じか。`daemon/src/plugins.rs` の `PLUGIN_API` が、Gasho.Web の main のプラグインの SDK の `PLUGIN_API` より古くないか）

必須のチェックや、下の「手元で確かめる」のコマンドを変えたときは、このファイルを同じ PR で直します。[Gasho.Epic の CONTRIBUTING.md](https://github.com/4rtofl/Gasho.Epic/blob/main/CONTRIBUTING.md) の必須のチェックの表も、同じ親の Issue の中で直します（[この決まりを変えるとき](https://github.com/4rtofl/Gasho.Epic/blob/main/CONTRIBUTING.md#この決まりを変えるとき)）。

## 手元で確かめる

Rust の版は `rust-toolchain.toml` で決めていて、rustup がその版を使います。

PR を出す前に、次を流します。

```sh
cargo fmt --all --check
pipx run reuse==6.3.0 lint
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

`protocol/schema/` を変えたときは、Node.js（24 以上）のある所で、次も流します。`git diff` に差分が出たら、作り直したファイルを commit します。CI の `protocol` は、差分が出ると落ちます（`protocol/README.md`）。

```sh
protocol/generate.sh
git diff --exit-code -- protocol
```

`daemon/src/plugins.rs` の `PLUGIN_API` を変えたときと、Gasho.Web のプラグインの SDK（`packages/plugin-sdk/src/exports.js`）の `PLUGIN_API` が上がったときは、次も流します。SDK の版より古いと落ちます。そのときは、SDK の daemon の部分（`daemon.ts`・`host.ts`）で増えたものを gasho-daemon に入れてから、SDK と同じ版に上げます。

```sh
node scripts/check-plugin-api.ts
```

## 著作権とライセンスの表示

全てのファイルに、[REUSE](https://reuse.software/) の形で著作権とライセンスを書きます。CI の `fmt` が `reuse lint` で確かめ、表示の無いファイルがあると落ちます。

- ファイルを足したら、先頭に表示を入れます: `pipx run reuse==6.3.0 annotate --copyright 4rtofl --year <今年> --license MPL-2.0 <ファイル>`
- コメントを書けないファイル（JSON・画像・lock ファイルなど）と、作ったまま置くファイル（生成物・テストの fixture）は、`REUSE.toml` に書きます
- 第三者が作ったもの（フォント・音・絵・取り込んだ部品のコード）は、元の著作者とライセンスで書き、そのライセンスの本文を `LICENSES/` に置きます（`pipx run reuse==6.3.0 download <SPDX の ID>`）
- `reuse` は libmagic でファイルの文字コードを読みます。macOS では、先に `brew install libmagic` を入れます
