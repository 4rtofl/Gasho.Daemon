<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# blood-plugins（Blood 版）

## できたこと

- shim を Blood から呼ぶ層（`blood/src/wasm/`、接着層は `blood/native/src/shim.rs`）。静的ライブラリは 1 つで、`blood/native` が `wasm-shim` を依存に持つ。`wasm-shim/` は変えていない
- wasm-host の判断（制限、コンパイルの順番とキャッシュ、`tree`・`tree_2`、view、画面の権限）
- `gasho-plugin-host`（fd 3 の口、`check`、`--version`）
- daemon のプラグイン部分：`daemon.js`（Node）と component の daemon part、imports（process・files・github・sessions）、gh の引数検査、操作ログ、assets、添付、`ctx.runs`、Stop の問い合わせ、`gasho-daemon wasm-check`
- component の `sessions.launch`・`start`・ask-copy・worktree の使用中の判定

## 確かめたこと

- `sh test.sh`（1072 件すべて成功）、`sh test.sh --asan`（漏れなし。64 MB の出力を扱う 1 件は asan では既定の 60 秒を超えるので、`--timeout` を延ばして流した）、`sh build.sh release`
- Rust の試験：`status/tests-plugins-{tree,rules,host,daemon}.tsv`
- conformance の `plugin-host`・`plugins`・`wasm`：`plugin-host/cli` は一致。ほかの場面の差は、`capabilities` のアカウントなどの欄と `automations` だけ（どちらもほかの作業の未移植）。プラグインの欄と、プラグインのメッセージは一致した

## 残り（どれも accounts が未移植のため）

- `ctx.runs` と ask-copy の、`home` 以外のアカウントと API 接続（呼ぶと `unported:` で失敗する）
- 既定のアカウントのモデルの一覧に無いモデルの知らせ（`daemon/plugins_wasm.blood`）

## Rust 版との違い

- component の同期の import は、host のスレッドを 1 回ごとに往復する。負荷が高いと、画面への依頼が 30 ms の区切りをまたいで 2 通に分かれ、1 通 100 件の上限も通ごとになる
- `wasm-check` の出力は、JSON のキーの順が違う（中身は同じ）
- component に export が足りないときの文は、wasmtime の文（`no exported instance named …`）と methods の日本語の文に合わせた。export は instantiate の前に component の型で確かめるので、instantiate も失敗する component では、こちらの文が先に出る
- 添付の取得で、200 以外の答えの本文が 8 MiB を超えると、HTTP の番号ではなく「大きすぎる」の文になる
- 終了の前に、接続のスレッドが書き出すのを 200 ms 待つ（停止中の part の答えを届けるため。`daemon/daemon.blood`）

## 確かめていないこと

- 2.0 の probe が無いので、2.0 向けの場合
- 本物の Gasho サーバーとの接続
- macOS
- `ctx.runs` の試験は関数を直接呼ぶ。daemon part の `run.*` からの配線は型の確かめだけ
- `docs/wasm-plugins.md` の全行の突き合わせ
