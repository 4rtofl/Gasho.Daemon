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
- `codex-sessions/348`（つなぎ直しの直後の `model/list` と `turn/start` の順）は、`zig-codex.md` に書いた違いのままです
- 突き合わせの全部の場面は、この結合のあとには流していません（後の統合で流します）

## 気をつけること

- 試験が固まったときは `zig build test --test-timeout 60s` で、どの試験かが分かります
- mock の agy を代役にする試験は、`FakeAgy.world.mock` にフォルダーを入れ、`Daemon.startControl` で制御ソケットを開きます
