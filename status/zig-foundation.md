<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# zig-foundation（Zig 版の土台）

## したこと

- 技術の試行（`zig-spike.md`）。依存は、接着層 `zig/shim/`（Rust 版と同じクレートを版で固定）と `zig/vendor/cacert.pem` だけです
- ビルド：`gasho-daemon`・`gasho-terminal-host`・`gasho-plugin-host`、開発用と release（x86-64-v3）
- プロトコルの型を作る道具（`protogen.zig`）と生成物（334 型）、読み方の決まりと `protocol/tests` の移植
- 下回り（JSON・util・js・env_file・fs・proc・task・http・WebSocket・ログ・エラー）、`config`・`settings`・`machine`
- Hub への接続、制御ソケットと `session`・`worktree` の CLI、hooks の受け口と `hooks relay`/`print`/`install`
- daemon 本体、全部の `type` を作業に割り振る差し込み口（`<area>/area.zig`）、コマンドの振り分けと usage
- `zig/README.md`、`zig/ARCHITECTURE.md`

## 確かめたこと

- `zig build test`：163/163。移した Rust の試験は 129 件（`tests-zig-foundation.tsv`、skipped なし）
- `zig build`、`--release=safe`、`check -Dtarget=aarch64-macos`、`protogen`（生成物に差は出ない）
- 偽の Gasho サーバーで Rust 版と並べて比べた：登録の要求、`hello`、ping への pong、再接続、4001 での終了とログ、
  hooks の応答（415・404）、`session`・`worktree`・`setting`・`version`・`hooks print` などの出力、2 つ目の daemon の拒否が一致
- 開発用のビルドで、SIGTERM と 4001 の両方の終了で、メモリの漏れの報告なし
- 突き合わせの試験（`exp/rewrite-conformance`）は push されていなかったので、流していません

## 未移植

`@panic("unported: …")` は 18 か所です（`grep -rn '@panic("unported' zig/src`）。

- 各作業の `area.zig`：Hub からの要求と制御ソケットの op（session・repo・system・visual・plugins）
- `main.zig`：`antigravity-hooks`・`antigravity-hook`・`mock-agent` など（残りは `grep -rn unported zig/src`。
  `install`・`doctor`・`service`・`automation`・`account`・`update` は `zig-system.md`）
- `terminal_host.zig`・`plugin_host.zig` の中身
- `core/control.zig` の screen の parse_call、`base/http.zig` の https/socks のプロキシ

panic せず、ログに `unported:` を出すもの：`plugins` の一覧、`sessions.get`、セッションの hook。

panic も出さず、足りないもの：

- `capabilities` は、移したもの（Claude Code と Codex の状態・版、モデル、`canFollowHub`、`canLaunch: false`）だけ
- `welcome` の後の `sessions`・`automations`・`repos`・`token.days`・`plugin.status` などは送らない
- 古い版の HTTP の hooks の置き換え、`register` の後のサービスの起動、入れた版の `current` を指す道筋（`system`）
- 起動時の更新の試し（trial）と `claude_tmp` などの掃除（`system`・`session`）

## Rust 版との違い

- 開発用と release のどちらも、試行で決めた標準の `std.Io.Threaded`（仕事 1 つにスレッド 1 つ）で動きます
- ログの行の順が、起動のときに少し違うことがあります（仕事の並びが違う）
- serde と違う小さな点：重複したキーは後の値を採る。union を配列の形から読まない。読み失敗の文に
  `at line N column M` が付かない
- `register` で応答の本文が読めないとき、文が `fetch failed: …` になる
- `base/task.zig` の `withTimeout` は、成功と同時に外から取り消されると結果を捨てる（停止の瞬間の接続が 1 つ解放されずに
  残る可能性。再現はしていません）

## 続きのセッションへ

- まず `zig/ARCHITECTURE.md` を読んでください。特に、panic は daemon 全体を止めること、`zig build` は呼ばれていない関数を
  解析しないこと
- `codex`・`agents` は、自分のセッション宛ての `session.*` を `onHubMessage` で先に受けます（`agents` は今は常に false）
- `detectClaude`・`detectCodex` はアカウントの環境を渡していません（既定のログインだけ）。`system` が直します
- 各ファイルに仮で置いた他の作業の小さな関数があります（`config.zig` の `agy_hooks::default_file` など、`machine.zig` の
  `plan_display_name` など、`hooks.zig` の `command_of` など）。移したら差し替えてください
- `base/proc.zig` と `base/util.zig` の `run` は子プロセスの扱いが重なっています
