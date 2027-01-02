<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# gasho-plugin-host（hub part を動かす）

gasho-plugin-host は、plugin API 2 のプラグインの hub part（`gasho-plugin.json` の `wasm.components.hub`、world `gasho:plugin/hub-plugin` の WebAssembly の component）を、wasmtime で動かすプログラムです（4rtofl/Gasho.Epic#1176）。gasho-hub が、有効なプラグインに hub part があるあいだ、子のプロセスとして 1 つ起動します。囲いと限りは gasho-daemon の daemon part と同じ host（`wasm-host/`、crate `gasho-wasm-host`）で、[wasm-plugins.md](wasm-plugins.md) のとおりです。

## 起動と話し方

```sh
gasho-plugin-host --cache-dir <フォルダー>    # gasho-hub が起動する。fd 3 の socket で話す（Windows は標準入力と標準出力）
gasho-plugin-host check <hub.wasm>           # hub part を 1 回動かす（CI）
gasho-plugin-host --version                  # Gasho.Daemon の版
```

- gasho-hub は、Unix の socketpair の片方を fd 3 に渡して起動します。1 行に 1 つの JSON のメッセージを送り合います（gasho-daemon と `node daemon.js` と同じ形）。gasho-hub から送るのは `HubToPluginHost`、gasho-plugin-host から送るのは `PluginHostToHub` です（`protocol/schema/protocol.ts`）
- Windows では、標準入力で受け取り、標準出力に送ります（起動する側の Go が、ほかのハンドルを子に渡せないため）。メッセージの形は同じです。標準入力が閉じたら終わります。ログは、ほかの OS と同じく stderr に書きます。標準入力か標準出力が端末のときは、何もせずに理由を stderr に書いて終わります。Windows 版は、gasho-daemon のリリースに `gasho-plugin-host-windows-x64.tar.gz`（中は `gasho-plugin-host.exe` だけ）として入ります
- fd 3 が開いていないか、Unix の stream の socket でないとき（ファイルや pipe）は、何も書かずに、理由（`fd 3 is not open`・`fd 3 is not a Unix socket`）を stderr に書いて終わります
- 起動するとすぐ `hello`（`version` と `api`、いまは `2.3`）を送ります
- socket が閉じるか SIGTERM で、どの part にも `stop`（5 秒まで）を呼んでから終わります
- ログは stderr に 1 行ずつ書きます。part の stdout と stderr も、プラグインの id を付けて書きます
- `--cache-dir` には compile したコードを `compiled/<wasmtime の版と設定>/<sha256>.cwasm` に置きます。同じ SHA-256 は 2 回目から compile しません。初めてのものは 1 つずつ、待っているうちの小さいものから compile します（compile 済みのものは待ちません）。そのコードは native のコードとして読み込むので、`--cache-dir` は 0700 で作ります。もうあるときは、この利用者のフォルダーでなければ使わず、ほかの人が入れるなら 0700 にします
- `check` は、`$TMPDIR` の下に、毎回新しい 0700 のフォルダーを作って動かし、終わったら消します。ほかの人が前に置いたフォルダーは使いません

## part の始まりと終わり

- `plugin.start` で、`path` のファイル（64 MiB まで）を読み、SHA-256 が `sha256` と合うかを確かめ、`api` を受けられるか（major が同じで、minor が `2.3` 以下）を確かめてから、`lifecycle.init`、続けて `lifecycle.run` を呼びます。`init` が答えたら `plugin.status` で `running` を送ります。動かせないときは `failed` と理由を送ります
- `plugin.status` は、いつも全部のプラグインの状態を送ります（`running`・起動中の `stopped`・`failed`）
- `dataDir` は 0700 で作ります。part が開けるのはその中だけです
- 同じ `sha256` の `plugin.start` は、版・権限・設定・shared の変わったところを part に渡します（設定と shared は `changed` で知らせます）。part が起動している途中に届いた `plugin.start`・`plugin.settings`・`plugin.shared` の変わったところは、`init` が答えたあとに渡します
- 違う `sha256` の `plugin.start` は、新しい版を並べて起動します。新しい版が動くまでは古い版が呼び出しを受け、動いたら新しい版が受けます。古い版は、受けた呼び出しに答え終わるまで（130 秒まで）待ってから止めます。新しい版が動く前に、動いている版の `plugin.start` がもう一度届くと、その版を動かし続け、新しい版は止めます
- `plugin.stop` で `stop` を呼んで止め、一覧から外します
- trap した part（限りを超えた、プラグインの不具合）は `failed` と理由を送り（プラグインの中のエラーなら、1 行の「プラグインの中でエラーが起きたので、止まりました（wasm trap: …）。」。落ちた所まで入った全文はログにだけ書く）、1 秒から 60 秒まで間を空けて起動し直します。10 分間に 5 回止まると、新しい `plugin.start` まで起動しません。ほかの part は動き続けます

## 呼び出し

| メッセージ | すること |
| --- | --- |
| `plugin.request` | `methods.call` に渡し、`plugin.response` で答える。call-context は `kind`（`write` なら write）、`caller`、`machine`、`session`（`daemons` の一覧から引く）。`timeoutMs` は 1 秒から 120 秒（0 は 15 秒）で、超えると「時間がかかりすぎたので止めました。」で返す |
| `plugin.view.render` | view を作って（無ければ）`render`、確かめた木を `plugin.view.tree` で返す。`revision` は、2.2 の component（`ui-2`）なら 2、2.0・2.1 の component（`ui`）なら 1。画面が描ける組（`view.app.revision`）がそれより古ければ、Gasho を更新するよう言う誤りで返す（Gasho.Web には、Gasho Canary で開くよう言う）。2.2 の開いている view では、context が前と違えば、`render` の前に `update` を呼ぶ（[wasm-plugins.md](wasm-plugins.md) の「部品の 2 つめの組」） |
| `plugin.view.contributions` | `contributions` の木を `plugin.view.tree` で返す（`revision` は上と同じ） |
| `plugin.view.event` | `handle`（`instance` があるとき）か `contribution-event`、画面への操作を `plugin.view.result` の `screen` で返す |
| `plugin.view.close` | view を捨てる（その view の `render` か `handle` が動いている間は、終わってから）。先に届いた `plugin.view.render` がまだ描き始めていなければ、view を作らず、「この view は閉じられました。」の誤りで返す |
| `plugin.settings`・`plugin.shared` | part の設定（scope が hub）と shared の値を変え、`changed` を呼ぶ |
| `daemons` | 稼働サーバー・セッション・worktree の一覧を全部置き換え、変わった一覧の名前で `changed` を呼ぶ |

## import

| interface | gasho-plugin-host がすること |
| --- | --- |
| `hub-host` | id、版（`plugin.start` の `version`）、API（`2.3`）、設定（scope が hub）、data-dir、ログ。`set-setting` は `plugin.setting.set` を送り、`plugin.setting.result` を待つ（10 秒）。変わった値は `plugin.settings` で届く |
| `daemons` | `all`・`sessions`・`worktrees` は `daemons` の一覧。`call` は `daemons.call` を gasho-hub に送り、`daemons.result` を待つ（130 秒）。`call-with` は、操作の記録に残す文（`summary`）と待つ時間（`timeoutMs`）も送り、その時間を 1 秒過ぎても答えが無ければ誤りにする。稼働サーバーのエージェントとセッションの値は、知らないものも来たまま渡す（`session.status` だけは、知らないものを `unknown` にする） |
| `shared` | `get` は `plugin.start` と `plugin.shared` の値、`set` は `plugin.shared.set` を送り、`plugin.shared.result` を待つ（10 秒） |
| `ui-host` | `invalidate` は `plugin.view.invalidate`、`refresh` は `plugin.view.refresh` を、30 ms ごとにまとめて送る（「限り」）。`screen-of` の画面への頼みは、まとめて `plugin.view.screen` で送る（gasho-daemon と同じ） |
| WASI | data-dir の中のファイル、時計、乱数だけ。環境変数・引数・ネットワーク・コマンドは無い |

`commands`・`github` は hub part にはありません（world に無い）。

## 限り

メモリーと時間、host に写す大きさ（1 回 64 MB）は daemon part と同じです（[wasm-plugins.md](wasm-plugins.md) の「囲いと限り」）。ほかに、次の限りがあります。

- gasho-hub に送る 1 行は、改行も入れて 8 MiB より 64 KiB 少ない大きさまで。gasho-hub は 8 MiB（`go/internal/pluginhost/pluginhost.go` の `MaxLine`）を超える行を受けると gasho-plugin-host を止めるので、超える行を送ると、すべてのプラグインの hub part が止まります
  - 答え（`plugin.response`・`plugin.view.tree`・`plugin.view.result`）が超えると、同じ `requestId` の「答えが大きすぎます（JSON にして 8MB まで）。」の誤りを代わりに送ります。part は動き続けます
  - 答えでないものが超えると、送らずに捨て、種類と大きさだけをログに書きます
- `plugin.status` の `error` は、プラグインごとに 2000 文字まで。超えた分は切ります（gasho-hub も 2000 文字までしか使わない）
- `daemons.call` の引数（`machine`・`method`・`params`）は、合わせて 4 MB まで。渡した文字列でも、JSON にして送る形でも見ます。超えると、何も送らずに「渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。」の誤りを返します。それより小さい `params` も、64 KB を超えると gasho-hub が断ります
- `shared.set` の値は、JSON にして 64 KB まで（Gasho サーバーの上限と同じ）。超えると、何も送らずに「値が大きすぎます（64KB まで）。」の誤りを返します
- `invalidate` は、その part が今持つ view の ID だけを受け、ほかは何もしません。`invalidate` と `refresh` は、最初の呼び出しから 30 ms のあいだの分をまとめ、view ごとに 1 回（`refresh` も 1 回）だけ送ります。送ったあとの呼び出しは次の 30 ms にまとめるので、最後の 1 回は必ず届きます

## 確かめる

- 試験（`plugin-host/tests/host.rs`）は、gasho-plugin-host を socketpair つきで起動し、gasho-hub の代わりに話します。試験の hub part は `plugin-host/probe` で、`cargo build --release --target wasm32-wasip3 --manifest-path plugin-host/probe/Cargo.toml` で作り、`GASHO_HUB_PROBE` でパスを渡します（daemon part の試験の component は `GASHO_WASM_PROBE`）。`--features api-2-1` で 2.1 の WIT でも作り、`GASHO_HUB_PROBE_2_1` で渡します
- `gasho-plugin-host check <hub.wasm>` は、component を hub part として 1 回動かし、メソッド `echo` と view `ok` を呼んで、答えと、起動にかかった時間と、プロセスの最大 RSS（動かす前と後）を出します。CI の darwin-arm64 は、署名した gasho-plugin-host（hardened runtime と、`scripts/gasho-daemon.entitlements` の entitlement）でこれを流します
- CI の Mac では、entitlement が足りない gasho-plugin-host でも hub part が動きます（gasho-daemon と同じ。4rtofl/Gasho.Epic#1319、[wasm-plugins.md](wasm-plugins.md) の「確かめる」）。entitlement か wasmtime の版を変えたら、SIP が有効な Apple Silicon の Mac で、PR の CI が作ったものを流します。entitlement が足りなければ、終了コード 137 で終わります

```sh
csrutil status   # enabled であること
gh run download <run の ID> -R 4rtofl/Gasho.Daemon -n plugin-host-darwin-arm64 -D plugin-host-check
chmod +x plugin-host-check/gasho-plugin-host
plugin-host-check/gasho-plugin-host check plugin-host-check/gasho_hub_probe.wasm
```

## 配り方

gasho-plugin-host は gasho-daemon のリリースには入りません。Gasho.Hub のリリースが、Gasho.Epic の main が指す Gasho.Daemon のコミットから linux-x64・darwin-arm64 を作り、darwin-arm64 は Developer ID・hardened runtime と、gasho-daemon と同じ entitlement（`scripts/gasho-daemon.entitlements`：`com.apple.security.cs.allow-jit` と `com.apple.security.cs.allow-unsigned-executable-memory`）で署名します。wasmtime はコードを置くメモリを `MAP_JIT` なしで確保するので、`allow-jit` だけだと、SIP が有効な Mac では、hub part を動かしたときに macOS が gasho-plugin-host を止めます（4rtofl/Gasho.Epic#1319）。
