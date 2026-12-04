# 突き合わせの試験

TypeScript 版の gasho-daemon（npm の `@4rtofl/gasho-daemon`、`ts-daemon/VERSION` の版）と Rust 版を、同じ場面で動かして比べます（#31）。形は Gasho.Hub の `tests/parity/` とそろえています。

- 場面（`scenarios/<元のファイル>.ts`）は、4rtofl/Gasho の `apps/daemon/test` の 1 件を、外から（CLI、制御ソケット、hooks の受け口、偽の Gasho サーバー、偽の claude・gh・npm）同じことをする形に作り直したものです。ID は元のファイルと行番号（`ts-daemon/COMMIT` の時点）です
- 記録（`recordings/<元のファイル>/<行>.json`）は、TypeScript 版で取り、コミットします。相手ごとの一覧で、ID・時刻・トークン・ポート・一時フォルダー・版の番号は `<uuid-1>` のような決まった値に置き換えます（`lib/normalize.ts`。Gasho.Hub の写し）。マシンと時で変わる値（メモリの使用量）は `<varies>` にします（`lib/gasho.ts` の `VARIES`）
- 入れた版のファイル（`gasho-terminal-host`、`claude-plugin`）は、置き場所が実装で違うので `<terminal-host>`・`<claude-plugin>` にします。端末の名前の末尾、Claude Code の一時フォルダーの名前、添付のファイルの名前の頭（保存した時刻）、いまの時刻（ミリ秒）、今日と昨日の日付（値の全体が日付のとき）も決まった値にします（`lib/scenario.ts`）
- 答えが大きい場面（2000 個のファイルのフォルダー、長い発言の会話のページ）は、`s.condensed` にします。300 文字より長い文字列と、50 個より多い列を、長さと SHA-256 の頭で記録します。記録は小さくなり、中身が 1 文字でも違えば分かります
- gasho-daemon が送る `sessions`・`capabilities`・`plugin.status`（どれも毎回、そのときの全部）は、届いた順には記録しません。いつ・何回送るかは、画面やファイルを読む時、Claude Code と Codex を調べ終える時、プラグインのコードが届く時で決まり、同じ版でも毎回違うためです。場面が落ち着いたとき（`settle`）の最後のものを、前と変わっていれば `<接続>:sessions`・`<接続>:capabilities`・`<接続>:plugin.status` に記録します。時刻のような、毎回変わる値を置き換えたあとで前と同じなら、記録しません。`transcript.append` は、セッションごとにまとめて `<接続>:transcripts` に記録します。`memory` は、つないだときのものだけを記録します
- 違ってよいものは `differences.md` に書き、PR で認めます

## 偽のコマンド

- claude は `fakes/claude.ts` です。4rtofl/Gasho の `e2e/harness/bin/claude.ts` と同じ表（`$HOME/.gasho-e2e/claude.json`）で答え、それに加えて、呼ばれたときの引数・フォルダー・環境変数と、端末で打たれたキー、`claude -p` で読んだ行を記録します（記録の相手 `claude`）。起動の前の画面（フォルダーの信頼、MCP サーバー、Claude in Chrome）、名前の付け直し（`/rename`）、`/clear`、`/model` の選択画面、`/effort ultracode` も真似ます。答え（`replies`）には、答えるまでの時間（その間は動いている。そのあいだに送られた発言は、終わってから順に答える）と、使ったトークンの数を書けます
- 端末の画面の場面（`typing`・`question`・`permission-dialog`・`hibernate`）のために、偽の claude は Claude Code 2.1.322〜2.1.326 の画面の一部も描きます。空の入力欄の薄い提案（`suggestion`）、入力欄の上のお知らせ（`above`）、質問や許可のダイアログ（`ask`。Esc で閉じる）です。起動のときに `--settings` で渡された hooks を、Claude Code と同じく bash で動かし、出したものを記録します（`hooks`、`ask` の `hook`）。`ask` の `after` を書くと、場面がそのファイルを `$HOME/.gasho-e2e` に置くまで、質問を出しません（gasho-daemon の答えと質問の順番を決めるため）。会話のファイルには、題（`ai-title`）や名前（`custom-title`）、コマンドの出力も、Claude Code の形で書きます
- 会話のファイル、スキル、Claude Code の設定は、場面のホームの下（`GASHO_CLAUDE_DIR`、`~/.claude.json`）に、Claude Code が置く形で場面が書きます
- gh と npm は、4rtofl/Gasho の `e2e/harness` のものをそのまま使います
- codex は `fakes/codex.ts` です。表（`$CODEX_HOME/fake.json`）で答え、`codex app-server daemon start` には、場面の偽の app-server（`lib/codex.ts`）の socket を答えます。偽の app-server は、4rtofl/Gasho の `codex-sessions.test.ts` の `FakeAppServer` と同じものです。gasho-daemon とのやりとりを、届いた順に記録の相手 `codex` に記録します。Codex の場面だけが、`GASHO_CODEX_BIN` でこれを使います（ほかの場面は `/bin/false`）
- プラグインの daemon の部分は、偽の Gasho サーバーとして場面が渡します（`scenarios/plugins.ts`）。コードは、プラグインの SDK 1.32 がビルドする形にします。TypeScript 版は import し、Rust 版は `node daemon.js` で動かすので、両方が同じコードを動かします。SDK の部分は、Rust 版の試験のもの（`daemon/tests/fixtures/probe/daemon-sdk-1.32.0.mjs`）を使います
- worktree の場面は、場面のフォルダーに本物の git のリポジトリを作ります（`lib/git.ts`。commit の書き手と時刻を決めているので、SHA は毎回同じです）

## 動かし方

Node.js 24 と、GitHub Packages の `@4rtofl` を読める `.npmrc`（CI では `NODE_AUTH_TOKEN`）が要ります。

```sh
npm ci
npm run parity:prepare                    # TypeScript 版と、偽のコマンド（4rtofl/Gasho の e2e/harness）を .cache/ に取る
npm run parity:record                     # TypeScript 版で記録を取る（各場面を 2 回流し、同じでなければ失敗）
npm run parity:check                      # TypeScript 版で、記録と比べる
PARITY_IMPL=rust PARITY_DAEMON_BIN=target/debug/gasho-daemon npm run parity:check   # Rust 版で、記録と比べる
```

- `GASHO_REPO=<4rtofl/Gasho の clone>` で、偽のコマンドの取り出し元を手元の clone にできます
- Rust 版は、`PARITY_DAEMON_BIN` の横に `gasho-terminal-host` が要ります（`cargo build` か、リリースの tarball を展開したもの）
- 違ったときは、Rust 版の記録が `.out/rust/` に残り、最初に違う場所が出ます
- Rust 版の check は、`differences.json` で認めた違いを除いて比べます（`differences.md`）
- Rust 版の check だけなら、TypeScript 版は要りません。`node tests/parity/ts-daemon/prepare.ts harness` で偽のコマンドだけを取れば、`.npmrc` も要りません
- CI（`.github/workflows/ci.yml` の `parity`）は、PR ごとに Rust 版を `cargo build` して、この check を流します

## 隔離

各場面は、`/tmp/gdp-*` の一時フォルダー（HOME、XDG のフォルダー、登録、Claude Code と Codex のフォルダー）と空いているポートで daemon を動かします。このマシンで常駐している gasho-daemon と、その `~/.config/gasho/`・`~/.local/share/gasho/` には触りません。

daemon は、場面ごとの `GASHO_DAEMON_HOME` の `current` から起動します（`versions` は `.cache/versions/` へのリンク）。両方の版が、working server と同じく「入れた版」として動きます。
