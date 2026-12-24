<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# wasm のプラグイン（plugin API 2）

gasho-daemon は、plugin API 2 のプラグインの daemon の部分を、WebAssembly の component として wasmtime で動かします（4rtofl/Gasho.Epic#1175）。`gasho-plugin.json` に `wasm` があり、その `wasm.api` を受けられる（major が同じで、minor がこの gasho-daemon の `2.2` 以下）プラグインは、daemon.js の代わりに component の `daemon` を動かします。受けられないときは、今までどおり daemon.js を動かします。`GASHO_PLUGINS=none` のときは、どちらも動かしません。

## 受け取りと確かめ

- Gasho サーバーは、`plugins` の `DaemonPluginEntry.wasm.components` で、component を SHA-256 で名指します
- gasho-daemon は、手元に無い component を `GET <origin>/plugins/<id>/components/<sha256>` で受け取ります（`Authorization: Bearer <machineId>.<token>`）。64 MiB まで
- SHA-256 が合わない component は動かしません。plugin.status は `failed` で、理由（「component の SHA-256 が合いません。」）を付けます
- 受け取った component は `<plugin のキャッシュ>/_components/<sha256>.wasm` に、compile したコードは `_components/compiled/<wasmtime の版と設定>/<sha256>.cwasm` に置きます。同じ SHA-256 は、2 回目から compile しません
- 動いているプラグインの component・権限（`permissions`）・コマンド（`wasm.commands`）・`sessionStop` のどれかが変わると、前の part を止めて起動し直します。component が同じときは、受け取り直しも compile もしません。設定と shared の値だけが変わったときは、起動し直さずに part に渡します（`changed`）

## 囲いと限り

- ファイル：プラグインの data-dir（daemon.js と同じフォルダー）だけを、host と同じパスで開けます
- 環境変数・引数なし、ネットワークなし（アドレスも名前の引きも断る）。stdout と stderr は gasho-daemon のログに、プラグインの id を付けて書きます
- メモリーは 512 MB まで。超えると、そのプラグインだけが `failed`（「メモリーを 512MB より多く使おうとしたので止めました。」）になり、ほかは動き続けます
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
| `host` | id、版（component の SHA-256）、API（`2.2`）、machine、設定（scope が server）、Gasho が示すフォルダー、data-dir、ログ |
| `github` | gh を gasho-daemon が動かす（daemon.js と同じ GitHubProxy）。`write` と `write-noted` は、下の「GitHub への書き込み」。`read-attachment` は下の「GitHub に付けた画像」 |
| `files` | git のリポジトリのファイルを読む（下の「リポジトリのファイル」） |
| `process` | 権限 `process` があり、`wasm.commands` にある名前（「/」の無い名前）だけ。claude・codex・agy・qwen・gh は gasho-daemon と同じ手順で探す（`GASHO_CLAUDE_BIN` など）。ほかは PATH から。cwd は data-dir（既定）、セッションのフォルダー、Gasho が示すフォルダーの中だけ |
| `sessions` | 画面に送るのと同じセッションの一覧。`send-input`・`launch`・`resume`・`wake`・`remove` は、画面のコマンドと同じ道で動かす（権限 `session.input`・`session.launch`・`session.remove`）。`messages` は下の「会話」。`ask-copy` は、セッションの写しに 1 回だけ聞く。`asked` を捨てるか、part が止まると、写しも止める |
| `worktrees` | 登録したリポジトリの worktree と、セッションの worktree。`remove` は画面のコマンドと同じ（権限 `worktree.remove`） |
| `shared` | `get` は `DaemonPluginEntry.shared`、`set` は `plugin.shared.set` を送り、`plugin.shared.result` を待つ（10 秒） |
| `hub` | `call` は `plugin.hub.call` を Gasho サーバーに送り、`plugin.hub.result` を待つ（130 秒）。Gasho サーバーが `hub.features` で `plugin.hub` を言わないあいだは、「hub part がありません」の誤りで返す。hub part は gasho-plugin-host が動かす（[plugin-host.md](plugin-host.md)） |
| `ui-host` | `invalidate` は `plugin.view.invalidate`、`refresh` は `plugin.view.refresh` を Gasho サーバーに送る。`screen-of` は、view が開いていればその画面を返す（閉じていれば none）。下の「画面への頼み」 |

### GitHub への書き込み（`github.write`・`github.write-noted`）

- できるのは、kind が write のメソッドの呼び出しの中と、2.2 の component では、利用者が画面で操作したとき（`ui-2` の `view.handle` と `contribution-event`）の中だけ。`render`・`contributions`・kind が read のメソッド・`run`・`session-stopped` からは断る。2.1 までのプラグインの `handle` からも断る
- どの呼び出しから来たかは、wasmtime の task group で見分ける。`handle` が答えたあとに残した仕事からは、もう書けない
- 操作の記録のために `plugin.operation` を送る。画面の操作からの書き込みは、そのすべて。kind が write のメソッドからは `write-noted` だけ（呼び出しそのものは、Gasho サーバーが記録する）。gh を動かす直前に送るので、失敗した書き込みも残る。`requestId` は、元の `plugin.view.event` か `plugin.request` のもの
- `summary` は、`write-noted` の文か、gh のコマンドを 1 行にしたもの（引数は 60 文字ずつ、全部で 200 文字まで）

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
- 返さないもの：ツールの呼び出しと結果、思考、Subagent、`!` で動かしたコマンドとその出力、割り込みの印、gasho-daemon が会話に書く知らせ、Claude Code が発言に足すもの（`<system-reminder>` など）
- Claude Code は、記録（`~/.claude/projects/…/<id>.jsonl`）の終わりの 2 MB を読む。Codex と Antigravity は、gasho-daemon が持っている会話を終わりから読む。Codex の長い発言（40,000 文字を超えるもの）は、画面には切って見せているので、全文を Codex から読み直す

### セッションの情報と起動（2.2）

- `session` の `title`・`started-at`・`last-activity-at`・`pending-inputs`・`background`（数）・`awaiting`（`session wait --for` の文）・`previous-ids`・`model` は、画面に渡している `SessionInfo` の値。分からないものは none（数は 0）。呼び出し・view・フックのセッションにも、同じ一覧から入れる
- セッションが変わると、2.2 の component に `changed("sessions")` を呼ぶ。はじめの変わり目から 1 秒のあいだの変わりは、まとめて 1 回。最後に使った時刻だけが変わったときは 10 秒に 1 回まで（作業中は変わり続けるため）。2.1 までの component には呼ばない
- `launch` と `start` は、モデルと Effort を決めなければ、Gasho の設定で選んだものを使う（Claude Code は `launch.defaults`、ほかのエージェントは `agent.defaults`）。エージェントに渡せないものは使わずに始め、`start` の注意の文で知らせる。Claude Code のモデルの一覧に無い名前は、渡したうえで知らせる（一覧に出ないモデルもあるため）
- `set-tables(true)` は、画面からの `session.launch` の `tables` と同じ

### 使っていない worktree の削除（`worktrees.remove-unused`）

- 中のどれかのセッションが、作業中・答え待ち・送る入力がある・裏で作業中・`session wait` 中・予約した送信（まだ送っていないもの）がある・決めた時間のうちに動いたか始まった、のどれかなら、何もせずに `in-use` でわけを返す
- セッションの一覧を読み直してから見て、変更を数えたあと、セッションを終わらせる直前にもう一度見る。どれでもなければ、`remove` と同じに消す

## export

- `lifecycle`：起動で `init`、続けて `run`。止めるときに `stop`（5 秒まで）。設定・shared・フォルダー（2.2 ではセッションも）が変わると `changed`。起動している途中に変わった設定と shared は、`init` が答えたあとに渡して `changed` を呼ぶ
- `methods`：`plugin.request` を `methods.call` に渡す（caller は `plugin.request` の `caller`。無ければ `app`。hub part の `daemons.call` は `hub`。kind は write か read）。答えと誤りは daemon.js のときと同じ形で返す
- `hooks`：Gasho から始めたセッションのターンが終わると `session-stopped` を聞く（5 秒まで）。daemon.js のプラグインと同じく、最初の答えを通知にする
- `ui-2`（2.2 の component）と `ui`（2.0・2.1 の component）：どちらを export しているかで、部品の組（`revision` 2 と 1）を見分ける。`plugin.view.render` で view を作って（無ければ）`render`、`plugin.view.event` で `handle`（画面への操作を `plugin.view.result` の `screen` で返す）、`plugin.view.contributions` で `contributions`、`plugin.view.close` で view を捨てる（その view の `render` か `handle` が動いている間は、終わってから）。木は確かめてから送り、だめな木（前でない node を指す、1 つの node が 2 か所、10000 node か 4 MiB を超える、入れ子が 64 段より深い）は誤りで返す。view は gasho-daemon がつなぎ直すと無くなり、次の render で作り直す

### 部品の 2 つめの組（`ui-2`）

- 画面が描ける組（`app.revision`）が component の組より古いと、component には聞かずに、Gasho を更新するよう言う誤りを返す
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
