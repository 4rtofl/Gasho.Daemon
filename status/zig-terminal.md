<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# zig-terminal（端末）

## したこと

- `gasho-terminal-host`：PTY、画面（接着層に `gs_term_info`・`gs_term_line`・`gs_term_zerowidth` を足し、文字・色・カーソル・印の取り出しは `screen.zig`）、見る人への配信、キー、終わり方、ソケットのプロトコル、設定ファイル、サブコマンド 5 つ
- daemon 側：`session/terminal.zig`（起動と systemd の scope、一覧、再接続、要求、Zellij）、`shells.zig`、`attach.zig`、`gasho-daemon attach`、Hub の `terminal.*`
- `visual/screen_read.zig`：`screen.rs` の `Screen` と `read_screen`。端末が要る分だけです。`visual` の作業は、これを使うか移してください

## 確かめたこと

- `zig build test`：全部通る。移した Rust の試験は 47 件（`tests-terminal.tsv`、skipped なし）
- `zig build`、`--release=safe`、`check -Dtarget=aarch64-macos`
- Zig の端末の試験を Rust の端末ホストで流して全部通る（`GASHO_TEST_HOST`）
- Rust の `viewer`・`statusline_relay`・`prompt_hook`・`question_hook` の試験（12 件）を Zig の端末ホストで流して通る
- `attach` を Rust の daemon と Zig のホスト、Zig の daemon と Rust のホスト、Zig 同士で動かして同じ結果（一覧・画面・入力・Ctrl+]・終了）
- 待っている release のホスト：RSS 3.9 MB、スレッド 5、5 秒間の CPU 0 tick
- `conformance/` はまだ無いので流していません
- Rust の daemon の単体試験は、ビルドが 50 分で終わらなかったので、混ぜた確かめには使っていません
- macOS はコンパイルの確かめだけです

## 未移植

- `session/area.zig` の `sessionCwd`（`plugin_session` と `first_refresh`）：セッションの中心の作業の分です。`@panic("unported: …")` なので、今は `terminal.open` が来ると daemon が止まります。移す人はここを差し替えてください
- ほかの `unported`（セッションの Hub の要求と op）はこの作業の範囲外です

## Rust 版との違い

- `native_host` は、この実行ファイルの実パスの隣を指します。`install::this_release_program`（サービスの写しから版のフォルダーを指す）は `system` の作業の分で、移したら `session/area.zig` と `attach.zig` で使ってください
- ホストのソケットは `std.Io` でなく libc で、接続の時間の上限は `SO_SNDTIMEO` です
- シェルの端末は、接続ごとのスレッドで待ちます（Rust は tokio のタスク）

## 次の人へ

- セッションの中心は、`SessionTerminals` を作って `SessionTerminal` として使ってください（`terminals/` は `terminalsDir(state_dir)`）。`useZellij` で 0.10 以前の Zellij のセッションを知らせます
- `write_private`・`replace_private` は `base/fs.zig` にあります
