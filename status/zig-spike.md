<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Zig 版の技術の試行（Zig 0.17.1、Linux x86-64）

小さなプログラムを手元で動かして確かめた結果と、何で実現するかの決め。

| 項目 | 結果 | 決め（実現の手段） |
|---|---|---|
| 並行処理・取り消し | `Io.Threaded` で `Group.concurrent` を 200 本、`Queue`、ブロックした read の `Future.cancel` が `error.Canceled` で戻る | **標準** `std.Io`（Threaded）。仕事 1 つ＝スレッド 1 本。状態は所有者ごとの `Io.Mutex`。`Io.Evented`（io_uring）は net・process が未完成なので使わない |
| TLS の WebSocket client | 自己署名の server に対し、CA と名前の検査が通り、3 MiB の 1 フレームを受け取れた。違う CA は `TlsCertificateNotVerified`、違う名前は `CertificateHostMismatch` | **標準** `std.crypto.tls.Client` ＋ WebSocket は自前（RFC 6455）。CA は Mozilla の束（`zig/vendor/cacert.pem`、SHA-256 固定）を `@embedFile`。Rust 版の `webpki-roots` と同じく、システムの証明書は見ない |
| HTTP server（Unix・TCP） | どちらも `std.http.Server` で応答できた | **標準** `std.Io.net` ＋ `std.http.Server` |
| PTY・子プロセス | `openpty`＋`fork`＋`setsid`＋`TIOCSCTTY`＋`execve` で入出力と終了コード。`std.process.spawn` の `pgid=0` でプロセスグループにシグナル | **libc**（PTY。`std.process.SpawnOptions` に setsid と TIOCSCTTY が無い）。ふつうの子は `std.process.spawn` |
| inotify | `inotify_init1` で作成の通知と名前を読めた | **標準** `std.os.linux`。macOS は kqueue（`std.c`）で書く（`notify` crate の代わり） |
| 時間切れ | `Io.Timeout`／`Io.Select` で仕事と sleep を競わせる | **標準**（`base/task.zig` にまとめる） |
| gzip | `std.compress.flate` で圧縮・展開の往復 | **標準**。注意：出力の Writer は 8 バイトより大きいバッファが要る（`Allocating.initCapacity`） |
| SHA-256・base64 | 既知の値と一致 | **標準** |
| 正規表現 | Rust の `regex` を接着層経由で呼べた（`(?i)`・`\b`・捕捉） | **Rust の接着層**（`zig/shim`）。Zig の標準に無く、利用者が書く matcher も同じ意味になる |
| NFC | `e`+結合アクセント → `é` | **Rust の接着層**（`unicode-normalization`） |
| 文字コードの判定・変換 | Shift_JIS を推定できた。Rust 版（files.rs）は UTF-8 と BOM を先に見て、残りを `chardetng`（TLD `jp`、UTF-8・ISO-2022-JP は拒否）に当てさせ、`encoding_rs` で BOM なしで読む | **Rust の接着層**（推定と変換だけ。判断の流れは Zig に書く） |
| 端末の画面 | `alacritty_terminal` を接着層経由で動かし、DSR への応答と画面の文字を読めた | **Rust の接着層**。画面の読み取りの違いが、対話の判定（`dialogs`・`screen`）にそのまま響くため。libvterm は挙動が違う |
| C の静的ライブラリ | Rust の staticlib を `zig build-exe` に渡し、`-lc -lunwind` でリンクできた（11 MB の .a） | build.zig が `cargo build --offline --locked` を呼ぶ |

## 版の固定とオフライン

- Zig の外部パッケージは無い。
- Rust の接着層は `zig/shim/Cargo.lock`（版と SHA-256 の checksum。根の `Cargo.lock` と同じ版）。一度 `cargo fetch --locked` すれば、以後は `--offline` でビルドできる。
- CA の束：`zig/vendor/cacert.pem`（curl.se/ca/cacert.pem、Mozilla 2026-12-03、SHA-256 `e356a5219f234da64b8589947e3a6f1ed9fc0906358c8d354d804bf3c0ff2f12`）。
- WebAssembly は `wasm-shim/`（別の作業）を、接着層の依存に足して 1 つの静的ライブラリにする（Rust の静的ライブラリを 2 つ並べると std が重複する）。試行の時点では `exp/rewrite-shim` にコミットが無く、C の静的ライブラリのリンクは接着層で確かめた。

## 当たった落とし穴

- `std.Io.async` は CPU の数しだいで、その場で呼び出し元のスレッドで走る。裏の仕事は必ず `concurrent` を使う。
- `Future.cancel` のあと、取り消しは次の 1 回の取り消し点だけに届く。`error.Canceled` を握りつぶさない。
- flate の `Compress.init` は出力のバッファが小さいと assert で落ちる。
