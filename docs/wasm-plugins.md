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
- 動いているプラグインの component・権限（`permissions`）・コマンド（`wasm.commands`）・`sessionStop` のどれかが変わると、新しい part を用意して、前の part と入れ替えます（下の「用意と入れ替え」）。component が同じときは、受け取り直しも compile もしません。設定と shared の値だけが変わったときは、起動し直さずに part に渡します（`changed`）

## 用意と入れ替え

daemon.js と同じく、用意しているあいだに来たものは待たせ、更新のあいだも前の part が答えます（4rtofl/Gasho.Daemon#467）。

- 用意は、component の受け取り・compile・`init` です。動いている part が無いあいだに来たもの（メソッドの呼び出し、view の `render`・`handle`・閉じる知らせ、`contributions`）は、来た順に持っておき、用意が済んだら渡します。待つ時間も、呼び出しに決められた時間に入ります。先に時間が切れたら「working server から応答がありません。」の誤りにし、そのあと用意が済んでも part には渡しません
- 用意に失敗したら、待っていたものを、失敗したわけの誤りにします。セッションが止まったときの `session-stopped` は、用意中の part を待ちません
- バージョンが替わるときは、新しい part の用意が済むまで、前の part が答えます。済んだら、新しい呼び出しは新しい part が受けます。前の part には `stop` を送り（5 秒まで）、受けていた呼び出しが終わるまで動かします（130 秒まで）。`init` が答えてから前の part の `run` が終わるまでのあいだは、2 つの part が同じ data-dir を開いています
- 前の part が持っていた view は、新しい part にはありません。`plugin.status` の `sha256` が変わると、Gasho サーバーが画面に描き直しを頼みます。component が同じで権限などだけが変わったときは `plugin.status` が変わらないので、gasho-daemon が view ごとに `plugin.view.invalidate` を送ります
- 新しい part の用意に失敗したら、前の part が答え続けます。`plugin.status` は `failed` とそのわけで、`sha256` は動いている part のものです。前のバージョンに戻すと `running` に戻ります
- プラグインを止める・外すと、待っているものをすぐ誤りにし、用意もやめます。受けていた呼び出しは、入れ替えのときと同じく終わるまで動かします。gasho-daemon が終わるときは、`stop` を待つだけで、呼び出しは待ちません

## 囲いと限り

- ファイル：プラグインの data-dir（daemon.js と同じフォルダー）だけを、host と同じパスで開けます
- 環境変数・引数なし、ネットワークなし（アドレスも名前の引きも断る）。stdout と stderr は gasho-daemon のログに、プラグインの id を付けて書きます
- メモリーは 512 MB まで。超えると、そのプラグインだけが `failed`（「メモリーを 512MB より多く使おうとしたので止めました。」）になり、ほかは動き続けます
- コードが host に戻らずに続けて動けるのは、その時の呼び出しの時間まで（render・contributions は 5 秒、handle は 60 秒、メソッドは `timeoutSeconds`。最低 5 秒）。超えると epoch で止め、「時間がかかりすぎたので止めました。」の誤りで返します。Gasho サーバーへの答えは、render・contributions は 10 秒、event は 61 秒まで待ち、それまでに part が答えなければ誤りで返します
- trap した（限りを超えた、プラグインの不具合）プラグインは、1 秒から 60 秒まで間を空けて起動し直します。10 分間に 5 回止まると、変わるまで起動しません

## import

| interface | gasho-daemon がすること |
| --- | --- |
| `host` | id、版（component の SHA-256）、API（`2.0`）、machine、設定（scope が server）、Gasho が示すフォルダー、data-dir、ログ |
| `github` | gh を gasho-daemon が動かす（daemon.js と同じ GitHubProxy）。`write` は、kind が write のメソッドの呼び出しの中だけ（wasmtime の task group で見分ける） |
| `process` | 権限 `process` があり、`wasm.commands` にある名前（「/」の無い名前）だけ。claude・codex・agy・qwen・gh は gasho-daemon と同じ手順で探す（`GASHO_CLAUDE_BIN` など）。ほかは PATH から。cwd は data-dir（既定）、セッションのフォルダー、Gasho が示すフォルダーの中だけ。止めるとき（`kill`、時間切れ、出力の超えすぎ、部分の終わり）は、プロセスのグループに SIGTERM を送り、5 秒後に残っていれば SIGKILL を送る。gasho-daemon は、止めたグループが無くなるまで待ってから終わる（部分の `stop` と合わせて 7 秒ほどまで）。コマンドが自分で終わったあとに残した子は止めない |
| `sessions` | 画面に送るのと同じセッションの一覧。`send-input`・`launch`・`resume`・`wake`・`remove` は、画面のコマンドと同じ道で動かす（権限 `session.input`・`session.launch`・`session.remove`） |
| `worktrees` | 登録したリポジトリの worktree と、セッションの worktree。`remove` は画面のコマンドと同じ（権限 `worktree.remove`） |
| `shared` | `get` は `DaemonPluginEntry.shared`、`set` は `plugin.shared.set` を送り、`plugin.shared.result` を待つ（10 秒） |
| `hub` | `call` は `plugin.hub.call` を Gasho サーバーに送り、`plugin.hub.result` を待つ（130 秒）。Gasho サーバーが `hub.features` で `plugin.hub` を言わないあいだは、「hub part がありません」の誤りで返す。hub part は gasho-plugin-host が動かす（[plugin-host.md](plugin-host.md)） |
| `ui-host` | `invalidate` は `plugin.view.invalidate`、`refresh` は `plugin.view.refresh` を Gasho サーバーに送る |

## export

- `lifecycle`：起動で `init`、続けて `run`。止めるときに `stop`（5 秒まで。受けていた呼び出しは、`stop` のあとも動くことがある）。`run` は `stop` で終わらせる。設定・shared・フォルダーが変わると `changed`。起動している途中に変わった設定と shared は、`init` が答えたあとに渡して `changed` を呼ぶ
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
