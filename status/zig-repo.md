<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# zig-repo（git・GitHub・ファイル）

## できたこと

`zig/src/repo/` に、手本の Rust（`git.rs`・`git_graph.rs`・`github.rs`・`github_refs.rs`・`worktrees.rs`・`repos.rs`・`folders.rs`・`files.rs`・`media.rs`）と、`daemon.rs`・`daemon/reads.rs`・`asleep.rs`・`launch.rs` のうちこれらに関わる所を移した。

- Hub の要求: `git.graph.get`・`dir.get`・`file.get`・`media.get`・`file.write`・`github.refs`・`folder.create`・`repo.clone`・`repo.cloneable`・`repo.register`・`repo.unregister`・`worktree.remove`
- 制御ソケット: `worktree.remove`
- 起動と定期: セッションを始められるフォルダー（5 分）、登録したリポジトリ（10 秒。前の読みが終わっていなければ飛ばす。5 分ごとに git で読み直す）
- 土台の直し: `zig/shim/src/lib.rs` に `gs_char_lower`・`gs_char_flags` を足した

## 確かめ

- `zig build test`: 287 件すべて成功（`repo.` は 78 件）。メモリの漏れは testing.allocator で検出し、なし
- `zig build --release=safe` と `zig build check -Dtarget=aarch64-macos`: 成功
- 突き合わせ: `folders` の 4 場面。`command.result` と `repos` は記録と同じ。場面は不合格（下の「違う所」と、ほかの作業の未移植の分）。`files`・`media`・`git`・`worktrees` の場面はセッションが要るので、まだ流せない
- Rust の試験: `status/tests-repo.tsv`（ported 71、skipped 2）

## unported と違う所

セッションの側の関数は、`repo/sessions.zig` の `Sessions`（関数の表）を通して使う。`session.init` が `d.repo.sessions` に入れる（`repo.init` は上書きしない）。入るまでは次のとおり。

- `git.graph.get`・`dir.get`・`file.get`・`media.get`・`file.write`・`worktree.remove` は `@panic("unported: …")`（3 か所）
- セッションのフォルダーは、始められるフォルダーに入らない（`unported:` をログに出す。起動は止めない）
- `canRemoveWorktree` は名乗らない

## 次の作業が知るべきこと

- セッション: `Sessions` の各関数を実装する。`folder_of` は初回の refresh を待つ。`forget_name` は待たずに `worktree.name` を送る
- セッション: フォルダーの GitHub・中のリポジトリ・worktree は `Service.githubOf`・`Service.reposOf`・`git.worktreeOf`。サブタスクの worktree は `worktrees.addWorktree`・`carryUncommitted`・`changesSince`
- プラグイン: gh の中継は `d.repo.service.?.github`、limit の読み方は `github.askLimit`。使っていない worktree を消すのは `remove.removeWorktreeIf`（`unused_ms` を渡す）
- プラグイン: フォルダーの一覧が変わったことを `plugins.folders_changed` に伝える呼び出しは、まだない（`Service.refreshFolders` の `changed` は capabilities を送り直すだけ）
