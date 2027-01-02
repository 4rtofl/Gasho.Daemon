<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Gasho.Daemon

Gasho の gasho-daemon（Claude Code のセッションを起動し、Gasho サーバーにつなぐマシンごとのプロセス）を、Rust で書くリポジトリです。
全部の機能がそろうまでは、4rtofl/Gasho.Legacy（旧モノレポ）の `apps/daemon` の TypeScript の gasho-daemon が動いています（切り替えの計画は #11）。

入れ方と、TS 版からの切り替えは [docs/install.md](docs/install.md) にあります（`curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh`）。Windows は [docs/windows.md](docs/windows.md) にあります。

## 中身

| フォルダー | 中身 |
|---|---|
| `daemon/` | Rust の `gasho-daemon`。TS 版から段階ごとに移している途中（#11）。今は Gasho サーバーへの登録とつなぎ方、セッションの一覧、hooks と status line の報告の受け口（#2）、会話・トークン・ファイル・git・スキル（#3）、セッションの起動・文字の入力・名前の変更・終了・削除、worktree の削除、`gasho-daemon session`・`worktree`・`attach`（#4）、Codex のセッション（#6）、Antigravity のセッション（`agy acp`、#97）と worktree の外への書き込みの hook（`antigravity-hooks`、#129）、休止と再開・フォーク・過去の会話からの再開・モデルの一覧・フォルダーとリポジトリの操作（#5）、プラグインの daemon の部分（#7）、`service`・`doctor`・`hooks` と Gasho からの更新（#8）、install.sh から流す `install`（#25）、GitHub Releases からの更新と `update`（#26）、ブラウザーのターミナルで開くセッションのフォルダーのログインシェル（`shells.rs`、#100）、GitHub の出来事で起動する自動処理と `automation`（#157）、AI を呼ばずに会話の画面を確かめる、エージェントのモック（`GASHO_MOCK_AGENTS=1`、`mock-agent`、#197）、返答の中の図のための MCP のサーバー（`mcp`、#201）、API 接続のアカウントと `account`（#213）、Antigravity のアカウントと画面からの API 接続の登録（#231）、セッションのタブの固定（`pinned-sessions.json`、#238）、時刻を決めて送るメッセージの予約と `session send --at`・`session scheduled`・`session unschedule`（`scheduled-messages.json`、#303）、セッションが質問で止まったとき・ターンを終えたときに起動する自動処理と、CLI から質問に答える `session answer`（#371）、どのエージェントのセッションでも、確認待ちで聞いている内容（質問・許可・計画の承認）を見られる `session list`（#573） |
| `terminal-host/` | `gasho-terminal-host`。セッションの端末、status line の中継（`statusline-relay`）、worktree の hook（`worktree-guard-hook`）、チャットの Read を添付だけに絞る hook（`chat-read-hook`） |
| `g2rusl/` | エージェントが返答に置く、動く部品の言葉 G2RUSL の文を読み、検査し、計算する crate（4rtofl/Gasho.Epic#1460、#409）。計算だけをし、画面・ファイル・ネットワーク・時計に触れない。gasho-daemon の検査と Gasho.GPUI の表示が使う（`g2rusl/README.md`） |
| `log/` | 実行ログを書く・読む crate `gasho-log`（4rtofl/Gasho.Epic#2232、#637）。1 行 1 JSON のファイルを、1 日ごとか 10 MB で切り替え、圧縮し、30 日か合計 50 MB で消す。書く前に秘密を伏せる。Gasho.Senju と Gasho.GPUI も使い、伏せ字の例 `log/testdata/redact.json` は Gasho.Hub と Gasho.iOS も使う |
| `machine/` | 動いているマシンの印と OS の種類を読む crate（`gasho-machine`、#641）。印は `~/.local/share/gasho/machine-mark`（Windows は `%LOCALAPPDATA%\gasho\machine-mark`）の乱数で、先に動いたものが作る。gasho-daemon と gasho-senju が使い、gasho-hub は同じ約束を Go で書く |
| `protocol/` | Gasho の protocol の Rust の型（`gasho-protocol`）。Gasho のどの通信の型も、元はここの `schema/protocol.ts`（TypeScript）で、そこから作る（`protocol/README.md`） |
| `protocol-client/` | 同じ `protocol.ts` から作る、画面のアプリと gasho-hub のあいだの Rust の型（`gasho-client-protocol`）。知らない項目を読み飛ばす。gasho-daemon は使わない |
| `protogen/` | protocol の JSON Schema から Rust の型を作る道具 |
| `claude-plugin/` | gasho-daemon が起動するセッションに `--plugin-dir` で読ませるスキル。4rtofl/Gasho.Legacy の `apps/daemon/claude-plugin`（8720bef）の写しに、自動処理を作るスキル（`manage-gasho-automations`）を足したもの |
| `os/` | OS に頼むこと（プロセス、ターミナル、プロセスの間の通信、ファイルの権限とリンク）を、macOS・Linux（`src/unix/`）と Windows（`src/windows/`）で同じ名前の関数にまとめた crate `gasho-os`（[docs/windows.md](docs/windows.md)） |
| `service/` | Windows でサインインのときに起動し、gasho-daemon を動かし続ける `gasho-daemon-service`（systemd・launchd の代わり） |
| `scripts/` | リリースのファイル（tarball・`manifest.json`・`install.sh`）を作る処理（`native.ts`・`pack.ts`、install.sh のひな形 `install.sh`、Mac の gasho-daemon と gasho-terminal-host の署名と公証 `sign.ts`）と確かめる処理（`check-release.ts`・`check-install.sh`・`check-session.sh`・`install.test.ts`・`sign.test.ts`）、更新を確かめる道具（`serve-releases.ts`・`next-release.ts`・`check-update.sh`）、GitHub Releases への公開の処理（`release.ts`） |
| `docs/` | 入れ方（`install.md`）、アカウントの認証情報の守り方（`accounts.md`）、エージェントのモックの有効にし方と見本の会話（`mock-agents.md`）、Codex のセッションを codex-acp で動かす設定（`codex-acp.md`）、gasho-hub を通さずにつなぐ口（`direct-connection.md`）、ハードウェアモニタの読み方（`monitor.md`）、実行ログの場所と形と、残さないもの（`logs.md`） |

`terminal-host/` は、4rtofl/Gasho.Legacy の `apps/daemon/terminal-host` から履歴ごと移したものです。Rust 版に切り替えるまでは、配っている gasho-daemon は Gasho.Legacy の側をビルドして使います。Gasho.Legacy の側を直したときは、ここにも同じ直しを入れます。

## 確かめ方

Rust の版は `rust-toolchain.toml` で決めています。CI は、次の 3 つを Linux（x64）と Mac（arm64）で流します（fmt は Linux だけ）。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

CI の test は `-- --test-threads=16` を付けて、ランナーのコアの数より多くを同時に流します。試験の多くは計算ではなく待つ（偽の Claude Code の返事や時間切れ）ので、コアの数のままだと待つ時間が積み重なります。

protocol の型（`protocol/src/generated.rs`）は、CI の `protocol` の job が、`protocol/generate.sh` で作り直したものと同じかを確かめます（Node.js が要ります）。

スクリプトのテスト（install.sh と、リリースが install.sh に版と SHA-256 を書き込む処理、更新を確かめる道具）は Node.js 24 で流します。

```sh
node --test scripts/*.test.ts
```

## リリース（GitHub Releases）

Rust の gasho-daemon は 1.0.0 から、このリポジトリの GitHub Releases に、マシンごとの tarball として置きます（#11 の 2026-12-02 のコメント）。npm には公開しません（TS 版は今までどおり npm の `@4rtofl/gasho-daemon` の 0.y.z）。1 つのリリース（tag は `daemon-v<版>`）に置くものは次のとおりです。

| ファイル | 中身 |
|---|---|
| `gasho-daemon-darwin-arm64.tar.gz`・`gasho-daemon-linux-x64.tar.gz` | `gasho-daemon`・`gasho-terminal-host`・`claude-plugin/` が、展開すると一番上に平らに並ぶ（上にフォルダーは無い）。Linux は musl で静的にリンク。darwin-arm64 の gasho-daemon と gasho-terminal-host は、Apple の Developer ID で署名し、公証に通す（下の「署名と公証」）。gasho-daemon は gasho-terminal-host と `claude-plugin/` を自分と同じフォルダーに探す |
| `gasho-daemon-windows-x64.tar.gz` | `gasho-daemon.exe`・`gasho-terminal-host.exe`・`gasho-daemon-service.exe`・`claude-plugin/`。C の実行時ライブラリーは静的にリンク。署名はしていない |
| `gasho-plugin-host-windows-x64.tar.gz` | `gasho-plugin-host.exe` だけ。Windows の gasho-hub が使う（[docs/plugin-host.md](docs/plugin-host.md)）。`manifest.json` では `platforms` でなく `pluginHost` に入る |
| `manifest.json` | `{ "version": "1.0.0", "platforms": { "linux-x64": { "file": "gasho-daemon-linux-x64.tar.gz", "sha256": "…", "size": … }, … } }`。gasho-daemon の更新（#26）が、取った tarball をこれで確かめる |
| `install.sh` | `scripts/install.sh` に、その版と各 tarball の SHA-256 を書き込んだもの（`pack.ts` の `installScript`）。このマシンの tarball を取って確かめ、展開した `gasho-daemon install` を流す（[docs/install.md](docs/install.md)） |
| `install.ps1` | `scripts/install.ps1` に、その版と windows-x64 の tarball の SHA-256 を書き込んだもの |

install.sh と gasho-daemon は、これらのファイルを `https://gasho.4rtofl.org/daemon/` から取ります。返すのは Cloudflare Worker です（[infra/install/README.md](infra/install/README.md)）。

各 tarball の出どころは artifact attestations で確かめられます（GitHub CLI が要る）。

```sh
gh attestation verify gasho-daemon-linux-x64.tar.gz -R 4rtofl/Gasho.Daemon
```

手元で作るとき（cargo と Node.js 24 が要る）：

```sh
node scripts/native.ts               # このマシンの分を native/ に作る（リリースは native.ts <platform>-<arch> を各マシンで）
node scripts/pack.ts                 # dist/release に tarball・manifest.json・install.sh を作る。版は daemon/src/daemon.rs の DAEMON_VERSION
node scripts/check-release.ts        # manifest.json・install.sh の SHA-256・大きさと tarball の中身を確かめ、このマシンの分を展開して流す
```

PR の CI では、Linux の分を `native (linux-x64)` の job が、Mac の分を `darwin-arm64` の job が作り、`package` の job が両方を tarball・`manifest.json`・`install.sh` にして、`tarball (linux-x64)` の job が `check-release.ts` を流します（展開した `gasho-daemon version` が `DAEMON_VERSION` を返し、`gasho-terminal-host --version` が動く）。`install.sh (linux-x64)` の job は、`scripts/*.test.ts` と、runner のホームに install.sh で入れる `scripts/check-install.sh` を流します（SHA-256 が合わない tarball では何も変えずに止まる）。

Mac の分は、macOS のランナーの空きを何度も待たないように、`darwin-arm64` の 1 つの job の中で続けて確かめます。リリースが `release.yml` でするのと同じに、Mac の分だけを `pack.ts` で包んで `check-release.ts` を流し（gasho-daemon と gasho-terminal-host が hardened runtime と識別子と証明書で署名されている）、`scripts/*.test.ts` と `scripts/check-install.sh` を流します（つながらない Gasho サーバーへの登録を置いて、launchd が起動した daemon に `gasho-daemon session list` が届き、その daemon が下の「署名と公証」の写しから動いているまで。そのあと、エージェントのモックのセッションをその daemon に起動させ、gasho-daemon の下で gasho-terminal-host が、その下でモックの Claude Code が動くことを `scripts/check-session.sh` で確かめる）。続けて `scripts/ci-darwin-reset.sh` で入れたものを消し、`scripts/check-update.sh` で更新を確かめます。CI は、その場で作った証明書で署名します（下の「署名と公証」の `trial`）。PR の CI のこの Mac のビルドは、`Cargo.toml` の `ci` の profile（release の profile から、最適化（`opt-level`）と `lto` を外し、`codegen-units` を増やしたもの。`GASHO_CARGO_PROFILE=ci`）で作ります。署名・hardened runtime・識別子は release と同じで、リリースのビルドは release の profile のままです。main への push の CI では、`darwin-arm64` は clippy と test（キャッシュの保存）だけを流し、Mac の分を作りません。そのとき `package` は Linux の分だけを包みます。

### 署名と公証

macOS は、gasho-daemon に許したフォルダーへのアクセス（書類・ダウンロードなど。TCC）を、launchd が最初に起動したプログラムの場所（責任プロセスの場所。あとで exec し直しても変わらない）と、その署名の条件（designated requirement）で覚えます。リンカーが付ける ad-hoc 署名の条件は中身のハッシュなので、更新のたびに確認が出直します（4rtofl/Gasho.Epic#349）。また、ブラウザーで落とした tarball の中身は、Apple の公証（notarization）に通っていないと Gatekeeper に止められます（`install.sh` は curl で落とすので止められません）。そこで次をそろえます（4rtofl/Gasho.Epic#1046）。

- 署名: リリースの darwin-arm64 の gasho-daemon と gasho-terminal-host を、Apple の Developer ID Application の証明書で、hardened runtime（`--options runtime`）と Apple のタイムスタンプ（`--timestamp`）を付けて署名する（`scripts/sign.ts`。`native.ts` が呼ぶ）。識別子は、gasho-daemon が `org.4rtofl.gasho-daemon`、gasho-terminal-host が `org.4rtofl.gasho-terminal-host`。`codesign -d -r- gasho-daemon` の条件は `identifier "org.4rtofl.gasho-daemon" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */ and certificate leaf[subject.OU] = <Team ID>` になり、識別子と Team ID だけで決まる。版をまたいでも、証明書を作り直しても変わらない。署名のあと `sign.ts` が、この条件と、`codesign -dv --verbose=4` の `flags=0x10000(runtime)`・`Authority=Developer ID Application: …`・`Timestamp=` を確かめ、違えば止まる。TCC は今までどおり gasho-daemon に聞く。gasho-terminal-host は、公証に通すために署名する
- 公証: 2 つを 1 つの zip にまとめて `xcrun notarytool submit --wait`（App Store Connect API のチームのキー）に出し、Accepted でなければ `notarytool log` を出して止まる。単体のプログラムには公証の ticket を staple できないので、Gatekeeper はネットで公証を確かめる。tarball の形は変えない
- hardened runtime: gasho-daemon には、プラグインの component を wasmtime で動かすための entitlement（`com.apple.security.cs.allow-jit` と `com.apple.security.cs.allow-unsigned-executable-memory`。`scripts/gasho-daemon.entitlements`）を付ける。wasmtime はコードを置くメモリを `MAP_JIT` なしで確保するので、`allow-jit` だけだと、SIP（System Integrity Protection）が有効な Mac では、component を動かしたときに macOS が gasho-daemon を強制終了する（4rtofl/Gasho.Epic#1319）。gasho-terminal-host には付けない。どちらも、`DYLD_*` の環境変数・Apple と自分のチームのほかが署名したライブラリ・ほかのプロセスへのデバッガーは使わない。子のプロセス（gasho-terminal-host、エージェント、git、シェル）は、それぞれのプログラムの署名で動く。CI は、hardened runtime で署名した版で、launchd が下の写しを起動すること、写しが `current` の版になること、gasho-terminal-host とその下のエージェントの起動を確かめる（上の「確かめ方」）
- 場所: launchd のエージェントは、版によらない写し `~/.local/share/gasho/daemon/gasho-daemon`（`GASHO_DAEMON_HOME` の下）を直接起動する（`install.rs` の `copy_argv`。Mac だけ）。写しは `run` の最初、試しの期間の扱いより前に、`current` の版と比べ、違えば `current` の gasho-daemon を同じ場所に置いて（別のファイルに写してから名前を変える）、そこから起動し直す（`copy_start`）。`current` が TS 版なら、PATH の最初の `node` で TS 版の `lib/cli.js` を起動する。そのため、更新でも、試しの期間に前の版へ戻ったときも、TS 版や前の 1.x が `current` を切り替えたときも、`current` の版が同じ場所から動く。写しから動いている gasho-daemon は、gasho-terminal-host と `claude-plugin/` を、自分の版の `versions/<版>/` に探す。写せなかったときは、`current` の版のフォルダーから動く（launchd が起動したのは写しなので、macOS は写しの場所で許可を覚えたまま）。`gasho-daemon install` と `service install` は、写しを置いてから設定ファイルを書く。署名はプログラムのファイルの中にあるので、写しも同じ署名と公証のまま動く

1.110.0 までは、launchd が `/bin/sh` で `current/gasho-daemon` を起動し、それが写しを起動し直していました。macOS は最初に起動した `versions/<版>/gasho-daemon` の場所で許可を覚えるので、版ごとに確認が出直しました（4rtofl/Gasho.Epic#1192）。launchd は設定ファイルを読み込み直すまで前の形で起動するので、すでに入っている Mac では、新しい版が試しの期間を終えたあと（試しでない起動でも）、`service install` が書いたままの前の形のファイルを写しを起動する形に書き直し、前のファイルを `.bak` に残します（`self_update.rs` の `settle_service`）。daemon は止めず、launchd は次のログインから新しい形で起動します。すぐ切り替えるときは `gasho-daemon service install` を流します。それまでは、前の形のまま `current` の版が写しを起動し直します。書き直したあとに 1.110.0 までの版へ戻すと、その版は新しい形のファイルを知らないので、画面からは更新できず、install.sh を流すよう出ます（TS 版に戻したときと同じ）。試しの期間に前の版へ戻ったときは、まだ書き直していないので、そのまま画面から更新できます。写しへ移る 1 回目と、ad-hoc 署名の版から Developer ID の版へ移る 1 回目は、確認が出ます。

どう署名するかは、環境変数 `GASHO_SIGNING` と secret で決まります（`sign.ts` の `signingOf`）。

- 無い（リリース）: 6 つの secret（下の「公開に要る設定」）がすべてあれば、Developer ID で署名し、公証に通す。署名か公証に失敗したら、リリースが止まる。1 つでも無ければ、ad-hoc 署名のまま公開し、足りない secret の名前を warning（`gasho-daemon is not signed with Developer ID`）に出す
- `trial`（CI の `darwin-arm64`）: その run だけの証明書を、使い捨てのキーチェーンと一緒に作って消す。hardened runtime と識別子はリリースと同じで、タイムスタンプは付けず、公証に出さない。secret は読まない
- `ad-hoc`（CI の次の版のビルド）: 署名せず、warning も出さない

secret は、`release.yml` の darwin-arm64 の job の、`native.ts` の step にだけ渡します。PR の CI と、cargo（依存の crate の build script）には渡しません。リリースの `check-release.ts` は Linux で流れ、Linux の tarball しか動かさないので、darwin-arm64 の job が、その分だけを包んで `check-release.ts` を流します。6 つがそろうときは `GASHO_SIGNING_REQUIRED=developer-id` で、2 つのプログラムが Developer ID と `APPLE_TEAM_ID` の Team ID の条件、hardened runtime、タイムスタンプで署名されていることを求めます。CI の `darwin-arm64` の tarball の step は `GASHO_SIGNING_REQUIRED=trial` で、証明書と識別子の条件と hardened runtime を求めます。

### service と更新

`gasho-daemon install`（install.sh が流す。[docs/install.md](docs/install.md)）は、リリースを `~/.local/share/gasho/daemon/versions/<版>/`（`GASHO_DAEMON_HOME`）に tarball と同じ平らな形で置き、`current` と `~/.local/bin/gasho-daemon` をそこに向けて、常駐の設定ファイルを書きます。Linux では、`/bin/sh` が、`current/gasho-daemon` があればそれを、無ければ TS 版の `node current/node_modules/@4rtofl/gasho-daemon/lib/cli.js` を `run` で起動するので、Rust 版と TS 版のどちらに `current` を切り替えても、同じファイルで起動します（`install.rs` の `SERVICE_SCRIPT`）。Mac では、launchd が `~/.local/share/gasho/daemon/gasho-daemon` の写しを起動し、写しが同じように `current` の版を起動します（上の「署名と公証」）。`current`・`update.json`・`trial.json`・`rollback.json`・`last-error.json` は TS 版と同じ形で読み書きします。

- 別の版（TS 版の 0.x、前の 1.x）が入っているときは、更新と同じ形で引き継ぎ（`trial.json` を書いて `current` を切り替え、起動し直す）、試しの期間の結果を待って出す。戻ったときは 1、待つあいだに結果が出なければ 2 で終わる
- 切り替えの前に TS 版が起動したセッションのスキルのため、`versions/<版>/node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon` に `gasho-daemon` へのリンクを置く。TS 版に戻したとき、TS 版が Rust 版を入っている版と見るように、`versions/<版>/node_modules/@4rtofl/gasho-daemon/native/<マシン>/gasho-daemon` にも置く（全部のマシンが切り替わってしばらくしたら外す）
- `service install` は、入っている版（`current`）の常駐の設定ファイルを書き直して起動し直すだけ。何も入れない
- `register` は、常駐の設定ファイルがあれば常駐を始める（登録コードを付けずに install.sh を流したとき）

更新（Gasho の画面の「更新」（`daemon.update`）と `gasho-daemon update`）は、`versions/<版>` に無ければ `GASHO_DAEMON_RELEASES`（既定は `https://gasho.4rtofl.org/daemon`）から 1.x のリリースを取ります（`release.rs`：`manifest.json` を読み、このマシンの tarball を取って大きさと SHA-256 を確かめ、`versions/` の隠したところに展開してから `versions/<版>` に rename する）。npm は使いません。そのバイナリ（TS 版の 0.x なら `node lib/cli.js`）で `version` を流して確かめ、送るのを待っている入力が無くなってから `trial.json` を書いて `current` を切り替え、75 で終わります。service の仕組みが新しい版を起動します。`gasho-daemon update` は control socket（`daemon.status`・`daemon.update`）で頼み、試しの期間が済むまで待ちます（[docs/install.md](docs/install.md) の「更新」）。

### 試しの期間（TS 版と Rust 版が互いに戻れる前提）

更新で起動した版は、試しの期間（60 秒、`GASHO_DAEMON_PROBATION_MS`）を終えて hooks の待ち受け（state のフォルダーの socket `hooks-7741.sock`）が答えるまで確定しません。確定する前に止まった版は、次の起動で前の版に戻ります。この戻しは、新しい版が自分で行います（TS 版の `startOnTrial`）。そのため、TS 版から Rust 版へ、Rust 版から TS 版へ自動で戻れるのは、両方が次のことを守るときだけです（#8）。

- `gasho-daemon run` は、service として動いているとき、**設定やネットワークより先に** `trial.json` を扱う（`main.rs` の `run_daemon`、`self_update.rs` の `start_on_trial`）。`starts` を数え、すでに 1 回起動していて確定していなければ、`current` を前の版に戻して `rollback.json` に理由を書き、75 で終わる。そこまでは落ちない（読めないファイルは試しが無いものとし、書けないものはログに書く）
- SIGTERM・Ctrl+C で止まったときは、失敗ではないので `starts` を 0 に戻す（次の起動でもう一度試す）。シグナルは、`starts` を数える前から受ける
- 確定するまでに落ちたときは、理由を `last-error.json` に書く（設定が読めない、同じ state のフォルダーの gasho-daemon がすでに動いている、panic、5 分のうちに起動が終わらない、確定の確かめで hooks の待ち受けが答えない）。前の版は、戻ったあと画面にその理由を出す

`current` を `hooks relay` の無い版（Rust 版の 1.11 まで、TS 版）に切り替えたとき（自動の戻し、Gasho からの前の版への更新）は、切り替えた版が `~/.claude/settings.json`（`GASHO_CLAUDE_DIR`）の relay の hook を、前の形（HTTP の hook、秘密はヘッダー）に書き戻します（`hooks.rs` の `fit_hooks_to_current`）。relay の hook のままでは、その版で hook がすべて失敗し、権限の確認が Gasho に出ないためです。`relay` の有無は、その版の `gasho-daemon help` の usage に `hooks relay` があるかで見ます。`hooks install --settings` で入れた別のファイルは書き戻しません。そのあと、この置き換えを持つ版（下の「hook の受け口」）に更新すると、起動したときに relay の hook に戻ります。

同じ state のフォルダーで動く gasho-daemon は 1 つだけです。起動の初めに `daemon.lock` のロックを取り、プロセスが終わるまで持ちます。取られていれば、`GASHO_HOOK_PORT` が違っても、ほかの記録を読まずに終わります。ファイルは残りますが、消さないでください（消すと、2 つが同時に動けてしまいます）。

### hook の受け口（4rtofl/Gasho.Epic#1425）

Claude Code の hook と status line の報告は、state のフォルダーの Unix socket `hooks-<番号>.sock`（番号は `GASHO_HOOK_PORT`、既定は 7741）で受けます。フォルダーは 0700、socket は 0600 で、持ち主だけが使えます。中を流れるのは、これまでと同じ HTTP です（`hooks.rs`）。

- `hooks relay <url>`（`~/.claude/settings.json` の hook）は、URL の番号から socket を決めてつなぐ。Gasho が始めたセッションでは、環境変数 `GASHO_HOOK_SOCKET` の socket につなぐ。設定の書き方は変わらないので、`hooks install` のやり直しは要らない
- 前の形の HTTP の hook（`"type": "http"`）は `127.0.0.1` の番号に送るので、質問のほかは届かない。gasho-daemon は、起動して socket を開いたあと、`~/.claude/settings.json`（`GASHO_CLAUDE_DIR`）に自分の番号の HTTP の hook があれば、`hooks install` と同じ形に置き換え、置き換える前の写し（`settings.json.gasho-backup-<時刻>`）のパスをログに出す（`hooks.rs` の `replace_http_hooks`、4rtofl/Gasho.Epic#1555）。無ければ何も書かない。読めない・書けないときも起動は続け、わけをログに出す。`hooks install --settings` で入れた別のファイルは置き換えないので、`hooks install --settings <ファイル>` をやり直す
- `question-hook`・`prompt-hook`・`statusline-relay` も同じ socket につなぐ。`question-hook` は、送った質問への答えだけを Claude Code に渡す。`prompt-hook` は、発言と一緒に伝える文（「回答を簡略化」）だけを渡し、5 秒待っても答えが無ければ何も渡さない
- socket につながらないときは、何も出力せずに終わる。`127.0.0.1` の番号には送らない
- `127.0.0.1` の番号では、前の版の gasho-daemon で始めたセッションの質問と status line だけを受ける。ほかのプログラムがその番号を使っていても gasho-daemon は起動し、ログと `doctor` に出す
- socket のパスは 103 バイトまで。それより長いところには作れず、ログと `doctor` に出す

### Antigravity の hook（#129）

`agy` は、作業のフォルダーの外へのファイルの書き込みに確認を出しますが、`/tmp` だけは確認なしで通します（`agy` 1.5.25・1.5.26）。そこで Gasho は、`agy` の全体の hook のファイル `~/.gemini/config/hooks.json`（`GASHO_AGY_HOOKS_FILE`）に `gasho` の項目を入れ、`write_file`・`edit_file` の PreToolUse で `gasho-daemon antigravity-hook` を動かします（`agy_hooks.rs`）。

- 判定：書き込むファイル（`toolCall.args.Path`。相対なら `cwd` から、リンクは実体）が `workspacePaths`（空なら `cwd`）のどれの下にもなければ `force_ask` を返し、Gasho の画面に確認を出す。中なら `allow`（`agy` の決まりに任せる）
- Gasho の外の `agy`：Gasho が起動する `agy acp` にだけ `GASHO_AGY_SESSION=1` を付ける（hook はこれを受け継ぐ）。付いていなければ、いつも `allow` を返すので、動きは変わらない
- ファイルを変えない作業を任された子（#610）：auto の司令塔が `read` で任せた子の `agy acp` には、`GASHO_AGY_SESSION=read` を付ける（`agy` はセッションごとに別のプロセスなので、ほかのセッションには届かない）。hook は、どこへの書き込みにも理由つきの `deny` を返し、理由は子に伝わる
- `agy` は、hook が失敗すると（終了コードが 0 でない、JSON でない、時間切れ、コマンドが無い）書き込みを通す。そのため hook は daemon につながず、何を読んでも Gasho のセッションなら答えを出して 0 で終わる。gasho-daemon を消したり、`antigravity-hook` の無い版に戻したりすると、コマンドが失敗して前の動き（`/tmp` は確認なし）に戻るだけ
- 入れ方：daemon が Antigravity のセッションを起動するとき、項目が無ければ入れ（元のファイルは `hooks.json.bak`）、その起動の `warning` で一度知らせる。ほかの名前の項目は変えない
- 外し方：`gasho-daemon antigravity-hooks uninstall`。state のフォルダーに `antigravity-hooks-off` を置き、daemon は入れ直さない（起動のたびに `warning` で知らせる）。`agy` の `/hooks` で切った項目（`"enabled": false`）も上書きしない。`antigravity-hooks install` で、どちらも入れ直す。`antigravity-hooks print` で中身を見られ、`doctor` が状態を示す

### GitHub の出来事で起動する自動処理（#157）

1 分おきに `gh api graphql` で見張るリポジトリを読み、条件に合うレビュー・CI の終了・コメントと、過ぎた時刻ごとに、セッションを起動して文を送ります（`automations.rs`・`daemon/automations.rs`）。protocol と動きの決まりは 4rtofl/Gasho.Hub の `docs/automations.md` にあります。

- 置き場：state のフォルダーの `automations.json`（定義）・`automation-runs.json`（記録。新しい 500 件）・`automation-events.json`（処理した出来事と、リポジトリごとに読んだ時刻）。出来事は、起動する前に処理済みとして書くので、途中で daemon が止まっても 2 度は起動しない
- 起動：`session.launch` と同じ（Gasho サーバーの既定の effort とモデル）で、フォルダーの信頼の確認には答えない。PR のブランチが、知らない `.claude` の設定や hook を持ち込むことがあるため。`chrome` の付いた自動処理（`--chrome`）は、Claude in Chrome つきで起動する
- 送る文（4rtofl/Gasho.Epic#1424）：いつもエージェントへの文として送る。「!」で始まる文も、シェルのコマンドとしては動かさない（`InputFrom::Automation`）。`{title}`・`{branch}` などの値が文の頭に来るときは、値の頭の記号と空白を除く（前の値が空で、続きが頭に来るときも同じ。Gasho.Plugins の `github-review` のテンプレートと同じ決まり）。`/スキル名 {number}` のように固定の文で始まる文は、そのまま送る
- 作り方：`gasho-daemon automation add|edit|list|pause|resume|remove|runs`（control の `automation.*`）。会話からは `claude-plugin` のスキル `manage-gasho-automations` が使う
- レビューの依頼（`reviewRequest`、4rtofl/Gasho.Epic#730）：PR の timeline の `ReviewRequestedEvent` を読み、人への依頼ごとに 1 度起動する（頼み直しは別の出来事）。`--reviewer @me` は、見回りのたびに `gh` のログイン（`viewer`）と比べる。依頼は、`reviewRequest` の自動処理があるときだけ読む

`version` は通るのに `run` で試しのファイルを読む前に落ちる版は、service に起動され続けて（systemd は StartLimit で止まる）、前の版に戻りません。`run` の最初の部分を変えるときは、この前提を崩さないでください。

### IntegratedBrowser（#429）

セッションごとに画面なしの Chromium を動かし、アプリのパネルにページの画面を送り、マウスとキーを届けます（4rtofl/Gasho.Epic#1554）。capabilities に `canBrowser: true` を言います。Chromium の探し方・データの置き場・開かないアドレスは [docs/browser.md](docs/browser.md) にあります。

起動を頼んだ側が `session.launch` に `browser: true` を付けたセッションには、同じタブを操作する道具（`browser_*`、#430）を渡します。capabilities に `canLaunchBrowser: true` を言います。

### 返答の中の HTML（#521）

エージェントが作った HTML を写し、アプリの返答の中のカードに、外への通信を止めた Chromium で描いて送ります（4rtofl/Gasho.Epic#1787）。capabilities に `canHtml: true` と `canLaunchHtml: true` を言い、起動を頼んだ側が `session.launch` に `html: true` を付けたセッションには、HTML を置く道具（`html_show`）を渡します。通信の止め方・データの分け方・上限は [docs/reply-html.md](docs/reply-html.md) にあります。

### ハードウェアモニタ（#639）

画面が見ているあいだだけ、CPU・メモリ・GPU・ディスク・ネットワークを読み、2 秒ごとに送ります（4rtofl/Gasho.Epic#2234）。capabilities に `canMonitor: true` を言います。読み方と、出すものの決まりは [docs/monitor.md](docs/monitor.md) にあります。

### 起動するときのモデル（#499）

`session.launch` の `model` と `gasho-daemon session launch --model` で、始めるモデルを選べます（4rtofl/Gasho.Epic#1735）。

- Claude Code は `claude --model` に渡し、Claude Code が確かめる。Codex・Antigravity・Qwen Code は、そのエージェントのモデルの ID を受け、起動するアカウントで選べるモデルの一覧と照らす。無いモデルと、一覧を読めないときは、起動せずに理由を返す（既定のモデルが一覧に無いときは、今までどおり、使わずに起動して `warning` に書く）
- 一覧は、起動のたびにエージェントから読む：Codex は app-server の `model/list`（codex-acp では `session/options`）、Antigravity と Qwen Code は `session/new` の答えの `configOptions`。この 2 つは、会話を開くまで一覧を言わないので、無いモデルのときは、開いた会話を閉じてプロセスを終わらせ、セッションには残さない
- capabilities に `canLaunchAgentModel: true` を、`daemon.status` の `launchOptions` に `agentModel` を言う。画面と CLI は、それを言う gasho-daemon にだけ、Claude Code のほかのモデルを送る
- 画面からの `model` が Claude Code の別名（`opus` など）でエージェントがほかのものなら、今までどおり使わずに起動する（前からのプラグインが、どのエージェントにも同じ `model` を付けることがあるため）

### 返答の中の図の MCP のサーバー（#201）

Gasho が起動するセッション（4rtofl/Gasho.Epic#647）に、Gasho の MCP のサーバー `gasho-daemon mcp`（stdio）をつなぎ、決まりの文に段落（`visuals.rs` の `RULE_TEXT`）を足します。エージェントは、返答の文中に `gasho-ui` のコードブロック（中身は JSON）を置き、Gasho の画面がそれを図にします。

- 道具：`visual_guide`（部品の一覧と、見せるもの・使う場面・使わない場面・形、共通の形、上限、決まり。引数 `about` に部品の名前か見せたいもの）と `visual_check`（引数 `block` のブロックの誤りと警告を場所つきで返し、誤りが無ければ整えたブロックを返す。` ```gasho-ui ` のフェンスごと渡してもよい）
- `visual_check` の判定と場所は、試作の `check.ts` の見本（`daemon/tests/fixtures/visuals/check.json`）と揃える。Gasho.Web の形の検査も同じ見本に揃える
- つなぎ方：Claude Code は `--mcp-config=`（`gasho` のサーバー）と `--allowedTools=`（2 つの道具）。Just Chat は `--strict-mcp-config` のまま `gasho` だけを足す。Codex は thread の `config` の `mcp_servers.gasho`（点を含む鍵なので、利用者のサーバーは残る）。Antigravity は `session/new` の `mcpServers`
- サーバーは、更新で消えない gasho-daemon（install.sh で入れた版なら `current/gasho-daemon`、clone から作ったものはそれ自身）で動かす
- 渡す道具は、セッションを起動するときに決まる。動いているセッションは、起動したときのまま。Codex の thread と Antigravity の会話は、渡した道具を記録に持ち（`visuals`・`steps`）、読み直すとき（休止からの再開、daemon の再起動、Codex の複製）にも同じサーバーを渡す
- 渡す道具は `--tools` で絞る（`gasho-daemon mcp --tools visuals,steps`）。`visuals` は `visual_guide`・`visual_check`、`steps` は下の `set_steps`。`--tools` の無い `gasho-daemon mcp`（この前に起動したセッション）は、`visuals` だけを出す
- はじめから読み込む道具（4rtofl/Gasho.Epic#2227）：返答を書くときに使う `visual_guide`・`visual_check`・`set_steps`・`g2_guide`・`g2_check` には、`tools/list` の `_meta` に `"anthropic/alwaysLoad": true` を付ける。Claude Code は、MCP の道具の定義を ToolSearch で探すまで読み込まないが、この印の付いた道具ははじめから読み込む（[Claude Code のドキュメント](https://code.claude.com/docs/en/mcp)）。この印のために、起動がサーバーを待つことはない。画面の道具（`screen_*`）とオーケストレーションの道具には付けず、今までどおり、探したときに読み込まれる
- 返答の中の表（4rtofl/Gasho.Epic#851）：起動を頼んだ側が求めたセッションだけに渡す（4rtofl/Gasho.Daemon#343）。画面からの `session.launch` の `tables: true`（表を出せる Gasho Canary と Gasho.Web が送る）、`gasho-daemon session launch --tables`、表を持つセッションの中からの `gasho-daemon session launch` のどれか。capabilities に `canLaunchTables: true` を言い、画面はそれを言う gasho-daemon にだけ `tables` を送る（前の gasho-daemon は、知らない欄の付いた `session.launch` を断るため）。渡したセッションには `--tools` に `table` を足し、`visual_guide` に `data-table` の項目と表の上限（列 8 つ・行 500・セル 2000）を出し、`visual_check` が `data-table` を通し、決まりの文に「表は Markdown の表でなく data-table で書く」段落（`visuals.rs` の `TABLE_RULE_TEXT`）を足す。渡さないセッションには、どれも出さず、`visual_check` は `data-table` を無い部品として返す。渡したかどうかはセッションの記録に持ち（Claude Code は `managed.json` の `tables`、Codex と Antigravity は会話の記録の `tables`）、休止からの再開・開き直し・フォークでも同じにする。自動処理（Reaction）が起動するセッションには渡さない

### 返答の中の動くカード G2RUSL（#410）

返答に置く、利用者が動かせるカード（4rtofl/Gasho.Epic#1460）です。言葉の読み取り・検査・計算は crate `g2rusl`（#409）にあり、ここ（`daemon/src/g2.rs`・`daemon/src/g2/`）は、エージェントへの渡し方と、返答に置かれた札から文を引くことを受け持ちます。

- 道具：`g2_guide`（書き方の全文。部品・属性・関数・`live`・上限は crate の表から、図の形は `visual_guide` の表から作る）と `g2_check`（引数 `source` の文を検査する）。`g2_check` は、crate の検査のあと、カードに出る図を `visual_check` と同じ検査に掛け、誤り（`F01`）と警告（`F02`）も文の行と桁で返す。図は、crate の検査が試す値（選ぶ・押す・オンにする・時間がたつ）のすべてで見るので、操作したときだけ出る図の誤りも分かる。誤りが無ければ、札の行（`[g2:6tqf2d]`）と、描いた姿の文を返す
- 渡すのは、起動を頼んだ側が求めたセッションだけ（表と同じ）：画面からの `session.launch` の `g2rusl: true`、`gasho-daemon session launch --g2rusl`、カードを持つセッションの中からの `gasho-daemon session launch`。カードを持つセッションがオーケストレーションで仕事を任せた子と、利用枠の上限で仕事を引き継いだ先のセッションにも、表と同じように渡す。capabilities に `canLaunchG2rusl: true` を言い、画面はそれを言う gasho-daemon にだけ送る。渡したセッションには `--tools` に `g2rusl` を足し、決まりの文に段落（`g2.rs` の `RULE_TEXT`。使う場面と順番だけ）を足す。セッションの記録の `g2rusl` に持ち、休止からの再開・開き直し・フォークでも同じにする
- 札から文を引く：エージェントは、返答に札の行だけを置く。gasho-daemon は、そのセッションの記録に残った `g2_check` の呼び出しの入力から文を引き、検査を通ることを確かめてから（同じ文の結果は 512 件まで覚える）、返答の text の `cards`（`ticket`・`source`・`words`）に付けて送る。ほかのセッションの札・検査を通っていない札には付けず、行はそのまま送る。サブエージェントの呼び出しと返答は数えない
- 呼び出しの読み方：Claude Code は会話の記録（jsonl）の `tool_use`、Codex は `mcpToolCall`（app-server）と `rawInput.arguments`（codex-acp）、Antigravity は `rawInput` の `ServerName`・`ToolName`・`Arguments`、Qwen Code は `_meta.toolName` と `rawInput`。どれも、会話を開き直したときに読み直せる
- 上限：1 つの text に 4 枚、描いた姿の文は 4,000 字、1 度に送るカードは 4 MB、1 つのセッションに持つ文は 200 件・4 MB（古いものから捨てる）

### 「回答を簡略化」（#410）

`session.input` の `simplify`（true・false）で、そのセッションのオンとオフを替えます。替えるまで続き、休止しても残ります（フォークと新しいセッションはオフ）。オンのあいだ、発言ごとに「動くカードを置かず、文を短くする」（`g2/simplify.rs` の `TOLD`）をエージェントに伝えます。図（`gasho-ui`）は変えません。伝えた文は、利用者の発言として画面に出しません。画面は、`inputFeatures`（Claude Code）と `agents.*.operations` の `simplify` を見て送ります。

- Claude Code：起動するときの `--settings` に入れた UserPromptSubmit の hook（`gasho-terminal-host prompt-hook <socket>`。上の「hook の受け口」の socket の `/prompt` に聞く）に、`additionalContext` で答える。前の版の gasho-daemon が起動したままのセッションにはこの hook が無いので、画面にそう伝える
- Codex（app-server）：`turn/start` の前に `thread/inject_items` で、developer の発言として渡す
- ACP（Antigravity・Qwen Code・codex-acp）：発言の後ろに、目印（`<gasho-note kind="simplify">`）で囲んだ block を足す。会話を読み直すと発言に混ざるので、目印で外す。`/` で始まる発言（エージェントのコマンド）には足さない

### 合掌モード（#651）

オンのあいだ、返答の飾りの絵文字を 🙏 だけにし、利用者に何かをお願いするときに 1 回だけ使うように、エージェントに伝えます（4rtofl/Gasho.Epic#2263）。`session.launch` の `gasshoMode: true` で、はじめからオンにし、`session.input` の `gasshoMode`（true・false）で替えます。付けない入力では、何も変えません。休止・gasho-daemon の起動し直し・フォークのあとも同じです。オーケストレーションで任せた子・仕事を引き継いだ先・自動化・`gasho-daemon session launch` で始めたセッションは、オフで始まります。画面は、`features` と `agents.*.operations` の `gasshoMode` を見て送ります。文は `gassho_mode.rs` にあります。発言ごとに伝える `ON_RULE` は、その発言への返答だけの決まりなので、オフにしたら伝えるのをやめるだけです。

- Claude Code：「回答を簡略化」と同じ hook の `additionalContext` で、発言ごとに伝える
- ACP（Antigravity・Qwen Code・codex-acp）：「回答を簡略化」と同じく、発言の後ろに、目印（`<gasho-note kind="gassho-mode">`）で囲んだ block を足す。`/` で始まる発言には足さない
- Codex（app-server）：`thread/inject_items` で渡した文はスレッドに残るので、替わったときだけ、次の発言の前に 1 回渡す（オンで、オフと伝えるまで続く `ON_RULE_KEPT`、オフで `OFF_RULE`）。伝えたかどうかは記録の `gasshoTold` に持つ。渡せなかったときも発言は送り、次の発言でもう一度渡す

### 入力からの Plan・Fast・ゴール・オーケストレーションの切り替え（#585）

`session.input` の `plan`・`fast`・`goal`・`orchestration` で、エージェントのモードと道具を、会話の途中で切り替えます（4rtofl/Gasho.Epic#2100）。画面は、`inputFeatures`（gasho-daemon が受けるもの）と `agents.*.operations`（そのエージェントで使えるもの）の両方にあるものだけを送ります。付けない入力では、何も変えません。いまの値は `SessionInfo` の `plan`・`fast`・`orchestration` で、エージェントが自分で変えたときも合わせます。

切り替えてからメッセージを送ります。切り替えられなかったときも、メッセージは送り、`command.result` の `unapplied` と理由で伝えます。待たせた入力をあとで送ったときの失敗は、ログにだけ残ります。

| | Claude Code | Codex（app-server） | Antigravity・Qwen Code |
|---|---|---|---|
| `plan` | オンは `/plan`。オフは、Shift+Tab を 1 回押すたびに画面のモードを読み、オンにする前のモードで止める。着かなければ、Plan に戻して失敗とする | `thread/settings/update` の `collaborationMode` | `session/set_config_option` の `mode`。オフは、オンにする前のモード |
| `fast` | `/fast` | `thread/settings/update` の `serviceTier`（`priority`）。`model/list` の `serviceTiers` に無いモデルでは切り替えない | — |
| `goal` | `/goal <文>` | `turn/start` のあとに `thread/goal/set` | `/goal <文>` |
| `orchestration` | 道具の無いセッションは、休止と同じ手順で終え、`--mcp-config` を足して `--resume` で開き直す。決まりの文は、UserPromptSubmit の hook の `additionalContext` で渡す | 道具の無いスレッドは、`thread/unsubscribe` のあと、道具を足して `thread/resume` で読み直す。決まりの文は `thread/inject_items` で渡す | 道具の無いセッションは、道具と決まりの文を足して `session/resume`（`session/load`）で開き直す。Qwen Code には渡さない |

- ゴールは、その文だけに効く。空の文、`/`・`!` で始まる文、4,000 文字を超える文は、ゴールにせずにメッセージとして送る。codex-acp のセッションでは、ゴールと Fast を使えない
- オーケストレーションを一度渡したセッションは、道具を持ったまま、オン・オフだけを替える（`orchestration.rs` の `Switched`）。オフのあいだは、`orchestration_*` の呼び出しを「利用者がオフにした」と断る。動いている子は止めない。オン・オフは記録に持ち、休止・gasho-daemon の起動し直し・フォークのあとも同じ
- 途中から渡せないとき：チャット、任された子、Reaction の会話、Qwen Code、バックグラウンドの作業が動いているセッション（開き直すと止まるため）、許可のモードを画面から読めない Claude Code（`bypassPermissions` など。開き直すとモードが変わるため）
- Claude Code と Codex に途中で渡した決まりの文は、会話が要約されると消えることがある。道具は残る
- 前の版の gasho-daemon が起動したままの端末は、Shift+Tab を受けないので、Plan をオフにできない。休止して再開したあとは、できる

### 作業の工程の道具 set_steps（#211）

Gasho が起動するセッション（4rtofl/Gasho.Epic#702）に、同じ MCP のサーバーを道具 `set_steps` つきでつなぎ、決まりの文に段落（`steps.rs` の `RULE_TEXT`）を足します。図の道具と段落も一緒です。サーバーを渡すのは、それを動かす gasho-daemon のプログラムが分かるとき。Claude Code（Just Chat を含む）・Codex（チャットを含む）・Antigravity（チャットを除く）の渡し方は、上の図と同じです。

- 入力：`{ "steps": [{ "title": 文字列, "status": "pending" | "in_progress" | "completed" }] }`。毎回、工程の一覧をまるごと受ける
- 断るもの（道具の誤り、`isError`）：`steps` が配列でない・空、`title` が空か無い、知らない `status`、`in_progress` が 2 つ以上。理由を、項目の場所（`steps[1].status` など）つきで返す
- 状態は持たない。画面（Gasho.Web）は、会話の記録にある `set_steps` の呼び出しの入力から工程を組み立てる。記録での名前は、Claude Code と Codex が `mcp__gasho__set_steps`（Codex は `mcpToolCall` を gasho-daemon がこの名前にする）、Antigravity も `mcp__gasho__set_steps`（agy は自分の道具 `call_mcp_tool` に `ServerName`・`ToolName`・`Arguments` を渡して呼び、gasho-daemon がこの名前と `Arguments` の中身にする。前の版が `call_mcp_tool` のまま保存した会話も、読み込むときに同じ形にする）
- Claude Code に `CLAUDE_CODE_ENABLE_TODO_TOOLS` は付けない（Claude Code の TaskCreate と 2 重にしない）

### ほかのエージェントとモデルに任せる道具 orchestration_*（#500）

セッションが、作業の一部をほかのエージェントやモデルのセッション（子）に並列で任せる道具です（4rtofl/Gasho.Epic#1735）。画面からの `session.launch` か `session.input` が `orchestration: true` を付けたセッション（と、その作業を引き継いだセッション）にだけ、同じ MCP のサーバーを `--tools …,orchestration` でつなぎ、決まりの文に段落（`orchestration.rs` の `RULE_TEXT`）を足します。capabilities に `canLaunchOrchestration: true` を言います。渡したかどうかはセッションの記録に持ち、休止からの再開・開き直し・フォークでも同じにします。`gasho-daemon session launch` と自動処理が起動するセッション、チャット、Qwen Code のセッションには渡しません。

- `orchestration_roster`：いま使えるモデル（未導入・未ログインのエージェントのものは入らない）と、その特徴・Effort・役割、役割ごとの候補を返す。モデルの一覧をまだ読んでいないエージェント（gasho-daemon を入れてから一度も動かしていないなど）には、その場で聞く。Antigravity と Qwen Code は、会話を開くまで一覧を言わないので、何も送らない会話を gasho-daemon 自身のフォルダーで 1 つ開いて閉じる。30 秒で読めなかったものは、理由とともに `unread` に入れる。`orchestration_delegate` も同じように読み、同じ `unread` を返す。特徴と候補の既定は `orchestration/profiles.rs` の表にあり、特徴は各社の公式の説明にあるものだけを書く。役割は、実装を伴う作業の流れの 5 つ（コード調査・設計・設計レビュー・実装・コードレビュー）と、UI・フロントエンド、軽量作業。役割には `effort`（`recommended` か、利用者が固定した段階）が付く。流れの 5 つには、`recommended` のときに使う段階（`recommended.effort`）と、実装には難しい作業のときの段階（`recommended.hard`）も付く。候補だけに決めた段階があれば、その候補にも `effort` が付く
- `orchestration_delegate`：サブタスク（1 回に 8 つまで）ごとに子を起動し、指示文を送って、すぐ返す。`isolation: "read"` は司令塔と同じフォルダー、`"worktree"` は今のコミットから `<リポジトリ>-worktrees/<名前>` に作る worktree とブランチで動く。コミットしていない変更は worktree に入らないので、あれば、その子の答えの `warning` で知らせ、`notIncluded` に `git status --porcelain` の行を 20 件まで入れる（残りは数だけ。調べられなくても子は起動し、そのことを `warning` に書く。#569）。`includeUncommitted: true` を渡すと、その変更も含めて worktree を作る（#570。下の「コミットしていない変更を含めて任せる」）。`folder` に別のフォルダーの絶対パスを渡すと、司令塔のフォルダーの代わりに、そのフォルダーか、そのリポジトリの worktree で動く（#551。渡せる司令塔は下の「別のフォルダー」）。起動できなかったものは、理由つきで返す。Effort は、候補の設定、役割の設定、司令塔の渡した `effort`、役割の推奨の段階、モデルの既定の順に決め、モデルに無い段階は、近い段階にする。答えの `effort` は起動した段階で、利用者が固定した段階で起動したときは、`fixedEffort` にその段階が入る。子には、画面の新しいセッションの既定（`agent.defaults`）も、利用者が Codex の config や Claude Code に保存した段階も使わない。Claude Code は既定の段階を一覧で言わないので、公式の文書の段階（`model_catalog.rs` の `default_effort`）を `--effort` で渡す。API 接続と、その文書に無いモデルには渡せず、利用者が Claude Code に保存した段階があれば、それで動く
- `orchestration_collect`：子が終わるのを待ち、状態（`done`・`working`・`waiting`・`failed`）と最後の返答を返す。`done` の返答は、子が最後に言ったことだけで、作業の途中の発言は入れない。返答は、1 回の答えの合計で 12,000 文字までを子の数で分け（1 つに最低 1,500 文字）、超えるものは先頭と末尾を残して途中を省く。続きは、`replyCut` に書いた呼び方（`sessions` にその子の ID だけ、`replyFrom` に読み終えた文字数）で、全文まで読める（#571）。ターンが途中で中断した子（利用者が止めたか、gasho-daemon とエージェントが止まった）は `failed` で、中断するまでの返答があれば `reply` に付ける。Claude Code の子は、記録から中断を見分けず、返答がないまま止まったものとして `failed` にする。利用者が Gasho で許可（または質問への答え）を断り、そのあと返答せずに止まった子も `failed` で、断られたことを理由に書く。ターンがエラーで終わった子も `failed` で、エージェントが言ったエラーを理由に書き、エラーになるまでの返答があれば `reply` に付ける（#563）。続きのターンが正常に終われば `done` になる。終わった子に `gasho-daemon session send` で文を送ると、送った直後から、そのターンが終わるまで `working` を返し、前のターンの返答は返さない（#622）。`worktree` の子には、変更の要約（コミット、差分、コミットせずに残した変更）も付ける。待つのは長くて 100 秒（codex-acp の Codex では 45 秒）。ふだんはすべての子が終わるまで待ち、`waitFor: "any"` を渡すと、どれか 1 つが終わったとき（すでに終わった子があれば、待たずに）返す。続きは、受け取った子を外して、残りの子の ID だけを `sessions` に渡して待つ（#572）。確認待ちの子があれば、待たずに返す。子は、セッションの記録（`launchedBy` と `subtask`）から引くので、gasho-daemon の再起動のあとも続きを待てる

コミットしていない変更を含めて任せるとき（`includeUncommitted: true`。#570。`daemon/src/worktrees.rs` の `carry_uncommitted`）は、変更を 1 つのコミットにして、worktree の起点にします。頼まれなければ、今のコミットから作ります。

- 入るもの：変更・削除したファイルと、追跡していないファイル。ignore したもの、サブモジュールの中の変更、フォルダーの中にある別のリポジトリは入らない（ignore したもののほかは、答えの `warning` と `notIncluded` で知らせる）
- 元のフォルダーのファイル・index・ブランチ・stash は変えない。index の写しでコミットを作り、子のブランチだけがそのコミットを指す。コミットの名前は `Gasho` で、リポジトリの hook は動かさない
- 答えの `base` が起点のコミット。`orchestration_collect` の変更の要約は、そこからの分だけになる。司令塔は、ブランチをマージせずに、`base` からの差分だけを、任せた元のリポジトリ（`folder` を渡したなら、そのリポジトリ）に当てる（マージすると、そこに残る同じ変更とぶつかる）
- 持ち込めなければ、起動せずに理由を返す。`isolation: "read"` と一緒に渡したときも、起動しない
- 利用枠の上限で次の候補に替わった子も、同じ worktree と起点で続ける

任された子のセッションには、`SessionInfo` に `subtask` を付け、画面がほかのセッションと見分けられるようにします（4rtofl/Gasho.Epic#1941、#554。`daemon/src/daemon/orchestration/mark.rs`）。`gasho-daemon session launch` で起動したセッションと、子からフォークしたセッションには付きません。

- `firstSessionId`：`orchestration_delegate` が返した子の ID。別の候補に替わっても、続きの子は同じ値を持つ
- `replacedBy`：利用枠の上限で替わったときの、続けている子の ID。前の子にだけ付く
- `outcome`：最後のターンの結果（`done`・`failed`）。`orchestration_collect` と同じ判断で、ターンが終わるたびに 1 度だけ求めて `subtasks.json` に持つ。作業中と確認待ちのあいだは付かない。利用者が止めた Claude Code の子は、記録から中断を見分けないので、`failed` が付くまで 30 秒ほどかかる
- 画面に送る会話の中の道具の結果は 2000 文字で切るが、`orchestration_delegate` と `orchestration_collect` の結果だけは、8 つの子の ID・状態と、起動できなかった理由が読めるように、32,000 文字まで送る（#554、#577）。Antigravity は、MCP の道具の名前を `rawInput` の `ServerName`・`ToolName` で言うので、そこも見る

決まりの文には、結果を受け取ったあとのことも書きます（4rtofl/Gasho.Epic#2077、#580）。司令塔は、コードレビューの重大な指摘を直したら、直した差分だけをもう一度レビューに任せます（軽い指摘だけなら省けます）。取り込みを終えたら、取り込んだものと残っているものを利用者に示し、返事を受けてから、`gasho-daemon worktree remove`（`worktree` の子）と `gasho-daemon session remove`（`read` の子）で片付けます。コミットしていない変更やリモートに無いコミットのある worktree には `--force` が要るので、すべて取り込んだと確かめたものにだけ付けます。Codex の司令塔は、自分では片付けず、コマンドを示して利用者に頼みます（`session_args.rs` の `CODEX_LAUNCH_ONLY`）。

利用枠が足りないモデルは飛ばし、次の候補に替えます（4rtofl/Gasho.Epic#1737、#511。`daemon/src/daemon/orchestration/limits.rs` と `reroute.rs`）。替えるのは、役割で任せた子だけです。エージェントとモデルを指定した子は替えず、残り少なければ答えの `limit` に理由を書いて起動し、上限に達していれば起動せずに理由とリセットの時刻を返します。

- 起動の前：候補のモデルにかかる枠（5 時間・週、Claude Code のモデルごとの枠、Antigravity のグループの枠）の使用率が、閾値（`orchestration.settings` の `limits.worker`。既定 90%）以上なら飛ばす。残枠は `usage.get` と同じ読み方で読み、5 分までは覚えている値を使う。読むのを待つのは 10 秒までで、読めない候補は、飛ばさずに使う。API 接続と Qwen Code の残枠は見ない
- 途中：子のターンが利用枠の上限で止まると、次の候補の新しいセッションが、同じ指示文で続きをする。`worktree` の子は、同じ worktree とブランチで、前の子が残した変更があることを指示文の前に書く。候補ごとに 1 回までで、止まってから 10 分を過ぎたものは替えない。止まったセッションは残し、`orchestration_collect` は新しいほうだけを返す（前の ID で聞かれても、新しいほうを返す）
- 上限かどうかは、エージェントが上限のときだけ言うことで決め、混雑などのほかのエラーでは替えない。Qwen Code は、`session/prompt` のエラーに、自分のプランの枠切れ（`data` の `subscriptionQuota`）があるか、モデルのサーバーが言うリセットつきの枠切れ（`Quota exhausted: ` で始まる文）のときだけ、上限とする。429 は、混雑でも枠切れでも同じ文なので、上限とせず `failed` にする（#563）
- 上限に達したモデルは、リセットの時刻まで使わない。時刻が分からないときは 1 時間。Qwen Code は残枠を持たないので、次に任せるときも、はじめの候補から試す
- 使える候補が無ければ、起動せずに、いちばん早くリセットされる候補の時刻と、それぞれの理由を返す
- 替えた先の子も、司令塔（と、前の子）より広くは動かさない。広くなる候補は飛ばす
- 替えたことは、道具の答えと `SessionInfo` の `rerouted` に、古い順に入る。任せた内容は、state フォルダーの `subtasks.json` に持つ
- 閾値の既定は、`capabilities` の `orchestrationDefaults.limits` で言う

司令塔（オーケストレーションの道具のあるセッション）の利用枠が足りないときは、確認してから、作業を新しい司令塔に引き継ぎます（#512。`daemon/src/daemon/orchestration/handoff.rs` と `daemon/src/orchestration/handoff.rs`）。確認なしでは切り替えません。

- 確認：ターンが上限で止まるか、ターンの終わりに枠の使用率が閾値（`orchestration.settings` の `limits.commander`。既定 95%）以上だと、`SessionInfo` の `handoff` に、枠と、引き継ぎ先の候補が入る。候補は、既定の司令塔（利用者が決めていなければ、組込の既定のもの）、役割「設計」「実装」の候補の順で、上限に近いもの、Qwen Code（道具を渡せない）、前の司令塔より広く動けるものは入らない
- 「切り替えない」（`to` の無い `session.handoff`）：確認を消し、同じ枠がリセットされるまで、同じ理由では聞かない。残りわずかで断ったあと上限に達したら、もう一度聞く。リセットの時刻が分からないときは 1 時間
- 引き継ぐ（`to` のある `session.handoff`）：同じフォルダーで、選んだモデルのセッションを、オーケストレーションの道具つきで起動し、はじめの文で、当初の目的・工程（`set_steps` の最後の一覧）・サブタスクの一覧（状態とブランチ）・直近のやりとりを伝える。上限に達したエージェントには要約を書かせられないので、文は、会話の記録と gasho-daemon の記録から作る
- 文は、前の司令塔を止め、止まってから送る（止まらなければ、引き継がずに理由を返す）。送り始めたときから、新しい司令塔の `orchestration_collect` に、前の司令塔のサブタスクが出る。文を送れてから、サブタスクの `launchedBy` を新しい司令塔に書き換える（セッションの記録に保存するので、再起動のあとも同じ）。済まなければ、理由を返し、サブタスクの親も確認もそのまま残る
- 新しい司令塔は、前の司令塔の権限までで起動する。別のエージェントで、前の司令塔が自動で進める設定でなければ、サブタスクと同じ制限を付ける。前の司令塔のセッションと会話は残す
- 記録は、state フォルダーの `handoffs.json` に持つ

上限で止まったことは、次の印だけで見分けます。一時的な 429、過負荷、印の無いエラーは、上限として扱わず、失敗として返します。

| エージェント | 上限とみなす印 | 上限とみなさないもの |
|---|---|---|
| Claude Code | 会話の記録の最後の行が `isApiErrorMessage` で、`apiError` が `usage_limit_reached`（2.1.337〜2.1.354 の実際の記録）か、`error` が `rate_limit` で文が「You've hit your … limit」（公式の文書）。枠とリセットの時刻は `apiErrorParams.rate_limit_info` から読む | 「not your usage limit」や「Request rejected (429)」の `rate_limit`、`server_error` |
| Codex | ターンの `error.codexErrorInfo` が `usageLimitExceeded`・`apiKeySpendLimitExceeded`・`projectSpendLimitExceeded`・`organizationSpendLimitExceeded`（app-server の型）。codex-acp では、`session/prompt` のエラーのコード `-32003`（同じ 4 つ） | `rateLimitExceeded`・`serverOverloaded` |
| Antigravity | ターンの最後の行が「⚠」で始まり「quota reached」を含む（agy 1.6.4 の実際の返答。エラーにはならない）。リセットは「Resets in 4h20m47s」から読む | 「Resource has been exhausted (e.g. check quota).」（枠が残っていても出る） |

利用者が変えた特徴・役割・候補・Effort は、Gasho サーバーが `orchestration.settings` で送ります（4rtofl/Gasho.Epic#1736。形は Gasho.Hub の `docs/orchestration.md`）。gasho-daemon は、それを `orchestration/profiles.rs` の表に重ね（`Guide`）、次の呼び出しから使います。`welcome` のたびに忘れ、送られてこなければ表のままで動きます。特徴はモデルごと、役割は書いた項目ごとに置き換えます。組込の役割の推奨の段階は、候補だけを変えても残ります。組込の候補に付けた Effort は、利用者が役割の Effort（`recommended` のほか）か候補を決めるまで使います。司令塔は、利用者が決めていなければ、組込の既定のものです（4rtofl/Gasho.Epic#2269）。表に無い名前の役割は足し、`candidates` が無ければ、使える候補の無い役割として扱います。型に無い項目と、知らない Effort は読み飛ばします。読めない設定は、無いものとして扱います。表の中身は、`capabilities` の `orchestrationDefaults` で言います。

呼び出しは、画面の道具と同じく control socket（`orchestration.call`）を通り、セッションを鍵で見分けます。エージェントの承認なしで呼べるので、権限は引数に無く、gasho-daemon が司令塔から決めます。起動するフォルダーも、司令塔が確認なしに触れる範囲でだけ選べます。子には、オーケストレーションの道具も画面の道具も渡しません。

子が利用者に聞かずに進める範囲は、司令塔より広くしません（`orchestration/access.rs`）。各エージェントのモードを 4 段にそろえ、分からないものは「変えない」とみなします。Claude Code のモードは画面から読み、画面に出ていないとき（利用枠の上限で止まったときなど）は、会話の記録にある最後のモード（`permissionMode`）と、最後に受けた hook の `permission_mode` のうち、狭いほうを使います。子は、起動・再開・フォークのたびに、同じ段か、それより狭いモードになります。

| 司令塔の段 | 司令塔のモード | `worktree` の子のモード |
|---|---|---|
| 変えない | Claude Code の plan、Codex の read-only、Antigravity の plan | 任せられない |
| 変更のたびに聞く | Claude Code の manual・dontAsk、Codex の approval `untrusted`、Antigravity の default | Claude Code は manual、Codex は read-only のサンドボックスで承認を求める、Antigravity と Qwen Code は default |
| フォルダーの中は聞かない | Claude Code の acceptEdits、Codex の workspace-write、Antigravity の accept-edits | Claude Code は acceptEdits、Codex は workspace-write（ネットワークなし）、Antigravity は accept-edits、Qwen Code は auto-edit |
| 安全なコマンドも聞かない | Claude Code の auto・bypassPermissions、Codex の danger-full-access、Antigravity の auto | Claude Code・Antigravity・Qwen Code は auto、Codex は workspace-write |

- `read` の子は、Claude Code では書き込みの道具を外し、Codex では read-only のサンドボックスで承認を求めずに動かす。Claude Code の Bash からの書き込みは、auto のときは指示文だけで止めている。Antigravity と Qwen Code には書き込みを拒むモードが無いので、変更のたびに利用者に聞く default と指示文にする。ただし、司令塔が auto なら、Antigravity の子も auto で動かし、書き込みの道具（`write_file`・`edit_file`）を Gasho の hook で拒む（#610。上の「Antigravity の hook」）。コマンドからの書き込みは、Claude Code と同じく指示文だけで止めている。hook を外しているか切っているときと、hook を入れられないときは、default のままにする。モードは、子の起動・休止からの再開・Plan をオフにしたときに決めるので、動いている途中で hook を外すと、次に決めるまで書き込みを拒めない
- `worktree` の子にコミットまで頼むのは、auto で動いている Claude Code だけ。ほかの子は、最後のコミットが利用者の確認で止まるか、止まらないことを確かめられていないので、コミットせずに変更を残して終えるよう頼む。worktree の git のデータは元のリポジトリの `.git` にあり、Codex のサンドボックスでは書き込めず、Antigravity のサンドボックスからは見えない。書き込める範囲を `.git` まで広げることはしない
- 司令塔と違うエージェントの子は、利用者がそのエージェントに前もって許可したものを使えない（司令塔が上の 3 段までのとき）。Claude Code は `--restricted` で設定を読まずに起動し、Codex は利用者の MCP サーバーとアプリを外す。外せない許可（Codex の `rules`、Antigravity と Qwen Code の許可の一覧、フォルダーにあるそのエージェントの設定、設定 codex-acp）があれば、起動せずに理由を返す

別のフォルダー（`folder`）は、symlink と `..` を解いた本当のパスで見分けます。司令塔と同じフォルダーなら、省いたときと同じです。

- 渡せるのは、フォルダーの外も利用者に聞かずに触れる司令塔だけ：Claude Code の auto・bypassPermissions、Codex の danger-full-access、および git リポジトリの中のフォルダー（`.git` などの保護された場所を除く）なら Antigravity の auto（`agy` 1.6.7 以上で、`settings.json` の `toolPermission` が `strict` でなく、`permissions` に `ask`・`deny` の規則がなく、設定を読めるとき）。ほかの設定の司令塔や、別のエージェントの作業を制限つきで引き継いだ司令塔には、起動せずに理由を返す。司令塔のフォルダーの中のフォルダー（submodule など）も、別のフォルダーとして扱う
- 利用者がまだ信頼していないフォルダーを、利用者の答えなしに信頼済みにしない。Claude Code の信頼の確認には答えずに終わらせ（作った worktree は消す）、子を確認待ちにする（下の「未信頼のフォルダーの確認」）。Codex には、そのスレッドだけの設定で、フォルダーとその上のフォルダーを `trust_level = "untrusted"` と伝える（伝えないと、Codex は書き込むフォルダーを信頼済みと保存する）
- そのフォルダーの設定で動かさない。Claude Code は、司令塔が Claude Code でも `--restricted` で起動する。Codex は、上の `untrusted` で `.codex` の設定・hook・rules を読まない。Qwen Code は、フォルダーに `.qwen/settings.json` があれば任せない。Antigravity（信頼していないフォルダーの扱いを確かめていない）と、設定 codex-acp の Codex（スレッドの設定を渡せない）には任せない。役割で任せた作業は、任せられない候補を飛ばす
- 利用枠の上限で次の候補に替わった子も、同じフォルダーと制限で続ける。そのときの司令塔が上の範囲に無ければ、替えない

未信頼のフォルダーの確認（4rtofl/Gasho.Epic#2185、`orchestration/trust.rs`）は、Claude Code の子にだけあります。司令塔の `SessionInfo.trustRequests` に、子の名前・フォルダー・Claude Code の注意書きを入れて、アプリに聞きます。

- 「信頼する」（`session.trustFolder` の `trust` が true）なら、同じフォルダー・モデル・Effort・権限で起動し直す（worktree は、同じ名前で同じコミットから作り直す）。Claude Code の確認に答えるのは、注意書きの全文が、利用者の見たものと同じときだけ。違えば答えずに終わらせ、新しい ID でもう一度聞く。司令塔が、もうフォルダーの外に利用者の確認なしに触れない設定になっていれば、起動しない
- 「信頼しない」なら起動せず、断られたことを `orchestration_collect` で 1 回だけ返す
- 司令塔のセッションが終わると取り消す。gasho-daemon の再起動では消えない（`trusts.json`）
- ホームのフォルダーも一緒に信頼する確認と、注意書きの全文を読み取れない確認には答えず、理由を返す
- 答えは、Gasho サーバーからだけ受け取る。司令塔のエージェントが呼べる道具の引数と control socket には、信頼を渡す口を作らない
- 聞くのは、確認のカードを出せるアプリがつながっているときだけ。Gasho サーバーが `app.features` で送り、`welcome` のたびに忘れる。つながっていなければ、起動しないで理由を返す

### Claude Code の会話の記録での Stop の hook の止め（4rtofl/Gasho.Epic#469）

Stop の hook が Claude のターンの終わりを止め、Claude が続けた所（止められた所）を、gasho-daemon は、Claude Code の会話の記録（`projects/<フォルダー>/<セッションの id>.jsonl`）の 1 行の本文の頭の文で見分けます（`daemon/src/transcript.rs` の `parse_record`）。Claude Code が決まりとして示した形ではなく、Claude Code 2.1.341 の記録から読み取った前提です（4rtofl/Gasho.Daemon#180）。

- 見分ける行：`type` が `user`、`isMeta` が true、`isSidechain` が true でない行のうち、本文（`message.content`。文字列か、text のブロックをつないだもの）が `Stop hook feedback:` で始まるもの。hook の言ったことを Claude に渡す行で、Claude Code は止めるたびに 1 行書く
- この行で見分ける理由：hook が `decision: "block"` で止めても、exit 2 で止めても書かれるため。`hook_blocking_error` の attachment の行は、`decision: "block"` のときしか書かれず、PreToolUse など、ほかの hook が止めたときにも書かれる
- 送るもの：その行を、`role: "system"`・`blocks: []`・`stopBlocked: true` の記録にして送る（hook の文は送らない）。画面のめくる形のページ（Gasho.Hub の `docs/session-paging.md`）は、これより前の Claude の最後の文を、止められる前の回答として全文で出す。ほかの isMeta の行と、サブエージェントの会話の中の止めは、記録にしない

Claude Code の版が上がってこの文が変わると、次のようになります。気づけるよう、何を見ればよいかを書いておきます。

- 症状：gasho-daemon は止められた所を見分けず、`stopBlocked` の記録を送らない。誤りもログも出ない。画面では、止められたやりとりで、止められる前の回答が全文で出ず、「途中の発言を見る」の中に入り、止められたあとの最後の回答だけが出る（Gasho.Web の `apps/web/src/lib/turns.ts` の `pageParts`）
- 試験：`daemon/src/transcript.rs` の `where_a_stop_hook_kept_claude_going_is_an_entry_with_no_blocks_and_other_hooks_blocks_are_not`。2 通りの止め方の並びを読ませ、止められた所ごとに記録が 1 つ出ることと、PreToolUse の止めと sidechain の行からは出ないことを確かめる。記録の行は試験の中に手で書いた 2.1.341 の形なので、Claude Code の文が変わっても、この試験は落ちない。文が変わったら、この試験の行と `parse_record` の判定を一緒に直す
- 確かめ方：Stop の hook で止めたセッションの記録で、次の数が止めた回数と同じかを見る。0 なら、文が変わっている。そのときは、同じ記録の isMeta の user の行を読み、hook の文を渡している行の頭を確かめる

```sh
grep -h '"isMeta":true' ~/.claude/projects/<フォルダー>/<セッションの id>.jsonl | grep -c '"Stop hook feedback:'
```

### 公開

`.github/workflows/release.yml`（`scripts/release.ts`）は `workflow_dispatch` だけで動きます。4rtofl/Gasho.Epic の `infra/release-trigger`（Cloudflare Worker）が 15 分ごとに起動します。

- 公開は、main の先頭ではなく、4rtofl/Gasho.Epic の main の submodule `Gasho.Daemon` が指すコミット（gitlink）から出す（4rtofl/Gasho.Epic#232）。sub PR が main に入っても、gitlink を進める Gasho.Epic の PR がマージされるまでは出ない。gitlink は Gasho.Epic の contents API（`https://api.github.com/repos/4rtofl/Gasho.Epic/contents/Gasho.Daemon` の `.sha`）から読む（環境変数 `GASHO_GITLINK_URL` で、ほかの http(s) の URL か、40 桁の sha か `{"sha": "..."}` を書いた `file:` の URL を読ませられる）。読めなければ何も公開せずに止まる
- 変わったか、リリースに入れる PR は、前の tag から gitlink のコミットまでで見る。前の tag が gitlink のコミットの祖先でないとき（今の決まりに移るときなど）は、何も公開せずに成功で終わり、gitlink が進むのを待つ。gitlink のコミットの `scripts/release.ts` が `GASHO_GITLINK_URL` を読まない（この決まりより前の）ときも同じ（plan のあとの job はそのコミットの `release.ts` を動かすので、古いものだと版の commit を main に push してしまう）

- 版は `x.y.z`。x.y は Gasho のアプリで揃える系列で、4rtofl/Gasho.Epic の [`versions.json`](https://raw.githubusercontent.com/4rtofl/Gasho.Epic/main/versions.json)（`{"series": "x.y", "issue": <系列にした Gasho.Epic の Issue>}`）から読む（環境変数 `GASHO_VERSIONS_URL` で、ほかの http(s) か `file:` の URL を読ませられる）。前の tag（`daemon-v<版>`）の x.y と比べて
  - 系列のほうが新しければ、`<系列>.0` を公開する。gasho-daemon に入るものが変わっていなくても出す（x が上がるときも同じ）
  - 同じなら、前の tag から gasho-daemon に入るもの（`release.ts` の `SOURCES`）が変わっていれば z を上げて公開する。PR のラベルで y は上がらない
  - 系列のほうが古いとき、系列が読めないときは、何も公開せずに止まる
- tag が無いとき（最初）は `DAEMON_VERSION` の版（1.0.0）のまま
- main には何も push しない。gitlink のコミットにそのまま tag（`daemon-v<版>`）を付けて、tag だけを push する。版はビルドのときに `release.ts apply` がソース（`DAEMON_VERSION`）に書き込むだけで、commit しない。そのため main のソースの版は古いままでよい（tag が優先）
- 公開済みかは Releases で見る（下書きでないリリースがあれば公開済み）。tag を push してから、リリースを下書きで作り、tarball と `manifest.json` を全部置いてから下書きを外す。tag を push したのに公開できなかった版は、次の実行がそれだけを公開する（tag の版を書き込んでビルドし直す。残った下書きは消して作り直す）
- リリースの説明は、版の上げ方（系列が上がったときは、上げた 4rtofl/Gasho.Epic の Issue）と、gitlink を進めた 4rtofl/Gasho.Epic の PR とそれが閉じる Issue（わかるときだけ）、前の tag からマージした PR の一覧（`node scripts/release.ts notes <tag>` で見られる。Gasho.Epic の PR は出ない）
- tarball の出どころを `actions/attest-build-provenance` で残す
- Actions の変数 `DAEMON_PRERELEASE` が `true` のあいだは pre-release にする（Rust 版への切り替え、#9 で外す）

公開に要る設定：

- Actions の変数 `DAEMON_PRERELEASE` を `true` にする（release-trigger に足す前に）
- Apple の 6 つの secret を、組織 4rtofl の Actions の secret に入れ、Gasho.Daemon・Gasho.Hub・Gasho.Senju に渡す（上の「署名と公証」。名前は Gasho.Senju と Gasho.Hub と同じ）。入れるのは人で、鍵の値はリポジトリにも成果物にも残さない。1 つでも無いあいだは、darwin-arm64 は ad-hoc 署名のまま出る

  | secret | 中身 |
  |---|---|
  | `APPLE_DEVELOPER_ID_P12` | Developer ID Application の証明書と秘密鍵の .p12 を base64 にしたもの |
  | `APPLE_DEVELOPER_ID_PASSWORD` | その .p12 のパスワード |
  | `APPLE_TEAM_ID` | Apple Developer のチームの Team ID（10 文字） |
  | `APPLE_NOTARY_KEY` | App Store Connect API のキーの .p8 の中身（`-----BEGIN PRIVATE KEY-----` から） |
  | `APPLE_NOTARY_KEY_ID` | そのキーの Key ID |
  | `APPLE_NOTARY_ISSUER_ID` | App Store Connect API の Issuer ID |

  1. Developer ID Application の証明書を作る（作れるのは Apple Developer Program の Account Holder だけ）。Mac のキーチェーンアクセスで「証明書アシスタント」→「認証局に証明書を要求」を選び、「ディスクに保存」で証明書の要求（.certSigningRequest）を作る。[Certificates](https://developer.apple.com/account/resources/certificates/add) で「Developer ID Application」（G2 Sub-CA）を選んで要求を上げ、落とした .cer を開いてキーチェーンに入れる
  2. .p12 に書き出す。キーチェーンアクセスの「自分の証明書」で「Developer ID Application: <名前> (<Team ID>)」を選び（秘密鍵が下に付いているもの）、「書き出す」で .p12 にし、パスワードを付ける
  3. Team ID は、[Membership details](https://developer.apple.com/account#MembershipDetailsCard) の Team ID（証明書の名前の括弧の中と同じ）
  4. App Store Connect API のキーを作る。[App Store Connect の「ユーザとアクセス」→「統合」→「App Store Connect API」](https://appstoreconnect.apple.com/access/integrations/api) の「チームキー」で、アクセスを「Developer」にしてキーを作り、.p8（`AuthKey_<Key ID>.p8`）を落とす（1 度しか落とせない）。Key ID と、同じページの Issuer ID を控える
  5. 組織の secret に入れる（組織の Owner の `gh` で。`--repos` を付けると、そのリポジトリにだけ渡る）

  ```sh
  repos=Gasho.Daemon,Gasho.Hub,Gasho.Senju
  base64 -i DeveloperID.p12 | gh secret set APPLE_DEVELOPER_ID_P12 --org 4rtofl --repos "$repos"
  gh secret set APPLE_DEVELOPER_ID_PASSWORD --org 4rtofl --repos "$repos"   # パスワードを聞かれる
  gh secret set APPLE_TEAM_ID --org 4rtofl --repos "$repos" --body <Team ID>
  gh secret set APPLE_NOTARY_KEY --org 4rtofl --repos "$repos" < AuthKey_<Key ID>.p8
  gh secret set APPLE_NOTARY_KEY_ID --org 4rtofl --repos "$repos" --body <Key ID>
  gh secret set APPLE_NOTARY_ISSUER_ID --org 4rtofl --repos "$repos" --body <Issuer ID>
  ```

  入れたら、.p12・.p8・要求のファイルは、安全な場所に移すか消す。秘密鍵を持つ人は、利用者の許可を受け継ぐプログラムに署名できる。証明書が切れる（5 年）か作り直しても、条件は Team ID で決まるので、利用者の Mac で確認は出直さない。作り直したら `APPLE_DEVELOPER_ID_P12` と `APPLE_DEVELOPER_ID_PASSWORD` を入れ直す

  入れたあとの最初のリリースで、darwin-arm64 の job の log に `signed …`・`notarized …` が出ることと、落とした tarball で次を確かめる

  ```sh
  codesign -dv --verbose=4 gasho-daemon   # Authority=Developer ID Application: …、flags=0x10000(runtime)、Timestamp=
  codesign -d -r- gasho-daemon            # identifier "org.4rtofl.gasho-daemon" and anchor apple generic and … certificate leaf[subject.OU] = <Team ID>
  xcrun notarytool history --key AuthKey_<Key ID>.p8 --key-id <Key ID> --issuer <Issuer ID>   # Accepted
  spctl -a -vvv -t install gasho-daemon   # ブラウザーで落として展開したもの
  ```
- 4rtofl/Gasho.Epic の `infra/release-trigger` の `DISPATCHES` に、このリポジトリの `release.yml` を足し、トークンに Gasho.Daemon の Actions の Read and write を足す
