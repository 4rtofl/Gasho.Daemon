<!--
SPDX-FileCopyrightText: 2027 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Windows の gasho-daemon

gasho-daemon は、Windows（x64）の working server でも動きます（4rtofl/Gasho.Epic#1565）。Beta です。ここには、入れ方と、macOS・Linux と違う所の作りを書きます。Windows arm64 と WSL の中の Linux は、ここには入りません（WSL の中では Linux 版が動きます）。

## 入れる

PowerShell（Windows に初めからある 5.1 でも、7 でも）で流します。管理者権限は要りません。

```powershell
# 登録コードを付けて入れる
& ([scriptblock]::Create((irm https://gasho.4rtofl.org/daemon/install.ps1))) --server http://<Gasho サーバー>:7742 --code <登録コード>
# 登録済みのマシンに入れ直す・版を上げる
irm https://gasho.4rtofl.org/daemon/install.ps1 | iex
```

- 引数は install.sh と同じです（[install.md](install.md)）。登録コードは `$env:GASHO_CODE` でも渡せます
- install.ps1 は、`gasho-daemon-windows-x64.tar.gz` を一時フォルダーに取り、書き込まれた SHA-256 と合うかを確かめてから、中の `gasho-daemon install` を流します。使うのは Windows にある `curl.exe` と `tar.exe` だけです（Windows 10 1803 から）
- エージェント（Claude Code・Codex・Antigravity CLI・Qwen Code）・Git・GitHub CLI は、画面から頼めば、管理者の権限なしで gasho-daemon が入れます（[tools.md](tools.md) の「Windows」）。先に入れてあれば、それを使います。Claude Code は Git for Windows の bash を使うので、gasho-daemon も同じ所を見ます（`CLAUDE_CODE_GIT_BASH_PATH`、git の横、Git for Windows の既定の場所）

| もの | 場所 |
|---|---|
| 版ごとのファイル（`gasho-daemon.exe`・`gasho-terminal-host.exe`・`gasho-daemon-service.exe`・`claude-plugin\`） | `%LOCALAPPDATA%\gasho\daemon\versions\<版>\`（`GASHO_DAEMON_HOME` で変えられる） |
| 動かす版 | `%LOCALAPPDATA%\gasho\daemon\current`（`versions\<版>` へのジャンクション） |
| コマンド | 利用者の PATH（`HKCU\Environment`）に `current` を足す。新しいターミナルから使える |
| 自動起動 | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` の `GashoDaemon`。動かすものは `%LOCALAPPDATA%\gasho\daemon\service.json` |
| 標準出力 | `%LOCALAPPDATA%\gasho\daemon\gasho-daemon.log`（起動の行と、失敗の行だけ。8 MiB を超えたら、次の起動で `.1` に移す） |
| 実行ログ | `%LOCALAPPDATA%\gasho\logs\gasho-daemon\`（すべての行。[logs.md](logs.md)） |
| 登録・設定・状態 | `%USERPROFILE%\.config\gasho\`（ほかの OS の `~/.config/gasho` と同じ） |
| マシンの印 | `%LOCALAPPDATA%\gasho\machine-mark`（同じマシンの gasho-senju・gasho-hub と共に使う。`../machine/`） |

## 取り除く

```powershell
gasho-daemon uninstall
```

自動起動、動いている gasho-daemon、Claude Code の設定に入れたフック、PATH、`%LOCALAPPDATA%\gasho\daemon`（`GASHO_DAEMON_HOME`）に gasho-daemon が置いたものを取り除きます。そのフォルダーは、ほかに何も無ければ消し、gasho-daemon のものでないファイルやフォルダーがあれば、それを残して、残したものの名前を出します。登録と状態（`%USERPROFILE%\.config\gasho`）、実行ログと、gasho-senju・gasho-hub も使うマシンの印は残します。セッションのターミナルが動いているあいだは、何も変えずに断ります。このコマンドは Windows だけにあります。

## 自動起動

サインインすると、`gasho-daemon-service.exe` が起動し、`service.json` のとおりに `current` の gasho-daemon を起動します。systemd・launchd の代わりです。

- gasho-daemon が終わったら、起動し直します（更新のときは 1 秒、ほかは 5 秒あと）。0 で終わったときだけ、起動し直しません
- 同時に 2 つは動きません（`service.pid` を握っているあいだは、次のものがすぐ終わる）
- Windows サービスにはしていません。登録に管理者権限が要り、利用者のセッションの外で動くので、利用者のエージェントのログインやフォルダーをそのまま使えないためです
- サインアウトすると、gasho-daemon も、動いているセッションも終わります。Windows が、その利用者のプロセスをすべて終わらせるためです。サインインし直すと gasho-daemon は自動でつながり、セッションは会話の続きから起動し直せます

更新と巻き戻しは、ほかの OS と同じです（[install.md の「更新」](install.md#更新)）。`current` は、向きを変えるあいだも無くなりません。動いている版のフォルダーは消せないので、そのまま残り、次の片付けで消えます。

## OS ごとの違いの置き場

OS に頼むことは、crate の `os/`（gasho-os）にまとめています。`os/src/unix/` と `os/src/windows/` が、同じ名前の関数と型を持ちます。

| すること | macOS・Linux | Windows |
|---|---|---|
| ターミナル | PTY | ConPTY |
| gasho-daemon と gasho-terminal-host・フック・`gasho-daemon session` の通信 | Unix ソケット | 名前付きパイプ。ソケットの場所には、パイプの名前（`\\.\pipe\gasho-<乱数>`）を書いたファイルを置く |
| 通信できる人 | ソケットとフォルダーの権限（0600・0700） | パイプとフォルダーの DACL（自分と SYSTEM だけ。上のフォルダーの権限は引き継がない）。ネットワークからはつなげない |
| セッションの子のプロセスを止める | プロセスグループ | Job Object |
| ほかのプロセスに「終われ」と伝える | SIGTERM | 名前付きのイベント（gasho-daemon・gasho-terminal-host・gasho-daemon-service）。ほかのプログラムは、その場で終わらせる |
| `current` などのフォルダーへのリンク | シンボリックリンク | ジャンクション（管理者権限が要らない） |
| ファイルへのリンク | シンボリックリンク | シンボリックリンク。作れない（開発者モードでない）ときは、ハードリンク |
| gasho-hub を通さない通り道（[direct-connection.md](direct-connection.md)） | Unix ソケット。つないだ相手の uid も見る | 名前付きパイプ。本人だけが開ける |
| gasho-daemon が自分を起動し直す | exec | 75 で終わり、gasho-daemon-service が起動し直す |
| gasho-hub と gasho-plugin-host の通信 | fd 3 の socket | 標準入力と標準出力（[plugin-host.md](plugin-host.md)） |
| ターミナルのシェル | `$SHELL` | PowerShell（7 があれば 7、無ければ 5.1） |

管理者は、ほかの利用者のファイルも開けます。macOS・Linux の root と同じです。

state のフォルダーにほかの利用者が入れるとき、gasho-daemon は、起動するときにそのフォルダーを本人と SYSTEM だけのものにします（macOS・Linux の 0700 と同じ）。`GASHO_DAEMON_CONFIG` で選んだフォルダーでは、変えるのはフォルダーそのものと `daemon.env` だけで、もとからあるほかのファイルの権限は変えません。

## まだ使えないもの・違うもの

- **画面内のブラウザー**と、**`daemon.js` のプラグイン**（Node.js で動く古い形）は、まだ使えません。子のプロセスに fd 3 から先を渡す作りのためです。wasm のプラグインは使えます
- **返答の中の HTML**も、同じわけでまだ使えません。capabilities に `canHtml`・`canLaunchHtml` を言わず、HTML を置く道具は断ります（[reply-html.md](reply-html.md)）
- **ハードウェアモニタ**は、CPU とメモリだけが出ます。GPU・ディスク・ネットワークは、まだ読みません（[monitor.md](monitor.md)）
- **Antigravity** と **Qwen Code** は、入れて版を読めることまでを確かめました。セッションが動くかは確かめていません
- 1 台で Claude Code などの**アカウントを複数使うとき**、開発者モードでないと、アカウントのあいだで分け合う設定のファイルはハードリンクになります。ファイルを置き換えて書くプログラムが設定を変えると、そこから先は分け合われません。開発者モードを有効にすると、ほかの OS と同じになります
- Claude Code のフックは、シェルを通さずに gasho-daemon を直接起動する形（`args` を付けた形）で入れます
