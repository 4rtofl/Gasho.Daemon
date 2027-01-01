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

次のものは、最初の版では使えません。頼まれたら、わけを添えて断ります。

- プラグイン、Senju、ターミナル
- Web Push（画面が開いているあいだの通知は届く）
- gasho-hub と gasho-daemon の更新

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
