# gasho-daemon の入れ方

gasho-daemon（Rust 版、1.x）は、working server（Claude Code のセッションを動かすマシン）で install.sh を流して入れます。TS 版（npm の `@4rtofl/gasho-daemon`、0.x）からの切り替えも、同じ install.sh で行います。動くのは macOS（Apple シリコン）と Linux（x86_64）です。

```sh
curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh -s -- --server http://<Gasho サーバー>:7740 --code <登録コード>
```

- `--server`・`--code` は、Gasho サーバーで出した登録コードで、このマシンを登録するときに付けます（`--name <名前>` で、Gasho に出る名前を変えられます。既定はホスト名）。登録済みのマシンや、TS 版からの切り替えでは要りません
- install.sh が使うのは `curl`・`tar`・`uname`・`mktemp`・`sha256sum`（Mac は `shasum -a 256`）だけです。Node.js と jq は使いません
- `https://gasho.4rtofl.org/daemon/install.sh` は、最新のリリースの install.sh です。版を決めて入れるときは `https://gasho.4rtofl.org/daemon/<版>/install.sh` を使います

## install.sh がすること

1. このマシンの tarball（`gasho-daemon-darwin-arm64.tar.gz`・`gasho-daemon-linux-x64.tar.gz`）を、`https://gasho.4rtofl.org/daemon/<版>/` から一時フォルダーに取る
2. install.sh に書き込まれた SHA-256 と合うかを確かめる。合わなければ、何も変えずに 1 で終わる
3. 展開して、中の `gasho-daemon install` に引数を渡して流す。終わったら一時フォルダーを消す

`gasho-daemon install` は、次のものを置きます。

| もの | 場所 |
|---|---|
| gasho-daemon・gasho-terminal-host・`claude-plugin/` | `~/.local/share/gasho/daemon/versions/<版>/`（`GASHO_DAEMON_HOME` で変えられる）。隠したフォルダーに写してから名前を変える |
| 動かす版へのリンク | `~/.local/share/gasho/daemon/current` → `versions/<版>` |
| コマンド | `~/.local/bin/gasho-daemon` → `…/current/gasho-daemon`。`~/.local/bin` が PATH に無ければ、ログインシェルの設定ファイル（zsh は `~/.zshrc`、bash は Linux で `~/.bashrc`・Mac で `~/.bash_profile`、fish は `~/.config/fish/conf.d/gasho-daemon.fish`、ほかは `~/.profile`）に 1 行足す。新しいシェルから使える |
| 常駐の設定 | Linux は systemd のユーザーのサービス（`~/.config/systemd/user/gasho-daemon.service`）、Mac は launchd のエージェント（`~/Library/LaunchAgents/local.gasho.daemon.plist`）。前のファイルは `.bak` に残す |

常駐の設定は、`/bin/sh` で `current/gasho-daemon` があればそれを、無ければ TS 版の `node current/node_modules/@4rtofl/gasho-daemon/lib/cli.js` を起動します。そのため、`current` を TS 版に戻しても同じファイルで起動します。

最後に `gasho-daemon doctor` を流して、足りないもの（Claude Code・hooks・GitHub CLI など）を出します。Node.js は、プラグインの daemon の部分を動かすのにだけ使います（無くても、ほかは動きます）。

Linux では、ログアウトしているあいだも動かすために、`loginctl enable-linger <ユーザー>` が要ります（要るときは install が出します）。

## 新しいマシン

登録コードを付けて流すと、登録してから常駐させます。Gasho の画面にマシンが出ます。

登録コードを付けずに流したときは、置くだけで常駐は始めません。あとで登録すると、常駐を始めます。

```sh
gasho-daemon register --server http://<Gasho サーバー>:7740 --code <登録コード>
```

## TS 版からの切り替え

TS 版（`service install` で常駐させた 0.x）のマシンで、install.sh を流します（登録コードは要りません）。更新と同じ形で引き継ぎます。

1. `update.json`・`trial.json`（TS 版から Rust 版へ）を書いて `current` を Rust 版に切り替え、常駐の設定を書き直して、daemon を起動し直す
2. 試しの期間（60 秒、`GASHO_DAEMON_PROBATION_MS`）が済むまで待って、結果を出す

| 出すこと | 終わりの番号 |
|---|---|
| `gasho-daemon <版> runs and is confirmed`：Rust 版で動いている | 0 |
| `gasho-daemon <版> did not start well, so it went back to <前の版>: <理由>`：Rust 版が試しの期間に止まったので、TS 版に戻した。画面にも、戻ったことと理由が出る | 1 |
| `gasho-daemon <版> is not confirmed yet; …`：待つあいだに結果が出なかった。うまく起動しなければ、あとで自分で TS 版に戻る。ログを見る（Linux は `journalctl --user -u gasho-daemon -n 100`、Mac は `~/Library/Logs/gasho-daemon.log`） | 2 |

- 動いていたセッションは、そのまま続けて使えます（セッションの端末は daemon とは別のプロセスで、Rust 版が引き継ぎます）
- 切り替えの前に TS 版が起動したセッションのスキルは、`current/node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon` を呼びます。Rust 版の `versions/<版>/` には、そこに `gasho-daemon` へのリンクを置いてあります
- 前の 1.x が入っているマシンで、新しい版の install.sh を流したときも、同じ形で引き継ぎます。同じ版が入っているときは、常駐の設定とリンクだけを直します

TS 版は `versions/` に残ります。確定したあとも、Gasho の画面の「前の版に戻す」で TS 版に戻せます（#26）。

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

`GASHO_DAEMON_RELEASES` で、tarball の取り先を変えられます。`<取り先>/<版>/gasho-daemon-<platform>.tar.gz` を取ります。手元のフォルダーなら `file://` で指せます。

```sh
GASHO_DAEMON_RELEASES=file:///srv/releases sh install.sh
```
