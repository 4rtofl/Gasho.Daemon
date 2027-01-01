<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Blood 版の作り

土台（blood-foundation）の上に機能を書く人へ。ビルドと試験の流し方は [README.md](README.md)、決まりは [REWRITE.md](../REWRITE.md) にあります。先に試した結果は [status/blood-spike.md](../status/blood-spike.md) にあります。

## フォルダーと持ち主

| 場所 | 中身 | 書き足す作業 |
| --- | --- | --- |
| `src/core/` | JSON・設定・時刻・ログ・子プロセス・ファイル・イベントループ・待ち受け | 土台（直すときは小さく） |
| `src/net/`・`native/` | TCP・TLS・HTTP の client・WebSocket・Rust の crate への接着 | 土台 |
| `src/proto/` | 生成した型（手で直さない） | 土台 |
| `src/hub/` | Gasho サーバーとの接続 | 土台 |
| `src/hooks/`・`src/control/` | hooks の受け口・制御ソケットの置き場所と client | 土台（hooks install は「アカウント…導入と更新」） |
| `src/cli/commands.blood` | コマンドの振り分け | 各作業は、自分のコマンドの分岐 1 行だけを自分のファイルの関数に差し替える |
| `src/daemon/daemon.blood`・`dispatch.blood`・`event.blood`・`hooks_in.blood`・`control_in.blood` | 起動・ループ・振り分け | 土台 |
| `src/daemon/sessions.blood`（と `src/sessions/`） | | セッションの中心 |
| `src/daemon/codex.blood`（と `src/codex/`） | | Codex と ACP |
| `src/daemon/antigravity.blood`（と `src/antigravity/`） | | Antigravity・Qwen |
| `src/mock_agents/` | `mock-agent` の全部の代役。シナリオと見本は `gen-mock.sh` が `daemon/src/mock_agents/` から `data_gen.blood`（git に入れない）にする。サーバーの代役は 1 スレッドの状態の機械（`poll`）で、道具の呼び出しだけ別スレッド | モック |
| `src/daemon/files.blood`（と `src/files/`） | | git・GitHub・ファイル |
| `src/daemon/plugins.blood`（と `src/plugins/`・`src/plugin_host/`） | | プラグイン（wasm） |
| `src/daemon/screen.blood`（と `src/screen/`） | | G2RUSL・図・MCP・ブラウザー・画面操作 |
| `src/g2rusl/` | G2RUSL の言語（crate `g2rusl`）。読み取り・型の検査・評価・描画・書式 | G2RUSL（画面の道具はここを呼ぶ） |
| `src/g2/` | `g2.rs`・`g2/`（g2_guide・g2_check・返答のカード・簡略化の指示） | G2RUSL |
| `src/daemon/accounts.blood`（と `src/accounts/`） | | アカウント・自動処理・オーケストレーション・導入と更新 |
| `src/daemon/shells.blood`・`src/terminal_host/` | | 端末ホスト |
| `src/testhost/` | 端末ホストを起こす試験の共通の道具 | 端末ホスト |

Blood は import を書きません。どのフォルダーのファイルでも、`namespace gasho.xxx` を書けば `gasho.xxx.f()` で呼べます。新しいファイルは、上の自分のフォルダーに足します。

## 状態の触り方

状態は `gasho.daemon.Daemon` の 1 つで、**主スレッドだけ**が触ります（Rust 版の tokio の current_thread に当たります）。ロックは要りません。自分の状態は、自分のファイルの `State` に欄を足します。

```blood
namespace gasho.daemon.files

pub struct State {
    pub cache: Map<str, str>
}

pub fn new() -> State {
    State { cache: Map.new() }
}
```

各機能のファイルには、次の入口があります。使わないものは空のままでかまいません。

| 関数 | いつ呼ばれるか |
| --- | --- |
| `on_hub(mut d, mut l, move m) -> Option<HubToDaemon>` | Hub からのメッセージ。自分のものなら処理して `.None`、違えば `.Some(move m)` で返す |
| `on_event(mut d, mut l, move e)` | 自分のスレッドが返した結果（自分の `Event` の variant） |
| `on_timer(mut d, mut l, name, arg)` | 名前が `"<機能>."` で始まるタイマー |
| `on_ready(mut d, mut l)` | Hub につながったとき（再接続を含む） |
| `on_control(mut d, mut l, id, op, request) -> Option<str>` | 制御ソケット（sessions と accounts） |
| `on_hook` ほか | hooks（sessions） |

Hub への送信は `d.hub.send(msg)` です。権限は要りません（送る列に積むだけで、ループが接続のスレッドに渡します）。つながっていなければ、hook だけが取っておかれます。最初の接続の前に得た会話は `d.hub.send_gained(msg)` を使います。ログは、`std.sys.Stdio` と `std.sys.Clock` を持つ所では `gasho.util.log(line)`、持たない所では `d.hub.notes.push(line)` です。

## 仕事の起こし方

待つもの（子プロセス、HTTP、ファイルの監視）はスレッドに出し、結果を自分の `Event` で返します。

```blood
// files.blood
pub enum Event {
    Read { request_id: str, text: str }
}

struct Job {
    post: gasho.rt.Post<gasho.daemon.Event>
    request_id: str
    path: str
}

priv fn work(move job: Job) needs { std.sys.Fs, gasho.c.C } {
    let Job { post, request_id, path } = move job
    let text = gasho.fsx.read_text(path) ?? "".clone()
    let _ = gasho.rt.send(post, gasho.daemon.Event.Files(Event.Read { request_id: request_id, text: text }), { move e => let _ = e })
    gasho.rt.done(move post)
}

priv fn lost(move job: Job) {
    let Job { post, request_id: _, path: _ } = move job
    gasho.rt.done(move post)
}

// on_hub の中で
let _ = gasho.rt.spawn(mut l, Job { post: gasho.rt.post(l), request_id: id.clone(), path: path.clone() }, work, lost)
```

- スレッドは `needs` を、起こした側から引き継ぎます。起こす関数の `needs` に、スレッドが使う権限も書きます。
- スレッドの入口には `std.mem.Arena` を引き継げません。`proc.run` などで要るときは、入口の中で `provide { std.mem.Arena } { .. }` します。
- `Post` は linear です。スレッドの終わりと、起こせなかったとき（`lost`）の両方で `gasho.rt.done` します。
- 時間切れ：子プロセスは `gasho.proc.Run { timeout_ms }`、HTTP は `gasho.http.Request { timeout_ms }`、接続は `gasho.net.after_ms(ms)` を期限に渡します。タイマーは `gasho.rt.after(mut l, "files.sweep", "", ms, every_ms)` と `gasho.rt.cancel` です。
- 取り消し：長く待つスレッドは、`std.sys.Unix.pair()` の片方を `std.sys.Poll` で一緒に待ち、主スレッドがもう片方に書いて止めます（`hub/link.blood` の `pause` と `talk` が例）。
- 終了：SIGTERM と SIGINT はループが受け、`std.sys.Process.exit` で終わります（Rust 版と同じで、スレッドは待ちません）。終わる前にやること（保存など）は、`daemon.blood` の `link.flush` の前に足します。
- 長く使うソケットや子プロセスの出力は、スレッドを作らず `gasho.rt.watch(mut l, gasho.rt.token(mut l), fd.borrow())` で主スレッドが監視できます（`Next.Ready(token)`）。今の `daemon.blood` は Ready を hooks・制御・シェルの端末（`shells.on_fd`）・Claude Code のセッションのフォルダーの監視（`sessions.on_fd`）に回すので、ほかで使うときは回す先を足します。

待ち受け（Unix・TCP）は `gasho.listen.serve`（主スレッドで listen した fd を渡す）です。

## 端末

セッションの端末は `gasho.terminals`（`src/terminal_host/terminals.blood`。Rust の `terminal.rs`）を使います。`SessionTerminals.new(Terminals.new(state_dir, gasho.terminals.own_clean_env(), gasho.terminals.native_host(), true), Zellij.new(env))` が start・screen・keys・paste・kill・live を持ちます。どの呼び出しも待つので、主スレッドでは呼ばず、スレッドで使います（`Terminals` は値で、コピーを渡せます）。`screen` が返すのは、色を落として薄い字と反転だけを残した ANSI の画面そのもので、Rust の `read_screen`（plain と typed に分ける）は画面を読む側の仕事です。端末まわりの接着（PTY・画面・ソケット・プロセス）は `gasho.c.C` の `gn_*` です。

## 保留して後で答える

- hook：`on_hook` で `false` を返すと、接続を持ったままにします。`d.answer_hook(id, body)` で答えます（`""` は空の答え）。相手が切ると `on_hook_dropped` が呼ばれます。
- 制御ソケット：`on_control` で `.None` を返し、後で `d.answer_control(id, line)` します。
- Hub への command.result を自分で受け取る（自分で頼んだ起動など）：`d.hub.ask(request_id)` のあと、`d.hub.answered` に入ります。今は取り出す所が無いので、使う作業が足します。

## 試験で差し替える副作用

端末にキーを打つ・画面を読むような副作用は、`service` にまとめ、本物は `layer`、試験は偽の `layer` を `provide` します（`trait` は `needs` を持てないので使えません）。例は `daemon/sessions_busy_answer.blood` の `Term` と `sessions_busy_switch.blood` の `Pane` です。偽物の状態は `std.sync.Mutex` に入れ、層には `view` で渡し、試験の最後に `Mutex.into_inner` で使い切ります。

## 外のもの

| したいこと | 使うもの |
| --- | --- |
| 子プロセス（出力を集める） | `gasho.proc.run(cmd, args, Run { cwd, env, timeout_ms, own_group })` |
| 環境変数 | `gasho.c.env(name)`、一覧は `gasho.c.environment()`（子に渡すなら `gasho.proc.with_env`） |
| ファイルの原子的な書き込み | `gasho.fsx.replace(path, tmp, bytes, mode)` |
| HTTP の client | `gasho.http.request(Request { method, url, headers, body, .. })`（proxy・gzip・chunked・転送） |
| WebSocket | `gasho.ws.open(url, deadline)` |
| JSON | `gasho.json.parse`・`write`・`Value.str_at`。型は `gasho.proto.Xxx.read(move v)` と `Xxx.write(x)` |
| JavaScript と同じ振る舞い | `gasho.js`（trim・UTF-16 の長さ・数の書き方・Date.parse） |
| 正規表現 | `gasho.re.is_match`・`captures`・`replace_all`（`src/core/re.blood`。パターンの `$` は、Blood の文字列では `$$`） |
| 文字コード・NFC | `native/` の `gn_decode*`・`gn_nfc`（`gasho.native.Native`） |
| C の関数 | `src/core/c.blood` に宣言し、`package.blood` の `ffi.symbols` にも名前を足す |

`native/` に足してよいのは、Rust 版が crate や libc に頼っている部分の接着だけです。Gasho の決まりは Blood で書きます。wasmtime（`wasm-shim/`）を使うときは、staticlib を 2 つリンクすると Rust の標準ライブラリがぶつかるので、`native/Cargo.toml` の依存に足して 1 つにまとめます。

## 決まり

- **エラー**：失敗する関数は `fails { X }`。呼び手に見える文は、Rust 版と同じ文にします。`?` で伝え、受けるのは `match try f(..) { .Ok(v) => .., .Err(e) => .. }` です。
- **未移植**：空の実装や決め打ちの答えは書きません。Blood には文を付けて落とす組み込みが無いので、`unported: …` を返すか記録します（Hub からの要求は `gasho.daemon.unported(mut d, m)`）。場所には `// unported:` の注記を付けます。
- **文字列**：`str` は持ち主の値です。複製は `.clone()`。`s[a..b]` は view なので、持つなら `.clone()` します。結合は `"$a${b}"` で、`+` はありません。
- **メモリー**：`linear` の値（fd・スレッド・チャンネル・`Post`）は、すべての道で 1 回だけ使い切ります。作ったらすぐ `defer`／`errdefer` を書くか、失敗しうる呼び出しより後で作ります。

## 試験の書き方

`src/<場所>/<名前>_tests.blood` に `test "…" { }` を書きます。権限は中で `provide` します。

```blood
namespace gasho.files

// Rust: the_name_of_the_rust_test
test "a folder outside the session is refused" {
    provide { std.sys.SystemFs, std.sys.Clock.Live, gasho.c.C, std.mem.Arena } {
        let dir = std.test.TempDir.new_in("/tmp", "gasho-files-")?
        defer dir.close() catch { _ => {} }
        assert check(dir.path()) == "refused"
    }
}
```

- 全部入りは `std.sys.Host`、スレッドは別に `std.sys.Threads.Live` です。
- 外に出る試験は、試験の中でローカルのサーバーを立てます（`net/net_tests.blood`・`hub/hub_tests.blood`）。
- 移した Rust の試験は `status/tests-<作業>.tsv` に 1 件ずつ書きます。
- `sh test.sh --asan` で漏れを検査します。
- 端末の試験は `out/test/gasho-terminal-host`（`test.sh` が作る）を起こします。`GASHO_TEST_TERMINAL_HOST` で別のもの（Rust 版など）に替えられます。
- `assert` が落ちると `defer` は走りません。端末ホストが残ったら、`pgrep -af out/test/gasho-terminal-host` で自分の試験のものを確かめて止めます。

## 当たった落とし穴

| 落とし穴 | 避け方 |
| --- | --- |
| スレッドで起こす関数は `std.mem.Arena` を捕まえられない（`Shareable` でない） | 関数の中で `provide { std.mem.Arena } { .. }` する |
| `gasho.rt.Loop` を自分で回す試験が `.Files` などの出来事を `drop_event` すると、返事が来ない | 試験の pump も、使う出来事をすべて配る。最初の refresh を待つ要求は `d.sessions.refreshed = true` |
| `std.Unsafe` は試験で `provide` できず、`needs` が呼び手すべてに広がる | 生のポインターを読まない。C の文字列は `native/` の結果バッファーで受け取る（`gn_getenv`） |
| `Env` は主スレッドだけ | `gasho.c.env`・`environment` を使う |
| Unix の listen は主スレッドだけ | listen してから fd を渡す（accept はスレッドでもよい） |
| `if try f() is .Ok(a)` は束縛しない | `match try f() { .. }` |
| `try` は失敗の型が 1 つの呼び出しだけ | 2 つあるものは `let x: Option<T> = try f()` |
| `if x is .Some(v)` の `v` は書き換えられない | 添字で触る（`v[i].field`）か、`match move` で取り出して戻す |
| 同じ要素の 2 つの欄を一度に可変で借りる | いったん別の値に受けてから入れる（`core/listen.blood` の recv） |
| 捕まえる変数のあるクロージャは変数に入れられない | 関数にする |
| クロージャの引数が `move` | `{ move x => .. }` |
| `Vec` の linear な要素 | `try_pop`・`into_empty`＋`drain_with`・`try v.swap_remove(i)` |
| `Map` の `get` は view | `get_cloned_str` |
| `Vec.pop`・`remove` は `NotFound` を投げる | `try_pop`、`let _ = try v.remove(i)` |
| 構造体や enum の型引数に `?Discard` を書けない | 型では `<T: std.Portable>`、関数では `<T: ?Discard + std.Portable>` |
| `as` は無い | `.to_u64()`・`.to_i64()` |
| 文字列の `\$` は無い | `$$` |
| `priv` の関数や定数は、同じ namespace のほかのファイル（試験を含む）と名前がぶつかる | ファイルごとに違う名前にする |
| `match` の腕と `assert` の中の文は `;` で並べられない | 改行して書く。`assert x, "文"` は使えない |
| 文字列の `$$` は `$` 1 文字。シェルに `$$` を渡すつもりが `$` になる | `$$$$` と書く |
| `"…${m["k"]}…"` の中で引用符を `\"` にしない | `${ }` の中はそのまま書く |
| `loop` に `break` も `return` も無いと型が決まらない | 抜け道を書く |
| キーワードと同じ欄の名前 | `r#name` |
| `while` の中の `?` で失敗すると linear が残る | 失敗を受けてから後始末する |

## プロトコルの型

`blood run gasho.protogen.main -- ../protocol/schema/protocol.schema.json src/proto/generated.blood` で作り直します。variant の中身は `DaemonToHub` + タグの名前の構造体です（例 `.CommandResult(DaemonToHubCommandResult { .. })`）。知らない `type` は `.Unrecognized`、無いことは `.None`、整数は `i64` です。読み方の決まりは `src/proto/rules_tests.blood` にあります。
