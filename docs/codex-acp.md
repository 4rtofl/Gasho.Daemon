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

`acp-relay` は、gasho-daemon の起動し直しをまたいでターンを続ける中継の設定です（4rtofl/Gasho.Daemon#350 で中身を作ります）。

## codex-acp での動き

- codex-acp は、アカウントごとに 1 つのプロセスが、そのアカウントのセッションをまとめて動かします。どのセッションも使わなくなると終わります。
- Gasho の決まりは `session/new`・`session/load` の `systemPrompt` で、Gasho の MCP サーバーは `mcpServers` で渡します。
- 放っておいたセッションは休止し（`session/close`）、次の入力で `session/load` で開き直します。codex-acp が再生する会話は、Gasho が持つ会話に重ねません。
- 画面で「!」に続けて打ったコマンドは、Codex ではなく gasho-daemon が、セッションのフォルダーで、利用者のシェルで走らせます。コマンドと出力は会話に出て、次のメッセージの前に添えて Codex に届きます。「止める」で止まります。`gasho-daemon session send` から送った「!」の文は、そのまま Codex に届きます。
- 過去の会話の一覧と開き直しは、まだ app-server の道で行います。

## アカウントと Just Chat

設定 `codex-acp` が On で codex-acp が見つかるときは、Codex のアカウントも codex-acp で扱います（4rtofl/Gasho.Daemon#349）。読むたびに、そのアカウントの `CODEX_HOME` で codex-acp を短く起動します。

- ログインは codex-acp の `authenticate`（`chat-gpt-device-code`）です。codex-acp が URL の elicitation で出す確かめのページとコードを、今のログインの画面に出します。ログインが終わると、アカウントの一覧に出ます。取り消すと、`$/cancel_request` で codex-acp に伝えます。URL の elicitation を codex-acp に伝えるのは、このときだけです
- ログアウトは `logout` です
- ログインの状態とメールアドレス・プランは `auth/status` から読みます（プランは `accounts` の `label`「ChatGPT Plus」から）。`unknown` のまま `auth/status_update` が時間内に来ないときは、今までどおり app-server の `account/read` で読みます
- プランの使用量と上限は `quota/status` から読み、今と同じ形（プール `codex` の `primary`・`secondary`）で、アカウントとセッションに出します。セッションのプロセスに `quota/status_update` が届くと、出し直します
- Gasho は、Codex のトークンや `auth.json` を読みません

Just Chat の Codex も codex-acp で動きます。codex-acp には、セッションごとに承認を never にしたり、Web 検索を live にしたりする口が無いので、チャットは、アカウントごとにチャット用の codex-acp のプロセスで動かします。このプロセスは、環境変数 `CODEX_CONFIG` に `{"sandbox_mode":"read-only","approval_policy":"never","web_search":"live"}` を渡して起動します（app-server の道のチャットの thread の設定と同じ）。チャットのセッションでは mode を選びません。選ぶと、その mode の承認が入るためです。チャットにも、Gasho の決まりと MCP サーバーは渡しません。
