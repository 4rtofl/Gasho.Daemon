# エージェントのモック

gasho-daemon は、Claude Code・Codex・Antigravity の代わりに、決まった筋書きで答えるモックを動かせます（4rtofl/Gasho.Daemon#197）。AI を呼ばず、ログインも API キーも要らず、外のネットワークに出ません。検証ステージ（4rtofl/Gasho.Epic#614）で、会話の画面（送信、返事、ツールの呼び出し、許可の確認、エラー、使用量）を触って確かめるためのものです。

Gasho の画面と Gasho サーバーからは、本物と同じ `claude`・`codex`・`antigravity` のエージェントに見えます。

## 有効にし方

次のどちらかで、`gasho-daemon run` を起動します。どちらも無ければ、gasho-daemon の動きは変わりません。

- 環境変数 `GASHO_MOCK_AGENTS=1`（`true`・`on`・`yes` も可）。常駐の gasho-daemon なら、登録の横の `daemon.env`（`~/.config/gasho/daemon.env`）に書きます
- 起動の引数 `gasho-daemon run --mock-agents`

```sh
echo GASHO_MOCK_AGENTS=1 >> ~/.config/gasho/daemon.env
```

有効にすると、起動のログに `mock agents are on: …` が出ます。

| 環境変数 | 意味 | 既定 |
|---|---|---|
| `GASHO_MOCK_AGENTS` | モックを使う | 使わない |
| `GASHO_MOCK_AGENTS_FOLDER` | 見本の会話を置くフォルダー | ホームのフォルダー |
| `GASHO_MOCK_AGENTS_DELAY_MS` | 返事を少しずつ書くときの間（ミリ秒） | 150 |

## 見本の会話

gasho-daemon が起動するたびに、3 種のエージェントそれぞれに、見本の会話を 1 つずつ置き直します。毎回同じ ID のものを書き直すので、起動し直しても増えません。

- 見本のフォルダー（`GASHO_MOCK_AGENTS_FOLDER`）の「過去の会話」に、題「モックの見本の会話」で 3 つ並びます
- 開くと、その会話のセッションになり、そのまま続けて話せます
- 中身は 5 往復です。ふつうの返事とコマンドの実行、許可を求めて実行したコマンド、図（`gasho-ui`）の入った返事、工程（`set_steps`）を書きながら進めたターン、エラーで止まったターン

新しく起動したセッションは、空で始まります。

## 筋書き

送った文の言葉で、返し方が決まります（`daemon/src/mock_agents/scenario.rs`）。同じ文には、いつも同じ返事をします。いくつもの言葉が入っているときは、表の上のものが優先です。

| 文に入れる言葉 | 返し方 |
|---|---|
| `許可`・`permission`・`approve` | コマンド（`touch gasho-mock.txt`）の実行の許可を求める。許可すると「作りました」と返し、拒否すると実行せずに止める |
| `エラー`・`error` | 少し返事を書いたあと、ターンをエラーで止める |
| `長い`・`long`・`markdown` | 表・コード・箇条書きを含む長い返事を、少しずつ書く |
| `図`・`visual`・`gasho-ui` | 返答で使える部品の図（`gasho-ui` のブロック）を、短い説明の文と交えて、部品ごとに 1 つずつ、1 通で書く。最後に、形の誤ったブロックを 1 つ置く。数は作り物 |
| `工程`・`steps`・`stepper` | 工程を 3 つに分け、取りかかる前に Gasho の MCP の `set_steps` で工程を書く。工程ごとにコマンド（`ls`・`cat README.md`）を実行し、工程を始めるたびに `set_steps` を送り直し、全部終えた一覧を送ってから、まとめの返事を書く |
| どれも無い | 受け取った文を引いて返事を書き、コマンド（`ls`）を実行し、言葉の一覧を返す |

返事は少しずつ書きます（Claude Code は端末の画面に、Codex は `item/agentMessage/delta` で、Antigravity は `agent_message_chunk` で）。使用量（トークン、コンテキスト、プランの上限）も、ターンごとに決まった値を報告します。

図の返事は約 29,000 字あるので、ほかの返事より大きく切って、12 秒ほどで書き終えます（`GASHO_MOCK_AGENTS_DELAY_MS` が既定のとき）。gasho-daemon は、書き終えた返事だけを画面に送るので、会話の画面には、書き終えてから図がまとめて出ます（途中の JSON が見えるのは、Claude Code の端末だけです）。中身は `daemon/src/mock_agents/figures.md` で、返答で使える部品（`daemon/src/visuals.rs` の `CATALOG`）を足したら、その図も足します（足さないと試験が落ちます）。画面が図にするのは、Beta 機能 `reply-visuals` が有効なときだけで、無効ならコードブロックのまま出ます。

工程の筋書きの `set_steps` は、Gasho の MCP のサーバーを起動せずに、モックが呼んだことにして、サーバーと同じ答え（`daemon/src/steps.rs`）を書きます。会話の記録での名前は、Claude Code が `mcp__gasho__set_steps`、Codex が `mcpToolCall`（server `gasho`、tool `set_steps`。gasho-daemon は `mcp__gasho__set_steps` と読む）、Antigravity が `mcp_gasho_set_steps` です。Antigravity の名前は、本物の agy で確かめていません（agy の本体にある `mcp_%s_%s` からの推し量り）。画面が工程として出すのは、Beta 機能 `work-steps` と `activity-while-working` が有効なときだけです。

モックは、コマンドを実際には実行しません。ファイルも作りません。

## 作り

モックは gasho-daemon 自身の隠しサブコマンド `gasho-daemon mock-agent claude|codex|agy …` です。gasho-daemon は、state のフォルダーの `mock-agents/bin/` に、これを呼ぶ `claude`・`codex`・`agy` を書き、本物の代わりに起動します。

それぞれのモックは、gasho-daemon が本物の CLI から読むものと同じ口で答えます。そのため、gasho-daemon のエージェントごとの処理（端末の画面の読み取り、フック、app-server、ACP）は、本物のときと同じに動きます。

| エージェント | モックが答える口 |
|---|---|
| Claude Code | セッションの端末に、本物と同じ形の画面（バナー、入力の箱、許可のダイアログ）を描く。`sessions/<pid>.json` と会話の記録（`projects/<フォルダー>/<id>.jsonl`）を書く。設定のフック（`hooks relay`）と `--settings` のステータス行を、本物と同じに走らせる。`--version`・`auth status`・`agents --json`・`-p` にも答える |
| Codex | `--version`・`login status`、stdio の `app-server`、`app-server daemon start`・`stop`。daemon start は、Unix socket の上の WebSocket で JSON-RPC を話す app-server を、切り離して起動する |
| Antigravity | `--version`・`models`、`acp`（ACP を標準入出力で話す）。`session/load` で、過去の会話を流し直す |

### 書く場所

モックが書くのは、state のフォルダーの `mock-agents/` の下だけです。本物の `~/.claude`・`~/.codex`・`~/.gemini` は読みも書きもしません。

| 場所 | 中身 |
|---|---|
| `mock-agents/bin/` | モックを起動する `claude`・`codex`・`agy`。起動のたびに書き直す |
| `mock-agents/claude/` | Claude Code のフォルダーの代わり（gasho-daemon の `GASHO_CLAUDE_DIR` もここを向く）。gasho-daemon の hook を入れた `settings.json` も置く |
| `mock-agents/codex/` | Codex の会話（`mock-threads/`）と app-server の socket |
| `mock-agents/agy/` | Antigravity の会話（`sessions/`） |
| `mock-agents/agy-hooks.json` | agy の hook のファイルの代わり |

Codex の socket のパスが Unix socket の長さ（108 バイト）を超えるときは、`$XDG_RUNTIME_DIR/gasho-mock-codex-<ハッシュ>/` に置きます。

### できないこと

- AI に頼む操作（モデルの切り替えのピッカー、`/compact` など、Claude Code のスラッシュコマンド）は、モックでは何もしません
- アカウントを足しても、モックはいつも同じフォルダーを使います（アカウントのフォルダーは本物の `~/.claude`・`~/.codex` へのリンクを持つため、従いません）
