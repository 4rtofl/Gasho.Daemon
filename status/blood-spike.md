<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Blood の試作（4rtofl/Gasho.Epic#2122、作業：blood-foundation）

Blood v0.0.28。どれも小さなプログラムを Linux x86_64 で実際に動かして確かめました。

## 結果と決めたこと

| 対象 | 実現する手段 | 理由・確かめたこと |
|---|---|---|
| TLS | `blood/native/`（Rust の静的ライブラリ）で rustls 0.23.46 + webpki-roots 1.0.12 を sans-IO の形で呼ぶ | Rust 版と同じ crate・同じ信頼のルートになる。OpenSSL は開発用のヘッダーが無く、ルートも OS 依存になる。Blood の `tls` パッケージは TLS 1.3 だけで未監査。試作で、自分で立てた CA を足したときだけ接続でき、足さないと `UnknownIssuer` になることを確かめた |
| WebSocket・HTTP（server・client） | Blood で自前 | 依存は大きく、Rust 版と同じ応答にする必要がある。TLS + WebSocket の echo は通った |
| Unix ソケット | `std.sys.Unix`（listen・connect）+ `std.sys.Net`（accept・send・recv） | 別スレッドでは `Unix` service が使えないので、ワーカーでは `Net` を使う |
| TCP | `std.sys.Net` | |
| 子プロセス | `std.sys.spawn_io`（stdin/stdout のパイプ・時間切れ・別プロセスグループ・`detached` = setsid・abort） | `cat` 相当の子の入出力と、時間切れのあとの kill を確かめた |
| PTY | libc を FFI で呼ぶ（`posix_openpt` → `fork` → `setsid` → `open` → `execv`） | 子で `tty` が `/dev/pts/N`、セッション ID が子の pid になる（制御端末が付く） |
| シグナル | `std.sys.Signals`（`Int`・`Term`） | 自分に SIGTERM を送って受けた。`Signals` service は main のスレッドで使う |
| ファイルの監視 | libc の inotify を FFI で呼ぶ | 作成と書き込みの通知が読めた |
| 同時の仕事 | `std.sys.Thread`（OS のスレッド）+ `std.sync.Shared<Mutex<T>>` + `Channel` | 下の「制約」を参照 |
| gzip・SHA-256・SHA-1・base64 | `std.compress.gzip`・`std.crypto`・`std.enc` | `sha256sum`・`base64` の出力と一致した |
| 正規表現 | `blood/native/` で regex 1.13.2（ゼロ幅の扱いと `\p{L}` を含めて同じ）。protocol の `pattern` は regress 0.10.5 | |
| NFC・文字コードの判定と変換 | `blood/native/` で unicode-normalization・encoding_rs・chardetng（Rust 版と同じ版） | NFC は試作で確かめた |
| C の静的ライブラリ | `package.blood` の `ffi: Ffi { symbols, linux: Link { libs, lib_dirs: ["vendor/lib"] } }` | 静的ライブラリをリンクして呼べた |
| 端末の画面 | 端末ホストの担当が決める。同じ理由で `alacritty_terminal` を `blood/native/` に足すのを勧める | Rust 版と同じ画面になる。`vt` パッケージは、同じ動きになる保証が無い |
| JSON | Blood で自前（`serde_json` の `preserve_order`・`float_roundtrip` に合わせる） | `std.json` はキーの順序と数の表し方を合わせられない |

版の固定は `blood/native/Cargo.toml` の `=` 指定と `blood/native/Cargo.lock`（ハッシュつき）です。cargo のキャッシュがあれば `--offline` でビルドできます。Blood の外部パッケージは使いません。

## 制約（このあとの作業に効くもの）

- ワーカースレッドが使える service は `shareable` のものだけ（`Fs`・`Net`・`Process`・`Stdio`・`Clock`・`Dns`・`Poll`・`Threads`・`Random` と、`shareable extern service` の C）。`Unix`・`Env`・`Signals`・`Tasks` は使えない。環境変数は起動のときに読んで持ち回る
- `std.tasks` の fork は `PoolTasks` の幅に並ぶので、待ち続ける仕事には使えない。長く生きる仕事は `std.sys.Thread` で起こす
- `Thread<T>` と `std.os.Fd` は linear。`?` で抜ける道を含めて、作ったらすぐ `defer` で始末する。`Thread.spawn` の失敗の値は、渡した引数（linear）を持つので取り出して始末する
- `provide { std.sys.Host }` は main・test だけ。helper は `needs` で受け取る
- Blood v0.0.28 はビルドが速い（試作の build は 1 秒前後）
