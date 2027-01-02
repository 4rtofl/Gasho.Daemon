<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# gasho-daemon の入れ方

gasho-daemon（Rust 版、1.x）は、working server（Claude Code のセッションを動かすマシン）で install.sh を流して入れます。TS 版（npm の `@4rtofl/gasho-daemon`、0.x）からの切り替えも、同じ install.sh で行います。動くのは macOS（Apple シリコン）と Linux（x86_64）です。Windows（x64）は、install.ps1 で入れます（[windows.md](windows.md)）。

```sh
curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh -s -- --server http://<Gasho サーバー>:7742 --code <登録コード>
```

- `--server`・`--code` は、Gasho サーバーで出した登録コードで、このマシンを登録するときに付けます（`--name <名前>` で、Gasho に出る名前を変えられます。既定はホスト名）。登録済みのマシンや、TS 版からの切り替えでは要りません。`http://` の URL を使ってよい場面は、下の「Gasho サーバーの URL」にあります
- 登録コードは、`--code` の代わりに環境変数 `GASHO_CODE` でも渡せます（下の「登録コードを環境変数で渡す」）
- install.sh が使うのは `curl`・`tar`・`uname`・`mktemp`・`sha256sum`（Mac は `shasum -a 256`）だけです。Node.js と jq は使いません
- `https://gasho.4rtofl.org/daemon/install.sh` は、最新のリリースの install.sh です。版を決めて入れるときは `https://gasho.4rtofl.org/daemon/<版>/install.sh` を使います
- gasho-daemon の版は 1 本で、いつも最新です。Gasho と Gasho Canary のどちらから使っても同じです（下の「チャネル」）

## install.sh がすること

1. このマシンの tarball（`gasho-daemon-darwin-arm64.tar.gz`・`gasho-daemon-linux-x64.tar.gz`）を、`https://gasho.4rtofl.org/daemon/<版>/` から一時フォルダーに取る。一時フォルダーは、`TMPDIR` を指定していればその中、無ければ `/tmp` に作る。`/tmp` でプログラムを実行できないマシン（noexec で mount したサーバーなど）では、入れる先の隣（`~/.local/share/gasho/`）に作る。`TMPDIR` を指定していて、そこで実行できないときは、ほかの場所は使わず、そう伝えて 1 で終わる
2. install.sh に書き込まれた SHA-256 と合うかを確かめる。合わなければ、何も変えずに 1 で終わる
3. 展開して、中の `gasho-daemon install` に引数を渡して流す。終わったら一時フォルダーを消す

`gasho-daemon install` は、次のものを置きます。

| もの | 場所 |
|---|---|
| gasho-daemon・gasho-terminal-host・`claude-plugin/` | `~/.local/share/gasho/daemon/versions/<版>/`（`GASHO_DAEMON_HOME` で変えられる）。隠したフォルダーに写してから名前を変える |
| 動かす版へのリンク | `~/.local/share/gasho/daemon/current` → `versions/<版>` |
| コマンド | `~/.local/bin/gasho-daemon` → `…/current/gasho-daemon`。`~/.local/bin` が PATH に無ければ、ログインシェルの設定ファイル（zsh は `~/.zshrc`、bash は Linux で `~/.bashrc`・Mac で `~/.bash_profile`・`~/.bash_login`・`~/.profile` の順で最初にあるもの、どれも無ければ新しい `~/.bash_profile`、fish は `~/.config/fish/conf.d/gasho-daemon.fish`、ほかは `~/.profile`）に 1 行足す。新しいシェルから使える |
| 常駐の設定 | Linux は systemd のユーザーのサービス（`~/.config/systemd/user/gasho-daemon.service`）、Mac は launchd のエージェント（`~/Library/LaunchAgents/local.gasho.daemon.plist`）。前のファイルは `.bak` に残す |

Linux の常駐の設定は、`/bin/sh` で `current/gasho-daemon` があればそれを、無ければ TS 版の `node current/node_modules/@4rtofl/gasho-daemon/lib/cli.js` を起動します。そのため、`current` を TS 版に戻しても同じファイルで起動します。

Mac の常駐の設定は、版によらない写し `~/.local/share/gasho/daemon/gasho-daemon` を直接起動します。install は、写しを置いてから設定を書きます。写しは起動するたびに `current` の版と比べ、違えば `current` の gasho-daemon を同じ場所に置き直して起動し直します。`current` が TS 版なら、TS 版の `lib/cli.js` を `node` で起動します。macOS がフォルダーへのアクセスの許可を、launchd が最初に起動したプログラムの場所で覚えるので、版によらない場所から起動します（README の「署名と公証」）。1.110.0 までに入れた Mac の設定は、新しい版が試しの期間を終えたあとに書き直され、次のログインから効きます（すぐ効かせるには `gasho-daemon service install`）。

最後に `gasho-daemon doctor` を流して、足りないもの（Claude Code・hooks・GitHub CLI など）を出します。Node.js は、プラグインの daemon の部分を動かすのにだけ使います（無くても、ほかは動きます）。

Linux では、ログアウトしているあいだも動かすために、`loginctl enable-linger <ユーザー>` が要ります（要るときは install が出します）。

## 新しいマシン

登録コードを付けて流すと、登録してから常駐させます。Gasho の画面にマシンが出ます。

登録コードを付けずに流したときは、置くだけで常駐は始めません。あとで登録すると、常駐を始めます。

```sh
gasho-daemon register --server http://<Gasho サーバー>:7742 --code <登録コード>
```

### 登録コードを環境変数で渡す

`--code` の代わりに、環境変数 `GASHO_CODE` で登録コードを渡せます。登録コードは、install.sh と gasho-daemon の引数に入りません。

```sh
curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | GASHO_CODE=<登録コード> sh -s -- --server http://<Gasho サーバー>:7742
GASHO_CODE=<登録コード> gasho-daemon register --server http://<Gasho サーバー>:7742
```

- `GASHO_CODE` は `sh`（install.sh を流す側）に付けます。`curl` に付けても届きません
- `--code` もあれば、`--code` を使います。空の `GASHO_CODE` は、無いのと同じです
- `--server` が要るのは `--code` と同じです。`GASHO_CODE` だけで `--server` が無ければ、何も入れずに 1 で終わります
- install.sh は、`GASHO_CODE` を `gasho-daemon install` にだけ渡します。gasho-daemon は、起動する子のプロセス（常駐の仕組みのコマンドなど）に渡しません

## Gasho サーバーの URL

### `http://` を使ってよい場面

`http://` の URL では、このマシンと Gasho サーバーの間の通信が暗号化されません。次の場合だけ使います。

- Gasho サーバーが同じマシンにある（`localhost`・`127.0.0.1`・`[::1]`）
- Tailscale のアドレス（`100.64.0.0/10`・`fd7a:115c:a1e0::/48`・`*.ts.net`）で登録する。通信は Tailscale が暗号化する
- 信頼できるネットワークの中だけで使うマシン

ノート PC のように持ち出すマシンは、Tailscale のアドレスか、HTTPS の中継の `https://` の URL で登録します。

- 同じマシンと Tailscale のほかの `http://` で登録すると、`register`・`doctor`・起動のログに注意が出ます。登録はそのまま使えます。Tailscale の短い名前（`http://box:7742`）は、ほかの名前と見分けられないので、注意が出ます
- 公の IP アドレスへの `http://` では、新しく登録できません。それでも登録するときは、`register` か install.sh に `--allow-http` を付けます。前からある登録は、そのままつながります

### URL が変わったとき

登録した URL で Gasho サーバーにつながらないと、gasho-daemon は、その URL の `/.well-known/gasho-hub` を読みます。そこに書かれた URL が次のどちらかなら、自分でつなぎ直し、つながったら登録の URL を書き換えます。

- 同じホストで、ポートだけが違う
- 同じホストで、`http` から `https` に変わる

転送も、同じ決まりで 1 回ずつ確かめてからたどります。`https` から `http` への変更、別のホスト（IP アドレスから名前への変更も）、ユーザー名の入った URL には移りません。登録は変えず、ログと `doctor` に、登録し直すように出します。Gasho サーバーの URL を確かめて、新しい登録コードで登録し直します。

```sh
gasho-daemon register --server <Gasho サーバーの URL> --code <登録コード>
```

`GASHO_HUB_URL` でつなぎ先を決めているときは、読みにいきません。

## TS 版からの切り替え

TS 版（`service install` で常駐させた 0.x）のマシンで、install.sh を流します（登録コードは要りません）。更新と同じ形で引き継ぎます。

1. `update.json`・`trial.json`（TS 版から Rust 版へ）を書いて `current` を Rust 版に切り替え、常駐の設定を書き直して、daemon を起動し直す
2. 試しの期間（60 秒、`GASHO_DAEMON_PROBATION_MS`）が済むまで待って、結果を出す

| 出すこと | 終わりの番号 |
|---|---|
| `gasho-daemon <版> runs and is confirmed`：Rust 版で動いている | 0 |
| `gasho-daemon <版> did not start well, so it went back to <前の版>: <理由>`：Rust 版が試しの期間に止まったので、TS 版に戻した。画面にも、戻ったことと理由が出る | 1 |
| `gasho-daemon <版> is not confirmed yet; …`：待つあいだに結果が出なかった。うまく起動しなければ、あとで自分で TS 版に戻る。ログを見る（Linux は `journalctl --user -u gasho-daemon -n 100`、Mac は `~/Library/Logs/gasho-daemon.log`。どちらも、すべての行は[実行ログ](logs.md)のフォルダーにある） | 2 |

- 動いていたセッションは、そのまま続けて使えます（セッションの端末は daemon とは別のプロセスで、Rust 版が引き継ぎます）
- 切り替えの前に TS 版が起動したセッションのスキルは、`current/node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon` を呼びます。Rust 版の `versions/<版>/` には、そこに `gasho-daemon` へのリンクを置いてあります
- TS 版は、版のフォルダーの `node_modules/@4rtofl/gasho-daemon/native/<マシン>/gasho-daemon`（`<マシン>` は `linux-x64`・`darwin-arm64` など）か `lib/cli.js` を見て、入っている版と数えます。Rust 版の `versions/<版>/` には、そこにも `gasho-daemon` へのリンクを置いてあります
- 前の 1.x が入っているマシンで、新しい版の install.sh を流したときも、同じ形で引き継ぎます。同じ版が入っているときは、常駐の設定とリンクだけを直します

TS 版は `versions/` に残ります。確定したあとも、Gasho の画面の「前の版に戻す」で TS 版に戻せます（#26）。戻った TS 版は、上のリンクで 1.x を入っている版と見ます。試しの期間にうまく起動しなければ 1.x に戻り、確定したあとは、戻る前の 1.x を前の版として残して（ほかの 1.x は片付けます）、画面からもう一度 1.x に進めます。

1.0.9 までの版は、`native/` のリンクを持たずに置かれています。そこから TS 版に戻すと、TS 版は 1.x を見ず、うまく起動しなくても 1.x に戻らず、確定したあと 1.x を片付けます。リンクは、次の更新で置く版と、`gasho-daemon install`（install.sh）で入れ直した版に作られます。もう一度 Rust 版にするときは、install.sh を流します。

## 更新

1.x になったあとは、gasho-daemon が自分で `https://gasho.4rtofl.org/daemon/` から新しい版を取って入れ替えます（#26）。npm と Node.js は使いません。自動では更新しません。始めるのは、Gasho の「端末」の画面の「更新」か、working server での次のコマンドだけです。

```sh
gasho-daemon update           # 最新のリリース（<取り先>/latest.json）に
gasho-daemon update 1.2.3     # 版を決めて（前の版に戻すときも）
```

- 常駐している gasho-daemon に control socket で頼み、進み具合を出しながら、新しい版が起動して確定するまで待ちます（試しの期間＋2 分まで）。確定したら 0、失敗したか、新しい版が起動に失敗して前の版に戻ったら 1（理由とログの見方を出す）、待つあいだに済まなければ 2 で終わります。すでにその版なら何もせず 0 です
- 版を省いたとき、最新のリリースがまだ無い（pre-release しか無い）と、版を指定するように言って 1 で終わります
- 版を省いたとき、最新の版が今の版より古ければ、更新しません。そう出して 0 で終わります（手で新しい版を入れたときなど）。版を書いたときは、古い版にも戻ります
- gasho-daemon が常駐していない（install.sh で入れていない、手で `run` している）ときは、理由と install.sh のコマンドを出して 1 で終わります

更新は、画面からでもコマンドからでも同じです。

1. `versions/<版>` にすでにあれば、取らずにそれを使う（前の 1.x、install.sh で切り替える前の TS 版の 0.x）。無ければ、1.x だけを取る。0.x（npm にしか無い）と 1.x でない版は、理由を付けて断る
2. `<取り先>/<版>/manifest.json` を読み、このマシンの tarball を `versions/.<版>-<pid>-<時刻>.tar.gz` に取る（リダイレクトをたどる）。大きさと SHA-256 が `manifest.json` と合わなければ、途中で切れたら、ファイルが無ければ、何も変えずに失敗する（取ったものは消す）
3. `versions/.<版>-…/` に展開して、`gasho-daemon`・`gasho-terminal-host`・`claude-plugin/` がそろっていれば `versions/<版>` に rename し、その版のバイナリで `version` を流して確かめる
4. 送るのを待っている入力が無くなるまで待ち（5 分まで）、`trial.json`・`update.json` を書いて `current` を切り替え、常駐の仕組みに新しい版を起動させる。試しの期間（60 秒）のうちに止まった版は、次の起動で前の版に戻り、画面に理由が出る

## チャネル

gasho-daemon にチャネルはありません（4rtofl/Gasho.Daemon#343）。版は 1 本で、`gasho-daemon update` で版を書かないときは、いつも最新のリリース（`<取り先>/latest.json`）を見ます。Gasho（Stable）と Gasho Canary の違いはアプリだけにあり、同じ gasho-daemon につなぎます。

- 前の版は、Gasho サーバーから受けたチャネル（`release.channel`）を state フォルダーの `release-channel` に残していました。今の版は、それを読まず、起動のときに消します。Gasho サーバーが `release.channel` を送ってきても、読み捨てます
- Gasho の画面の「更新」（`daemon.update`）と `gasho-daemon update <版>` は、書いた版を入れます（前の版に戻す道のため）。どの版を出すかは、Gasho サーバーと画面が決めます
- 取り先の `/daemon/stable/install.sh`・`/daemon/stable/latest.json`（[infra/install/README.md](../infra/install/README.md)）は、チャネルを持っていた前の gasho-daemon のために残していて、最新のリリースのものを返します（`<取り先>/install.sh`・`<取り先>/latest.json` と同じ）。今の gasho-daemon は読みません

## 手で TS 版に戻すとき

画面から戻せないときは、TS 版の `service install` を流します（今までと同じく、GitHub Packages を読める `.npmrc` が要ります）。

```sh
npx @4rtofl/gasho-daemon@0.41.0 service install
rm ~/.local/bin/gasho-daemon
```

- `service install` は、`current` を TS 版にし、常駐の設定を TS 版の形に書き直して、起動し直します（`versions/` に残っている版は、npm から取り直しません）
- `~/.local/bin/gasho-daemon` は、`current/gasho-daemon`（TS 版には無い）へのリンクなので消します。PATH に足した行は、残しても害はありません
- もう一度 Rust 版にするときは、install.sh を流します

## 出どころを確かめる

tarball は、GitHub Actions が `4rtofl/Gasho.Daemon` の `release.yml` で作り、artifact attestations で出どころを残しています。確かめるには GitHub CLI が要ります。

```sh
curl -fsSLO https://gasho.4rtofl.org/daemon/<版>/gasho-daemon-linux-x64.tar.gz
gh attestation verify gasho-daemon-linux-x64.tar.gz -R 4rtofl/Gasho.Daemon
curl -fsSL https://gasho.4rtofl.org/daemon/<版>/install.sh | grep SHA256_   # install.sh が確かめる SHA-256
sha256sum gasho-daemon-linux-x64.tar.gz                                     # Mac は shasum -a 256
```

同じファイルは、GitHub の Releases（tag `daemon-v<版>`）にもあります。

## 試しの環境から入れる

`GASHO_DAEMON_RELEASES` で、tarball の取り先を変えられます。`<取り先>/<版>/gasho-daemon-<platform>.tar.gz` を取ります。install.sh は、手元のフォルダーを `file://` で指せます。

```sh
GASHO_DAEMON_RELEASES=file:///srv/releases sh install.sh
```

gasho-daemon の更新は HTTP(S) だけを読みます。常駐している gasho-daemon は、登録の横の `daemon.env`（`~/.config/gasho/daemon.env`）に書いた `GASHO_DAEMON_RELEASES` を使います。試しの Gasho では、`scripts/serve-releases.ts` が、フォルダーのリリースを `gasho.4rtofl.org/daemon/` と同じ形（tarball は 2 回のリダイレクトのあと）で返します。

```sh
node scripts/next-release.ts 1.0.2                          # この source を版だけ変えてビルドし、dist/releases/1.0.2 に置く
cp -R dist/release dist/releases/1.0.1                      # pack.ts が作ったリリース
node scripts/serve-releases.ts dist/releases --port 17760   # http://127.0.0.1:17760/daemon（--latest 1.0.2 で latest.json も）
echo GASHO_DAEMON_RELEASES=http://127.0.0.1:17760/daemon >> ~/.config/gasho/daemon.env
```

`scripts/check-update.sh` は、これを使って、install.sh で入れた版から `gasho-daemon update` で次の版に更新して戻すまでを確かめます（PR の CI の `darwin-arm64` の update の step）。`scripts/check-direct-update.ts` は、登録していないマシンで、直接の通り道（[direct-connection.md](direct-connection.md)）につないだ画面から更新し、途中で止めた新しい版が前の版に戻ること、セッションとターミナルが続くことを確かめます（`darwin-arm64` と、Windows の `install.ps1 (windows-x64)`）。
