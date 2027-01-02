<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Codex のセッションを codex-acp で動かす

gasho-daemon は、Codex のセッションを、Codex の app-server（`codex app-server`）の代わりに、codex-acp（`@agentclientprotocol/codex-acp`）を通して ACP で動かせます（4rtofl/Gasho.Daemon#346）。working server ごとの設定 `codex-acp` が On で、codex-acp が見つかるときだけ、新しく始める Codex のセッションが codex-acp で動きます。Off のとき（何も設定していない working server では Off）と、codex-acp が見つからないときは、今までどおり app-server で動きます。

画面と Gasho の protocol は、どちらの道でも同じです。モデルと Effort、コンテキストの使用量、確認（「許可」「今後も許可」「拒否」）、質問、画像とファイル、「/」の候補、サブエージェント、休止は、app-server のセッションと同じ形で出ます。

## 入れる

```sh
npm install -g @agentclientprotocol/codex-acp
codex-acp --version
```

gasho-daemon は PATH の `codex-acp` を使います。別の場所のものを使うときは、`daemon.env`（`~/.config/gasho/daemon.env`）に `GASHO_CODEX_ACP_BIN=/path/to/codex-acp` を書きます。Codex のログインは、app-server の道と同じく `codex login` のものを使います（Gasho で足したアカウントは、その `CODEX_HOME` で動きます）。

## 設定を切り替える

```sh
gasho-daemon setting list
gasho-daemon setting on codex-acp
gasho-daemon setting off codex-acp
```

設定は state フォルダー（`~/.config/gasho`）の `settings.json` に残り、gasho-daemon を起動し直しても同じ値です。切り替えは、次に始めるセッションから効きます。動いているセッションは、始めたときの道のまま続きます。

`acp-relay` は、gasho-daemon の起動し直しをまたいでターンを続ける中継の設定で、何も設定していない working server では On です（4rtofl/Gasho.Daemon#350、`docs/acp-relay.md`）。codex-acp のセッションも、この中継で動きます。

## codex-acp での動き

- codex-acp は、アカウントごとに 1 つのプロセスが、そのアカウントのセッションをまとめて動かします。どのセッションも使わなくなると終わります。
- Gasho の決まりは `session/new`・`session/load` の `systemPrompt` で、Gasho の MCP サーバーは `mcpServers` で渡します。
- 放っておいたセッションは休止し（`session/close`）、次の入力で `session/load` で開き直します。codex-acp が再生する会話は、Gasho が持つ会話に重ねません。
- 画面で「!」に続けて打ったコマンドは、Codex ではなく gasho-daemon が、セッションのフォルダーで、利用者のシェルで走らせます。コマンドと出力は会話に出て、次のメッセージの前に添えて Codex に届きます。「止める」で止まります。`gasho-daemon session send` から送った「!」の文は、そのまま Codex に届きます。
- 権限の変更（`session.setPermissions`、4rtofl/Gasho.Epic#1842）は、`session/set_config_option` の `mode` で送ります。選べるのは、codex-acp がそのセッションに出している mode（利用者の権限プロファイルの `permission-profile:<ID>` も含む）だけです。選んだ mode は、休止から戻すとき、Gasho の再起動のあと、フォークのときに、会話を送る前にもう一度渡します。渡せないときは、セッションを休止のままにし（フォークは作らず）、理由を出します。
- codex-acp が断った権限の変更は、すぐに失敗を返します。今の mode を狭める変更だと分かるとき（どちらの mode も Gasho が広さの順を知っているとき）だけは、受け付けられるまで次の入力を送りません。権限プロファイルのように広さが分からない mode が関わるときは、あとで自動的に試し直しません。
- 別のクライアントが mode を変えたと codex-acp が知らせたときは、Gasho で選んだ mode より広いと分かるときを除いて、変わったあとの mode を選んだものとして扱います。休止からの復帰やフォークで、狭められた権限を広げ直さないためです。codex-acp 2.18.0 は、同じスレッドを別のクライアントが変えたことを知らせないので、そのときは Gasho で選んだ mode に戻ります。
- codex-acp 2.18.0 の Plan は、mode ではなく `collaboration_mode` にあるので、権限を変えても Plan は変わらず、Plan を切り替えても権限は変わりません。Plan が mode の 1 つになっている版では、Plan のあいだに選んだ権限は、Plan を抜けたときの mode になります。
- Linux で、サンドボックスの中で動く mode（`read-only`・`agent` など）のセッションは、起動・再開・mode の変更（権限の変更も含む）のたびに、`codex sandbox -- /bin/true` を裏で走らせて、サンドボックスが起動できるかを確かめます（4rtofl/Gasho.Epic#1841）。起動できないときは、セッションにその理由を出します（`SessionInfo.sandboxProblem`）。app-server の道では、同じことを `command/exec` で確かめます。サンドボックスの設定もマシンの設定も変えません。チャットと `agent-full-access`、サンドボックスの種類が分からない mode（権限プロファイルなど）では確かめず、その mode に変えたときは、前に出した理由も消します。

## 過去の会話（4rtofl/Gasho.Daemon#347）

設定 `codex-acp` が On で codex-acp が見つかるときは、Codex の過去の会話の一覧・開き直し・フォーク・名前も codex-acp で動きます。

- フォルダーの過去の会話は `session/list`（`cwd` でフォルダーを絞る。中のフォルダーも見るときは絞らずに読む）で、既定のアカウントの codex-acp から読みます。題は app-server の道と同じく、会話の名前、無ければ最初の発言を 1 行にしたものです。
- 過去の会話を開き直すと `session/load` で読み込み、それまでの会話が出て、続きから入力できます。
- フォークは `session/fork` で、最後に終わったターンの後の位置（codex-acp の session cursors の `after:<ターン>`）で作ります。作業中のターンは入りません。
- Gasho で名前を変えると、`session/set_title` で Codex にも残り、過去の会話の一覧にその名前が出ます。codex-acp が `session_info_update` で知らせる題は、app-server の `thread/name/updated` と同じに、セッションの名前になります。
- Gasho が持つ会話は、新しいほうの 2000 件までです。めくる画面でそれより前を開くと、`_session/read` で（開き直さずに、別の codex-acp のプロセスで）読みます。
- Gasho が会話を持っているセッションを `session/load` で開き直したときは、Gasho の記録より後のターン（app-server や Codex のアプリで続けたもの）だけを足します。重なりは、利用者の発言の数で見分けます。

app-server で始めた会話も codex-acp で始めた会話も、同じ Codex のスレッド（`CODEX_HOME` の記録）なので、設定を切り替えても、もう一方で開き直して続けられます。

## アカウントと Just Chat

設定 `codex-acp` が On で codex-acp が見つかるときは、Codex のアカウントも codex-acp で扱います（4rtofl/Gasho.Daemon#349）。読むたびに、そのアカウントの `CODEX_HOME` で codex-acp を短く起動します。

- ログインは codex-acp の `authenticate`（`chat-gpt-device-code`）です。codex-acp が URL の elicitation で出す確かめのページとコードを、今のログインの画面に出します。ログインが終わると、アカウントの一覧に出ます。取り消すと、`$/cancel_request` で codex-acp に伝えます。URL の elicitation を伝えるのは、アカウントを読み、ログインする codex-acp のプロセスだけです（セッションのプロセスには伝えません）
- ログアウトは `logout` です
- ログインの状態とメールアドレス・プランは `auth/status` から読みます（プランは `accounts` の `label`「ChatGPT Plus」から）。`unknown` のまま `auth/status_update` が時間内に来ないときは、今までどおり app-server の `account/read` で読みます
- プランの使用量と上限は `quota/status` から読み、今と同じ形（プール `codex` の `primary`・`secondary`）で、アカウントとセッションに出します。セッションのプロセスに `quota/status_update` が届くと、出し直します
- Gasho は、Codex のトークンや `auth.json` を読みません

Just Chat の Codex も codex-acp で動きます。codex-acp には、セッションごとに承認を never にしたり、Web 検索を live にしたりする口が無いので、チャットは、アカウントごとにチャット用の codex-acp のプロセスで動かします。このプロセスは、環境変数 `CODEX_CONFIG` に `{"sandbox_mode":"read-only","approval_policy":"never","web_search":"live"}` を渡して起動します（app-server の道のチャットの thread の設定と同じ）。チャットのセッションでは mode を選びません。選ぶと、その mode の承認が入るためです。チャットにも、Gasho の決まりと MCP サーバーは渡しません。
