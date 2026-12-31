<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# 作り方（続きの作業を書くセッションへ）

## フォルダーと持ち主

| フォルダー | 作業 | 手本の Rust |
|---|---|---|
| `src/terminal_host/`（入口 `src/terminal_host.zig`） | 端末ホスト | `terminal-host/` |
| `src/session/` | セッションの中心 | `daemon/`、`launch.rs`、`transcript.rs`、`asleep.rs`、`tokens.rs` ほか |
| `src/codex/` | Codex と ACP | `codex*.rs`、`acp_*.rs` |
| `src/agents/` | Antigravity・Qwen・モック | `antigravity.rs`、`agy_*.rs`、`mock_agents*` |
| `src/repo/` | git・GitHub・ファイル | `git*.rs`、`github*.rs`、`files.rs`、`media.rs`、`folders.rs`、`repos.rs` |
| `src/plugins/`（入口 `src/plugin_host.zig`） | プラグイン（wasm） | `wasm_plugins*`、`plugins.rs`、`plugin-host/` |
| `src/visual/` | G2RUSL・図・MCP・ブラウザー・画面操作 | `screen.rs`、`browser*.rs`、`g2*.rs`、`mcp.rs`、`senju*` |
| `src/system/` | アカウント・自動処理・オーケストレーション・導入と更新 | `accounts*`、`automation*`、`install*`、`self_update` ほか |
| `src/base/`・`src/proto/`・`src/core/` | 土台（このセッションが書いた） | `util.rs`・`js.rs`・`hub_client.rs` ほか |

自分のフォルダーの中だけを書きます。ほかに触れてよいのは次の 2 つです。

- `src/main.zig` の振り分け：自分のコマンドの `@panic("unported: …")` を、自分のファイルの関数に差し替える
- `build.zig`：新しい埋め込みや C のライブラリが要るときだけ

試験のあるファイルは、自分の `<area>/tests.zig` に `_ = @import("foo.zig");` を足します（`src/tests.zig` は触りません）。

## 差し込み口：`<area>/area.zig`

core は各作業の `area.zig` だけを呼びます。

| 関数 | 呼ばれるとき |
|---|---|
| `init(d)` / `start(d)` / `stop(d)` / `deinit(d)` | 起動と終了。裏の仕事は `start` で `d.tasks` に入れる |
| `onReady(d)` | `welcome` のたび。Gasho サーバーに伝えることを全部伝え直す |
| `contribute(d, arena, c)` | `capabilities` を作るとき。移し終えた機能だけを足す |
| `onHubMessage(d, in) bool` | Gasho サーバーからの要求 |
| `onControl(d, arena, op, req) ?json.Value` | 制御ソケット（`gasho-daemon <command>`） |
| `onHook(d, arena, received) ?hooks.Hold` | hook（`session` だけ） |

どの `type` がどの作業のものかは `core/daemon.zig` の `onHubMessage` の switch にあります。全部の型を並べてあるので、プロトコルに型が増えるとコンパイルが落ちます。`codex` と `agents` は、自分のセッション宛ての `session.*` を先に受けます（今は何も受けません）。

状態は `area.State` に持たせ、`Daemon` のフィールドから使います。

```zig
// session/area.zig
pub const State = struct {
    mutex: Io.Mutex = .init,
    sessions: std.array_hash_map.String(*Session) = .empty,
};

pub fn onHubMessage(d: *Daemon, in: *hub.Incoming) bool {
    switch (in.msg) {
        .@"session.rename" => |m| {
            rename(d, m.session_id, m.name);
            d.hub.send(.{ .@"command.result" = .{ .request_id = m.request_id, .result = .{ .ok = true } } });
        },
        else => return false,
    }
    in.deinit(); // true を返すなら、受けた側が解放する
    return true;
}
```

`in` は自分の arena を持ちます。仕事に渡すなら、その仕事の終わりに `in.deinit()` します。

## 状態の触り方と仕事の起こし方

- 全体を囲むロックはありません。状態の持ち主ごとに `Io.Mutex` を持ちます（Rust の `Arc<Mutex>` と同じ）
- **ロックを持ったまま、待つこと（子プロセス・ファイル・`sleep`）をしません**。写しを取ってから外します
- 順序が意味を持つ送信（`sessions.changed` など）は、ロックを持ったまま `d.hub.send` してかまいません（`send` は待ちません）
- 裏の仕事は `d.tasks.concurrent(d.io, f, .{d})`。`Io.async` はその場で走ることがあるので使いません
- 定期の仕事は `task.every`、遅らせて 1 回は `task.after`、時間切れは `task.withTimeout`（どれも `base/task.zig`）
- 取り消しは、次の取り消し点（`Io` の操作）に 1 回だけ届きます。`error.Canceled` は握りつぶさずに返します。握りつぶしたら `io.recancel()`
- 終わるときは `d.quit(code)`。SIGTERM と SIGINT は core が受けて、各 `stop` を逆順に呼びます

## 送る

```zig
d.hub.send(.{ .dir = .{ .path = path, .request_id = id, .session_id = sid, .dir = listing } });
```

`send` は呼んだ時点で文字列にするので、指していたものは直後に解放できます。大きすぎる答えはエラーの答えに差し替わります。会話で増えた分は `sendGained`、自分で出したコマンドの答えは `d.hub.ask(id)` で待ちます。

プロトコルの型は `proto/protocol.zig`。union の tag は JSON の `type` そのまま（`.@"session.launch"`）、フィールドは snake_case、enum の値は wire の文字列です。`Int` は `i64`、省ける値は `?T = null` です。中身の無い variant は `@as(p.ToHost, .stop)` と書きます。外から来た値を書き戻すときは `p.toJson` を使います（`json.from` は `unrecognized` で panic します）。

## エラー・文字列・メモリ

- 利用者や Gasho サーバーに返す文のある失敗は、`error.Failed` と `why: *Why`（`base/why.zig`）で返します。文は Rust 版と 1 バイトも違えないようにします。OS のエラーは `why.osError`（`… (os error 2)` の形）
- allocator と `io` は引数で渡します。1 回の要求の中で使うものは arena に置きます。長く持つものは `d.gpa` で複製し、持ち主の `deinit` で解放します
- ログは `base/log.zig` の `log(fmt, args)`。行の形は Rust 版と同じです。試験では `captured` で読めます
- JSON は `base/json.zig`（キーの順と数の表し方が serde_json と同じ）。JavaScript と同じ形が要る所は `base/js.zig`
- 子プロセスは `base/util.zig` の `run`/`runBoth`（出力を読み切る）か `base/proc.zig`（対話的に使う）。ファイルの原子的な書き込みは `base/fs.zig`、HTTP は `base/http.zig`（`embed.cacert_pem` を使う）

## 未移植の書き方

```zig
@panic("unported: hub message session.launch");
```

空の実装や決め打ちの答えは、できたことになりません。`grep -rn unported src` で数えます。panic は daemon 全体を止めます。移したら、`area.zig` の一覧（型・op）から外して、自分の処理につなぎます。

## 試験の書き方

```zig
test "a file of /proc, which says it is empty, is read" {
    const text = try readFile(std.testing.allocator, std.testing.io, "/proc/meminfo");
    defer std.testing.allocator.free(text);
    try std.testing.expect(std.mem.startsWith(u8, text, "MemTotal:"));
}
```

- Rust の試験を 1 件ずつ移し、`../status/tests-<作業>.tsv` に `<Rust の試験の名前>⇥<ported|conformance|skipped>⇥<移した先か理由>` を書きます
- 一時フォルダーは `fs.TempDir`。実物の `HOME` には触れません
- 1 ファイルだけ速く確かめるときは、`src/` に一時の `_t_x.zig`（`comptime { _ = @import("…"); }`）を置いて `zig test src/_t_x.zig -lc` します（`embed` を使うファイルは `zig build test` で）。commit する前に消します

## 端末

- 端末ホスト（`src/terminal_host/`）は `std.Io` を使いません（libc と pthread のスレッドだけ）。待っているときのスレッドを増やさないためです
- daemon 側は `src/session/` の `terminal.zig`（`Terminals`・`Zellij`・`SessionTerminals`）、`terminal_env.zig`（`clean_env` と `systemd-run` の引数。`managed.rs` のうち端末が使う分）、`shells.zig`、`attach.zig` です
- セッションの端末は `SessionTerminal`（vtable）で使います。試験では偽の実装を置けます。`SessionTerminals` を作るのは、セッションの中心の `init` です
- シェルの端末 1 つにつきスレッドが 1 つです（`Shells`）
- 端末の試験は、できたばかりの `gasho-terminal-host` を使います。`GASHO_TEST_HOST` で別の実行ファイル（Rust 版）にできます

## 当たった落とし穴

- `zig build` は使っていない関数を解析しません。`area.zig` から呼ぶまで、コンパイルエラーは出ません。試験から `_ = &f;` で触れます
- `std.process.spawn` に `environ_map` を渡さないと、起動した時点の環境が子に渡ります（`env_file` の `setenv` が効きません）。`util.run` か `proc` を使い、読むのは `util.getenv`
- 大きさを 0 と言うファイル（`/proc`）は、std の `readFileAlloc` だと空になります。`fs.readFile` は読み切ります
- `std.http.Server` の WebSocket の `readSmallMessage` は pong を読み飛ばします。試験の偽の server で pong を待つと止まります
- `reuse_address` は `SO_REUSEPORT` も立てます。「2 つ目は開けない」が要る所では libc で待ち受けます
- `std.compress.flate` の出力の writer には 8 バイトより大きいバッファが要ります
- Unix ソケットのパスは 108 バイトまでです
- 接着層のビルドは cargo の出力先のロックを取ります。同じ `CARGO_TARGET_DIR` で cargo と zig build を同時に流すと待たされます
- `ArrayList` は `.empty`（allocator を毎回渡す）。ビルドの API は `b.root`（`pathFromRoot` はありません）
- `zig build test` は、試験から呼ばない所（`area.zig` の分岐など）を解析しません。commit の前に `zig build` も流します
