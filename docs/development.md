<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Gasho.Daemon の開発

Gasho の gasho-daemon（Claude Code のセッションを起動し、Gasho サーバーにつなぐマシンごとのプロセス）を、Rust で書くリポジトリです。
全部の機能がそろうまでは、4rtofl/Gasho.Legacy（旧モノレポ）の `apps/daemon` の TypeScript の gasho-daemon が動いています（切り替えの計画は #11）。

入れ方と、TS 版からの切り替えは [install.md](install.md) にあります（`curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh`）。

リリース・署名と公証・常駐と更新の仕組みは [release.md](release.md) にあります。

## 中身

| フォルダー | 中身 |
|---|---|
| `daemon/` | Rust の `gasho-daemon`。TS 版から段階ごとに移している途中（#11）。今は Gasho サーバーへの登録とつなぎ方、セッションの一覧、hooks と status line の報告の受け口（#2）、会話・トークン・ファイル・git・スキル（#3）、セッションの起動・文字の入力・名前の変更・終了・削除、worktree の削除、`gasho-daemon session`・`worktree`・`attach`（#4）、Codex のセッション（#6）、Antigravity のセッション（`agy acp`、#97）と worktree の外への書き込みの hook（`antigravity-hooks`、#129）、休止と再開・フォーク・過去の会話からの再開・モデルの一覧・フォルダーとリポジトリの操作（#5）、プラグインの daemon の部分（#7）、`service`・`doctor`・`hooks` と Gasho からの更新（#8）、install.sh から流す `install`（#25）、GitHub Releases からの更新と `update`（#26）、ブラウザーのターミナルで開くセッションのフォルダーのログインシェル（`shells.rs`、#100）、GitHub の出来事で起動する自動処理と `automation`（#157）、AI を呼ばずに会話の画面を確かめる、エージェントのモック（`GASHO_MOCK_AGENTS=1`、`mock-agent`、#197）、返答の中の図のための MCP のサーバー（`mcp`、#201）、API 接続のアカウントと `account`（#213）、Antigravity のアカウントと画面からの API 接続の登録（#231）、セッションのタブの固定（`pinned-sessions.json`、#238）、時刻を決めて送るメッセージの予約と `session send --at`・`session scheduled`・`session unschedule`（`scheduled-messages.json`、#303）、セッションが質問で止まったとき・ターンを終えたときに起動する自動処理と、CLI から質問に答える `session answer`（#371） |
| `terminal-host/` | `gasho-terminal-host`。セッションの端末、status line の中継（`statusline-relay`）、worktree の hook（`worktree-guard-hook`）、チャットの Read を添付だけに絞る hook（`chat-read-hook`） |
| `protocol/` | Gasho の protocol の Rust の型（`gasho-protocol`）。TypeScript の protocol から作る。4rtofl/Gasho.Hub#2 のあとで Gasho.Hub に移す（`protocol/README.md`） |
| `protogen/` | protocol の JSON Schema から Rust の型を作る道具。`protocol/` と一緒に Gasho.Hub に移す |
| `claude-plugin/` | gasho-daemon が起動するセッションに `--plugin-dir` で読ませるスキル。4rtofl/Gasho.Legacy の `apps/daemon/claude-plugin`（8720bef）の写しに、自動処理を作るスキル（`manage-gasho-automations`）を足したもの |
| `scripts/` | リリースのファイル（tarball・`manifest.json`・`install.sh`）を作る処理（`native.ts`・`pack.ts`、install.sh のひな形 `install.sh`、Mac の gasho-daemon と gasho-terminal-host の署名と公証 `sign.ts`）と確かめる処理（`check-release.ts`・`check-install.sh`・`check-session.sh`・`install.test.ts`・`sign.test.ts`）、更新を確かめる道具（`serve-releases.ts`・`next-release.ts`・`check-update.sh`）、GitHub Releases への公開の処理（`release.ts`） |
| `docs/` | 入れ方（`install.md`）、アカウントの認証情報の守り方（`accounts.md`）、エージェントのモックの有効にし方と見本の会話（`mock-agents.md`）、Codex のセッションを codex-acp で動かす設定（`codex-acp.md`）、ACP のエージェントの中継（`acp-relay.md`）、Qwen Code のセッション（`qwen-code.md`）、wasm のプラグイン（`wasm-plugins.md`）、`gasho-plugin-host`（`plugin-host.md`）、開発（`development.md`、この文書）、リリース（`release.md`） |

`terminal-host/` は、4rtofl/Gasho.Legacy の `apps/daemon/terminal-host` から履歴ごと移したものです。Rust 版に切り替えるまでは、配っている gasho-daemon は Gasho.Legacy の側をビルドして使います。Gasho.Legacy の側を直したときは、ここにも同じ直しを入れます。

## 確かめ方

Rust の版は `rust-toolchain.toml` で決めています。CI は、次の 3 つを Linux（x64）と Mac（arm64）で流します（fmt は Linux だけ）。PR を出す前に手元で流すものは [CONTRIBUTING.md](../CONTRIBUTING.md) にあります。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

CI の test は `-- --test-threads=16` を付けて、ランナーのコアの数より多くを同時に流します。試験の多くは計算ではなく待つ（偽の Claude Code の返事や時間切れ）ので、コアの数のままだと待つ時間が積み重なります。

protocol の型（`protocol/src/generated.rs`）は、CI の `protocol` の job が、`protocol/generate.sh` で作り直したものと同じかを確かめます（Node.js が要ります）。

スクリプトのテスト（install.sh と、リリースが install.sh に版と SHA-256 を書き込む処理、更新を確かめる道具）は Node.js 24 で流します。

```sh
node --test scripts/*.test.ts
```

## hook の受け口（4rtofl/Gasho.Epic#1425）

Claude Code の hook と status line の報告は、state のフォルダーの Unix socket `hooks-<番号>.sock`（番号は `GASHO_HOOK_PORT`、既定は 7741）で受けます。フォルダーは 0700、socket は 0600 で、持ち主だけが使えます。中を流れるのは、これまでと同じ HTTP です（`hooks.rs`）。

- `hooks relay <url>`（`~/.claude/settings.json` の hook）は、URL の番号から socket を決めてつなぐ。Gasho が始めたセッションでは、環境変数 `GASHO_HOOK_SOCKET` の socket につなぐ。設定の書き方は変わらないので、`hooks install` のやり直しは要らない
- 前の形の HTTP の hook（`"type": "http"`）は `127.0.0.1` の番号に送るので、質問のほかは届かない。gasho-daemon は、起動して socket を開いたあと、`~/.claude/settings.json`（`GASHO_CLAUDE_DIR`）に自分の番号の HTTP の hook があれば、`hooks install` と同じ形に置き換え、置き換える前の写し（`settings.json.gasho-backup-<時刻>`）のパスをログに出す（`hooks.rs` の `replace_http_hooks`、4rtofl/Gasho.Epic#1555）。無ければ何も書かない。読めない・書けないときも起動は続け、わけをログに出す。`hooks install --settings` で入れた別のファイルは置き換えないので、`hooks install --settings <ファイル>` をやり直す
- `question-hook`・`statusline-relay` も同じ socket につなぐ。`question-hook` は、送った質問への答えだけを Claude Code に渡す
- socket につながらないときは、何も出力せずに終わる。`127.0.0.1` の番号には送らない
- `127.0.0.1` の番号では、前の版の gasho-daemon で始めたセッションの質問と status line だけを受ける。ほかのプログラムがその番号を使っていても gasho-daemon は起動し、ログと `doctor` に出す
- socket のパスは 103 バイトまで。それより長いところには作れず、ログと `doctor` に出す

## Antigravity の hook（#129）

`agy` は、作業のフォルダーの外へのファイルの書き込みに確認を出しますが、`/tmp` だけは確認なしで通します（`agy` 1.5.25・1.5.26）。そこで Gasho は、`agy` の全体の hook のファイル `~/.gemini/config/hooks.json`（`GASHO_AGY_HOOKS_FILE`）に `gasho` の項目を入れ、`write_file`・`edit_file` の PreToolUse で `gasho-daemon antigravity-hook` を動かします（`agy_hooks.rs`）。

- 判定：書き込むファイル（`toolCall.args.Path`。相対なら `cwd` から、リンクは実体）が `workspacePaths`（空なら `cwd`）のどれの下にもなければ `force_ask` を返し、Gasho の画面に確認を出す。中なら `allow`（`agy` の決まりに任せる）
- Gasho の外の `agy`：Gasho が起動する `agy acp` にだけ `GASHO_AGY_SESSION=1` を付ける（hook はこれを受け継ぐ）。付いていなければ、いつも `allow` を返すので、動きは変わらない
- `agy` は、hook が失敗すると（終了コードが 0 でない、JSON でない、時間切れ、コマンドが無い）書き込みを通す。そのため hook は daemon につながず、何を読んでも Gasho のセッションなら答えを出して 0 で終わる。gasho-daemon を消したり、`antigravity-hook` の無い版に戻したりすると、コマンドが失敗して前の動き（`/tmp` は確認なし）に戻るだけ
- 入れ方：daemon が Antigravity のセッションを起動するとき、項目が無ければ入れ（元のファイルは `hooks.json.bak`）、その起動の `warning` で一度知らせる。ほかの名前の項目は変えない
- 外し方：`gasho-daemon antigravity-hooks uninstall`。state のフォルダーに `antigravity-hooks-off` を置き、daemon は入れ直さない（起動のたびに `warning` で知らせる）。`agy` の `/hooks` で切った項目（`"enabled": false`）も上書きしない。`antigravity-hooks install` で、どちらも入れ直す。`antigravity-hooks print` で中身を見られ、`doctor` が状態を示す

## GitHub の出来事で起動する自動処理（#157）

1 分おきに `gh api graphql` で見張るリポジトリを読み、条件に合うレビュー・CI の終了・コメントと、過ぎた時刻ごとに、セッションを起動して文を送ります（`automations.rs`・`daemon/automations.rs`）。protocol と動きの決まりは 4rtofl/Gasho.Hub の `docs/automations.md` にあります。

- 置き場：state のフォルダーの `automations.json`（定義）・`automation-runs.json`（記録。新しい 500 件）・`automation-events.json`（処理した出来事と、リポジトリごとに読んだ時刻）。出来事は、起動する前に処理済みとして書くので、途中で daemon が止まっても 2 度は起動しない
- 起動：`session.launch` と同じ（Gasho サーバーの既定の effort とモデル）で、フォルダーの信頼の確認には答えない。PR のブランチが、知らない `.claude` の設定や hook を持ち込むことがあるため。`chrome` の付いた自動処理（`--chrome`）は、Claude in Chrome つきで起動する
- 送る文（4rtofl/Gasho.Epic#1424）：いつもエージェントへの文として送る。「!」で始まる文も、シェルのコマンドとしては動かさない（`InputFrom::Automation`）。`{title}`・`{branch}` などの値が文の頭に来るときは、値の頭の記号と空白を除く（前の値が空で、続きが頭に来るときも同じ。Gasho.Plugins の `github-review` のテンプレートと同じ決まり）。`/スキル名 {number}` のように固定の文で始まる文は、そのまま送る
- 作り方：`gasho-daemon automation add|edit|list|pause|resume|remove|runs`（control の `automation.*`）。会話からは `claude-plugin` のスキル `manage-gasho-automations` が使う
- レビューの依頼（`reviewRequest`、4rtofl/Gasho.Epic#730）：PR の timeline の `ReviewRequestedEvent` を読み、人への依頼ごとに 1 度起動する（頼み直しは別の出来事）。`--reviewer @me` は、見回りのたびに `gh` のログイン（`viewer`）と比べる。依頼は、`reviewRequest` の自動処理があるときだけ読む

## 返答の中の図の MCP のサーバー（#201）

Gasho が起動するセッション（4rtofl/Gasho.Epic#647）に、Gasho の MCP のサーバー `gasho-daemon mcp`（stdio）をつなぎ、決まりの文に段落（`visuals.rs` の `RULE_TEXT`）を足します。エージェントは、返答の文中に `gasho-ui` のコードブロック（中身は JSON）を置き、Gasho の画面がそれを図にします。

- 道具：`visual_guide`（部品の一覧と、見せるもの・使う場面・使わない場面・形、共通の形、上限、決まり。引数 `about` に部品の名前か見せたいもの）と `visual_check`（引数 `block` のブロックの誤りと警告を場所つきで返し、誤りが無ければ整えたブロックを返す。` ```gasho-ui ` のフェンスごと渡してもよい）
- `visual_check` の判定と場所は、試作の `check.ts` の見本（`daemon/tests/fixtures/visuals/check.json`）と揃える。Gasho.Web の形の検査も同じ見本に揃える
- つなぎ方：Claude Code は `--mcp-config=`（`gasho` のサーバー）と `--allowedTools=`（2 つの道具）。Just Chat は `--strict-mcp-config` のまま `gasho` だけを足す。Codex は thread の `config` の `mcp_servers.gasho`（点を含む鍵なので、利用者のサーバーは残る）。Antigravity は `session/new` の `mcpServers`
- サーバーは、更新で消えない gasho-daemon（install.sh で入れた版なら `current/gasho-daemon`、clone から作ったものはそれ自身）で動かす
- 渡す道具は、セッションを起動するときに決まる。動いているセッションは、起動したときのまま。Codex の thread と Antigravity の会話は、渡した道具を記録に持ち（`visuals`・`steps`）、読み直すとき（休止からの再開、daemon の再起動、Codex の複製）にも同じサーバーを渡す
- 渡す道具は `--tools` で絞る（`gasho-daemon mcp --tools visuals,steps`）。`visuals` は `visual_guide`・`visual_check`、`steps` は下の `set_steps`。`--tools` の無い `gasho-daemon mcp`（この前に起動したセッション）は、`visuals` だけを出す
- 返答の中の表（4rtofl/Gasho.Epic#851）：起動を頼んだ側が求めたセッションだけに渡す（4rtofl/Gasho.Daemon#343）。画面からの `session.launch` の `tables: true`（表を出せる Gasho Canary と Gasho.Web が送る）、`gasho-daemon session launch --tables`、表を持つセッションの中からの `gasho-daemon session launch` のどれか。capabilities に `canLaunchTables: true` を言い、画面はそれを言う gasho-daemon にだけ `tables` を送る（前の gasho-daemon は、知らない欄の付いた `session.launch` を断るため）。渡したセッションには `--tools` に `table` を足し、`visual_guide` に `data-table` の項目と表の上限（列 8 つ・行 500・セル 2000）を出し、`visual_check` が `data-table` を通し、決まりの文に「表は Markdown の表でなく data-table で書く」段落（`visuals.rs` の `TABLE_RULE_TEXT`）を足す。渡さないセッションには、どれも出さず、`visual_check` は `data-table` を無い部品として返す。渡したかどうかはセッションの記録に持ち（Claude Code は `managed.json` の `tables`、Codex と Antigravity は会話の記録の `tables`）、休止からの再開・開き直し・フォークでも同じにする。自動処理（Reaction）が起動するセッションには渡さない

## 作業の工程の道具 set_steps（#211）

Gasho が起動するセッション（4rtofl/Gasho.Epic#702）に、同じ MCP のサーバーを道具 `set_steps` つきでつなぎ、決まりの文に段落（`steps.rs` の `RULE_TEXT`）を足します。図の道具と段落も一緒です。サーバーを渡すのは、それを動かす gasho-daemon のプログラムが分かるとき。Claude Code（Just Chat を含む）・Codex（チャットを含む）・Antigravity（チャットを除く）の渡し方は、上の図と同じです。

- 入力：`{ "steps": [{ "title": 文字列, "status": "pending" | "in_progress" | "completed" }] }`。毎回、工程の一覧をまるごと受ける
- 断るもの（道具の誤り、`isError`）：`steps` が配列でない・空、`title` が空か無い、知らない `status`、`in_progress` が 2 つ以上。理由を、項目の場所（`steps[1].status` など）つきで返す
- 状態は持たない。画面（Gasho.Web）は、会話の記録にある `set_steps` の呼び出しの入力から工程を組み立てる。記録での名前は、Claude Code と Codex が `mcp__gasho__set_steps`（Codex は `mcpToolCall` を gasho-daemon がこの名前にする）、Antigravity は agy が付ける名前のまま（本物では確かめていない。モックは `mcp_gasho_set_steps`）
- Claude Code に `CLAUDE_CODE_ENABLE_TODO_TOOLS` は付けない（Claude Code の TaskCreate と 2 重にしない）

## Claude Code の会話の記録での Stop の hook の止め（4rtofl/Gasho.Epic#469）

Stop の hook が Claude のターンの終わりを止め、Claude が続けた所（止められた所）を、gasho-daemon は、Claude Code の会話の記録（`projects/<フォルダー>/<セッションの id>.jsonl`）の 1 行の本文の頭の文で見分けます（`daemon/src/transcript.rs` の `parse_record`）。Claude Code が決まりとして示した形ではなく、Claude Code 2.1.341 の記録から読み取った前提です（4rtofl/Gasho.Daemon#180）。

- 見分ける行：`type` が `user`、`isMeta` が true、`isSidechain` が true でない行のうち、本文（`message.content`。文字列か、text のブロックをつないだもの）が `Stop hook feedback:` で始まるもの。hook の言ったことを Claude に渡す行で、Claude Code は止めるたびに 1 行書く
- この行で見分ける理由：hook が `decision: "block"` で止めても、exit 2 で止めても書かれるため。`hook_blocking_error` の attachment の行は、`decision: "block"` のときしか書かれず、PreToolUse など、ほかの hook が止めたときにも書かれる
- 送るもの：その行を、`role: "system"`・`blocks: []`・`stopBlocked: true` の記録にして送る（hook の文は送らない）。画面のめくる形のページ（Gasho.Hub の `docs/session-paging.md`）は、これより前の Claude の最後の文を、止められる前の回答として全文で出す。ほかの isMeta の行と、サブエージェントの会話の中の止めは、記録にしない

Claude Code の版が上がってこの文が変わると、次のようになります。気づけるよう、何を見ればよいかを書いておきます。

- 症状：gasho-daemon は止められた所を見分けず、`stopBlocked` の記録を送らない。誤りもログも出ない。画面では、止められたやりとりで、止められる前の回答が全文で出ず、「途中の発言を見る」の中に入り、止められたあとの最後の回答だけが出る（Gasho.Web の `apps/web/src/lib/turns.ts` の `pageParts`）
- 試験：`daemon/src/transcript.rs` の `where_a_stop_hook_kept_claude_going_is_an_entry_with_no_blocks_and_other_hooks_blocks_are_not`。2 通りの止め方の並びを読ませ、止められた所ごとに記録が 1 つ出ることと、PreToolUse の止めと sidechain の行からは出ないことを確かめる。記録の行は試験の中に手で書いた 2.1.341 の形なので、Claude Code の文が変わっても、この試験は落ちない。文が変わったら、この試験の行と `parse_record` の判定を一緒に直す
- 確かめ方：Stop の hook で止めたセッションの記録で、次の数が止めた回数と同じかを見る。0 なら、文が変わっている。そのときは、同じ記録の isMeta の user の行を読み、hook の文を渡している行の頭を確かめる

```sh
grep -h '"isMeta":true' ~/.claude/projects/<フォルダー>/<セッションの id>.jsonl | grep -c '"Stop hook feedback:'
```
