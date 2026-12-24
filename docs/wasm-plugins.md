<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# wasm のプラグイン（plugin API 2）

gasho-daemon は、plugin API 2 のプラグインの daemon の部分を、WebAssembly の component として wasmtime で動かします（4rtofl/Gasho.Epic#1175）。`gasho-plugin.json` に `wasm` があり、その `wasm.api` を受けられる（major が同じで、minor がこの gasho-daemon の `2.0` 以下）プラグインは、daemon.js の代わりに component の `daemon` を動かします。受けられないときは、今までどおり daemon.js を動かします。`GASHO_PLUGINS=none` のときは、どちらも動かしません。

## 受け取りと確かめ

- Gasho サーバーは、`plugins` の `DaemonPluginEntry.wasm.components` で、component を SHA-256 で名指します
- gasho-daemon は、手元に無い component を `GET <origin>/plugins/<id>/components/<sha256>` で受け取ります（`Authorization: Bearer <machineId>.<token>`）。64 MiB まで
- SHA-256 が合わない component は動かしません。plugin.status は `failed` で、理由（「component の SHA-256 が合いません。」）を付けます
- 受け取った component は `<plugin のキャッシュ>/_components/<sha256>.wasm` に、compile したコードは `_components/compiled/<wasmtime の版と設定>/<sha256>.cwasm` に置きます。同じ SHA-256 は、2 回目から compile しません
- 動いているプラグインの component・権限（`permissions`）・コマンド（`wasm.commands`）・`sessionStop` のどれかが変わると、前の part を止めて起動し直します。component が同じときは、受け取り直しも compile もしません。設定と shared の値だけが変わったときは、起動し直さずに part に渡します（`changed`）

## 囲いと限り

- ファイル：プラグインの data-dir（daemon.js と同じフォルダー）だけを、host と同じパスで開けます
- 環境変数・引数なし、ネットワークなし（アドレスも名前の引きも断る）。stdout と stderr は gasho-daemon のログに、プラグインの id を付けて書きます
- メモリーは、プラグインが持つ linear memory をすべて足して 512 MB まで。超えると、そのプラグインだけが `failed`（「メモリーを 512MB より多く使おうとしたので止めました。」）になり、ほかは動き続けます
  - 数えるのは、memory を作るときの大きさと、伸ばすときに増える分です。伸ばすのに失敗したとき（memory が自分で決めた最大を超える、OS がメモリーをくれない）は数えません
  - memory の数は 8 つまでです。超える component は始まりません
  - table は、すべて足して 1,048,576 要素まで。超える `table.grow` は失敗し（-1）、超える大きさで始まる component は始まりません
- 1 回の呼び出しで host に渡せる大きさ（hub part は [plugin-host.md](plugin-host.md) の「限り」。2 つめの 64 MB は同じ）：
  - `github`・`process`・`sessions`・`worktrees`・`shared`・`hub` の関数の引数は、合わせて 4 MB まで（`process.run` の `stdin` を含む）。超えると、何もせずに「渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。」の誤りを返し、プラグインは動き続けます。`child.write-stdin` の stream とファイルの読み書きは、呼び出し 1 回の大きさではないので、入りません
  - どの import の引数も、どの export の答えも、64 MB まで（wasmtime が host に写す大きさ）。超えると、そのプラグインだけが `failed`（「渡す値か答えが大きすぎます。1 回の呼び出しで 64MB までなので、プラグインを止めました。」）になります
- gasho-daemon が Gasho サーバーに送るメッセージは、JSON にして 16 MB より 64 KB 少ない大きさまで（Gasho サーバーは、16 MB を超えるメッセージを受けると接続を閉じる）。daemon.js のプラグインと、プラグインでないメッセージにも効きます
  - 答え（`plugin.response`・`plugin.view.tree`・`plugin.view.result`・`command.result` など）が超えると、同じ `requestId` の「答えが大きすぎます（JSON にして 15MB まで）。」の誤りを代わりに送ります。daemon.js の答えは、その前に SDK が 15 MB までかを確かめ、同じ言い方の誤りにします
  - 答えでないものが超えると、送らずに捨て、種類と大きさだけをログに書きます
- コードが host に戻らずに続けて動けるのは、その時の呼び出しの時間まで（render・contributions は 5 秒、handle は 60 秒、メソッドは `timeoutSeconds`。最低 5 秒）。超えると epoch で止め、「時間がかかりすぎたので止めました。」の誤りで返します。Gasho サーバーへの答えは、render・contributions は 10 秒、event は 61 秒まで待ち、それまでに part が答えなければ誤りで返します
- trap した（限りを超えた、プラグインの不具合）プラグインは、1 秒から 60 秒まで間を空けて起動し直します。10 分間に 5 回止まると、変わるまで起動しません

## import

| interface | gasho-daemon がすること |
| --- | --- |
| `host` | id、版（component の SHA-256）、API（`2.0`）、machine、設定（scope が server）、Gasho が示すフォルダー、data-dir、ログ |
| `github` | gh を gasho-daemon が動かす（daemon.js と同じ GitHubProxy）。`write` は、kind が write のメソッドの呼び出しの中だけ（wasmtime の task group で見分ける） |
| `process` | 権限 `process` があり、`wasm.commands` にある名前（「/」の無い名前）だけ。claude・codex・agy・qwen・gh は gasho-daemon と同じ手順で探す（`GASHO_CLAUDE_BIN` など）。ほかは PATH から。cwd は data-dir（既定）、セッションのフォルダー、Gasho が示すフォルダーの中だけ |
| `sessions` | 画面に送るのと同じセッションの一覧。`send-input`・`launch`・`resume`・`wake`・`remove` は、画面のコマンドと同じ道で動かす（権限 `session.input`・`session.launch`・`session.remove`） |
| `worktrees` | 登録したリポジトリの worktree と、セッションの worktree。`remove` は画面のコマンドと同じ（権限 `worktree.remove`） |
| `shared` | `get` は `DaemonPluginEntry.shared`、`set` は `plugin.shared.set` を送り、`plugin.shared.result` を待つ（10 秒）。JSON にして 64 KB を超える値は、送らずに「値が大きすぎます（64KB まで）。」の誤りを返す（Gasho サーバーの上限と同じ） |
| `hub` | `call` は `plugin.hub.call` を Gasho サーバーに送り、`plugin.hub.result` を待つ（130 秒）。Gasho サーバーが `hub.features` で `plugin.hub` を言わないあいだは、「hub part がありません」の誤りで返す。hub part は gasho-plugin-host が動かす（[plugin-host.md](plugin-host.md)） |
| `ui-host` | `invalidate` は `plugin.view.invalidate`、`refresh` は `plugin.view.refresh` を Gasho サーバーに送る。`invalidate` は、その part が今持つ view の ID だけを受け、ほかは何もしない。どちらも、最初の呼び出しから 30 ms のあいだの分をまとめ、view ごとに 1 回（`refresh` も 1 回）だけ送る。送ったあとの呼び出しは次の 30 ms にまとめるので、最後の 1 回は必ず届く |

## export

- `lifecycle`：起動で `init`、続けて `run`。止めるときに `stop`（5 秒まで）。設定・shared・フォルダーが変わると `changed`。起動している途中に変わった設定と shared は、`init` が答えたあとに渡して `changed` を呼ぶ
- `methods`：`plugin.request` を `methods.call` に渡す（caller は `plugin.request` の `caller`。無ければ `app`。hub part の `daemons.call` は `hub`。kind は write か read）。答えと誤りは daemon.js のときと同じ形で返す
- `hooks`：Gasho から始めたセッションのターンが終わると `session-stopped` を聞く（5 秒まで）。daemon.js のプラグインと同じく、最初の答えを通知にする
- `ui`：`plugin.view.render` で view を作って（無ければ）`render`、`plugin.view.event` で `handle`（画面への操作を `plugin.view.result` の `screen` で返す）、`plugin.view.contributions` で `contributions`、`plugin.view.close` で view を捨てる（その view の `render` か `handle` が動いている間は、終わってから）。木は確かめてから送り、だめな木（前でない node を指す、1 つの node が 2 か所、10000 node か 1 MiB を超える）は誤りで返す。view は gasho-daemon がつなぎ直すと無くなり、次の render で作り直す

## 確かめる

`gasho-daemon wasm-check <component.wasm> [数]` は、component を daemon の部分として 1 回動かし、メソッド `echo` と view `ok` を呼んで、答えと、プロセスの最大 RSS（動かす前と後）を出します。CI の darwin-arm64 は、署名した gasho-daemon（hardened runtime と、`scripts/gasho-daemon.entitlements` の entitlement）でこれを流します。

CI の Mac では、entitlement が足りない gasho-daemon でも component が動きます（4rtofl/Gasho.Epic#1319。ログの `csrutil status` に、その Mac の SIP の状態が出ます）。entitlement か wasmtime の版を変えたら、SIP が有効な Apple Silicon の Mac で、PR の CI が作ったものを流します。entitlement が足りなければ、`compiled its component` と出たあと、終了コード 137 で終わります。

```sh
csrutil status   # enabled であること
gh run download <run の ID> -R 4rtofl/Gasho.Daemon -n native-darwin-arm64 -n wasm-probe -D wasm-check
wasm-check/native-darwin-arm64/darwin-arm64/gasho-daemon wasm-check wasm-check/wasm-probe/gasho_wasm_probe.wasm
```
