<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# conformance（突き合わせの試験）

作業中。記録（`conformance/recordings/`）は順に録り直していて、まだ揃っていない。

## 使い方

```sh
npm ci
export CONFORMANCE_BIN_DIR=<gasho-daemon・gasho-terminal-host・gasho-plugin-host のあるフォルダー>
# 代役のモックは Rust 版のバイナリを使う（省くと exp-target の下を探す）
export CONFORMANCE_MOCK_BIN=<Rust 版の gasho-daemon>
npm run conformance:check                          # 全件（並列 4）
node conformance/run.ts check --only <ID か group>   # 1 件だけ
node conformance/run.ts check --list
```

結果は `conformance/.out/results.json`（場面・合否・最初の違い）。`record` は 2 回流し、同じでなければ失敗する。

手本の Rust 版は、メモリー 4 GB の枠では `--release`（LTO）が OOM で落ちるので、LTO を切って作る。

```sh
CARGO_TARGET_DIR=$HOME/repos/Gasho.Daemon-worktrees/exp-target systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 -- \
  cargo build --profile conf -j3 --config 'profile.conf.inherits="release"' --config 'profile.conf.lto=false' --config 'profile.conf.codegen-units=16'
```
