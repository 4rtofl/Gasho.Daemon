# ファイルの互換の試験

TypeScript 版の gasho-daemon（`tests/parity/ts-daemon/VERSION` の版）が書いたファイルを Rust 版が読み、Rust 版が書いたファイルを TypeScript 版が読めることを、両方向で確かめます（#31 の 3、#37 の 2）。working server が TypeScript 版から Rust 版へ、または Rust 版から TypeScript 版へ切り替わるときと同じく、同じフォルダーの上で `current` を切り替えて動かします。

道具は突き合わせの試験（`tests/parity/`）のものを使います。偽の Gasho サーバー、偽の claude・gh・npm・codex、daemon を一時フォルダーで動かす道具（`lib/daemon.ts`）、記録の置き換え（`lib/normalize.ts`・`lib/scenario.ts`）です。

## 何を確かめるか

場面（`scenes/<元のファイル>.ts`）は、4rtofl/Gasho の `apps/daemon/test` の場面の一覧の D（#31）を、2 つの daemon で作り直したものです。

1. 書く：1 つめの daemon を外から（CLI、偽の Gasho サーバー、偽の claude）動かし、場面のファイルを保存させて止めます。保存したファイル（`compared`）を「written」として記録します
2. 読む：`current` をもう 1 つの版に切り替え、同じフォルダーで 2 つめの daemon を動かします。Gasho サーバーに送るもの、偽の claude に打ち込むもの、保存し直したファイルを、突き合わせの試験と同じ形で記録します

記録（`recordings/<元のファイル>/<行>.json`）は、TypeScript 版が自分の書いたものを読んだとき（ts>ts）のものです。どの組み合わせも、この記録と同じでなければ失敗します。違ってよいものは `differences.json` に書きます（`differences.md`）。

| 組み合わせ | 確かめること |
|---|---|
| `ts>rust` | TypeScript 版が書いたものを、Rust 版が読む |
| `rust>ts` | Rust 版が書いたものを、TypeScript 版が読む |
| `rust>rust` | Rust 版が、TypeScript 版と同じファイルを書き（written）、それを読む |
| `fixture>rust` | 記録を取ったときに TypeScript 版が書いたファイル（`fixtures/<元のファイル>/<行>.json`）を、Rust 版が読む。TypeScript 版は要らない |

`fixtures/` には、書く daemon が残したファイル（と、読むときに要る会話のファイル）を、フォルダー・ポート・時刻を置き換えて入れてあります。読むときに、その回のフォルダー・ポートに戻し、時刻を今に合わせて動かします。書いた daemon の Claude Code が端末で動き続け、読む daemon がそれを引き継ぐ場面（`managed.test.ts:93`・`625`）は、ファイルだけでは同じにならないので fixture がありません。

| 場面 | ファイル | fixture |
|---|---|---|
| `hub-client.test.ts:17` | 登録（`daemon.json`、0600、フォルダーは 0700）、`daemon.env`（手で書くもの。読むだけ） | あり |
| `hooks.test.ts:64` | Claude Code の `settings.json` に入れる hooks（`hooks install`） | あり |
| `managed.test.ts:69` | `managed.json`（gasho-daemon 0.10 の zellij の形と、今の形） | あり |
| `managed.test.ts:93` | `managed.json`（動いているセッションを引き継ぐ。Claude Code が終わったものは外す） | なし |
| `managed.test.ts:625` | `managed.json`（名前、フォーク元とフォークした時刻） | なし |
| `hibernate.test.ts:140` | `managed.json`（休止したセッションと、それに預けた発言・名前） | あり |
| `hibernate.test.ts:586` | `managed.json`（打ち込んでいる途中で止まった発言：`typingAt`・`recheck`） | あり |
| `tokens.test.ts:175` | `token-days.json`（消したセッションの日ごとのトークン） | あり |
| `tokens.test.ts:201` | `token-forks.json`（フォークした時刻。消したフォークを開き直したときに、写した会話を数えない）。`tokens.test.ts:217` と `hibernate.test.ts:1126` もこの場面 | あり |
| `codex-sessions.test.ts:429` | `codex-threads.json` | あり |

### 更新・試用・巻き戻しのファイル

`current`・`update.json`・`trial.json`・`rollback.json`・`last-error.json`（#31 の「同じにするもの」の 6）は、daemon が service として動くとき（systemd・launchd が起動したとき）にだけ読み書きします。この試験ではそうできないので、別の形で確かめます。

- `update/record.ts` が、TypeScript 版の `self-update.js` の関数を、両方の版が入った layout で順に動かし、手順ごとのファイルを `fixtures/update/steps.json` に書きます。TypeScript 版 → Rust 版（試用で失敗して戻る）と、Rust 版 → TypeScript 版（Gasho の「前の版に戻す」）の 2 通りです
- layout の TypeScript 版は npm が入れた形です。Rust 版のリリース（`versions/<版>`）には、TypeScript 版のためのリンクを 2 つ置きます（`RELEASE_LINKS`、`steps.json` の `release`）。TypeScript 版のスキルが呼ぶ `node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon` と、TypeScript 版が「入っている版」を見る `node_modules/@4rtofl/gasho-daemon/native/<platform>-<arch>/gasho-daemon` です。2 つめが無いと、Rust 版から戻った TypeScript 版は Rust 版を入っている版と見ず、試用に失敗しても Rust 版に戻りません
- installer がこの 2 つを置くことは、`a_release_the_installer_puts_has_the_links_the_typescript_one_sees_it_by` が確かめます。置いたリンクがその版の `gasho-daemon` を動かすこと、`gasho-daemon install` がリンクの無い版に作り直すことは、`daemon/src/installer/tests.rs` の `a_placed_release_has_the_program_where_the_typescript_one_looks_for_it` が確かめます
- Rust の単体試験（`daemon/src/self_update/tests.rs` の `the_files_of_an_update_are_the_typescript_ones_step_by_step`）が、Rust 版が受け持つ手順を、TypeScript 版が残した状態から動かし、同じファイルを残し、同じことを Gasho サーバーに伝えることを確かめます。TypeScript 版の受け持つ手順は、Rust 版が書いたものが TypeScript 版の書くものと同じなので、そのまま読めます

## 動かし方

突き合わせの試験と同じく、Node.js 24 が要ります。TypeScript 版を使う組み合わせには、GitHub Packages の `@4rtofl` を読める `.npmrc` も要ります（`tests/parity/README.md`）。

```sh
npm ci
npm run parity:prepare        # TypeScript 版と偽のコマンドを tests/parity/.cache/ に取る
cargo build -p gasho-daemon -p gasho-terminal-host
# 4 方向（ts>rust・rust>ts・rust>rust・fixture>rust）
PARITY_DAEMON_BIN=target/debug/gasho-daemon npm run compat:check
# CI と同じ（TypeScript 版なし）：rust>rust と fixture>rust
node tests/parity/ts-daemon/prepare.ts harness
PARITY_DAEMON_BIN=target/debug/gasho-daemon npm run compat:ci
# 更新のファイル
cargo test -p gasho-daemon the_files_of_an_update
```

- 組み合わせは `COMPAT_PAIRS`（`ts>ts,ts>rust,rust>ts,rust>rust,fixture>rust` から、`,` で区切って）で選べます
- 違ったときは、その組み合わせの記録が `.out/<組み合わせ>/` に残り、最初に違う場所が出ます

## 取り直し方

TypeScript 版の版を上げたとき（`tests/parity/ts-daemon/VERSION`）や、場面を変えたときは、TypeScript 版で記録を取り直し、PR でコミットします。

```sh
npm run compat:record
```

各場面を ts>ts で 2 回流し、同じでなければ失敗します。`recordings/` と `fixtures/` を書き、続けて `update/record.ts` が `fixtures/update/steps.json` を書きます。

## CI

`.github/workflows/ci.yml` の `compat` が、PR ごとに Rust 版を `cargo build` して `npm run compat:ci`（rust>rust と fixture>rust）を流します。TypeScript 版は GitHub Packages の private のパッケージなので CI には入れず（突き合わせの試験と同じ考え方）、TypeScript 版が Rust 版の書いたものを読む向き（rust>ts）は、CI では「Rust 版が TypeScript 版と同じファイルを書くこと」（rust>rust の written、更新のファイルの単体試験）で確かめ、本物の TypeScript 版で読むのは手元の `npm run compat:check` で流します。更新のファイルの単体試験は、`test` の job（`cargo test`）が流します。
