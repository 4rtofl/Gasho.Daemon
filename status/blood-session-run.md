<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# blood-session-run：セッションの「起動・操作・終わらせる」側

## できたこと

- 起動（trust・resume の確認への答え、初期プロンプト）、入力と待ち行列、モデル・Effort・fast・plan の切り替え、質問と許可への答え、名前の付け直し、削除、worktree の削除と命名、一時フォルダーと添付の掃除
- 画面を読んで決める所（`screen.rs`・`dialogs.rs`・画面からの状態と許可ダイアログとモデル名の読み取り）
- 休眠・起こす・fork・履歴から開く、割り込み、背景タスクの停止、予定した送信、止まったセッションの扱い
- `managed.json` の読み書き、`gasho-daemon session` の client と、制御ソケットの `session.*`・`worktree.*`・`schedule.*`・`daemon.status`
- `ask_copy`、画面の道具（`daemon/screen.rs`）と senju への送信、`session_run`、`starting`
- 主な場所：`blood/src/daemon/sessions_{launch,asleep,stopping,scheduled,stopped,run,managed}*.blood`、`blood/src/sessions/`、`blood/src/control/`、`blood/src/ask_copy/`、`blood/src/screen/`

## 確かめたこと

- blood-repo を取り込んだ後：`sh test.sh` と `sh test.sh --asan` はどちらも 818 件すべて通り
- `sh build.sh release`：通り
- Rust の試験：`status/tests-session-run.tsv` の 416 行（ported 332、unported 84）。`conformance`・`skipped` は 0
- 突き合わせ：セッションに関わる 146 場面を 1 回ずつ流した
  - そのまま通るのは 1。ほかの作業の欄（`claude auth` の呼び出し、`automations`、`plugin.status`、capabilities の `accounts`・`modelCatalog`・`update`・`orchestrationDefaults`・`claudeSubscriptionType`・`agents`・`canReadAntigravityUsage`）を除いて比べると、ほかに 122 が一致
  - 残りの 23 のうち `session-cli/launch-send-list` は、`daemon.status` を足したあとに流し直して、上の欄を除き一致した。**ほかの場面は、この直しのあとに流し直していない**

この表は blood-repo を取り込む前の結果。git・ファイル・worktree の場面（worktrees・skills/17・hub-commands など）は、取り込んだ後に流し直していない。

### 突き合わせの残る 22 場面

| 理由 | 場面 |
| --- | --- |
| アカウント・導入と更新が未移植 | claude-status/38・51、session-cli/account、hooks/50（`hooks print`）、control-requests/fields・valid（`account.*`・`automation.*`・`update`） |
| git・ファイルが未接続 | control/297、worktrees/188・206・255、skills/17（`git_worktree_of` が未接続）、hub-commands/file-write・github-refs・repos、managed/184（folders） |
| オーケストレーション・ほかの agent | hub-commands/session・unknown-session（handoff）、settings-messages（`usage.get`。`ultracode: false` が出ない差は原因を調べていない） |
| 自分の範囲で未解決 | managed/595・tokens/26（`/model` の確認を打つ時機が Rust と違う。毎回出る。モデル一覧が未移植なためか時機かは未確定）、question/114（Rust は先に `undelivered:` の質問を出すが、Blood は出さない。時機と推定、未確認） |

揺れ：typing/534 は全体の実行で 1 回 `/rename` を 2 回打った（単独の 3 回は一致）。

## 時間に依存する試験

`sessions_tests.blood` の「the answer written after the read for an earlier hook is sent 200 ms after its stop」と「the hooks before a write have the transcript read 200 ms after the first and after the last」は、全件を並べて流すと落ちることがある（単独では通る）。

## unported

自分の範囲で残るもの。どれも呼ぶと失敗するか、ログに `unported:` を 1 回出す。

- Codex・ACP・Antigravity・Qwen のセッションの起動・fork・resume・rename・削除・割り込み・待ち行列・休眠
- `home` 以外のアカウントと API 接続（起動・使用量・実行・覗き）、アカウントの CVP の判定
- オーケストレーション（道具の切り替え、`HANDED_ON`、subtask の起動、handoff）、Reaction と `automation_id`
- browsers の rekey と掃除、起動時の `prune_attachments`（Codex の会話を読むまで呼ばない）
- プラグインの作業（`worktree_in_use`・`used_by`・`launch_for_plugin`）と ask-copy

## Rust 版との違い

- `github_repo_of`・`nested_repos`・`worktree_of` は blood-repo の実装（`files/git.blood`）につないだ。git を主ループの上で同期して流す
- ask_copy を止める合図はファイル、同時 8 件は `<_copies>.slot-N` のロック。`std.sys.Fs` のロックは脇の `.名前.lock` を使うので、Rust 版の flock とは互いに見えない
- daemon の終了処理が無いので、`AskCopies.stop_all()` はどこからも呼ばれない
- `daemon.status` の `home` は常に null、`update` は clone からのビルドの文（入れた版の更新が未移植）

## 見直しの深さ

手本の Rust との照らし合わせは、関数名・呼び出し・日本語の文の機械的な照合と、怪しい所の読みで行った。約 1.9 万行を通読はしていない。

## 次の作業が知るべきこと

- 起動や操作は `spawn_flow(mut d, mut l, Flow.X)`。flow 側は `Main.ask(Ask)` と `Tty{screen,screens,viewers,keys,paste,start_terminal,kill,sleep,now}`
- 試験の偽の端末は `blood/src/daemon/sessions_launch_fakes_tests.blood`
- `Event` は `Sink` を含むので linear。捨てる所は `gasho.daemon.drop_event`
- `std.sys.Fs.resolve` は無いパスでも成功するので、有無の確かめには使わない
