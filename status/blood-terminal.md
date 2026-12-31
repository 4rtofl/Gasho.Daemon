<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# blood-terminal（端末ホストと端末の操作）

## できたこと

- `gasho-terminal-host`：PTY、画面（`alacritty_terminal` は `blood/native/src/term.rs` を通し、取り出しは `src/terminal_host/screen.blood`）、見る人への配信、キー、終わり方、ソケットのプロトコル、設定ファイル、サブコマンド 5 つ（statusline-relay・worktree-guard-hook・question-hook・prompt-hook・chat-read-hook）
- daemon 側：端末の起動（systemd の scope・macOS）、一覧、再接続、`attach`、シェルの端末、Zellij（`src/terminal_host/terminals.blood`・`attach.blood`、`src/daemon/shells.blood`）

## 通した試験

- Rust の試験 47 件をすべて移した（`tests-terminal.tsv`。`conformance`・`skipped` は 0）
- `sh test.sh`：114 件（土台の分を含む）が通る。`sh test.sh --asan` も 114 件が通る
- `sh build.sh release` が通る
- Blood の daemon 側の試験を Rust 版の端末ホストに向けて流す（`GASHO_TEST_TERMINAL_HOST`）：114 件が通る
- Rust 版の端末ホストの結合試験（viewer・statusline・question・prompt の 12 件）を Blood 版のホストに向けて流す：全部通る
- Rust 版の `attach` と Blood 版の `attach` を、両方のホストと組み合わせて比べた：出力が同じ
- 待っている端末ホストは、スレッド 1 つ、RSS 約 3.1 MB、CPU 0（Rust 版は 5 スレッド、約 2.8 MB）

## 確かめていないこと

- **Rust 版の daemon が Blood 版の端末ホストを起動する道**は、Rust 版の試験では流していない。`cargo test -p gasho-daemon` のビルドが、決まりの `MemoryMax=4G` で OOM になった（3 通り試した）。確かめたのは、Rust 版の `attach` と、ソケットのやりとりの比較と、上の結合試験まで
- macOS：分岐は書いたが、コンパイルもしていない
- `conformance/` は、セッションを持つ daemon 一式が要るので、まだ流していない（Rust 版と並べて比べた）

## unported

1 件。`gasho.daemon.sessions.folder_of`（`src/daemon/sessions.blood`）は「セッションの中心」の持ち物で、入口だけを置いた。これが書かれるまで、Gasho サーバーからのシェルの端末は「セッションが見つかりません。」で断る。

## Rust 版と違う所

- `SessionTerminals` の `screen` は ANSI の画面そのものを返す。`read_screen`（plain と typed への分け）は画面を読む側で書く
- シェルの端末は、主スレッドのループが fd を監視して読む（端末ごとのスレッドは無い）。シェルを起こす所だけスレッド
- 「途中で落ちる試験が端末を残さない」の試験は、panic でなく `fails` で抜ける道を確かめる。Blood は `assert` で落ちると `defer` が走らないので、`assert` で落ちた試験は端末ホストを残す

## 途中で直した不具合

- Blood の文字列の `$$` は `$` 1 文字。systemd-run の確かめに `$$` でなく `$` を渡していた
- 閉じたソケットへの書き込みで SIGPIPE が出て、プロセスが落ちた。Linux では `MSG_NOSIGNAL` で送る

## 次の作業が知るべきこと

- 端末の使い方は `blood/ARCHITECTURE.md` の「端末」
- `folder_of` を書く（セッションの中心）
- 土台に足したもの：`gasho.c.C` の `gn_*`、`gasho.json.is_object`・`remove_key`、`daemon.blood` の Ready を `shells.on_fd` に回す行、`dispatch.blood` の `needs`
