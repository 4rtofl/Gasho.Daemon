<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# zig-agents（zig/src/agents/）と、結合の仕上げ

## 移したもの

- Antigravity・Qwen Code のセッション（ACP・hook・使用量・モデル・許可と質問・画像・再開・Plan・ゴール）、
  `antigravity-hooks`・`antigravity-hook`、`mock-agent` の全部の代役
- 設定 codex-acp を on にしたときの道（`agents.State.codex_acp`、アカウントの読み取りとログイン）
- `system` との結合：オーケストレーション（候補・モデルの読み取り・任せる・まとめる・引き継ぎ・利用枠・断る判定）、
  アカウント（home 以外での起動、一覧の読み直し、`canPickAntigravityAccount`・`canReadAntigravityUsage`、ログアウトの移し替え）、
  更新前に待つ入力の数
- 使っていない worktree の削除とプラグインの起動（`plugins/`）、mock の claude の `gasho-daemon automation`

## 試験

- `status/tests-agents.tsv`（206 件、全部 ported）、`status/tests-agents-mock.tsv`（108 件）、`status/tests-codex-acp.tsv`（62 件）
- `status/tests-*.tsv` に `unported` の行は残っていません

## unported

`grep -rn unported zig/src` は 0 件です。

## 移す途中で見つけて直した不具合

- 引き継ぎで前のセッションを止めるとき、Codex と ACP のセッションは状態が引けず、作業中のまま止まったとみなしていました
  （`session/stopping.zig`）
- Antigravity の使用量の控えを終了時に解放していませんでした（`agents/area.zig`）
- `host:port` の形（scheme の無い）プロキシを無視していました（`base/http.zig`）

## Rust 版との違い

- `register --server` の URL の読み取りに失敗したときの文は、知らない scheme の他は `http: invalid format` にまとめています
  （`http://[::1` は、Rust 版は `http: invalid authority`）
- macOS はコンパイルまでです。本物の Antigravity・Qwen Code・Codex は動かしていません

## 突き合わせと試験（最後に流した結果）

- `zig build test`：2343 件中 2223 件が通り、120 件は skip、失敗と漏れの報告はありません
- `--release=safe`、`check -Dtarget=aarch64-macos`：成功
- 突き合わせの全 331 場面（Zig の daemon ＋ Rust の代役）：326 件が 1 回目で、5 件（`browser/input`、`codex-sessions/222`、
  `codex-sessions/312`、`managed/595`、`tokens/26`）が流し直しで通り、不合格は 0 件

## 突き合わせで直した差

- `/model` の一覧から読んだモデル名が、`capabilities` に出ていませんでした（起動時の models.json のままだった）
- モデル名を読みに行くとき、API 接続のセッションを除いていませんでした
- 保留していた hook を判断なしで離す返事が、きっかけの hook の返事より先に届くことがありました。離される側は 5 ms 待ってから
  書きます（`core/hooks.zig`）
- `codex-sessions/348`：つなぎ直しで溜まっていた入力は、接続直後の読み込みを積んだあとに送ります（`Rpc.reads_queued`）

## unported の残りと持ち主

ありません（`grep -rn unported zig/src` は 0 件、`status/tests-*.tsv` の `unported` の行も 0 件。表の合計は ported 2268・
skipped 70・conformance 2）。

## 気をつけること

- 試験が固まったときは `zig build test --test-timeout 60s` で、どの試験かが分かります
- mock の agy を代役にする試験は、`FakeAgy.world.mock` にフォルダーを入れ、`Daemon.startControl` で制御ソケットを開きます
