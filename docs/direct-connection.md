<!--
SPDX-FileCopyrightText: 2027 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# gasho-hub を通さずにつなぐ

同じマシンの、同じ利用者の画面のアプリが、gasho-hub を通さずに gasho-daemon とやり取りする口です（4rtofl/Gasho.Epic#2164）。Gasho Canary だけが使います。コードは `daemon/src/direct.rs` と `daemon/src/direct/` にあります。

```sh
gasho-daemon direct enable   # 有効にする
gasho-daemon direct disable  # やめる
gasho-daemon direct status   # 有効か、開いているか、開いていないわけ
```

動いている gasho-daemon があれば、control socket（`direct.enable`・`direct.disable`・`direct.status`）で頼み、その場で開け閉めします。無ければ `direct.json` に書き、次の起動から使います。

起動では、control socket が答えるようになってから、直接の通り道を開きます。つながるのに `direct status` が「gasho-daemon は動いていない」と答えることはありません。起動の途中に control socket へ届いた頼みは、直接の通り道の用意が終わるのを待って答えます。

## いつ開くか

| gasho-hub への登録 | `direct enable` | gasho-daemon |
| --- | --- | --- |
| 無い | していない | 動き続ける。画面はつなげない |
| 無い | した | 直接の通り道を開く |
| した | 前に有効にしていて、引き継ぎがまだ | 直接の通り道を開いたまま、引き継ぎを試す |
| した | していないか、引き継ぎ済み | 今までどおり gasho-hub につなぐ |

つなぎ先は、いつも 1 つです。登録済みのマシンでは `direct enable` を断ります。`daemon.json` があるのに読めないときは、登録が無いものとは扱わず、起動に失敗します。

## つながる相手

- 状態のフォルダー（既定は `~/.config/gasho`）の `direct.sock` という Unix ソケット（Windows では名前付きパイプ。下の「Windows」）で待ちます。ネットワークの口は開きません
- ソケットの権限は 0600 です。つないだ相手の uid も見て、gasho-daemon と違えば、何も答えずに切ります（Windows のほか）
- 同じ利用者で動くものは、どれもつなげます。エージェントが動かすコマンドも同じなので、有効にしたマシンでだけ開きます
- パスは 100 バイトまでです。超えるときは開かず、`direct status` がわけを言います

### Windows

- `%USERPROFILE%\.config\gasho\direct.sock` は、パイプの名前（`\\.\pipe\gasho-` と 16 進の 32 桁）を 1 行だけ書いたファイルです。画面のアプリは、つなぐたびにこれを読み、その名前のパイプを開きます。名前は、gasho-daemon が待ちはじめるたびに変わります。やり取りは、バイトの流れとしてほかの OS と同じです
- ファイルが無い、名前のパイプが無い（前の gasho-daemon が止められて、ファイルだけ残った）ときは、開いていません。どのパイプも使われている（`ERROR_PIPE_BUSY`）ときは、少し待ってやり直します
- ファイルとパイプを開けるのは、gasho-daemon と同じ利用者と SYSTEM だけです（DACL）。ほかの利用者は、パイプを開くところで Windows が断ります。ネットワークからも開けません（`PIPE_REJECT_REMOTE_CLIENTS`）
- 状態のフォルダーが無ければ、gasho-daemon が、同じく本人と SYSTEM だけが入れる権限で作ります。上のフォルダーの権限は引き継ぎません
- ターミナルと gasho-daemon の更新も、ほかの OS と同じに使えます。ターミナルのシェルは PowerShell です
- パスの長さの決まりはありません
- パイプは片側だけを閉じられません。読み書きのどちらかを終えるときは、つなぎごと閉じます

## やり取り

HTTP/1.1 と WebSocket で、gasho-hub と同じ形です（型は `protocol/schema/protocol.ts` の `ClientToHub`・`HubToClient`）。登録コードと Cookie は要りません。

| 口 | 答え |
| --- | --- |
| `GET /api/health` | `protocol` と、直接の通り道だと分かる `direct: true` |
| `GET /api/me` | いつも同じ名前の画面 |
| `GET /ws/client` | 画面の WebSocket。`?operations=latest` も同じ |
| `GET /media/<マシン>/<セッション>?path=…` | 会話で送られたファイル |
| `POST /api/direct/register` | gasho-hub に登録して引き継ぐ（`DirectRegisterRequest`・`DirectRegisterResponse`）。引き継いだときは、マシンの新しい ID（`machine`）と前の ID（`machineBefore`）も返し、画面のアプリが自分の覚えている ID を置き換える |

次のものは使えません。頼まれたら、わけを添えて断ります。

- プラグイン、Senju
- Web Push（画面が開いているあいだの通知は届く）
- gasho-hub の更新

### ターミナル

`terminal.*` を、gasho-hub と同じ形と決まりで中継します（Gasho.Hub の `docs/terminal.md`、ここでは `direct/relay/terminals.rs`）。違うのは、プラグインの権限を確かめないことだけです。直接の通り道にはプラグインが無く、つなげるのは同じ利用者だけだからです。

- 使えるかは、マシンの `canTerminal` で分かります。4rtofl/Gasho.Daemon#642 より前の gasho-daemon は、直接の通り道では送りません
- ターミナルは、開いた画面のものです。ほかの画面からは打てず、出力も届きません。画面が切れると閉じますが、シェルは続き、もう一度開くと、前の画面から続けられます。gasho-daemon が起動し直しても同じです
- 画面の書き残りが 8 MB を超えると、その端末の出力を捨て、減ってから描き直します
- 操作の記録に残すのは、開く・閉じる・終えるだけです。打った文字は残しません

### gasho-daemon の更新

- 更新できるかと進み具合は、マシンの `update` で届きます。頼むのは `daemon.update` で、中身は gasho-hub につないでいるときと同じです（`self_update.rs`）。新しい版が起動しなければ、前の版に戻り、直接の通り道も開き直します
- 最新の版は、`snapshot` の `latest` と `latest` で届きます（`direct/relay/latest.rs`）。画面がつながっているあいだだけ、更新の取り先（`GASHO_DAEMON_RELEASES`）の `latest.json` を 30 分ごとに読みます。`latest.check` で頼まれたときも読みますが、前から 15 秒たつまでは、前の答えを返します。`GASHO_LATEST_CHECK=off` なら読まず、`latest` も送りません

## 残すもの

- `direct.json`：有効か、マシンの ID、見出し、worktree の名前と見出し、既定のエージェント・モデル・Effort、ホームの通知の種類、サイドバーの並び、オーケストレーションの設定。登録すると gasho-hub に渡す
- `direct-log.json`：通知、出来事、操作の記録。48 時間か決まった数まで。gasho-hub には渡さない
- 使用量とトークンの数は、残さない
- API キー・確認コード・Git の名前とメールアドレスは、どちらにも書かない

gasho-hub のような SQLite ではなく、JSON のファイルです。小さく、丸ごと書き換えられ、gasho-daemon に新しい依存が要りません。

## gasho-hub への引き継ぎ

1. 登録を見つける。`POST /api/direct/register` のほか、`gasho-daemon register` での登録も、約 2 秒ごとに見つける
2. `direct.json` の中身を `POST /api/handover` で渡す（Gasho.Hub の `docs/direct-handover.md`）。渡すあいだ、設定の変更は断る
3. 受け取られたら、画面を 4010（理由は gasho-hub の URL）で閉じ、直接の通り道を閉じる
4. 自分を同じプロセスで起動し直し（exec）、gasho-hub につなぐ。続いているセッションは止まらない。Windows には exec が無いので、75 で終わり、gasho-daemon-service が起動し直す（ターミナルで `gasho-daemon run` したものは、自分で起動し直す）

受け取られなければ、何も変えず、直接の通り道も開いたままです。5 秒後から、間を 60 秒まで延ばしながら試し直します。わけは `direct status` が言います。

引き継がずに gasho-hub を使うときは、`gasho-daemon direct disable` を流します。`direct.json` の中身は残ります。
