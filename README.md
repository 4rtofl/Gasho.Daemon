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
| `package/`・`scripts/` | npm パッケージ（`@4rtofl/gasho-daemon`）の `bin/gasho-daemon` と README、それを作る処理（`native.ts`・`pack.ts`）と公開の処理（`release.ts`） |

`terminal-host/` は、4rtofl/Gasho の `apps/daemon/terminal-host` から履歴ごと移したものです。Rust 版に切り替えるまでは、配っている gasho-daemon は Gasho の側をビルドして使います。Gasho の側を直したときは、ここにも同じ直しを入れます。

## 確かめ方

Rust の版は `rust-toolchain.toml` で決めています。CI は、次の 3 つを Linux（x64）と Mac（arm64）で流します（fmt は Linux だけ）。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

protocol の型（`protocol/src/generated.rs`）は、CI の `protocol` の job が、`protocol/generate.sh` で作り直したものと同じかを確かめます（Node.js が要ります）。

## npm パッケージ

Rust の gasho-daemon は、TS 版と同じく npm パッケージ `@4rtofl/gasho-daemon`（GitHub Packages）で配り、Gasho の「端末」の画面から更新します（#11 の 2）。パッケージに JS は入れず、次のものだけを入れます。

| パス | 中身 |
|---|---|
| `bin/gasho-daemon` | npx から起動する sh。このマシンの `native/<platform>-<arch>/gasho-daemon` を起動する（無ければ理由を出して 1 で終わる） |
| `native/darwin-arm64/`・`native/linux-x64/` | `gasho-daemon` と `gasho-terminal-host`（Linux は musl で静的にリンク）。gasho-daemon は gasho-terminal-host を自分と同じフォルダーに探すので、同じ版を同じフォルダーに入れる |
| `claude-plugin/` | セッションに読ませるスキル。gasho-daemon は自分のフォルダーから 2 つ上までに探す |
| `package.json`・`README.md` | `bin` は `bin/gasho-daemon`、dependencies は無し、`engines.node` は `>=24`（プラグインと npm での更新に Node.js を使う） |

手元で作るとき（cargo と Node.js 24 が要る）：

```sh
node scripts/native.ts            # このマシンの分を native/ に作る（リリースは native.ts <platform>-<arch> を各マシンで）
node scripts/pack.ts              # dist/package に作る。版は daemon/src/daemon.rs の DAEMON_VERSION
cd dist/package && npm pack       # 中身と大きさを見る
```

CI の `native`・`package` の job が、Mac と Linux の分を作って 1 つのパッケージにし、`npm pack` してから入れて `bin/gasho-daemon version` を流します。

### service と更新

`gasho-daemon service install` は、TS 版（4rtofl/Gasho#386 の 0.41.0）と同じ形の常駐の設定ファイルを書きます。`/bin/sh` が、`current` のパッケージにこのマシンのバイナリがあればそれを、無ければ `node lib/cli.js` を `run` で起動するので、Rust 版と TS 版のどちらに `current` を切り替えても、同じファイルで起動します。版ごとのフォルダー（`~/.local/share/gasho/daemon/versions/<版>`、`GASHO_DAEMON_HOME`）・`current`・`update.json`・`trial.json`・`rollback.json`・`last-error.json` も TS 版と同じ形で読み書きします。

Gasho からの更新（`daemon.update`）は、`npm install`（`GASHO_NPM_BIN`）で `versions/<版>` に入れ、そのバイナリ（TS 版なら `node lib/cli.js`）で `version` を流して確かめ、送るのを待っている入力が無くなってから `trial.json` を書いて `current` を切り替え、75 で終わります。service の仕組みが新しい版を起動します。

### 試しの期間（TS 版と Rust 版が互いに戻れる前提）

更新で起動した版は、試しの期間（60 秒、`GASHO_DAEMON_PROBATION_MS`）を終えて hooks の待ち受けが答えるまで確定しません。確定する前に止まった版は、次の起動で前の版に戻ります。この戻しは、新しい版が自分で行います（TS 版の `startOnTrial`）。そのため、TS 版から Rust 版へ、Rust 版から TS 版へ自動で戻れるのは、両方が次のことを守るときだけです（#8）。

- `gasho-daemon run` は、service として動いているとき、**設定やネットワークより先に** `trial.json` を扱う（`main.rs` の `run_daemon`、`self_update.rs` の `start_on_trial`）。`starts` を数え、すでに 1 回起動していて確定していなければ、`current` を前の版に戻して `rollback.json` に理由を書き、75 で終わる。そこまでは落ちない（読めないファイルは試しが無いものとし、書けないものはログに書く）
- SIGTERM・Ctrl+C で止まったときは、失敗ではないので `starts` を 0 に戻す（次の起動でもう一度試す）。シグナルは、`starts` を数える前から受ける
- 確定するまでに落ちたときは、理由を `last-error.json` に書く（設定が読めない、hooks の待ち受けを開けない、panic、5 分のうちに起動が終わらない、確定の確かめで hooks の待ち受けが答えない）。前の版は、戻ったあと画面にその理由を出す

`version` は通るのに `run` で試しのファイルを読む前に落ちる版は、service に起動され続けて（systemd は StartLimit で止まる）、前の版に戻りません。`run` の最初の部分を変えるときは、この前提を崩さないでください。

### 公開（まだしない）

同じパッケージを 2 つのリポジトリから公開しないため、Rust 版への切り替え（#9）までは公開しません。`.github/workflows/release.yml`（`scripts/release.ts`）は `workflow_dispatch` だけで動き、切り替えのときに次の設定が要ります。

- `@4rtofl/gasho-daemon` のパッケージの設定（Manage Actions access）に、Gasho.Daemon を Write で足す（4rtofl/Gasho#340）
- 版の commit と tag を main に push するデプロイキーを、このリポジトリの Deploy keys（Write）と secrets の `RELEASE_DEPLOY_KEY` に入れる
- 4rtofl/Gasho の `infra/release-trigger`（Cloudflare Worker）の `DISPATCHES` に、このリポジトリの `release.yml` を足す（置き場は 4rtofl/Gasho#339）
- `daemon/src/daemon.rs` の `DAEMON_VERSION` を、公開済みの TS 版より新しい版にする（`release.ts plan` は、公開済みの版や古い版では止まる）
