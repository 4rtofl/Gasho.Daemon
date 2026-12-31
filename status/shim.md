<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# shim（wasm-shim/）の状態

できました。C の試験（`wasm-shim/tests/host.c`、1101 件の確かめ）と、`src/limits.rs` の試験 4 件（`cargo test --manifest-path wasm-shim/Cargo.toml`）が通ります。`unported` はありません。Rust の試験ごとの扱いは `status/tests-shim.tsv` です（`skipped` の Gasho のロジックの試験は、Zig・Blood の作業で移してください）。契約は `wasm-shim/include/gasho_wasm.h`（先に全部読んでください）、置き場所の表は `wasm-shim/README.md` です。

ブランチ `exp/rewrite-shim` にあります。Zig・Blood のブランチは、`git merge origin/exp/rewrite-shim` で取り込めます（足すのは `wasm-shim/` と `status/` だけ）。

## ビルドとリンク

```sh
CARGO_TARGET_DIR=$HOME/repos/Gasho.Daemon-worktrees/exp-target \
  systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 -- \
  ~/.cargo/bin/cargo build --release -j3 --manifest-path wasm-shim/Cargo.toml
```

できるもの（`exp-target/release/`）：`libgasho_wasm_shim.a` と `libgasho_wasm_shim.so`。

- 静的リンク（Linux）：`libgasho_wasm_shim.a -lgcc_s -lutil -lrt -lpthread -lm -ldl -lc`。Zig なら `addObjectFile` に `.a` を渡し、`linkLibC` と `gcc_s`（unwind に要る）をリンクする
- 共有：`-L exp-target/release -lgasho_wasm_shim`。配るときは `.so` の置き場所（rpath）が要る
- macOS はまだ確かめていない（コードは pipe を使う分岐がある。`-framework CoreFoundation` などが要るかは `cargo rustc --crate-type staticlib -- --print native-static-libs` で見る）

## 呼ぶ順番の例

```c
gsw_host *h = gsw_host_new(NULL, 0);
int fd = gsw_event_fd(h);                       // 自分の event loop で POLLIN を待つ
// compile（cache に .cwasm があれば gsw_component_load_file）
gsw_compile(h, tag, wasm, len);                 // → {"ev":"compiled","tag":…,"component":C}
gsw_component_serialize(h, C, &code, &n);       // 別名に書いて rename する
uint64_t i = gsw_instantiate(h, C, cfg, n);     // → {"ev":"instantiated","inst":i,"ok":true}
gsw_call(h, i, 1, "gasho:plugin/lifecycle", "init", "[]", 2, 0);
//   → {"ev":"request","inst":i,"req":r,"call":1,"iface":"gasho:plugin/host","func":"log","args":["info","…"]}
gsw_reply(h, i, r, NULL, 0);
//   → {"ev":"done","inst":i,"call":1,"ok":{"ok":null}}
gsw_call(h, i, 2, "gasho:plugin/lifecycle", "run", "[]", 2, 0);   // 返るまで走り続ける
gsw_call(h, i, 3, "gasho:plugin/methods", "call", args, n, 120000); // 並行して呼べる
…
gsw_close(h, i);                                // → 残りの "done"、"ended"
gsw_host_free(h);
```

`cfg` の形はヘッダーの `gsw_instantiate` にあります。Rust 版の値は、`memoryBytes` 512 MiB、`tableElements` 2^20、`memories` 8、`tables` と `instances` 1000、`hostcallBytes` 64 MiB、`runMs` 5000、`pauseMs` 1000、`epochTickMs` 10、`maxLogLine` 16384。

`args` は WIT の引数の順の JSON の配列です。値の形はヘッダーの「WIT values as JSON」にあります。`methods.call` なら `["echo","{\"x\":1}",{"$obj":{"kind":"read","caller":"app","machine":null,"session":null}}]`。

## 知っておくこと

- import の要求は、すべて host が答える必要があります（`screen.toast` のような戻り値の無いものも、`len 0` で答える）。同期の import は、答えるまで guest の thread が待ちます
- getter（`session.id` など）は、resource を渡すときに `$obj` にデータを入れると、要求になりません。view-context の `session`・`worktree`・`app` は `$obj` の中に入れ子で入れられます。引数のある method（`app-info.kept`）は要求になります
- host の resource の番号（`rep`）は、`child`・`asked` のように drop を知りたいものに 0 でない値を付けます
- `call` は「その import が、どの `gsw_call` から始まった task か」です（答えた後に残った task も同じ番号）。Rust の `groups.rs` の代わりに、write を許す呼び出しの番号を host が覚えて比べます
- Rust の `Serve::run` と同じく、呼び出しが trap すると instance は終わり、残りの `done`（`error`）の後に `ended` が来ます
- Rust の `Why::ended` は、`exceeded` → `cut` → `copied` → その他（`rootCause` の 1 行目、ログには `message`）の順です。`Why::not_started` は、`guest` が true なら `ended` と同じ、false なら「component を始められませんでした：」+ `message`
- 読み込んだ `.cwasm` は、component が生きているあいだ mmap されます。同じファイルに上書きすると落ちます（別名に書いて rename する）
- `gsw_reply` に型の合わない値を渡すと、guest が trap します

## Rust 版と違う所

- import と export は、bindgen ではなく wasmtime の動的な `Val` で呼びます。速さは Rust 版より遅くなる可能性があります（値を JSON にして thread をまたぐ）。計測の結果を読むときに、この分を言語の差と取り違えないでください
- `panic = "unwind"` です（境界でパニックを捕まえるため。Rust 版は `abort`）
