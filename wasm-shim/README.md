<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# gasho-wasm-shim

wasmtime 51.0.2（component model・WASI 0.3・epoch）を C ABI で呼ぶ接着層です（4rtofl/Gasho.Epic#2122 の実験）。Zig 版と Blood 版の gasho-daemon・gasho-plugin-host が使います。契約は [`include/gasho_wasm.h`](include/gasho_wasm.h) です。

WIT の名前や型は、ほとんど知りません。component の型を読んで、import をすべて「番号つきの要求」にして host に渡し、値は component の型どおりに JSON にします。そのため、WIT が増えても、ふつうはこの crate を直さずに済みます。WIT を知っているのは 1 か所だけです：`child.write-stdin` の future の型（`stream-error` の `closed`・`failed`）。型のある future は、Rust の型が要るためです。

## どちらに置いたか

| もの | 置いた側 | 理由 |
|---|---|---|
| engine の設定（component model・async・epoch）、epoch を進める thread | shim | wasmtime を直に呼ぶ。設定は Rust 版（`engine.rs`）と同じで、compile したコードの鍵（`gsw_compat_key`）も同じ形になる |
| epoch の間隔 | host（`epochTickMs`） | 値は Gasho の判断 |
| compile、`.cwasm` の書き出しと読み込み | shim | wasmtime を直に呼ぶ |
| SHA-256 の確かめ、cache の場所と書き方、壊れたファイルの消し方 | host | wasmtime に触らない Gasho のロジック |
| component を 1 つずつ、小さい順に compile する順番 | host | 同上（`gsw_compile` は頼まれたらすぐ始める） |
| import の linker、resource の型と表、値の JSON との変換 | shim | bindings に当たる |
| getter を、host が渡したデータ（`$obj`）から答える | shim | 要求の往復を減らすための、意味を持たない仕組み |
| import の中身（host・github・process・sessions・daemons・shared・ui-host・screen・…） | host | Gasho のロジック |
| screen の権限、GitHub の引数の検査、`github.write` を許す呼び出しの判断 | host | 同上。shim は要求ごとに `call`（どの呼び出しの task group か）を付ける |
| どの import を link するか（`sessions.conversation` を link しない、など） | host（`imports`） | 判断は host |
| WASI の囲いの仕組み（preopen、環境・引数・ネットワークなし、stdout と stderr を行に分ける） | shim | wasmtime-wasi を直に呼ぶ |
| どのフォルダーを見せるか、1 行の上限、行の整え方（空の行を捨てるなど）、ログの形 | host | 値と言葉は host |
| メモリー・テーブル・instance の数の上限の数え方（`ResourceLimiter`） | shim | wasmtime の trait の中で、その場で答える必要がある |
| 上限の値、1 回に写せる量（`hostcallBytes`） | host（`limits`） | 値は Gasho の判断 |
| 続けて動ける時間の見張り（call hook と epoch の callback） | shim | callback は wasmtime の中で同期に呼ばれ、host に聞けない |
| その時間の値（最低 `runMs`、呼び出しごとの `limit_ms`、待ちとみなす `pauseMs`） | host | 「進行中の呼び出しのうちいちばん長いもの（`runMs` より短くはしない）」という組み合わせ方だけは shim にある |
| trap の理由（超過・時間切れ・写しすぎ・guest の trap・原因の 1 行・全体） | shim が事実を渡す | 人に見せる文と優先順（`errors.rs`）は host |
| view の作成・更新・破棄の順、同時の render、close が追い越すこと（`views.rs`・`asked.rs`） | host | Gasho のロジック。shim は export の呼び出しと `gsw_drop` だけ |
| view の tree の検査と protocol の形への変換（`tree.rs`・`tree_2.rs`） | host | 同上。shim は tree を WIT のままの JSON で渡す |
| screen への依頼をためて後で送る、redraw をまとめる（`screens.rs`・`redraws.rs`） | host | 同上 |
| プロセスの起動と停止、`run` の上限 | host | 同上。stdin・stdout はバイト列で受け渡す |
| 作り直し・backoff・crash の回数、drain | host | 同上 |

## 試験

```sh
CARGO_TARGET_DIR=$HOME/repos/Gasho.Daemon-worktrees/exp-target wasm-shim/tests/run.sh
```

`tests/host.c`（C で書いた試験だけの host）が、`wasm-host/probe`（2.2 と 2.1 の WIT）と `plugin-host/probe` の component、`wasm-host/tests` の文で書いた component を動かします。取り消しだけは probe に無いので、`tests/guest/` の component で確かめます。`wat`（文で書いた component）は試験のときだけの feature です。
