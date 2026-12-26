<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Gasho.Daemon のリリース

入れ方と更新の使い方は [install.md](install.md) に、リポジトリの中身と試験は [development.md](development.md) にあります。

## リリース（GitHub Releases）

Rust の gasho-daemon は 1.0.0 から、このリポジトリの GitHub Releases に、マシンごとの tarball として置きます（#11 の 2026-12-02 のコメント）。npm には公開しません（TS 版は今までどおり npm の `@4rtofl/gasho-daemon` の 0.y.z）。1 つのリリース（tag は `daemon-v<版>`）に置くものは次のとおりです。

| ファイル | 中身 |
|---|---|
| `gasho-daemon-darwin-arm64.tar.gz`・`gasho-daemon-linux-x64.tar.gz` | `gasho-daemon`・`gasho-terminal-host`・`claude-plugin/` が、展開すると一番上に平らに並ぶ（上にフォルダーは無い）。Linux は musl で静的にリンク。darwin-arm64 の gasho-daemon と gasho-terminal-host は、Apple の Developer ID で署名し、公証に通す（下の「署名と公証」）。gasho-daemon は gasho-terminal-host と `claude-plugin/` を自分と同じフォルダーに探す |
| `manifest.json` | `{ "version": "1.0.0", "platforms": { "linux-x64": { "file": "gasho-daemon-linux-x64.tar.gz", "sha256": "…", "size": … }, … } }`。gasho-daemon の更新（#26）が、取った tarball をこれで確かめる |
| `install.sh` | `scripts/install.sh` に、その版と各 tarball の SHA-256 を書き込んだもの（`pack.ts` の `installScript`）。このマシンの tarball を取って確かめ、展開した `gasho-daemon install` を流す（[install.md](install.md)） |

install.sh と gasho-daemon は、これらのファイルを `https://gasho.4rtofl.org/daemon/` から取ります。返すのは Cloudflare Worker です（[infra/install/README.md](../infra/install/README.md)）。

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

## 署名と公証

macOS は、gasho-daemon に許したフォルダーへのアクセス（書類・ダウンロードなど。TCC）を、launchd が最初に起動したプログラムの場所（責任プロセスの場所。あとで exec し直しても変わらない）と、その署名の条件（designated requirement）で覚えます。リンカーが付ける ad-hoc 署名の条件は中身のハッシュなので、更新のたびに確認が出直します（4rtofl/Gasho.Epic#349）。また、ブラウザーで落とした tarball の中身は、Apple の公証（notarization）に通っていないと Gatekeeper に止められます（`install.sh` は curl で落とすので止められません）。そこで次をそろえます（4rtofl/Gasho.Epic#1046）。

- 署名: リリースの darwin-arm64 の gasho-daemon と gasho-terminal-host を、Apple の Developer ID Application の証明書で、hardened runtime（`--options runtime`）と Apple のタイムスタンプ（`--timestamp`）を付けて署名する（`scripts/sign.ts`。`native.ts` が呼ぶ）。識別子は、gasho-daemon が `org.4rtofl.gasho-daemon`、gasho-terminal-host が `org.4rtofl.gasho-terminal-host`。`codesign -d -r- gasho-daemon` の条件は `identifier "org.4rtofl.gasho-daemon" and anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] /* exists */ and certificate leaf[field.1.2.840.113635.100.6.1.13] /* exists */ and certificate leaf[subject.OU] = <Team ID>` になり、識別子と Team ID だけで決まる。版をまたいでも、証明書を作り直しても変わらない。署名のあと `sign.ts` が、この条件と、`codesign -dv --verbose=4` の `flags=0x10000(runtime)`・`Authority=Developer ID Application: …`・`Timestamp=` を確かめ、違えば止まる。TCC は今までどおり gasho-daemon に聞く。gasho-terminal-host は、公証に通すために署名する
- 公証: 2 つを 1 つの zip にまとめて `xcrun notarytool submit --wait`（App Store Connect API のチームのキー）に出し、Accepted でなければ `notarytool log` を出して止まる。単体のプログラムには公証の ticket を staple できないので、Gatekeeper はネットで公証を確かめる。tarball の形は変えない
- hardened runtime: gasho-daemon には、プラグインの component を wasmtime で動かすための entitlement（`com.apple.security.cs.allow-jit` と `com.apple.security.cs.allow-unsigned-executable-memory`。`scripts/gasho-daemon.entitlements`）を付ける。wasmtime はコードを置くメモリを `MAP_JIT` なしで確保するので、`allow-jit` だけだと、SIP（System Integrity Protection）が有効な Mac では、component を動かしたときに macOS が gasho-daemon を強制終了する（4rtofl/Gasho.Epic#1319）。gasho-terminal-host には付けない。どちらも、`DYLD_*` の環境変数・Apple と自分のチームのほかが署名したライブラリ・ほかのプロセスへのデバッガーは使わない。子のプロセス（gasho-terminal-host、エージェント、git、シェル）は、それぞれのプログラムの署名で動く。CI は、hardened runtime で署名した版で、launchd が下の写しを起動すること、写しが `current` の版になること、gasho-terminal-host とその下のエージェントの起動を確かめる（上の「リリース（GitHub Releases）」）
- 場所: launchd のエージェントは、版によらない写し `~/.local/share/gasho/daemon/gasho-daemon`（`GASHO_DAEMON_HOME` の下）を直接起動する（`install.rs` の `copy_argv`。Mac だけ）。写しは `run` の最初、試しの期間の扱いより前に、`current` の版と比べ、違えば `current` の gasho-daemon を同じ場所に置いて（別のファイルに写してから名前を変える）、そこから起動し直す（`copy_start`）。`current` が TS 版なら、PATH の最初の `node` で TS 版の `lib/cli.js` を起動する。そのため、更新でも、試しの期間に前の版へ戻ったときも、TS 版や前の 1.x が `current` を切り替えたときも、`current` の版が同じ場所から動く。写しから動いている gasho-daemon は、gasho-terminal-host と `claude-plugin/` を、自分の版の `versions/<版>/` に探す。写せなかったときは、`current` の版のフォルダーから動く（launchd が起動したのは写しなので、macOS は写しの場所で許可を覚えたまま）。`gasho-daemon install` と `service install` は、写しを置いてから設定ファイルを書く。署名はプログラムのファイルの中にあるので、写しも同じ署名と公証のまま動く

1.110.0 までは、launchd が `/bin/sh` で `current/gasho-daemon` を起動し、それが写しを起動し直していました。macOS は最初に起動した `versions/<版>/gasho-daemon` の場所で許可を覚えるので、版ごとに確認が出直しました（4rtofl/Gasho.Epic#1192）。launchd は設定ファイルを読み込み直すまで前の形で起動するので、すでに入っている Mac では、新しい版が試しの期間を終えたあと（試しでない起動でも）、`service install` が書いたままの前の形のファイルを写しを起動する形に書き直し、前のファイルを `.bak` に残します（`self_update.rs` の `settle_service`）。daemon は止めず、launchd は次のログインから新しい形で起動します。すぐ切り替えるときは `gasho-daemon service install` を流します。それまでは、前の形のまま `current` の版が写しを起動し直します。書き直したあとに 1.110.0 までの版へ戻すと、その版は新しい形のファイルを知らないので、画面からは更新できず、install.sh を流すよう出ます（TS 版に戻したときと同じ）。試しの期間に前の版へ戻ったときは、まだ書き直していないので、そのまま画面から更新できます。写しへ移る 1 回目と、ad-hoc 署名の版から Developer ID の版へ移る 1 回目は、確認が出ます。

どう署名するかは、環境変数 `GASHO_SIGNING` と secret で決まります（`sign.ts` の `signingOf`）。

- 無い（リリース）: 6 つの secret（下の「公開に要る設定」）がすべてあれば、Developer ID で署名し、公証に通す。署名か公証に失敗したら、リリースが止まる。1 つでも無ければ、ad-hoc 署名のまま公開し、足りない secret の名前を warning（`gasho-daemon is not signed with Developer ID`）に出す
- `trial`（CI の `darwin-arm64`）: その run だけの証明書を、使い捨てのキーチェーンと一緒に作って消す。hardened runtime と識別子はリリースと同じで、タイムスタンプは付けず、公証に出さない。secret は読まない
- `ad-hoc`（CI の次の版のビルド）: 署名せず、warning も出さない

secret は、`release.yml` の darwin-arm64 の job の、`native.ts` の step にだけ渡します。PR の CI と、cargo（依存の crate の build script）には渡しません。リリースの `check-release.ts` は Linux で流れ、Linux の tarball しか動かさないので、darwin-arm64 の job が、その分だけを包んで `check-release.ts` を流します。6 つがそろうときは `GASHO_SIGNING_REQUIRED=developer-id` で、2 つのプログラムが Developer ID と `APPLE_TEAM_ID` の Team ID の条件、hardened runtime、タイムスタンプで署名されていることを求めます。CI の `darwin-arm64` の tarball の step は `GASHO_SIGNING_REQUIRED=trial` で、証明書と識別子の条件と hardened runtime を求めます。

## service と更新

`gasho-daemon install`（install.sh が流す。[install.md](install.md)）は、リリースを `~/.local/share/gasho/daemon/versions/<版>/`（`GASHO_DAEMON_HOME`）に tarball と同じ平らな形で置き、`current` と `~/.local/bin/gasho-daemon` をそこに向けて、常駐の設定ファイルを書きます。Linux では、`/bin/sh` が、`current/gasho-daemon` があればそれを、無ければ TS 版の `node current/node_modules/@4rtofl/gasho-daemon/lib/cli.js` を `run` で起動するので、Rust 版と TS 版のどちらに `current` を切り替えても、同じファイルで起動します（`install.rs` の `SERVICE_SCRIPT`）。Mac では、launchd が `~/.local/share/gasho/daemon/gasho-daemon` の写しを起動し、写しが同じように `current` の版を起動します（上の「署名と公証」）。`current`・`update.json`・`trial.json`・`rollback.json`・`last-error.json` は TS 版と同じ形で読み書きします。

- 別の版（TS 版の 0.x、前の 1.x）が入っているときは、更新と同じ形で引き継ぎ（`trial.json` を書いて `current` を切り替え、起動し直す）、試しの期間の結果を待って出す。戻ったときは 1、待つあいだに結果が出なければ 2 で終わる
- 切り替えの前に TS 版が起動したセッションのスキルのため、`versions/<版>/node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon` に `gasho-daemon` へのリンクを置く。TS 版に戻したとき、TS 版が Rust 版を入っている版と見るように、`versions/<版>/node_modules/@4rtofl/gasho-daemon/native/<マシン>/gasho-daemon` にも置く（全部のマシンが切り替わってしばらくしたら外す）
- `service install` は、入っている版（`current`）の常駐の設定ファイルを書き直して起動し直すだけ。何も入れない
- `register` は、常駐の設定ファイルがあれば常駐を始める（登録コードを付けずに install.sh を流したとき）

更新（Gasho の画面の「更新」（`daemon.update`）と `gasho-daemon update`）は、`versions/<版>` に無ければ `GASHO_DAEMON_RELEASES`（既定は `https://gasho.4rtofl.org/daemon`）から 1.x のリリースを取ります（`release.rs`：`manifest.json` を読み、このマシンの tarball を取って大きさと SHA-256 を確かめ、`versions/` の隠したところに展開してから `versions/<版>` に rename する）。npm は使いません。そのバイナリ（TS 版の 0.x なら `node lib/cli.js`）で `version` を流して確かめ、送るのを待っている入力が無くなってから `trial.json` を書いて `current` を切り替え、75 で終わります。service の仕組みが新しい版を起動します。`gasho-daemon update` は control socket（`daemon.status`・`daemon.update`）で頼み、試しの期間が済むまで待ちます（[install.md](install.md) の「更新」）。

## 試しの期間（TS 版と Rust 版が互いに戻れる前提）

更新で起動した版は、試しの期間（60 秒、`GASHO_DAEMON_PROBATION_MS`）を終えて hooks の待ち受け（state のフォルダーの socket `hooks-7741.sock`）が答えるまで確定しません。確定する前に止まった版は、次の起動で前の版に戻ります。この戻しは、新しい版が自分で行います（TS 版の `startOnTrial`）。そのため、TS 版から Rust 版へ、Rust 版から TS 版へ自動で戻れるのは、両方が次のことを守るときだけです（#8）。

- `gasho-daemon run` は、service として動いているとき、**設定やネットワークより先に** `trial.json` を扱う（`main.rs` の `run_daemon`、`self_update.rs` の `start_on_trial`）。`starts` を数え、すでに 1 回起動していて確定していなければ、`current` を前の版に戻して `rollback.json` に理由を書き、75 で終わる。そこまでは落ちない（読めないファイルは試しが無いものとし、書けないものはログに書く）
- SIGTERM・Ctrl+C で止まったときは、失敗ではないので `starts` を 0 に戻す（次の起動でもう一度試す）。シグナルは、`starts` を数える前から受ける
- 確定するまでに落ちたときは、理由を `last-error.json` に書く（設定が読めない、同じ state のフォルダーの gasho-daemon がすでに動いている、panic、5 分のうちに起動が終わらない、確定の確かめで hooks の待ち受けが答えない）。前の版は、戻ったあと画面にその理由を出す

`current` を `hooks relay` の無い版（Rust 版の 1.11 まで、TS 版）に切り替えたとき（自動の戻し、Gasho からの前の版への更新）は、切り替えた版が `~/.claude/settings.json`（`GASHO_CLAUDE_DIR`）の relay の hook を、前の形（HTTP の hook、秘密はヘッダー）に書き戻します（`hooks.rs` の `fit_hooks_to_current`）。relay の hook のままでは、その版で hook がすべて失敗し、権限の確認が Gasho に出ないためです。`relay` の有無は、その版の `gasho-daemon help` の usage に `hooks relay` があるかで見ます。`hooks install --settings` で入れた別のファイルは書き戻しません。そのあと、この置き換えを持つ版（[development.md](development.md#hook-の受け口4rtoflgashoepic1425) の「hook の受け口」）に更新すると、起動したときに relay の hook に戻ります。

`version` は通るのに `run` で試しのファイルを読む前に落ちる版は、service に起動され続けて（systemd は StartLimit で止まる）、前の版に戻りません。`run` の最初の部分を変えるときは、この前提を崩さないでください。

## 公開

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
