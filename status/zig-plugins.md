<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Zig 版：プラグイン（zig-plugins）

## 移したもの

- `gasho-plugin-host`（`zig/src/plugins/host/`・`zig/src/plugin_host.zig`）
- wasm の component の実行（`zig/src/plugins/wasm/`）：制限、部品の用意とキャッシュ、`tree`・`tree_2` の検査、view、権限
- daemon 側（`zig/src/plugins/daemon/`）：daemon.js の部分（`plugins.zig`・`plugin_host.zig`・`plugin_runs.zig`）、wasm の部分（`wasm_plugins.zig`・`imports.zig`・`parts_host.zig`・`glue.zig`）、gh の引数の検査、files・assets・attachments・commands・operations・ask・messages
- `zig/src/plugins/area.zig` の配線と `gasho-daemon wasm-check`

`zig/src/plugins/` と `zig/src/plugin_host.zig` に `unported` は残っていません。

## 確かめたこと

- 試験：Rust の 252 件をすべて移した。対応は `status/tests-plugins.tsv`（`tests-shim.tsv` で `skipped` の 65 件を含む）
- release（`--release=safe`）のビルドと、macOS の型検査（`zig build check -Dtarget=aarch64-macos`）が通る
- `wasm-check` の出力が Rust 版と一致する（時間とメモリーの値を除く）
- 突き合わせの試験：`plugin-host` の 3 場面が一致。`wasm`・`plugins` の 16 場面は、プラグインのメッセージはすべて一致し、次の差だけで落ちる（ほかの作業の範囲）
  - `capabilities`（accounts、automations、orchestration などの項目）
  - `claude auth status` の確認、`automations`・`scheduledMessages` の知らせ
  - `plugins/191` の MCP の起動パス（インストールの作業）

## ほかの作業の部分がまだ無いために、違うところ

- accounts が無いので、どのセッションもこの機械のログインで動くものとして扱う。プラグインが指定したモデルが「一覧に無い」という警告は出ない
- Antigravity・Qwen のセッションは daemon に無いので、プラグインには見えない。それらを起動しようとすると、セッションの起動の `unported` で止まる。Codex のセッションは見え、起動できる
- `gh_args` の `--jq` の語の分け方は、ASCII でない文字を Rust 版より厳しく扱う（断る側に倒れる）

## ほかの担当の所を直したもの

- `zig/src/repo/area.zig`：`repos_sent` が解放済みのメモリを指し、daemon が落ちることがあった
- `zig/src/core/daemon.zig`・`zig/src/session/state.zig`・`zig/src/main.zig`：プラグインの口の配線
- `zig/src/plugins/messages.zig`・`plugin_runs.zig`：セッション側の仮の口を、本物につないだ

## `wasm-shim/` の変更（両方の言語に効く。`exp/rewrite-base` にも push した）

- `Cargo.toml`：`crate-type` に `rlib` を足し、言語の接着層の crate から依存にできるようにした
- 数 MB の `list<u8>` で 64 MB の上限を超えた扱いになっていた
- 非同期でない export から `github.write` を呼ぶと、断らずに trap していた

## 気をつけること

- 共有の `exp-target` の `libgasho_zig_shim.a` は、ほかの worktree のビルドに上書きされ、`gsw_*` のリンクに失敗することがある（推測）。`-Dcargo-target=$HOME/repos/Gasho.Daemon-worktrees/exp-target/zig-plugins` を指定すると通る
- 時間に左右される試験がある（`process_keeps_no_more_than_64_mb_of_a_stream` は一度 60 秒で時間切れになった）。試験のために待ち時間を変えられる欄を 2 つ足した（`view_wait_ms`・`Later.gather`）
- 試験は probe の component を環境変数で受け取る：`GASHO_HUB_PROBE`・`GASHO_HUB_PROBE_2_1`・`GASHO_WASM_PROBE`・`GASHO_WASM_PROBE_2_0`・`GASHO_WASM_PROBE_2_1`
