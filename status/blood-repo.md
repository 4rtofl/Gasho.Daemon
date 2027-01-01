<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# blood-repo：git・GitHub・ファイル・worktree

## できたこと

- 部品（`blood/src/files/`）：git の状態・差分・グラフ・操作、`gh` の呼び出し、GitHub の Issue と PR の読み取り、worktree を作る・消す、登録したリポジトリ、clone と新しいフォルダー、ファイルの一覧・読み書き・文字コードの判定、画像と動画
- daemon（`blood/src/daemon/files.blood`）：`git.graph`・`dir.get`・`file.get`・`file.write`・`media.get`・`github.refs`・`folder.create`・`repo.*`・`worktree.remove`・`worktree.name` の結果、制御の `worktree.remove`・`worktree.name`、リポジトリの定期の読み直し
- CLI：`gasho-daemon worktree remove`・`worktree name`（`blood/src/cli/worktree.blood`）

## 確かめたこと

- `sh test.sh`：451 件すべて通り
- `sh test.sh --asan`：449 件すべて通り（あとで足した daemon の試験 2 件の前）
- `sh build.sh release`：通り
- Rust の試験：この範囲の 82 件を `status/tests-repo.tsv` に記録した（ported 81、skipped 1）。`status/tests-session-read.tsv` の待ちだった 10 行は ported にした
- 突き合わせ：`git`・`files`・`folders`・`media`・`worktrees`・`hub-commands`・`agent-worktrees` の 38 場面を流した。そのまま通る場面は 0
  - 30 場面で記録と比べた。`claude:probes`・`capabilities`・`plugin.status`・`automations`・`scheduledMessages`（アカウント・プラグイン・起動の担当）を除くと 29 場面が一致した。残る `hub-commands/unknown-session` の差は、ほかの担当の `unported:` の答えだけ
  - 8 場面は、セッションの起動（未移植）で止まった。この中の worktree の場面は、突き合わせでは確かめていない

## 未移植（この範囲）

- `worktree.remove` で、中にあるセッションを終了して外すところ（`launch.rs` の end と remove が未移植）。セッションがあるときは `unported:` を返し、何も消さない
- Codex と ACP のセッションのフォルダーと添付フォルダー（追跡が未移植）
- プラグインへの GitHub の橋渡し：daemon.js の部分（`ctx.github`）は `blood/src/daemon/plugins_node.blood` で移した。wasm の component の部分（daemon の `wasm_plugins`）も `blood/src/daemon/components/` と `plugins_wasm.blood` で移した（component の `sessions.launch` と `sessions.ask` は、launch.rs と ask_copy.rs が未移植なので `unported:` で断る）
- `the_files_the_mock_of_claude_code_sends_are_read_whole_and_no_other` の試験（Claude Code の代役が未移植）

## Rust と違うところ

- `github_of`・`repos_of`・`worktree_of` は、git を主ループの上で同期して流す（Rust は非同期で、60 秒の間は覚えておく）。git が遅いと、ほかの要求が待つ
- `file.get` などは、最初の会話の記録の読みを、Rust の `sent_file` のようには待たない
- `a_large_text_whose_encoding_is_told_does_not_hold_the_rest_up` は、大きなファイルではなく、返事が主ループの外から来ることで確かめた

## 次の作業へ

- 起動の担当：`daemon/files.blood` の `checked` の `// unported:` で、中のセッションを終了してから `.Remove` に進める。そのあと突き合わせの `worktrees`・`agent-worktrees` を流す
