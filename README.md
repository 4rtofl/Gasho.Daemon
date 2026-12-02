# Gasho.Daemon

Gasho の gasho-daemon（Claude Code のセッションを起動し、Gasho サーバーにつなぐマシンごとのプロセス）を、Rust で書くリポジトリです。
全部の機能がそろうまでは、4rtofl/Gasho の `apps/daemon` の TypeScript の gasho-daemon が動いています（切り替えの計画は #11）。

## 中身

| フォルダー | 中身 |
|---|---|
| `daemon/` | Rust の `gasho-daemon`。TS 版から段階ごとに移している途中（#11）。今は Gasho サーバーへの登録とつなぎ方、セッションの一覧、hooks と status line の報告の受け口（#2）、会話・トークン・ファイル・git・スキル（#3）、セッションの起動・文字の入力・名前の変更・終了・削除、worktree の削除、`gasho-daemon session`・`worktree`・`attach`（#4）、Codex のセッション（#6）、休止と再開・フォーク・過去の会話からの再開・モデルの一覧・フォルダーとリポジトリの操作（#5）、プラグインの daemon の部分（#7）、`service`・`doctor`・`hooks` と Gasho からの更新（#8） |
| `terminal-host/` | `gasho-terminal-host`。セッションの端末、status line の中継（`statusline-relay`）、worktree の hook（`worktree-guard-hook`） |
| `protocol/` | Gasho の protocol の Rust の型（`gasho-protocol`）。TypeScript の protocol から作る。4rtofl/Gasho.Hub#2 のあとで Gasho.Hub に移す（`protocol/README.md`） |
| `protogen/` | protocol の JSON Schema から Rust の型を作る道具。`protocol/` と一緒に Gasho.Hub に移す |
| `claude-plugin/` | gasho-daemon が起動するセッションに `--plugin-dir` で読ませるスキル。4rtofl/Gasho の `apps/daemon/claude-plugin`（8720bef）の写し |
| `scripts/` | リリースのファイル（tarball と `manifest.json`）を作る処理（`native.ts`・`pack.ts`）と確かめる処理（`check-release.ts`）、GitHub Releases への公開の処理（`release.ts`） |

`terminal-host/` は、4rtofl/Gasho の `apps/daemon/terminal-host` から履歴ごと移したものです。Rust 版に切り替えるまでは、配っている gasho-daemon は Gasho の側をビルドして使います。Gasho の側を直したときは、ここにも同じ直しを入れます。

## 確かめ方

Rust の版は `rust-toolchain.toml` で決めています。CI は、次の 3 つを Linux（x64）と Mac（arm64）で流します（fmt は Linux だけ）。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

protocol の型（`protocol/src/generated.rs`）は、CI の `protocol` の job が、`protocol/generate.sh` で作り直したものと同じかを確かめます（Node.js が要ります）。

## リリース（GitHub Releases）

Rust の gasho-daemon は 1.0.0 から、このリポジトリの GitHub Releases に、マシンごとの tarball として置きます（#11 の 2026-12-02 のコメント）。npm には公開しません（TS 版は今までどおり npm の `@4rtofl/gasho-daemon` の 0.y.z）。1 つのリリース（tag は `daemon-v<版>`）に置くものは次のとおりです。

| ファイル | 中身 |
|---|---|
| `gasho-daemon-darwin-arm64.tar.gz`・`gasho-daemon-linux-x64.tar.gz` | `gasho-daemon`・`gasho-terminal-host`・`claude-plugin/` が、展開すると一番上に平らに並ぶ（上にフォルダーは無い）。Linux は musl で静的にリンク。gasho-daemon は gasho-terminal-host と `claude-plugin/` を自分と同じフォルダーに探す |
| `manifest.json` | `{ "version": "1.0.0", "platforms": { "linux-x64": { "file": "gasho-daemon-linux-x64.tar.gz", "sha256": "…", "size": … }, … } }`。gasho-daemon の更新（#26）と install.sh（#25）が、取った tarball をこれで確かめる |

install.sh と gasho-daemon は、これらのファイルを `https://gasho.4rtofl.org/daemon/` から取ります。返すのは Cloudflare Worker です（[infra/install/README.md](infra/install/README.md)）。

各 tarball の出どころは artifact attestations で確かめられます（GitHub CLI が要る）。

```sh
gh attestation verify gasho-daemon-linux-x64.tar.gz -R 4rtofl/Gasho.Daemon
```

手元で作るとき（cargo と Node.js 24 が要る）：

```sh
node scripts/native.ts               # このマシンの分を native/ に作る（リリースは native.ts <platform>-<arch> を各マシンで）
node scripts/pack.ts                 # dist/release に tarball と manifest.json を作る。版は daemon/src/daemon.rs の DAEMON_VERSION
node scripts/check-release.ts        # manifest.json の SHA-256・大きさと tarball の中身を確かめ、このマシンの分を展開して流す
```

CI の `native`・`package`・`tarball` の job が、Mac と Linux の分を作って tarball と `manifest.json` にし、それぞれのマシンで `check-release.ts` を流します（展開した `gasho-daemon version` が `DAEMON_VERSION` を返し、`gasho-terminal-host --version` が動く）。

### service と更新

`gasho-daemon service install` は、TS 版（4rtofl/Gasho#386 の 0.41.0）と同じ形の常駐の設定ファイルを書きます。`/bin/sh` が、`current` のパッケージにこのマシンのバイナリがあればそれを、無ければ `node lib/cli.js` を `run` で起動するので、Rust 版と TS 版のどちらに `current` を切り替えても、同じファイルで起動します。版ごとのフォルダー（`~/.local/share/gasho/daemon/versions/<版>`、`GASHO_DAEMON_HOME`）・`current`・`update.json`・`trial.json`・`rollback.json`・`last-error.json` も TS 版と同じ形で読み書きします。

Gasho からの更新（`daemon.update`）は、`npm install`（`GASHO_NPM_BIN`）で `versions/<版>` に入れ、そのバイナリ（TS 版なら `node lib/cli.js`）で `version` を流して確かめ、送るのを待っている入力が無くなってから `trial.json` を書いて `current` を切り替え、75 で終わります。service の仕組みが新しい版を起動します。

この節の `current` のパッケージの形と npm からの更新は、#8 で作った npm パッケージのときのものです。リリースの tarball の平らな形に合わせるのは #25（install.sh と `gasho-daemon install`）、Releases から取って更新するのは #26 です。

### 試しの期間（TS 版と Rust 版が互いに戻れる前提）

更新で起動した版は、試しの期間（60 秒、`GASHO_DAEMON_PROBATION_MS`）を終えて hooks の待ち受けが答えるまで確定しません。確定する前に止まった版は、次の起動で前の版に戻ります。この戻しは、新しい版が自分で行います（TS 版の `startOnTrial`）。そのため、TS 版から Rust 版へ、Rust 版から TS 版へ自動で戻れるのは、両方が次のことを守るときだけです（#8）。

- `gasho-daemon run` は、service として動いているとき、**設定やネットワークより先に** `trial.json` を扱う（`main.rs` の `run_daemon`、`self_update.rs` の `start_on_trial`）。`starts` を数え、すでに 1 回起動していて確定していなければ、`current` を前の版に戻して `rollback.json` に理由を書き、75 で終わる。そこまでは落ちない（読めないファイルは試しが無いものとし、書けないものはログに書く）
- SIGTERM・Ctrl+C で止まったときは、失敗ではないので `starts` を 0 に戻す（次の起動でもう一度試す）。シグナルは、`starts` を数える前から受ける
- 確定するまでに落ちたときは、理由を `last-error.json` に書く（設定が読めない、hooks の待ち受けを開けない、panic、5 分のうちに起動が終わらない、確定の確かめで hooks の待ち受けが答えない）。前の版は、戻ったあと画面にその理由を出す

`version` は通るのに `run` で試しのファイルを読む前に落ちる版は、service に起動され続けて（systemd は StartLimit で止まる）、前の版に戻りません。`run` の最初の部分を変えるときは、この前提を崩さないでください。

### 公開

`.github/workflows/release.yml`（`scripts/release.ts`）は `workflow_dispatch` だけで動きます。4rtofl/Gasho の `infra/release-trigger`（Cloudflare Worker）が 15 分ごとに起動します。

- 版は `1.y.z`。前の tag（`daemon-v<版>`）から gasho-daemon に入るもの（`release.ts` の `SOURCES`）が変わっていれば公開する。`enhancement` のラベルの PR があれば y を、無ければ z を上げる。tag が無いとき（最初）は `DAEMON_VERSION` の版（1.0.0）のまま
- 公開済みかは Releases で見る（下書きでないリリースがあれば公開済み）。版を書いた commit と tag を main に push してから、リリースを下書きで作り、tarball と `manifest.json` を全部置いてから下書きを外す。tag を push したのに公開できなかった版は、次の実行がそれだけを公開する（残った下書きは消して作り直す）
- リリースの説明は、版の上げ方と、前の tag からマージした PR の一覧（`node scripts/release.ts notes <tag>` で見られる）
- tarball の出どころを `actions/attest-build-provenance` で残す
- Actions の変数 `DAEMON_PRERELEASE` が `true` のあいだは pre-release にする（Rust 版への切り替え、#9 で外す）

公開に要る設定：

- 版の commit と tag を main に push するデプロイキーを、このリポジトリの Deploy keys（Write）と secrets の `RELEASE_DEPLOY_KEY` に入れる
- Actions の変数 `DAEMON_PRERELEASE` を `true` にする（release-trigger に足す前に）
- 4rtofl/Gasho の `infra/release-trigger` の `DISPATCHES` に、このリポジトリの `release.yml` を足し、トークンに Gasho.Daemon の Actions の Read and write を足す
