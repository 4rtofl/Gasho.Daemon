<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Qwen Code のセッション

gasho-daemon は、Qwen Code（`@qwen-code/qwen-code`）のセッションを、Antigravity と同じく ACP（`qwen --acp`）で動かします（4rtofl/Gasho.Epic#793）。Qwen Code を見つけたら、capabilities の `agents` に `qwen` を出します。画面に出すかどうかは、アプリが決めます（4rtofl/Gasho.Daemon#343）。

Gasho は Qwen Code の接続先や API キーを読みも保存もしません。どのモデルにつなぐかは、working server の Qwen Code の設定ファイルに書きます。画面からソフトの状態を聞かれたとき（`setup.get`、[tools.md](tools.md)）だけ、サインインの方法を選んであるか（`~/.qwen/settings.json` の `security.auth.selectedType` があるか）を見ます。

## 入れる

```sh
npm install -g @qwen-code/qwen-code
qwen --version
```

gasho-daemon は PATH の `qwen` を使います。別の場所のものを使うときは、`daemon.env`（`~/.config/gasho/daemon.env`）に `GASHO_QWEN_BIN=/path/to/qwen` を書きます。

## モデルを設定する

`~/.qwen/settings.json` の `modelProviders` に、接続先とモデルを書きます。OpenAI 互換の API（Chat Completions）につなぐ例です。

```json
{
  "security": { "auth": { "selectedType": "openai" } },
  "model": { "name": "my-model" },
  "modelProviders": {
    "openai": [
      {
        "id": "my-model",
        "name": "My model",
        "baseUrl": "https://example.com/v1",
        "envKey": "MY_MODEL_API_KEY",
        "capabilities": {
          "reasoning": {
            "profile": "openai-effort",
            "efforts": ["low", "high", "xhigh"],
            "defaultEffort": "high"
          }
        }
      }
    ]
  }
}
```

- API キーは設定ファイルに書かず、`envKey` に書いた名前で、Qwen Code が読む `~/.qwen/.env` に書きます（例：`MY_MODEL_API_KEY=…`）。gasho-daemon は Qwen Code を、HOME・PATH など決まった環境変数だけで起動するので、`daemon.env` やシェルの環境変数に書いたキーは届きません
- キーが見つからないと、Gasho は「Qwen Code の API キーが見つかりません」と出します
- モデルが設定されていないと、Qwen Code はセッションを始めず、Gasho は「Qwen Code に使うモデルが設定されていません」と出します

## Effort

`capabilities.reasoning` を書いたモデルでは、Qwen Code の `reasoning_effort` を、Gasho の Effort として選べます。

- 選べるのは、`efforts` に書いた段階と、「思考なし」（`none`）です。選んだ値は、API への要求の `reasoning_effort` にそのまま入ります
- `defaultEffort` を書かないと、Qwen Code は「default」（接続先の既定）を足します。Gasho は「default」を Effort として出しません
- Claude Code の Effort（`low`〜`max`）で起動したときは、モデルが持つ段階のうち近いものになります。「思考なし」になるのは、`none` を選んだときだけです
- `capabilities.reasoning` が無いモデルには、Effort がありません

`gasho-daemon session launch --agent qwen --effort none` で、思考なしで起動できます。

## 許可の確認

Qwen Code 0.30.0 の既定の承認のモードは `auto` で、Qwen Code が自分で判断してコマンドやファイルの書き込みを実行します。gasho-daemon は利用者の設定に従い、モードを変えません。Gasho の画面で許可を求めさせたいときは、`~/.qwen/settings.json` に次を書きます（`plan`・`default`・`auto-edit`・`auto`・`yolo` のどれか）。

```json
{
  "tools": { "approvalMode": "default" }
}
```

`default` では、ファイルの書き込みとシェルのコマンドの前に、Gasho に許可の確認が出ます。

## 付いてくる要求を止める

Qwen Code は、ターンのあとに、次の入力の候補（follow-up suggestions）と記憶（auto-memory）のための要求を、別に送ります。従量課金の API や、1 つの要求しか同時に受けない推論サーバーでは、止めたいことがあります。gasho-daemon は利用者の設定ファイルを書き換えないので、要るときは `~/.qwen/settings.json` に次を書きます。

```json
{
  "ui": { "enableFollowupSuggestions": false },
  "memory": { "enableManagedAutoMemory": false }
}
```

## Antigravity との違い

- Gasho のルール（worktree の手順、ほかのリポジトリの Issue・PR の番号の書き方、図、工程）は、起動の引数 `--append-system-prompt` で渡します
- 「今後も許可」はありません。「許可」か「拒否」で答えます
- チャットとしては起動できません。アカウントの切り替えもありません
- 会話は Qwen Code が持ち（`~/.qwen/`）、gasho-daemon は state のフォルダーの `qwen-sessions.json` に、Gasho で開いたセッションを覚えます

## モック

`GASHO_MOCK_AGENTS=1` では、Qwen Code の代わりに `gasho-daemon mock-agent qwen` が動きます（`docs/mock-agents.md`）。Effort は「思考なし」・`low`・`high`・`xhigh`、モードは `plan`・`default`・`auto-edit`・`auto`・`yolo` を出します。
