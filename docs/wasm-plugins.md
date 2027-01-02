<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# wasm のプラグイン（plugin API 2）

gasho-daemon は、plugin API 2 のプラグインの daemon の部分を、WebAssembly の component として wasmtime で動かします（4rtofl/Gasho.Epic#1175）。`gasho-plugin.json` に `wasm` があり、その `wasm.api` を受けられる（major が同じで、minor がこの gasho-daemon の `2.3` 以下）プラグインは、component の `daemon` を動かします。受けられないプラグインと、daemon の component が無いプラグイン（plugin API 1 の daemon.js だけのもの）は動かさず、`plugin.status` で `failed` とそのわけを知らせ、呼び出しにも同じわけの誤りをすぐ返します（4rtofl/Gasho.Daemon#489）。`GASHO_PLUGINS=none` のときは、何も動かしません。

2.3 で増えたのは、`contributes` に書けるもの（`sessionPanelGroups` と、`sessionPanel` の `group`。セッション画面のヘッダーのボタンのまとまり。4rtofl/Gasho.Epic#1995）だけです。gasho-daemon は `contributes` を読みません。WIT は 2.2.0 のままで、2.3 のプラグインの component も 2.2 の WIT で作ります。下で「2.2 の component」と書いたものは、2.3 のプラグインの component にも当てはまります。

## 受け取りと確かめ

- Gasho サーバーは、`plugins` の `DaemonPluginEntry.wasm.components` で、component を SHA-256 で名指します
- gasho-daemon は、手元に無い component を `GET <origin>/plugins/<id>/components/<sha256>` で受け取ります（`Authorization: Bearer <machineId>.<token>`）。64 MiB まで
- SHA-256 が合わない component は動かしません。plugin.status は `failed` で、理由（「component の SHA-256 が合いません。」）を付けます
- 受け取った component は `<plugin のキャッシュ>/_components/<sha256>.wasm` に、compile したコードは `_components/compiled/<wasmtime の版と設定>/<sha256>.cwasm` に置きます。同じ SHA-256 は、2 回目から compile しません。初めてのものは 1 つずつ、待っているうちの小さいものから compile します（compile 済みのものは待ちません）。待つあいだに外したものや、別のバージョンに替わったものは、compile しません
- 前の gasho-daemon が daemon.js を置いた `<plugin のキャッシュ>/<プラグインの ID>/<16 桁の版>/` は、起動したときに消します（`plugins.rs` の `remove_old_code`）。その形でないものと、リンクの先には触りません
- 動いているプラグインの component・権限（`permissions`）・コマンド（`wasm.commands`）・`sessionStop` のどれかが変わると、新しい part を用意して、前の part と入れ替えます（下の「用意と入れ替え」）。component が同じときは、受け取り直しも compile もしません。設定と shared の値だけが変わったときは、起動し直さずに part に渡します（`changed`）

## 用意と入れ替え

用意しているあいだに来たものは待たせ、更新のあいだも前の part が答えます（4rtofl/Gasho.Daemon#467）。

- 用意は、component の受け取り・compile・`init` です。動いている part が無いあいだに来たもの（メソッドの呼び出し、view の `render`・`handle`・閉じる知らせ、`contributions`）は、来た順に持っておき、用意が済んだら渡します。待つ時間も、呼び出しに決められた時間に入ります。先に時間が切れたら「working server から応答がありません。」の誤りにし、そのあと用意が済んでも part には渡しません
- 用意に失敗したら、待っていたものを、失敗したわけの誤りにします。セッションが止まったときの `session-stopped` は、用意中の part を待ちません
- バージョンが替わるときは、新しい part の用意が済むまで、前の part が答えます。済んだら、新しい呼び出しは新しい part が受けます。前の part には `stop` を送り（5 秒まで）、受けていた呼び出しが終わるまで動かします（130 秒まで）。`init` が答えてから前の part の `run` が終わるまでのあいだは、2 つの part が同じ data-dir を開いています
- 前の part が持っていた view は、新しい part にはありません。`plugin.status` の `sha256` が変わると、Gasho サーバーが画面に描き直しを頼みます。component が同じで権限などだけが変わったときは `plugin.status` が変わらないので、gasho-daemon が view ごとに `plugin.view.invalidate` を送ります
- 新しい part の用意に失敗したら、前の part が答え続けます。`plugin.status` は `failed` とそのわけで、`sha256` は動いている part のものです。前のバージョンに戻すと `running` に戻ります
- プラグインを止める・外すと、待っているものをすぐ誤りにし、用意もやめます。受けていた呼び出しは、入れ替えのときと同じく終わるまで動かします。gasho-daemon が終わるときは、`stop` を待つだけで、呼び出しは待ちません

## 囲いと限り

- ファイル：プラグインの data-dir（`~/.local/share/gasho/plugin-data/<プラグインの ID>`）だけを、host と同じパスで開けます
- 環境変数・引数なし、ネットワークなし（アドレスも名前の引きも断る）。stdout と stderr は gasho-daemon の標準出力に、プラグインの id を付けて書きます。`host.log` も同じです。[実行ログ](logs.md)のファイルには残しません
- プラグインの中のエラー（wasm の trap。Rust の panic もこれになる）で落ちたら、`plugin.status` の `error`・メソッドの答え・画面には、1 行の「プラグインの中でエラーが起きたので、止まりました（wasm trap: …）。」を出す。落ちた所（関数の番号の並び）まで入った全文は、ログにだけ書く。始めるときに落ちた場合も同じ
- メモリーは、プラグインが持つ linear memory をすべて足して 512 MB まで。超えると、そのプラグインだけが `failed`（「メモリーを 512MB より多く使おうとしたので止めました。」）になり、ほかは動き続けます
  - 数えるのは、memory を作るときの大きさと、伸ばすときに増える分です。伸ばすのに失敗したとき（memory が自分で決めた最大を超える、OS がメモリーをくれない）は数えません
  - memory の数は 8 つまでです。超える component は始まりません
  - table は、すべて足して 1,048,576 要素まで。超える `table.grow` は失敗し（-1）、超える大きさで始まる component は始まりません
- 1 回の呼び出しで host に渡せる大きさ（hub part は [plugin-host.md](plugin-host.md) の「限り」。2 つめの 64 MB は同じ）：
  - `github`・`process`・`sessions`・`worktrees`・`shared`・`hub` の関数の引数は、合わせて 4 MB まで（`process.run` の `stdin` を含む）。超えると、何もせずに「渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。」の誤りを返し、プラグインは動き続けます。`child.write-stdin` の stream とファイルの読み書きは、呼び出し 1 回の大きさではないので、入りません
  - どの import の引数も、どの export の答えも、64 MB まで（wasmtime が host に写す大きさ）。超えると、そのプラグインだけが `failed`（「渡す値か答えが大きすぎます。1 回の呼び出しで 64MB までなので、プラグインを止めました。」）になります
- gasho-daemon が Gasho サーバーに送るメッセージは、JSON にして 16 MB より 64 KB 少ない大きさまで（Gasho サーバーは、16 MB を超えるメッセージを受けると接続を閉じる）。プラグインでないメッセージにも効きます
  - 答え（`plugin.response`・`plugin.view.tree`・`plugin.view.result`・`command.result` など）が超えると、同じ `requestId` の「答えが大きすぎます（JSON にして 15MB まで）。」の誤りを代わりに送ります
  - 答えでないものが超えると、送らずに捨て、種類と大きさだけをログに書きます
- プラグインが動かないわけ（`plugin.status` の `error` と、ログの同じ文）は、プラグインごとに 2000 文字まで。超えた分は切ります（1 つの長い誤りで、全プラグインの状態を 1 つで送る `plugin.status` が上の大きさを超えないため）
- コードが host に戻らずに続けて動けるのは、その時の呼び出しの時間まで（render・contributions は 5 秒、handle は 60 秒、メソッドは `timeoutSeconds`。最低 5 秒）。超えると epoch で止め、「時間がかかりすぎたので止めました。」の誤りで返します。Gasho サーバーへの答えは、render・contributions は 10 秒、event は 61 秒まで待ち、それまでに part が答えなければ誤りで返します
- trap した（限りを超えた、プラグインの不具合）プラグインは、1 秒から 60 秒まで間を空けて起動し直します。10 分間に 5 回止まると、変わるまで起動しません

## 権限

`gasho-plugin.json` の `permissions` と `wasm.permissions` に書いたものです。権限が足りない呼び出しは、足りない権限の名前を言う誤りを返します（「このプラグインには、GitHub を読む権限（github.read）がありません。」）。

| 権限 | 要る呼び出し |
| --- | --- |
| `github.read` | `github.read`・`github.read-attachment` |
| `github.write` | `github.write`・`github.write-noted` |
| `files.read` | `files` |
| `session.read` | `sessions.messages` |
| `session.ask` | `sessions.ask-copy`（無いと、`can-ask-copy` も「聞けない」と答える） |
| `process`・`session.input`・`session.launch`・`session.remove`・`worktree.remove` | 下の表の呼び出し |

`github.read` と `github.write` は、`wasm.api` が `2.1` 以上のプラグインにだけ求めます。`2.0` のプラグインは、今までどおり権限なしで gh を使えます。

`2.0` の WIT で作った component は、作り直さずに動きます。CI は、試験の component を `2.0` の WIT（`wasm-host/probe/wit-2.0`）でも作って確かめます。

## import

| interface | gasho-daemon がすること |
| --- | --- |
| `host` | id、版（component の SHA-256）、API（`2.3`）、machine（名前は、Gasho サーバーが `machine.name` で知らせたもの。知らされるまでと、知らせない Gasho サーバーではホスト名）、設定（scope が server）、Gasho が示すフォルダー、data-dir、ログ |
| `github` | gh を gasho-daemon が動かす（GitHubProxy）。`write` と `write-noted` は、下の「GitHub への書き込み」。通すのは「[github が通す引数](#github-が通す引数)」のものだけ。`read-attachment` は下の「GitHub に付けた画像」 |
| `files` | git のリポジトリのファイルを読む（下の「リポジトリのファイル」） |
| `process` | 権限 `process` があり、`wasm.commands` にある名前（「/」の無い名前）だけ。claude・codex・agy・qwen・gh は gasho-daemon と同じ手順で探す（`GASHO_CLAUDE_BIN` など）。ほかは PATH から。cwd・env・プログラムの探し方は「[process の決まり](#process-の決まり)」 |
| `sessions` | 画面に送るのと同じセッションの一覧。`send-input`・`launch`・`resume`・`wake`・`remove` は、画面のコマンドと同じ道で動かす（権限 `session.input`・`session.launch`・`session.remove`）。`messages` は下の「会話」。`ask-copy` は、セッションの写しに 1 回だけ聞く。`asked` を捨てるか、part が止まると、写しも止める |
| `worktrees` | 登録したリポジトリの worktree と、セッションの worktree。`remove` は画面のコマンドと同じ（権限 `worktree.remove`） |
| `shared` | `get` は `DaemonPluginEntry.shared`、`set` は `plugin.shared.set` を送り、`plugin.shared.result` を待つ（10 秒）。JSON にして 64 KB を超える値は、送らずに「値が大きすぎます（64KB まで）。」の誤りを返す（Gasho サーバーの上限と同じ） |
| `hub` | `call` は `plugin.hub.call` を Gasho サーバーに送り、`plugin.hub.result` を待つ（130 秒）。Gasho サーバーが `hub.features` で `plugin.hub` を言わないあいだは、「hub part がありません」の誤りで返す。hub part は gasho-plugin-host が動かす（[plugin-host.md](plugin-host.md)） |
| `ui-host` | `invalidate` は `plugin.view.invalidate`、`refresh` は `plugin.view.refresh` を Gasho サーバーに送る。`invalidate` は、その part が今持つ view の ID だけを受け、ほかは何もしない。どちらも、最初の呼び出しから 30 ms のあいだの分をまとめ、view ごとに 1 回（`refresh` も 1 回）だけ送る。送ったあとの呼び出しは次の 30 ms にまとめるので、最後の 1 回は必ず届く。`screen-of` は、view が開いていればその画面を返す（閉じていれば none）。下の「画面への頼み」 |

### github が通す引数

gh に渡す引数は、gh を起動する前に `daemon/src/wasm_plugins/gh_args.rs` の一覧と比べます（4rtofl/Gasho.Epic#1338）。一覧に無い副コマンド・オプションと、読めない形は断り、gh を起動せずに、どの引数がなぜだめかを書いた誤り（`exec-error` の `for-person` が true）を返します。

`github.read`：

| 副コマンド | オプション |
| --- | --- |
| `issue list` | `--repo` `--json` `--jq` `--limit` `--state` `--label` `--author` `--app` `--assignee` `--mention` `--milestone` `--search` |
| `pr list` | `--repo` `--json` `--jq` `--limit` `--state` `--base` `--head` `--label` `--author` `--app` `--assignee` `--search` `--draft` |
| `issue view <番号>`・`pr view <番号>` | `--repo` `--json` `--jq` `--comments` |
| `pr checks <番号>` | `--repo` `--json` `--jq` `--required` |
| `run list` | `--repo` `--json` `--jq` `--limit` `--workflow` `--branch` `--user` `--event` `--created` `--commit` `--status` `--all` |
| `run view <ID>` | `--repo` `--json` `--jq` `--attempt` `--job` `--log` `--log-failed` `--verbose` `--exit-status` |
| `workflow list` | `--repo` `--json` `--jq` `--limit` `--all` |
| `label list` | `--repo` `--json` `--jq` `--limit` `--search` `--order` `--sort` |
| `repo list <OWNER>` | `--json` `--jq` `--limit` `--visibility` `--source` `--fork` `--archived` `--no-archived` `--language` `--topic` |
| `api <path>`（GET） | `--jq` `--allow-escape-sequences` |
| `api graphql`（query だけ） | `-f`/`--raw-field` `-F`/`--field` `--jq` `--allow-escape-sequences` |

`github.write`：

| 副コマンド | オプション |
| --- | --- |
| `issue close <番号>` | `--repo` `--comment` `--reason` |
| `pr close <番号>`・`issue reopen <番号>`・`pr reopen <番号>` | `--repo` `--comment` |
| `issue edit <番号>`・`pr edit <番号>` | `--repo` `--title` `--body` `--body-file` `--add-assignee` `--remove-assignee` `--add-label` `--remove-label` `--add-project` `--remove-project` `--milestone` `--remove-milestone`。`pr edit` は `--base` `--add-reviewer` `--remove-reviewer` も |
| `issue lock <番号>`・`pr lock <番号>` | `--repo` `--reason` |
| `issue unlock <番号>`・`pr unlock <番号>`・`issue pin <番号>`・`issue unpin <番号>` | `--repo` |
| `issue transfer <番号> <OWNER/REPO>` | `--repo` |
| `issue comment <番号>`・`pr comment <番号>` | `--repo` `--body` `--body-file` |
| `pr merge <番号>` | `--repo` `--merge` `--squash` `--rebase` `--auto` `--disable-auto` `--delete-branch` `--match-head-commit` `--subject` `--body` `--body-file` |
| `pr ready <番号>` | `--repo` `--undo` |
| `pr update-branch <番号>` | `--repo` `--rebase` |
| `run rerun <ID>` | `--repo` `--failed` `--job` |
| `api --method <POST・PATCH・PUT・DELETE> <path>` | `-f`/`--raw-field` `-F`/`--field` `--jq` `--silent` `--allow-escape-sequences` |
| `api graphql`（query と mutation） | 同じ（`--method` は使えない） |

- オプションは、gh と同じ読み方をする（`--flag value`・`--flag=value`・1 文字のオプションの `-Fvalue`・`-F value`・`-F=value` と、値の無いものをつなげた形）。1 文字のオプションは、gh にあるものだけを、その副コマンドでの意味で読む
- 副コマンドは、最初に、一覧のとおりに書く。別名（`pr ls`）、拡張、前に置いたオプション、`--` は断る
- 行き先は github.com だけ。`--repo` は `OWNER/REPO`（`github.com/OWNER/REPO` もよい）で、一覧にある副コマンドでは必ず要る（無いと、gh は gasho-daemon の作業フォルダーのリポジトリを見る）。番号と ID は数字だけで、URL とブランチの名前は断る
- `api` の path は、次の一覧のものだけ。区切り（`/`）ごとに `%2F` などを 1 度解いた形で比べる（`packages/npm/%40o%2Fpkg` の `%40o%2Fpkg` は 1 つの名前）。ほかは、トークンや設定（リポジトリそのもの・Webhook・鍵・変数・ランナーなど）に届くので断る
  - `github.read`：`user`、`rate_limit`、`user/packages`・`orgs/<名前>/packages`・`users/<名前>/packages` とその下、`repos/OWNER/REPO/` の `assignees`・`branches`・`commits`・`compare`・`issues`・`labels`・`milestones`・`pulls`・`actions/runs`・`actions/jobs`・`actions/workflows` とその下
  - `github.write`：`repos/OWNER/REPO/` の `issues`・`labels`・`milestones`・`pulls` とその下
- `api` の path では、URL、`{owner}`・`:repo` などの置き換え、`..`・`//`（`%` で書いたものも）、2 重のエンコード、エンコードしていない記号は断る。`github.read` の `graphql` のほかでは、`-f`・`-F` を断る（gh が POST にする）
- `graphql` は、`-f query=…` が 1 つ要る。文書を読んで操作を見分け（`gh_args/graphql.rs`）、`operationName` によらず、すべての操作を数える。subscription と、読めない文書は断る。GitHub の読み方と食い違っても漏れないように、`github.read` では、文書のどこか（コメントや文字列の中も）に `mutation` か `subscription` の語があれば断り、`"""` の文字列のある文書は `github.write` でも断る（値は変数で渡す）。認証情報の項目（`tempCloneToken`・`recoveryCodes`）も断る。変数の名前は英数字と `_` だけで、同じ名前は 2 回使えない
- `github.write` の `options.repo` は、`--repo` か `api` の path のリポジトリと同じにする（大文字と小文字は区別しない）。操作の記録と、覚えた答えを捨てる先が `options.repo` なので、違えば断る。`graphql` は ID で指すので比べない
- 値をファイルから読めるのは `github.write` の `--body-file` と `-F <名前>=@<ファイル>` だけ。data-dir の中の普通のファイル（絶対パス、symlink を通らない、1 MiB まで）を gasho-daemon が開いて写しを作り、gh には写しを渡して、終わったら消す。標準入力（`-`）は断る
- `--jq` の中では `env`・`$ENV`（gasho-daemon の環境変数が読める）と `import`・`include` を断る。項目の名前や文字列が `env` のときも断る

一覧を広げるときは、`gh_args.rs` の表、`gh_args/tests.rs`、この節と、Gasho.Plugins の `wit/host.wit`・README を直します。Gasho.Plugins の 1.x のプラグインが gh に渡している引数は、`gh_args/table.rs` に写してあり、すべて通ることを試験で確かめます。

### process の決まり

- プログラム：名前は、gasho-daemon の `PATH` の絶対パスの項目だけから探し、絶対パスで起動する。相対の項目は見ないので、`cwd` に同じ名前のファイルがあっても動かない。無ければ `not-found` の誤り。`GASHO_CLAUDE_BIN` などのパスは、そのまま使う（相対のパスは gasho-daemon の作業フォルダーから）。動かしたコマンドに渡す `PATH` も、絶対パスの項目だけにする
- `env`：`GIT_OPTIONAL_LOCKS`・`LC_ALL`・`LANG`・`NO_COLOR` だけ。ほかの名前が 1 つでもあれば、起動せずに誤りを返す。gasho-daemon から引き継ぐ環境は、`PATH` のほかは変えない（CLI のログインに要る）
- `cwd`：data-dir（既定）とその中、Gasho が示すフォルダーとその中、セッションのフォルダー。許すフォルダーと渡されたパスの両方の `..` と symlink を解いて比べ、解いたパスで起動する。相対のパスと、無いフォルダーは断る
- `process.run` の `max-output`：stdout と stderr のそれぞれで、省くと 8 MB、大きくても 64 MB まで（それより大きい値は 64 MB とみなす）。超えるとコマンドを止めて、「… の出力が … バイトを超えました。」の誤りを返す
- 止め方：止めるとき（`kill`、時間切れ、出力の超えすぎ、部分の終わり）は、コマンドのプロセスのグループに SIGTERM を送り、5 秒後に残っていれば SIGKILL を送る。gasho-daemon は、止めたグループが無くなるまで待ってから終わる（部分の `stop` と合わせて 7 秒ほどまで。過ぎれば SIGKILL）。コマンドが自分で終わったあとに残した子は止めない

### GitHub への書き込み（`github.write`・`github.write-noted`）

- できるのは、kind が write のメソッドの呼び出しの中と、2.2 の component では、利用者が画面で操作したとき（`ui-2` の `view.handle` と `contribution-event`）の中だけ。`render`・`contributions`・kind が read のメソッド・`run`・`session-stopped` からは断る。2.1 までのプラグインの `handle` からも断る
- どの呼び出しから来たかは、wasmtime の task group で見分ける。許しは、メソッドが答えたとき（成功でも誤りでも）か `timeoutSeconds` が過ぎたとき、画面の操作では `handle`・`contribution-event` が答えたときか 60 秒が過ぎたときに終わり、残った task からは断る。その前に始めた書き込みは、終わるまで続けて結果を返す
- 操作の記録のために `plugin.operation` を送る。画面の操作からの書き込みは、そのすべて。kind が write のメソッドからは `write-noted` だけ（呼び出しそのものは、Gasho サーバーが記録する）。gh を動かす直前に送るので、失敗した書き込みも残る。`requestId` は、元の `plugin.view.event` か `plugin.request` のもの
- `summary` は、`write-noted` の文か、gh のコマンドを 1 行にしたもの（引数は 60 文字ずつ、全部で 200 文字まで）
- gasho-daemon のログにも書く。Gasho サーバーにつながっていないあいだのものは、ログにだけ残る。標準出力に書くのは `write-noted` の文で、文が無ければ、どの操作をどのリポジトリにしたか（`gh issue edit（o/r）`）だけ。[実行ログ](logs.md)のファイルには、文があっても、どの操作をどのリポジトリにしたかだけを書く。題やコメントの文は、どちらにも書かない

### 操作の記録（`plugin.operation`、2.2）

- GitHub への書き込みは、上の「GitHub への書き込み」のとおり
- 2.2 の component が、「write」のメソッドの外（画面の操作・`lifecycle.run`・残した仕事・「read」のメソッド）で、セッションを変えたとき（`sessions` の `launch`・`start`・`resume`・`wake`・`send-input`・`remove`）と、worktree を削除したとき（`worktrees` の `remove`・`remove-unused`）も、1 つごとに 1 つ送る。「write」のメソッドの中からのものは、Gasho サーバーが呼び出しそのものを記録するので送らない
- 送るのは、できたあとだけ。断ったものと失敗したものは送らない。部分が答えを待つのをやめても、部分が終わっても、できれば送る
- `requestId` は、画面の操作（`handle`・`contribution-event`）の中からのものだけに付ける
- `summary` は gasho-daemon が作る（「セッションを起動：#7 をレビュー（/src/app）」「worktree を削除：/w（feat/7-login）」）。送った文は入れない
- 同じ文を gasho-daemon のログにも書く。Gasho サーバーにつながっていないあいだのものは、ログにだけ残る。セッションの名前は、[実行ログ](logs.md)のファイルでは「…」になる

### GitHub に付けた画像（`github.read-attachment`）

- 受ける URL は `https://github.com/user-attachments/assets/<uuid>` だけ。ほかは、通信せずに誤りにする
- まず何も付けずに聞く。redirect が返れば、誰でも読める画像なので none。404 なら、gh の token（`gh auth token`）を付けて github.com に 1 回だけ聞き、その redirect の先（https だけ、3 回まで）を token なしで読む。token も redirect の先も、ログと誤りに出さない
- 8 MB まで。content-type が `image/` でないものは誤り。1 枚にかける時間は、全部で 20 秒まで
- 読んだ画像は 32 MB まで覚えて、使っていないものから捨てる。誰でも読めるものは 1 時間、読めなかったものは 1 分、聞き直さない
- `src`（2.2）は、中身を `~/.cache/gasho/daemon-plugins/_images/<プラグインの id>/<SHA-256>` に置き、`gasho-asset:<working server の id>/<SHA-256>` を返す。木には中身を入れない。Gasho サーバーは、画面が読むときに `plugin.asset.get` で部分ごとに頼む
- 置くのも渡すのも、中身のはじめのバイトが PNG・JPEG・GIF・WebP のものだけ。ほかのプラグインのもの、無いもの、名前の形でないものは `notFound`
- 1 つのプラグインで 100 MB まで。超えたら、最後に使ったのが古いものから消す。プラグインを外すと、全部消す

### リポジトリのファイル（`files`）

- 読めるのは、git のリポジトリ・worktree・submodule のフォルダーの中と、git のフォルダー（`.git` の中。`worktrees/` と `modules/` も）の中。リンクを解いたパスから上にたどり、`.git`（git のフォルダーか、`gitdir:` で始まるファイル）を持つフォルダーか、git のフォルダー（`HEAD` と、`objects` か `commondir` がある）があるかで決める
- ホームのフォルダーか、それより上のフォルダーが作るリポジトリ（`~/.git` で設定のファイルを管理しているときなど）は、数えない。ホームの全部（`~/.ssh` など）が読めてしまうため。その git のフォルダー（`~/.git` の中）と、ホームの中のほかのリポジトリは読める
- リポジトリの外のものは断る。中のリンクが外を指すときも同じ。外のものについて分かるのは、そこに何かがあるかどうかだけ
- `stat` は、末尾のリンクをたどらずにリンクとして答える。何も無ければ none
- `read-folder` は名前の順に 10,000 件まで。`read-text` は 1 MB まで（UTF-8 でないバイトは U+FFFD）

### 会話（`sessions.messages`）

- 利用者とエージェントの発言だけを、切らずに、古い順で返す。新しいほうから 50 件まで。同じ側が続けて書いた文は、空行を挟んで 1 つにする
- 返さないもの：ツールの呼び出しと結果、思考、Subagent、`!` で動かしたコマンドとその出力、割り込みの印、gasho-daemon が会話に書く知らせ、Claude Code が発言に足すもの（`<system-reminder>`、貼り付けた文を囲む `<pasted_content>` のタグなど。タグの中の文は返す）
- Claude Code は、記録（`~/.claude/projects/…/<id>.jsonl`）の終わりの 2 MB を読む。Codex と Antigravity は、gasho-daemon が持っている会話を終わりから読む。Codex の長い発言（40,000 文字を超えるもの）は、画面には切って見せているので、全文を Codex から読み直す

### セッションの情報と起動（2.2）

- `session` の `title`・`started-at`・`last-activity-at`・`pending-inputs`・`background`（数）・`awaiting`（`session wait --for` の文）・`previous-ids`・`model` は、画面に渡している `SessionInfo` の値。分からないものは none（数は 0）。呼び出し・view・フックのセッションにも、同じ一覧から入れる
- セッションが変わると、2.2 の component に `changed("sessions")` を呼ぶ。はじめの変わり目から 1 秒のあいだの変わりは、まとめて 1 回。最後に使った時刻だけが変わったときは 10 秒に 1 回まで（作業中は変わり続けるため）。2.1 までの component には呼ばない
- `launch` と `start` は、モデルと Effort を決めなければ、Gasho の設定で選んだものを使う（Claude Code は `launch.defaults`、ほかのエージェントは `agent.defaults`）。エージェントに渡せないものは使わずに始め、`start` の注意の文で知らせる。Claude Code のモデルの一覧に無い名前は、渡したうえで知らせる（一覧に出ないモデルもあるため）
- `set-tables(true)` は、画面からの `session.launch` の `tables` と同じ

### 使っていない worktree の削除（`worktrees.remove-unused`）

- 中のどれかのセッションが、作業中・答え待ち・送る入力がある・裏で作業中・`session wait` 中・予約した送信（まだ送っていないもの）がある・決めた時間のうちに動いたか始まった、のどれかなら、何もせずに `in-use` でわけを返す
- 一覧（`claude agents --json`）に出ないものがあるときも、何もせずに `in-use` を返す：プロセスが動いているのに一覧に出ていない Claude Code のセッション（Claude Code の `sessions/<pid>.json` と、Gasho が起動したセッションの PID で見る）と、起動・フォーク・開き直し・休止からの復帰・アカウントの切り替えの途中のセッション（ほかのエージェントも。頼まれてから一覧に出るまで。失敗したあとは数えない）
- 使っているか分からないときも、何もせずに `in-use` を返す：Gasho サーバーとつながっていないときと、つながってから 30 秒のあいだ（どの画面に出ているか、プラグインに届かない）、直前のセッションの一覧（`claude agents --json`）の読み直しに失敗したとき。`claude` の実行ファイルが無い機械では、Claude Code のセッションは無いものとして扱う
- セッションの一覧を読み直してから見て、変更を数えたあと、セッションを終わらせる直前に、もう一度読み直して見る。どれでもなければ、`remove` と同じに消す

## export

- `lifecycle`：起動で `init`、続けて `run`。止めるときに `stop`（5 秒まで。受けていた呼び出しは、`stop` のあとも動くことがある）。`run` は `stop` で終わらせる。設定・shared・フォルダー（2.2 ではセッションも）が変わると `changed`。起動している途中に変わった設定と shared は、`init` が答えたあとに渡して `changed` を呼ぶ。新しいバージョンを用意しているあいだと、用意できなかったあとは、答え続けている前の component にも渡して `changed` を呼ぶ
- `methods`：`plugin.request` を `methods.call` に渡す（caller は `plugin.request` の `caller`。無ければ `app`。hub part の `daemons.call` は `hub`。kind は write か read）。答えと誤りは `plugin.response` で返す
- `hooks`：Gasho から始めたセッションのターンが終わると `session-stopped` を聞く（5 秒まで）。最初の答えを通知にする
- `ui-2`（2.2 の component）と `ui`（2.0・2.1 の component）：どちらを export しているかで、部品の組（`revision` 2 と 1）を見分ける。`plugin.view.render` で view を作って（無ければ）`render`、`plugin.view.event` で `handle`（画面への操作を `plugin.view.result` の `screen` で返す）、`plugin.view.contributions` で `contributions`、`plugin.view.close` で view を捨てる（その view の `render` か `handle` が動いている間は、終わってから）。木は確かめてから送り、だめな木（前でない node を指す、1 つの node が 2 か所、10000 node か 4 MiB を超える、入れ子が 64 段より深い）は誤りで返す

### 画面から外れた view

view を捨てる合図は `plugin.view.close` だけなので、届かなかったときと、追い越されたときも、残さないようにします（4rtofl/Gasho.Daemon#475）。

- Gasho サーバーとつながり直したら、持っている view のうち、60 秒のあいだに `plugin.view.render` が来なかったものを閉じる（Gasho サーバーが起動し直した、切れているあいだに画面が閉じた、など）。来たものは、同じ view のまま続ける。60 秒のあいだにまた切れたら、次につながったときから数え直す
- `plugin.view.render` と `plugin.view.close` は、届いた順に効く。描く前に `plugin.view.close` が届いた view は作らず、「この view は閉じられました。」の誤りで返す。`plugin.view.close` のあとに届いた `plugin.view.render` は、新しい view を作る

### 部品の 2 つめの組（`ui-2`）

- 画面が描ける組（`app.revision`）が component の組より古いと、component には聞かずに、Gasho を更新するよう言う誤りを返す。Gasho.Web（`app.kind` が `web`）は、最後のバージョンまで 1 つめの組だけを描くので、代わりに Gasho Canary で開くよう言う（4rtofl/Gasho.Daemon#522）
- 木の確かめに、見出し（`header.actions`）が指す node と、`card.menu`・`row.menu` の指す先が `menu` か `popover` であることが加わる。node の無い木は「見せるものが無い」という答えで、view でもそのまま送る（`ui` の view では今までどおり誤り）
- 開いている view の context（params・セッション・worktree・`app`・下書きなど）が前と違う `plugin.view.render` では、`render` の前に `update` を 1 回呼ぶ。セッションと worktree は、同じものを指しているかだけを見る。JSON の項目の順番の違いは数えない

### 画面への頼み（`screen`）

- `handle` と `contribution-event` に渡した `screen` への頼みは、答えの `plugin.view.result` に入れる
- 答えたあとに `ui-host.screen-of` の `screen` へ頼んだことは、view ごとに 30 ms のあいだまとめて、`plugin.view.screen` で送る
- どちらも、1 通に 100 個・256 KiB まで。超えた分は送らない
- `end-terminal` には権限 `terminal`、`send-input` には権限 `session.input` が要る。無ければ、足りない権限の名前を言う誤りを返す

## 確かめる

`gasho-daemon wasm-check <component.wasm> [数]` は、component を daemon の部分として 1 回動かし、メソッド `echo` と view `ok` を呼んで、答えと、プロセスの最大 RSS（動かす前と後）を出します。CI の darwin-arm64 は、署名した gasho-daemon（hardened runtime と、`scripts/gasho-daemon.entitlements` の entitlement）でこれを流します。

CI の Mac では、entitlement が足りない gasho-daemon でも component が動きます（4rtofl/Gasho.Epic#1319。ログの `csrutil status` に、その Mac の SIP の状態が出ます）。entitlement か wasmtime の版を変えたら、SIP が有効な Apple Silicon の Mac で、PR の CI が作ったものを流します。entitlement が足りなければ、`compiled its component` と出たあと、終了コード 137 で終わります。

```sh
csrutil status   # enabled であること
gh run download <run の ID> -R 4rtofl/Gasho.Daemon -n native-darwin-arm64 -n wasm-probe -D wasm-check
wasm-check/native-darwin-arm64/darwin-arm64/gasho-daemon wasm-check wasm-check/wasm-probe/gasho_wasm_probe.wasm
```
