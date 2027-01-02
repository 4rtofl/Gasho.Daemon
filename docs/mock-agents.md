<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# エージェントのモック

gasho-daemon は、Claude Code・Codex・Antigravity の代わりに、決まった筋書きで答えるモックを動かせます（4rtofl/Gasho.Daemon#197）。AI を呼ばず、ログインも API キーも要らず、外のネットワークに出ません。会話の画面（送信、返事、ツールの呼び出し、許可の確認、エラー、使用量）と、アカウントの一覧と登録（下の「アカウントとログイン」）を触って確かめるためのものです。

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
| `GASHO_MOCK_SENJU_HUB` | 仮の Senju の登録のコードを出す `gasho-hub` の場所（下の「仮の Senju」） | gasho-daemon のフォルダーの隣の `hub/gasho-hub` |

## 見本の会話

gasho-daemon が起動するたびに、3 種のエージェントそれぞれに、見本の会話を 1 つずつ置き直します。毎回同じ ID のものを書き直すので、起動し直しても増えません。

- 見本のフォルダー（`GASHO_MOCK_AGENTS_FOLDER`）の「過去の会話」に、題「モックの見本の会話」で 3 つ並びます
- 開くと、その会話のセッションになり、そのまま続けて話せます
- 中身は、シナリオのファイルの `sample` から作ります。今は 5 往復です。ふつうの返事とコマンドの実行、許可を求めて実行したコマンド、図（`gasho-ui`）の入った返事、工程（`set_steps`）を書きながら進めたターン、エラーで止まったターン

新しく起動したセッションは、空で始まります。

## 見本の Reaction

Reactions の画面（Beta 機能 `reactions`。4rtofl/Gasho.Epic#823）を確かめるために、gasho-daemon が起動するたびに、見本の Reaction（自動処理）と、その記録を置き直します（`daemon/src/mock_agents/reactions.rs`）。ID が `mock-` で始まるものを書き直すので、起動し直しても増えません。モックを動かしているあいだに作った Reaction は、そのまま残ります。

| Reaction | 絵文字 | 状態 | 出来事・フォルダー・送る文 |
|---|---|---|---|
| 朝のまとめ | ☀️ | 有効 | 平日の 09:00、見本のフォルダー、`/cur` |
| リリースを見張る | 🚀 | 有効 | 毎日 15:00、見本のフォルダー |
| 夜の片付け | 🌙 | 有効 | 毎日 23:00、見本のフォルダー、`/prume` |
| コメントに返す | （なし） | 止めている | 4rtofl/Gasho.Epic の PR への `@claude` のコメント、worktree |
| weekly report | （なし） | 有効。まだ動いていない | 金曜の 17:00、見本のフォルダー |
| 質問に答える | 💬 | 有効 | 見本のフォルダーのセッションが質問で止まったとき、そのセッションのフォルダー |
| 確認に答える | ❓ | 止めている | 見本のフォルダーのセッションが、最後の返答に「❓」を含むターンを終えたとき、そのセッションのフォルダー |
| nightly-e2e | 🧪 | 作りかけ | （まだ決めていない） |

- 8 つあるので、絵文字の並び（AvatarStack）に「+3」が出ます。絵文字の無いものは、名前の頭文字が出ます
- 記録は 8 つです。セッションの返答（`summary`）のあるもの、その Markdown の表、見送り（`noWorktree`）、▷ で動かしたもの（出来事が `manual`）、セッションが止まったことで動いたもの（出来事が `session`。質問とターンの終わりの 2 つ）があります。記録のセッションは残していないので、開けません
- 有効なものは、時刻の出来事と、セッションが質問で止まった出来事だけです。GitHub は読みません。時刻になると、見本のフォルダーでモックのセッションを起動します
- セッションが止まったきっかけ（4rtofl/Gasho.Epic#1251）は、見本のフォルダーのセッションで確かめます。`/mock:question` を送って質問が出たままにすると、2 分以内に「質問に答える」がモックのセッションを起動し、記録に載ります。先に答えると起動しません。「確認に答える」は、画面で再開してから `/mock:turn-ask` を送ると起動します
- 時刻になったときと、画面の ▷ で動かしたとき（`automation.run`）に起動したモックのセッションには、本物と同じに、その Reaction の印（`SessionInfo.reactionId`）が付きます。Gasho.Web の worktree のタブでは、そのセッションのタブが「＋」の右の区切り線のさらに右に、短い形で並びます（4rtofl/Gasho.Epic#955）。記録の 8 つのセッションは残していないので、タブには出ません
- 見本の Reaction には、会話のセッションがありません。画面で会話を開くと（`automation.chat`）、そのときに起動します
- 作りかけの Reaction を会話で決める流れは、下の `/mock:reaction` で確かめます。「新しい Reaction」で作り、開いた会話で `/mock:reaction` を送ると、モックの Claude が `gasho-daemon automation edit <ID> …` を実行し、その Reaction が有効になります

## 見本の予約

メッセージの予約の画面（Beta 機能 `scheduled-messages`。4rtofl/Gasho.Epic#849）を確かめるために、gasho-daemon が起動するたびに、見本の予約を 3 つ置き直します（`daemon/src/mock_agents/scheduled.rs`）。置き場は、本物と同じ state のフォルダーの `scheduled-messages.json` です。ID が `mock-` で始まるものを書き直すので、起動し直しても増えません。モックを動かしているあいだに作った予約は、そのまま残ります。

| 状態 | 送り先 | 送る時刻 | 文 | 失敗の理由 |
|---|---|---|---|---|
| 予約中 | Claude Code の見本の会話 | 起動の 24 時間後の、15 分の枠 | 使用量が戻ったので、続きをお願いします。 | |
| 失敗 | Claude Code の見本の会話 | 起動の 2 時間前 | 朝の結果をまとめてください。 | gasho-daemon が止まっていたあいだに送る時刻を過ぎたので、送りませんでした |
| 失敗 | 無いセッション | 起動の 5 時間前 | レビューの指摘を直してください。 | 送る時刻に、送り先のセッションがありませんでした |

- Claude Code の見本の会話を開くと、そのセッションに、予約中と失敗の 2 つが出ます
- 予約中のものは、時刻に見本の会話のセッションが無ければ、本物と同じに「失敗」になります
- 画面から作った予約は、本物と同じに、時刻になるとモックのセッションに送られます。モックは、届いた文に、シナリオで答えます

## シナリオ

モックの返し方は、シナリオで決まります。シナリオは `daemon/src/mock_agents/scenarios/` の JSON のファイルで、1 つのシナリオに 1 つです。ビルドのときに、このフォルダーのファイルをすべて gasho-daemon に埋め込みます（`daemon/build.rs`）。同じ文には、いつも同じ返事をします。

### 選び方

送った文は、次の順でシナリオを選びます。

1. 入力欄で「/」を打つと、そのエージェントに出すシナリオが `/mock:<id>` の名前で、「名前：説明」つきで並びます。選んで送ると、そのシナリオを動かします
   - id の頭だけ（例：`/mock:as`）でも、そのエージェントのシナリオの 1 つだけに当たるなら、そのシナリオを動かします。Gasho.Web の入力欄は、「/」の一覧が開いていても Enter で送る（候補は Tab か矢印キーで選ぶ）ので、途中まで打った名前がそのまま届くことがあるためです
   - `/mock:` で始まり、どのシナリオにも当たらない文（いくつものシナリオの頭に当たる文も）には、「そのシナリオはありません」と書き、そのエージェントで選べるシナリオの一覧（`/mock:<id>`・名前・説明）を返します。言葉では選びません
2. 「/」から選んでいない文は、`words` の言葉で選びます。いくつもの言葉が入っているときは、`order` の小さいシナリオが優先です（大文字と小文字は区別しません）
3. どれにも当たらない文には、`fallback` のシナリオ（ふつう）で答えます。ふつうの返事には、「/」で選べることと、言葉の一覧を書きます

| 「/」の名前 | 名前 | 文に入れる言葉 | 返し方 |
|---|---|---|---|
| `/mock:plain` | ふつう | （どれも無い） | 受け取った文を引いて返事を書き、コマンド（`ls`）を実行し、「/」と言葉の一覧を返す |
| `/mock:handoff` | 引き継ぎを受ける | `引き継ぎ` | 前のセッションの作業を引き継いだセッションの、はじめの返事。任せてあったサブタスクの結果を `orchestration_collect` で受け取って答える。画面で引き継ぎ先を選ぶと、引き継ぎ先に届く文がこれを選ぶ（下の「司令塔の引き継ぎ」） |
| `/mock:ask` | 許可 | `許可`・`permission`・`approve` | コマンド（`touch gasho-mock.txt`）の実行の許可を求める。許可すると「作りました」と返し、拒否すると実行せずに止める |
| `/mock:error` | エラー | `エラー`・`error` | 少し返事を書いたあと、ターンをエラーで止める |
| `/mock:limit` | 利用枠の上限 | `上限` | 少し返事を書いたあと、本物と同じ形で、利用枠の上限で止まる。ほかのモデルが上限で止まったあとなら、止まらずに最後まで進む（下の「利用枠の上限」） |
| `/mock:long` | 長い | `長い`・`long`・`markdown` | 表・コード・箇条書きを含む長い返事を、少しずつ書く |
| `/mock:images` | 本文の画像 | `画像`・`image` | 本文の画像を、画面がその場に出すかを確かめる。返事を書く前に、小さな PNG（4 色の帯を市松の枠が囲む、192 × 120）をセッションのフォルダーの `gasho-mock/mock-image.png` に書く。そのあと、短い説明の文と交えて、Markdown の画像を 3 つ書く：書いた PNG（相対パス）、Web の画像（Gasho.Web のアイコンを、コミットを指した raw.githubusercontent.com の URL で）、無いファイル（`gasho-mock/missing-image.png`）。`SendUserFile` では送らない（送るのは「ファイル・画像を送る」） |
| `/mock:figures` | 図 | `図`・`visual`・`gasho-ui` | 返答で使える部品の図（`gasho-ui` のブロック）を、短い説明の文と交えて、部品ごとに 1 つずつ、1 通で書く。ローソク足だけは、銘柄の名前と取引所（`name`・`exchange`）のあるものと無いものの 2 つを書く。表（`data-table`、Beta 機能 `reply-data-table`）は、4 種類の列（text・number・sparkline・delta）と 24 行で、並べ替え・検索・「さらに表示」を試せる。最後に、形の誤ったブロックを 1 つ置く。数は作り物 |
| `/mock:g2-choose` | 動くカード：選ぶ | | 案を選んで送り返す、G2RUSL の動くカードを置く（下の「動くカード」） |
| `/mock:g2-move` | 動くカード：動かす | | スライダーで見積もりが変わるカードを置く |
| `/mock:g2-draw` | 動くカード：絵 | | 歯車がかみ合って回る絵のカードを置く |
| `/mock:g2-solid` | 動くカード：立体 | | DNA の二重らせんを、回して見られる立体のカードを置く |
| `/mock:g2-sound` | 動くカード：音 | | 2 つの音のうなりを鳴らして聞くカードを置く |
| `/mock:g2-live` | 動くカード：今の値 | | PR（Gasho.GPUI#636）の CI の今の値を読む（`live`）カードを置く。値は、アプリが読む |
| `/mock:g2-wrong` | 動くカード：誤りのある札 | | `g2_check` が誤りを返した文の札と、どの文のものでもない札を置く。どちらもカードにならず、札の行のまま出る |
| `/mock:steps` | 工程 | `工程`・`steps`・`stepper` | 工程を 3 つに分け、取りかかる前に Gasho の MCP の `set_steps` で工程を書く。工程ごとにコマンド（`ls`・`cat README.md`）を実行し、工程を始めるたびに `set_steps` を送り直し、全部終えた一覧を送ってから、まとめの返事を書く |
| `/mock:wait` | 待つあいだ | （「/」からだけ） | コマンド（`gh workflow run ci.yml`）を実行したあと、`gasho-daemon session wait --for … --then …` で待つ状態になり、長い本文（見出しと箇条書き）を書いてターンを終える |
| `/mock:question` | 質問 | （「/」からだけ） | 選択肢のある質問（まとめ方：表・箇条書き・文章）を出して答えを待つ。答えると、その答えを引いて続ける。断ると止める |
| `/mock:turn-done` | 完了で終わるやりとり | （「/」からだけ） | コマンド（`ls`）を実行し、最初の行が `✅ 完了: フォルダーの中を見た` の返事で終える。やりとりの見出しが「フォルダーの中を見た」、状態が完了になる（下の「めくる画面」） |
| `/mock:turn-ask` | 確認で終わるやりとり | （「/」からだけ） | 最初の行が `❓ 確認: どちらの進め方にしますか` の返事で、進め方（A・B）を聞いて終える。やりとりの見出しが「どちらの進め方にしますか」、状態が確認になる |
| `/mock:plan` | 計画の承認 | （「/」からだけ。Claude Code だけ） | 計画を出して承認を求める。承認すると続け、断ると止める |
| `/mock:files` | ファイル・画像を送る | （「/」からだけ。Claude Code だけ） | 見本の画像と動画を送り、続けて表（CSV）と文（テキスト）のファイルを送る |
| `/mock:background` | バックグラウンドの作業 | （「/」からだけ。Claude Code と Codex） | コマンド（`npm test`・`npm run build`）をバックグラウンドで始めてターンを終え、少しして 1 つずつ終える |
| `/mock:subagent` | サブエージェント | （「/」からだけ。Claude Code だけ） | サブエージェントに README を読ませて待ち、もう 1 つをバックグラウンドで動かしてターンを終え、少しして終える |
| `/mock:reaction` | Reaction を決める | （「/」からだけ。Claude Code だけ） | Reaction の会話で、`gasho-daemon automation edit <ID> --on schedule --at 09:00 --days mon,…,fri --cwd <見本のフォルダー> --prompt /cur` を実行して、その Reaction を平日の朝 9 時に動くものに決め（作りかけなら有効にし）、決めたことを表で返す。Reaction の会話でないと、そう書いて何もしない |
| `/mock:screen` | 画面を見る | （「/」からだけ） | 画面の道具で、端末の一覧を見て（`screen_devices`）、仮の Senju「モックの Senju（つながっている）」の画面を撮り（`screen_screenshot`）、一部を拡大する（`screen_zoom`）。このセッションで初めて見るときは、確認のカード（見る）が出る |
| `/mock:screen-operate` | 画面を操作する | （「/」からだけ） | 「モックの Senju（つながっている）」の画面を撮り、入力欄を押し（`screen_click`）、「こんにちは、Gasho」を打ち（`screen_type_text`）、「送る」のボタンを押す。初めて操作するときは、確認のカード（操作する）が出る。ほかのセッションがその端末の操作の許可を持っていると、カードは「このセッションに移す」になる |
| `/mock:screen-refused` | 画面が使えないとき | （「/」からだけ） | 「モックの Senju（止まっている）」と「モックの Senju（人の操作が要る）」の画面を撮ろうとし、断られた理由を返す |
| `/mock:orchestrate-read` | 並列で調べる | （「/」からだけ） | オーケストレーションの道具で、使えるエージェントとモデルを見て（`orchestration_roster`）、ファイルを変えない調べもの 3 つを並列で任せ（`orchestration_delegate`）、終わるのを待って（`orchestration_collect`）、返答をまとめて答える（下の「オーケストレーション」） |
| `/mock:orchestrate-worktree` | 並列で変える | （「/」からだけ） | ファイルを変える作業 2 つを、それぞれの worktree とブランチで並列に任せ、返答と変更（ブランチ、コミットしていない変更の数）をまとめて答える |
| `/mock:orchestrate-ask` | 任せた先が確認待ち | （「/」からだけ） | 許可の要る作業と調べものを 1 つずつ任せ、1 つ目が許可を求めて止まったところで、確認待ちと答える |
| `/mock:orchestrate-mixed` | 任せた先のいろいろな様子 | （「/」からだけ） | 調べもの 4 つを任せ、作業中・確認待ち・失敗・完了のセッションを同時に見せる |
| `/mock:orchestrate-limit` | 任せた先が利用枠の上限 | （「/」からだけ） | 役割「実装」で作業を 1 つ任せる。任せた先は利用枠の上限で止まり、次の候補のセッションが続きをして、替えた理由と一緒に答える（下の「利用枠の上限」） |
| `/mock:orchestrate-near` | 司令塔の利用枠が残りわずか | （「/」からだけ） | いま動いているモデルの利用枠を 96% まで使ったことにしてから、工程を書き、作業を 1 つ任せてターンを終える。引き継ぎの確認が出る（下の「司令塔の引き継ぎ」） |
| `/mock:orchestrate-stop` | 司令塔が利用枠の上限 | （「/」からだけ） | 工程を書き、作業を 1 つ任せたあと、自分が利用枠の上限で止まる。引き継ぎの確認が出る（下の「司令塔の引き継ぎ」） |
| `/mock:orchestrate-trust` | 未信頼のフォルダーに任せる | （「/」からだけ。Claude Code だけ） | auto モードになり、信頼していないフォルダーの作業を 2 つと、このフォルダーの作業を 1 つ任せる。信頼の確認が 2 つ出る（下の「未信頼のフォルダーの確認」） |
| `/mock:limit-near` | 利用枠が残りわずか | （「/」からだけ） | いま動いているモデルの利用枠を、5 分のあいだ、96% まで使ったことにする（下の「利用枠の上限」） |
| `/mock:older-page-error` | 古いページの失敗 | （「/」からだけ。Claude Code だけ） | コマンド（`cat notes/01.md` など）を 40 回実行して、最新のページ（80 件）に入りきらない長さの記録を書き、このセッションの次の古いページの読み込みを、一度だけ失敗させる（下の「古いページの失敗」） |
| `/mock:switches` | いまの切り替え | （「/」からだけ） | このセッションの Plan・Fast・ゴールと、オーケストレーションの道具の有無を、モックに届いているとおりに答える（下の「入力からの切り替え」） |
| `/mock:leave-plan` | Plan を自分で抜ける | （「/」からだけ） | エージェントが自分で Plan を抜けて続け、いまの切り替えを答える（下の「入力からの切り替え」） |
| `/mock:html` | 返答の HTML（解説） | （「/」からだけ） | 3 ページの解説（フォルダーと `views.json`）を、返答の中に置く。値を変えると図が変わる |
| `/mock:html-plan` | 返答の HTML（画面の案） | （「/」からだけ） | 1 つの HTML で、画面の案を置く。明暗に合わせて変わり、押す・打つ・選ぶができる |
| `/mock:html-blocked` | 返答の HTML（止めた通信） | （「/」からだけ） | 外の画像・スクリプト・`fetch` などを使うページを置く。どれも止まり、件数と宛先が出る |
| `/mock:html-making` | 返答の HTML（作っている途中） | （「/」からだけ） | HTML を渡す道具の呼び出しを、既定で 15 秒続ける |
| `/mock:html-lost` | 返答の HTML（開けない） | （「/」からだけ） | 札を出したあとに写しを消し、「写しが残っていません」を出す |

待つあいだ・質問・完了で終わるやりとり・確認で終わるやりとり・計画の承認・ファイルを送る・バックグラウンドの作業・サブエージェント・Reaction を決める・画面の 3 つ・オーケストレーションの 7 つ・利用枠が残りわずか・古いページの失敗・いまの切り替え・Plan を自分で抜ける・返答の HTML の 5 つは、そのときに動いているところを見るものなので、言葉を持たず、ふつうの返事の言葉の一覧にも出しません。見本の会話にも入れません。

「/」の一覧は、エージェントごとに、本物と同じ口で出します。gasho-daemon は、本物のときと同じに読みます。

| エージェント | 一覧 | 選んで送ったもの |
|---|---|---|
| Claude Code | gasho-daemon の起動のたびに、モックのフォルダーの `mock-agents/claude/commands/mock/<id>.md` に、コマンドのファイルを書き直す | 端末に打たれた `/mock:<id>` |
| Codex | app-server の `skills/list` が、スキルとして返す | `turn/start` の文と、スキル（`type: "skill"`） |
| Antigravity | ACP の `available_commands_update` が、`help` のあとに返す | `/mock:<id>` の文 |

### ファイルの書き方

ファイルの名前は `<id>.json` です。

```json
{
  "id": "ask",
  "name": "許可",
  "description": "コマンドの実行の許可を求める",
  "agents": ["claude", "codex", "antigravity"],
  "order": 10,
  "words": ["許可", "permission", "approve"],
  "sample": { "order": 2, "prompt": "見本のファイルを作ってください（許可を求めて）" },
  "steps": [
    { "text": "「{quoted}」ですね。ファイルを作るので、コマンドの実行の許可を求めます。" },
    { "command": "touch gasho-mock.txt", "ask": true },
    { "text": "gasho-mock.txt を作りました（モックなので、実際には何も実行していません）。" }
  ]
}
```

| 鍵 | 要るか | 意味 |
|---|---|---|
| `id` | 要る | 英小文字・数字・`-`。ファイルの名前と同じにする。「/」の名前は `mock:<id>` |
| `name` | 要る | 短い名前。「/」の説明の頭に出す |
| `description` | 要る | 何をするか。「/」の説明と、ふつうの返事の言葉の一覧に出す |
| `agents` | 要る | 出すエージェント（`claude`・`codex`・`antigravity`）。無いエージェントでは、「/」の一覧にも、言葉の一覧にも出さず、選んでも動かない |
| `order` | 要る | 一覧と、言葉で選ぶときの順。小さいほうが先 |
| `words` | 無くてよい | 選ぶ言葉。小文字で書く |
| `fallback` | 無くてよい | `true` にした 1 つのシナリオが、どれにも当たらない文に答える。どのエージェントにも出し、`words` は持たない |
| `sample` | 無くてよい | 見本の会話に入れるときの順（`order`）と、送った文（`prompt`） |
| `steps` | 要る | 歩みの並び（下の表） |

### 歩みの種類

歩みは、種類の鍵を 1 つだけ持つオブジェクトです。知らない種類や鍵があると、読めません。

| 種類の鍵 | ほかの鍵 | すること |
|---|---|---|
| `text` | | 文を少しずつ書く。`{quoted}` は送った文（40 字まで）、`{words}` はそのエージェントで選べる言葉の一覧、`{switches}` はそのセッションのいまの切り替え（Plan・Fast・ゴール・オーケストレーションの道具。1 つ 1 行）になる |
| `text_file` | | `scenarios/` のファイル（`.md` など）の中身を、`text` と同じに書く。長い文はこちらに置く |
| `command` | `output`・`ask` | コマンドを実行したことにして、`output` を出力として返す。`ask` が `true` なら、先に実行の許可を求め、拒否されたら止める |
| `tool` | `input` | Gasho の MCP の道具（今は `set_steps`）を、`input` で呼んだことにする。答えは、Gasho の MCP のサーバーと同じ |
| `card` | `refused` | `scenarios/` の G2RUSL の文（`.g2` のファイル）を、Gasho の MCP の `g2_check` に渡したことにする。答えは、Gasho の MCP のサーバーと同じ。後の `text` の `{card}` が、その文の札の行（`[g2:…]`）になる。文が検査を通らないと、読めない。`refused` が `true` なら、通らない文を置く |
| `screen` | `input`・`may_refuse` | 画面の道具（`screen_screenshot` など、`daemon/src/senju/tools.rs` の 10 個）を、`input` で本当に呼ぶ（下の「画面の道具と仮の Senju」）。答えを道具の答えとして見せる。セッションに画面の道具が無ければ、そう書いて止める。答えが誤り（断られた）なら、止める。`may_refuse` が `true` なら、断られても続ける |
| `orchestration` | `input` | オーケストレーションの道具（`orchestration_roster`・`orchestration_delegate`・`orchestration_collect`、`daemon/src/orchestration.rs`）を、`input` で本当に呼ぶ（下の「オーケストレーション」）。後の `text` の `{subtasks}` が、最後に呼んだ道具が答えたサブタスクの一覧（1 つ 1 行）になる。セッションにオーケストレーションの道具が無いとき、答えが誤りのときは、そう書いて止める |
| `wait` | `then` | `gasho-daemon session wait --for <wait> --then <then>` を実行して、待つ状態になる（下の「待つ・質問・計画の承認」）。どちらも空でない文 |
| `automation` | | セッションのフォルダー（`mock-agents/reactions/<ID>`）の Reaction に、`gasho-daemon automation edit <ID>` をこの引数の並びで実行する（下の「Reaction を決める」）。引数の `{folder}` は見本のフォルダーになる。`agents` が `["claude"]` のシナリオにだけ置ける |
| `question` | `header`・`options` | 質問（`question`）を、見出し（`header`）と選択肢（`options`。`label` と `description` のオブジェクトを 2〜4 個）で出し、答えを待つ。後の `text` の `{answer}` が、答え（選んだ `label` と書いた文）になる。答えがないと、そこで止める |
| `plan` | | 計画の文（Markdown）を出し、承認を待つ。承認されると続け、断られると止める。`agents` が `["claude"]` のシナリオにだけ置ける |
| `send_file` | `caption` | `samples/` のファイル（名前の並び）を、見出し（`caption`。無くてよい）をつけて送る。`agents` が `["claude"]` のシナリオにだけ置ける |
| `background` | `output`・`description` | コマンドをバックグラウンドで始める。ターンは待たずに進み、ターンが終わってから少しして（`GASHO_MOCK_AGENTS_DELAY_MS` の 20 倍。既定で 3 秒。いくつもあれば 1 つずつ）、`output` を出して終わる。`description` は、バックグラウンドの一覧での名前（無ければコマンド）。Antigravity に出すシナリオには置けない |
| `subagent` | `type`・`prompt`・`result`・`in_background` | サブエージェント（説明は `subagent`、種類は `type`。既定は `general-purpose`）に `prompt` を渡し、`result` を答えさせる。ターンは、終わるまで待つ。`in_background` が `true` なら、待たずに進み、`background` と同じく、ターンが終わってから少しして終わる。`agents` が `["claude"]` のシナリオにだけ置ける |
| `image` | | モックの PNG（`daemon/src/mock_agents/mock-image.png`）を、セッションのフォルダーの中のこの相対パス（`.png`）に、フォルダーも作って書く。画面には何も出さない。書けなくても、ターンは続ける |
| `older_page_error` | | このセッションの次の古いページの読み込みを、この文の失敗にする印を、モックのフォルダーに置く（下の「古いページの失敗」）。画面には何も出さない。空でない文。`agents` が `["claude"]` のシナリオにだけ置ける |
| `html` | `files`・`hold`・`lose` | `scenarios/` の `.html`（`files`。名前の並び）を、セッションのフォルダーの `html` の場所（相対パス）に書き、`html_show` で渡す。場所が `.html` で終わればその 1 つのファイルに、ほかはフォルダーにして、`files` の順の `views.json` も書く。後の `text` の `{html}` が、返った札（`[html:…]`）になる。`hold`（無くてよい）は、呼び出しを `GASHO_MOCK_AGENTS_DELAY_MS` の何倍続けるか。`lose`（`true`）は、写しを消して開けなくする。道具が無いセッションでは、わけを返して止める |
| `plan_mode` | | `true` なら Plan のモードに入り、`false` なら抜ける。エージェントが自分で変えたときと同じ口で伝える（下の「入力からの切り替え」） |
| `auto_mode` | | `true` だけ。セッションを auto モードにする（別のフォルダーの作業を任せられるモード）。`agents` が `["claude"]` のシナリオにだけ置ける |
| `limit` | | `near` なら、いま動いているモデルの利用枠を残りわずかにする。`reached` なら、使い切ったことにして、そのエージェントの本物と同じ形でターンを止める。ほかのモデルの利用枠を使い切った印があれば、止めずに続ける（下の「利用枠の上限」） |
| `fail` | | ターンを、この文のエラーで止める。最後の歩みにだけ置ける |

`{answer}` は `question` より後の、`{card}` は `card` より後の、`{html}` は `html` より後の、`{subtasks}` は `orchestration` より後の `text` にだけ書けます。`wait`・`automation`・`question`・`plan`・`send_file`・`background`・`subagent`・`image`・`screen`・`orchestration`・`html`・`older_page_error`・`plan_mode`・`auto_mode`・`limit` と、`{switches}` のある `text` は、`sample` のあるシナリオには置けません。

`send_file` で送れるのは、`daemon/src/mock_agents/samples/` のファイルです。ビルドのときに、このフォルダーのファイルをすべて gasho-daemon に埋め込みます（`daemon/build.rs`）。今は、画像（`gasho-mock-sample.png`）、動画（`gasho-mock-sample.mp4`。2 秒）、表（`gasho-mock-sample.csv`）、文（`gasho-mock-notes.txt`）です。画像と動画は、モックのために描いたものです。

今ある種類だけのシナリオは、ファイルを 1 つ足すだけで、「/」の一覧に並び、動きます。形の誤ったファイル、知らない種類や鍵、無い `text_file`、`g2_check` を通らない `card`、`set_steps` が受けない `input`、画面の道具でない `screen` やその命令に読めない `input`、オーケストレーションの道具でない `orchestration` やその道具が受けない `input`、選択肢の数の誤った `question`、Claude Code のほかにも出す `plan` があると、`cargo test` が落ちます（`daemon/src/mock_agents/scenario.rs` の試験）。`samples/` に無い `send_file` のファイル、`background` を置いた Antigravity のシナリオ、Claude Code のほかにも出す `send_file`・`subagent`・`automation`・`older_page_error` でも落ちます。新しい種類は、`scenario.rs` の `Step` と `KINDS` に足し、各エージェントのモック（`claude.rs`・`codex.rs`・`agy.rs`）に、その見せ方を書きます。

### 見せ方

返事は少しずつ書きます（Claude Code は端末の画面に、Codex は `item/agentMessage/delta` で、Antigravity は `agent_message_chunk` で）。使用量（トークン、コンテキスト、プランの上限）も、ターンごとに決まった値を報告します。

図の返事は約 36,000 字あるので、ほかの返事より大きく切って、12 秒ほどで書き終えます（`GASHO_MOCK_AGENTS_DELAY_MS` が既定のとき）。gasho-daemon は、書き終えた返事だけを画面に送るので、会話の画面には、書き終えてから図がまとめて出ます（途中の JSON が見えるのは、Claude Code の端末だけです）。中身は `daemon/src/mock_agents/scenarios/figures.md` で、返答で使える部品（`daemon/src/visuals.rs` の `CATALOG`）を足したら、その図も足します（足さないと試験が落ちます）。

`set_steps` の歩みは、Gasho の MCP のサーバーを起動せずに、モックが呼んだことにして、サーバーと同じ答え（`daemon/src/steps.rs`）を書きます。会話の記録での名前は、Claude Code が `mcp__gasho__set_steps`、Codex が `mcpToolCall`（server `gasho`、tool `set_steps`。gasho-daemon は `mcp__gasho__set_steps` と読む）、Antigravity が `call_mcp_tool`（`rawInput` に `ServerName: "gasho"`・`ToolName: "set_steps"`・`Arguments`。本物の agy 1.6.2〜1.6.7 と同じ形で、gasho-daemon は `mcp__gasho__set_steps` と読む）です。

### 動くカード

`card` の歩みは、`set_steps` と同じく、モックが `g2_check` を呼んだことにして、サーバーと同じ答え（`daemon/src/g2/check.rs`）を書きます。gasho-daemon は、会話の記録に残ったこの呼び出しから文を引き、札の行のある返答に、文の全体と描いた姿の文を付けてアプリに送ります（`daemon/src/g2/cards.rs`）。付け方は、本物のエージェントの会話と同じ通り道です。Antigravity の呼び出しは、agy 1.6.2 で確かめた形（`rawInput` の `ServerName`・`ToolName`・`Arguments`）で書きます。

カードを出さない画面（Web と、古いアプリ）には、札の行がそのまま出ます。

### 待つ・質問・計画の承認

どれも、gasho-daemon が本物のエージェントから読むのと同じ口で伝えます。gasho-daemon の本物向けの処理は、モックのために変えていません。

| 歩み | Claude Code | Codex | Antigravity |
|---|---|---|---|
| `wait` | Bash で `gasho-daemon session wait …` を実行したことにして、gasho-daemon の control socket に `session.wait` を、セッションの id（本物の `CLAUDE_CODE_SESSION_ID`）で送る。送る先は、モックを動かす gasho-daemon の state のフォルダー（`mock-agents/` の親）の `control.sock` | そのコマンドの `commandExecution` | そのコマンドの `run_command` の `tool_call` |
| `question` | `AskUserQuestion`。PermissionRequest の hook と、端末の質問のダイアログ。答えは hook の `updatedInput`（または端末のキー） | `item/tool/requestUserInput`（スレッドは `waitingOnUserInput`） | `ask_question` の `tool_call` と、その form（`elicitation/create`） |
| `plan` | `ExitPlanMode`。PermissionRequest の hook と、端末の計画のダイアログ | — | — |

- 待つ状態は「いまの様子」に出ます。Codex と Antigravity は、gasho-daemon がコマンドから読むので、コマンドは成功したことにします
- 待つ状態は、次のターンが始まると消えます（`daemon/src/daemon/awaiting.rs`）
- 質問を Gasho で断ると、Claude Code は止まります（`[Request interrupted by user for tool use]`）。言葉を添えて断ったとき、Codex と Antigravity で断ったときは、「答えをいただけなかったので、ここで止めます」と書いて終えます
- 計画を Gasho で断ると、Claude Code は止まります。言葉を添えて断ったときは、「計画は進めずに、ここで止めます」と書いて終えます

### ファイルを送る・バックグラウンドの作業・サブエージェント

これらも、gasho-daemon が本物のエージェントから読むのと同じ口で伝えます。本物向けの処理は、モックのために変えていません。

| 歩み | Claude Code | Codex |
|---|---|---|
| `send_file` | `SendUserFile`（`files` は、モックが置いたファイルの絶対パス）。gasho-daemon は、送ったファイルとして会話に出し（画像と動画は中身を、ほかは名前を）、media.get で読ませる | — |
| `background` | Bash の `run_in_background`。結果の `backgroundTaskId` で、gasho-daemon がバックグラウンドの一覧に出す。終わると、本物と同じく `<task-notification>` を Claude への文（`origin` が `task-notification`）として書き、Claude が「バックグラウンドの「…」が終わりました。」と答える。そのあいだの Claude Code の状態（`sessions/<pid>.json`）は、コマンドだけが動いていれば `shell`、サブエージェントが動いていれば `busy` | `commandExecution` を始め、ターンのうちには終えない。gasho-daemon は、ターンが終わっても動いているコマンドとして一覧に出す。ターンのあとで `item/completed` を送って終える |
| `subagent` | `Agent`。サブエージェントの会話を、本物と同じく `projects/<フォルダー>/<セッション>/subagents/agent-<id>.jsonl` に、`isSidechain: true` で書き、`SubagentStop` の hook を走らせる。待つあいだは、呼び出しが結果の無いまま開いている。バックグラウンドのときは、結果が `async_launched` で、一覧に出て、終わると `<task-notification>` を書く | — |

見本のファイルは、モックのフォルダーの `files/` に、送るときに置きます（同じものを書き直します）。

### Reaction を決める

`automation` の歩みは、Claude Code のモックだけが動かします。Reaction の会話のセッションは、gasho-daemon が `mock-agents/reactions/<ID>` で起動するので、モックは、セッションのフォルダーの名前から Reaction の ID を読みます。

- Bash で `gasho-daemon automation edit <ID> …` を実行したことにして、本物の `gasho-daemon automation` と同じ処理（`daemon/src/automation_cli.rs`）で、control socket に `automation.list` と `automation.update` を送ります。送る先は `wait` と同じです。Reaction の会話では、このコマンドを許可を聞かずに実行できるので（`daemon/src/session_args.rs`）、モックも聞きません
- コマンドの出力は、本物と同じく、決めた Reaction の JSON です。断られたら（ID が無い、名前が重なるなど）、その理由を書いてターンを終えます
- Reaction の会話でない（フォルダーが `mock-agents/reactions/` の中でない）ときは、「この会話は Reaction の会話ではないので、…」と書いてターンを終えます。コマンドは実行しません

### 入力からの切り替え

入力（`session.input`）の `plan`・`fast`・`goal`・`orchestration`（4rtofl/Gasho.Epic#2100）は、本物のときと同じ処理でモックに届きます。モックは、本物と同じ口で受けて、変わったことを同じ口で伝えます。

| 切り替え | Claude Code | Codex | Antigravity・Qwen Code |
|---|---|---|---|
| Plan | `/plan` と Shift+Tab。入力欄の下のモードの行と、hook の `permission_mode` に出る | `thread/settings/update` の `collaborationMode`。`thread/settings/updated` で伝える | `session/set_config_option` の `mode` |
| Fast | `/fast on`・`/fast off`。モデルが Sonnet か Haiku のセッションには Fast が無い | `thread/settings/update` の `serviceTier`。モックのモデルは Fast（`serviceTiers`）を持つ | — |
| ゴール | `/goal <文>`。その文でターンを始める | `turn/start` のあとの `thread/goal/set` | `/goal <文>`。その文でターンを始める |
| オーケストレーションの道具 | `--resume`（発言の無いセッションは `--session-id`）で起動し直すときの `--mcp-config` | `thread/unsubscribe` のあとの `thread/resume` の `mcp_servers.gasho` | `session/resume`・`session/load` の `mcpServers`（Qwen Code には渡さない） |

モックは、ゴールに向けて続けて動くことはせず、覚えるだけです。ゴールの覚えと、Codex の Fast・Plan は、モックのプロセスが動いているあいだだけ残ります。

#### 確かめる手順

1. オーケストレーションを On にせずに、新しいセッションを起動し、`/mock:switches` を送る。Plan はオフ、ゴールは「なし」、オーケストレーションの道具は「なし」と答える
2. 入力欄で Plan（Claude Code と Codex では Fast も）をオンにして、もう一度 `/mock:switches` を送る。オンになったと答える
3. ゴールをオンにして「試験をすべて通す」を送り、続けて `/mock:switches` を送る。ゴールは「試験をすべて通す」と答える。`/` で始まる文はゴールにならないので、`/mock:switches` をゴールにして送ると、切り替えられなかった理由が出る
4. Plan をオンにしたまま `/mock:leave-plan` を送る。エージェントが自分で Plan を抜け、入力欄の Plan がオフになる。Claude Code では、`/mock:plan` の計画を許可したときも抜ける
5. オーケストレーションをオンにして `/mock:orchestrate-read` を送る。会話を保ったまま道具が渡り、セッションが 3 つ増える
6. オーケストレーションをオフにして、もう一度 `/mock:orchestrate-read` を送る。道具の呼び出しが断られ、断られた文を道具の答えとして見せて止まる

### hook

Claude Code のモックは、同じ出来事に当たる hook を、本物と同じく同時に走らせます。PermissionRequest では、決めた答えが 1 つ届いた時点で進めます。`AskUserQuestion` には、設定のファイルの `gasho-daemon hooks relay` と、`--settings` の `gasho-terminal-host question-hook` の 2 つが当たり、gasho-daemon は、同時に届いた 2 つを 1 枚のカードにまとめ、答えを両方に返します（`permissions.rs` の `PermissionRequests::add`）。

モックは、コマンドを実際には実行しません。ファイルは、送る見本のファイルと、`image` の歩みの PNG と、`html` の歩みの HTML と、`older_page_error` の歩みの印のほかは作りません。外に働きかけるのは、Claude Code の `gasho-daemon session wait` が control socket に送る `session.wait` と、`gasho-daemon automation edit` が送る `automation.list`・`automation.update`、3 つのエージェントの `screen` と `html` の歩みが送る `screen.call` と、`orchestration` の歩みが送る `orchestration.call` だけです。

### 古いページの失敗

`/mock:older-page-error` は、Gasho.Web のめくる形の画面で、古いページの読み込みに失敗したときの出し方（「会話を読み込めませんでした：<理由>」と「もう一度」。4rtofl/Gasho.Epic#1004）を、触って確かめるためのものです。

#### 確かめる手順

1. Claude Code のモックのセッションを起動し、入力欄の「/」から `/mock:older-page-error` を選んで送る。メモを 40 個読んだ長い記録になる（このターンだけで 80 件を超える）
2. 何か 1 つ送る（`/mock:plain` など）。2 件目のページになる
3. 画面を読み込み直す。Gasho.Web は、会話の最新の 80 件だけを先に読むので、1 件目のページの中身は、まだ読んでいない
4. 1 件目のページへ移る。前の部分の読み込み（`transcript.get` の `before`）が、「モックの失敗です：…」の失敗で返る
5. 「もう一度」を押す。今度は読めて、1 件目のページが出る

失敗するのは、印を置いたあとの古いページの読み込みの 1 回だけです。最新のページの読み込み（`before` の無いもの）では、印を使いません。もう一度失敗させるには、もう一度 `/mock:older-page-error` を送ります。

#### 本物向けの処理への例外

gasho-daemon の本物向けの処理は、モックのために変えていませんが、ここだけは例外です。古いページだけを失敗させる口が、本物の処理に無いためです。Claude Code の会話は、最新のページも古いページも同じ記録のファイルを読み直すので、ファイルを消す・読めなくすると、最新のページも失敗します。Codex と Antigravity の会話は、一度読んだものを gasho-daemon が手元に持つので、古いページの読み込みはエージェントに届きません。

- `older_page_error` の歩みで、Claude Code のモックは、モックのフォルダーの `older-page-errors/<セッションの ID>` に、失敗の文を書く（`daemon/src/mock_agents.rs` の `fail_older_page`）
- gasho-daemon は、モックが有効なとき（`DaemonConfig::mock_home` があるとき）だけ、Claude Code の会話の `before` のある `transcript.get` で、その印を読む。あれば印を消し、その文を `transcript.page` の `error` で返す（`daemon/src/daemon/conversation.rs` の `send_transcript_page`、`mock_agents.rs` の `take_older_page_error`）。本物のエージェントのときは、印を読みに行かない

### 画像

本文の画像の返事は、本文に Markdown で書いた画像を、画面がその場に出すかを見るためのものです。ファイルとして送る画像（`SendUserFile`）は、「ファイル・画像を送る」（`/mock:files`）で確かめます。画面は本文の画像を、セッションのフォルダーの中のものはファイルのパネルと同じ `file.get` で、http・https のものはそのまま読みます。読めない画像は「画像：…」のリンクに戻します。そのため、3 つの画像は、画面では順に、書いた PNG・Gasho のアイコン・リンクに出ます。

本文の画像のシナリオの `order`（35）は、図（40）より前にしています。「図と画像」のように両方の言葉が入った文では、本文の画像のシナリオを選びます。「/」の一覧でも、図の前に並びます。

### めくる画面

セッションの画面は、1 回の指示と、その答えまでを 1 ページ（やりとり）にして、めくって見せます（Gasho.Hub の docs/session-paging.md）。gasho-daemon は、Claude Code・Codex・Antigravity のどのセッションでも、やりとりの一覧（`transcript.get` の `turns`）と、始まった・見出しが付いたやりとり（`transcript.turn`）と、待たせている入力（`queuedInputs`）を、同じ形で送ります。モックでも、本物と同じに動きます。

#### 確かめる手順

1. 見本の会話（「過去の会話」の「モックの見本の会話」）を開く。5 往復あるので、5 つのやりとりをめくれる。見本の会話のやりとりには、見出しはまだ無い
2. 入力欄の「/」から `/mock:turn-done` を選んで送る。終わると、そのやりとりに見出し「フォルダーの中を見た」と完了が付く
3. 続けて `/mock:turn-ask` を送る。見出し「どちらの進め方にしますか」と確認が付く
4. 印の無い返事（`/mock:plain` など）で終わったやりとりには、Claude Code の Haiku が見出しを作る。モックの Claude Code は `-p` に「モックのターン」（完了）と答えるので、その見出しが付く
5. 待たせている入力：`/mock:long` を送り、返事を書いているあいだに、もう 1 つ送る

| エージェント | 作業中に送った入力 |
|---|---|
| Claude Code | 作業中の Claude Code に打ち込み、同じやりとりの続きになる（`queued`）。切り替えやコマンドの入力は、作業が終わるまで待たせる |
| Codex | 作業が終わるまで待たせ（`queuedInputs`、`next: true`）、終わってから送る。送ると、次のやりとりになる。送る前なら取り消せる |
| Antigravity | 作業中の agy にそのまま送り、同じやりとりの続きになる（`queued`）。待たせるのは、セッションが戻る途中（休止から起きる）か、思考レベルを切り替えている間だけ |

見出しは、Claude Code のセッションと同じく、返事の最初の行の印（✅ 完了・⏳ 途中・❓ 確認）から取り、印が無ければ Claude Code の Haiku が作ります（`daemon/src/turn_titles.rs`）。Codex と Antigravity のセッションでも、Haiku は Claude Code の既定のアカウントで動きます。Claude Code の無い working server では、印のある返事にだけ見出しが付きます。

### 中断の表示

ターンの途中で gasho-daemon と Codex の app-server が両方止まると、次に起動した gasho-daemon が、そのターンを中断として会話に出します。モックの app-server は、本物と同じく、自分が動かしていない途中のターンを「中断」として返します。

#### 確かめる手順

1. Codex のセッションで `/mock:figures` を送る。12 秒ほど書き続けるので、そのあいだに次の 2 つを行う
2. gasho-daemon を止める
3. state のフォルダーで `mock-agents/bin/codex app-server daemon stop` を実行し、モックの app-server を止める
4. gasho-daemon を起動し直す。会話のそのやりとりに「中断」が付き、セッションの一覧に「エラー」が出る。もう一度起動し直しても、中断は増えない

3 を飛ばすと、app-server がターンを続け、起動し直したあとの会話に返事が最後まで出て「完了」になります。`/mock:ask` は使えません。モックの app-server は、許可を待つあいだに gasho-daemon が離れると、断られたものとしてターンを終えます。

### 画面の道具と仮の Senju

画面のシナリオ（`/mock:screen`・`/mock:screen-operate`・`/mock:screen-refused`）は、Beta 機能 `senju`（4rtofl/Gasho.Epic#782）の画面、つまり問いのカード、セッションのカードの画面の許可、端末の画面の Senju の節を、触って確かめるためのものです（4rtofl/Gasho.Daemon#246）。

#### 確かめる手順

1. 設定で、チャネルを Beta にし、Beta 機能 `senju` を On にする。Gasho サーバーは、そのときだけ Senju を受けるので、そうすると仮の Senju がつながり、端末の一覧に 3 つ出ます
2. 新しいセッションを起動する（画面の道具は、Senju が一覧にあるときに起動したセッションにだけ渡ります。それより前に起動したセッションには渡りません）
3. 入力欄の「/」から、画面のシナリオを選ぶ
4. 出た確認のカードに答える。「今回だけ」はその 1 回だけ、「このセッションのあいだ」はセッションが終わるまで許し、セッションのカードに画面の許可が出ます。「断る」と、このセッションでは聞き直さず、エージェントに理由が返ります。セッションのカードから許可をやめさせると、次の呼び出しで聞き直されます。カードに 60 秒（`daemon/src/senju/tools.rs` の `ANSWER_WAIT`）答えないと、本物と同じく道具は誤りを返し、モックはそこで止まります（カードは残ります）
5. 「このセッションに移す」を見るには、セッションを 2 つ起動し、1 つ目で `/mock:screen-operate` に「このセッションのあいだ」で答えてから、2 つ目で `/mock:screen-operate` を選びます。確認のカードが「このセッションに移す」になり（「今回だけ」は出ない）、移すと 1 つ目の操作の許可は「見る」に下がります
6. 端末の設定（使わせない・毎回聞く・見るのは聞かない・聞かずに操作させる）は、端末の画面の Senju の節で変えます。「見るのは聞かない」なら `/mock:screen` でカードが出ず、「使わせない」なら断られます

仮の Senju が無い（下の「登録」ができなかった）とき、画面のシナリオを選ぶと、モックは「仮の Senju がありません（理由）」と書いて止まります。Senju はあっても、セッションに画面の道具が無いとき（Beta が Off、Senju が出る前に起動した）は、上の 1・2 を書いて止まります。

#### 呼び方

`screen` の歩みは、本物のエージェントと同じ道で呼びます。gasho-daemon は、画面の道具を渡すセッションに、Gasho の MCP のサーバー（`gasho-daemon mcp --tools …,screen`）を、セッションを見分ける鍵と control socket を環境変数（`GASHO_SCREEN_KEY`・`GASHO_SCREEN_SOCKET`）に入れて渡します（`daemon/src/session_args.rs`）。モックは、それを渡された所から読みます（`daemon/src/mock_agents/screen.rs`）。

`html` の歩みも、同じ道で `html_show` を呼びます（`--tools …,html`）。写しも札も、開いたときの画面も、本物のセッションと同じに gasho-daemon が作ります。使うには、working server に Chrome 152 以上が要ります（[docs/reply-html.md](reply-html.md)）。道具は、Beta 機能 `reply-html`（4rtofl/Gasho.Epic#1787）を On にしたアプリから起動したセッションにだけ渡ります。

| エージェント | 読む所 | 呼び出しの見せ方 |
|---|---|---|
| Claude Code | `--mcp-config` の `gasho` | `mcp__gasho__screen_*` の `tool_use` と、答えの中身（画像は `source` の付いた `image`、文は `text`）の `tool_result`。断られたら `is_error` にし、`PostToolUseFailure` の hook を走らせる |
| Codex | `thread/start`・`thread/resume`・`thread/fork` の `config` の `mcp_servers.gasho` | `mcpToolCall`（server `gasho`）。`result.content` は答えの中身のまま。断られたら `status` を `failed` にする（本物の Codex が `isError` の答えをどう見せるかは確かめていない） |
| Antigravity | `session/new`・`session/load`・`session/resume` の `mcpServers` の `gasho` | `call_mcp_tool` の `tool_call`（`rawInput` に `ServerName: "gasho"`・`ToolName`・`Arguments`。gasho-daemon は `mcp__gasho__screen_*` と読む）。本物の agy と同じく、呼ぶたびに `session/request_permission` を出し、gasho-daemon がそれを聞かずに許す（`daemon/src/antigravity.rs` の `gasho_tool_allowed`） |

呼び出しそのものは、`gasho-daemon mcp` が呼ぶのと同じ関数（`daemon/src/senju/tools.rs` の `call_daemon`）で、control socket の `screen.call` に送ります。そこから先（`decide`、人への問い、Gasho サーバーへの `screen.request`、操作の記録）は、本物のときと同じです。モックだけの近道は 1 つで、`gasho-daemon mcp` を子のプロセスとして起動せず、その標準入出力（MCP の `tools/call`）を通らないことです。MCP のサーバーの処理は `daemon/src/mcp.rs` の試験で確かめているので、モックでは、モックの中から同じ関数を呼びます。

呼び出しは、人の答えを待つあいだ、答えが返りません（最大で約 1 分。`ANSWER_WAIT`）。そのあいだ、セッションは動いているままです。

#### 仮の Senju

モックを有効にした gasho-daemon は、Gasho サーバーがこの機械にある（`127.0.0.1`・`localhost`・`[::1]`）ときだけ、自分のプロセスの中で、仮の Senju を 3 つ動かします（`daemon/src/mock_agents/senju.rs`）。どれも、本物の gasho-senju と同じ口で Gasho サーバーにつなぎます（Gasho.Hub の `docs/senju.md`）。そのため、端末の一覧、端末の設定（`senju.policy.set`）、Gasho サーバーの許可の記録と確かめは、本物のときと同じに動きます。

| 名前 | 動いている机 | 状態 |
|---|---|---|
| モックの Senju（つながっている） | X11 | 使える。画面は 1 つ（`main`、1280 × 800） |
| モックの Senju（止まっている） | macOS | 止めるスイッチが入っている（`stopped`） |
| モックの Senju（人の操作が要る） | Windows | 人の操作を待っている（`needsHuman`：「ロック画面が出ています。…」） |

- 状態は変わりません。端末の設定は、人が Gasho で変えたものです（既定は「毎回聞く」）
- 「つながっている」は、自分の作り物の画面（窓、入力欄、「送る」のボタン、ポインター）を撮って返します。押すとポインターが動き、ボタンの上なら押した色になります。打つと入力欄に打った長さの帯が出ます。操作のあとは、`screenshot` が `false` でなければ、撮り直した画面を付けます。本物の画面には何もしません
- 画面の外の座標や、`main` でない画面には、理由を付けて断ります
- Gasho サーバーが Senju を受けないとき（close 4003：Beta が Off）は、3 秒おきにつなぎ直します。本物の gasho-senju よりずっと短い間です。設定でチャネルを Beta にしたら、すぐ一覧に出るようにするためです
- 外された（close 4001）ら、登録し直します

#### 登録

本物の Senju は、人が Gasho で出した登録のコードで登録しますが、仮の Senju は、Gasho サーバーの CLI の `gasho-hub pair` でコードを出し、`POST /api/pair`（`kind: "senju"`）で登録します。登録した端末の id と token は、モックのフォルダーの `senju.json` に置き、次の起動からはそれでつなぎます。

- `gasho-hub` は、`GASHO_MOCK_SENJU_HUB` があればそれ、無ければ gasho-daemon の実行ファイルのフォルダーの隣の `hub/gasho-hub` です
- `gasho-hub pair` は、Gasho サーバーと同じ hub.db（`GASHO_DB`）を読みます。Gasho サーバーに `GASHO_DB` を渡しているときは、gasho-daemon にも同じ値を渡します
- コードは、`gasho-hub pair` の出力の `registration code: <コード>` の行から読みます（Gasho.Hub の `go/internal/app/pair.go`）。この出力の形にも寄りかかっています
- `gasho-hub` が見つからないとき、`pair` や登録が失敗したときは、ログに 1 行書き（`mock senju: …`）、仮の Senju なしで続けます。理由はモックのフォルダーの `senju-missing.txt` に書き、モックのエージェントが画面のシナリオで言います

### オーケストレーション

オーケストレーションのシナリオ（`/mock:orchestrate-read`・`/mock:orchestrate-worktree`・`/mock:orchestrate-ask`・`/mock:orchestrate-mixed`・`/mock:orchestrate-limit`・`/mock:orchestrate-near`・`/mock:orchestrate-stop`・`/mock:orchestrate-trust`）は、1 つのセッション（司令塔）が、ほかのエージェントとモデルに作業を並列で任せる動き（4rtofl/Gasho.Epic#1735）を、触って確かめるためのものです（4rtofl/Gasho.Daemon#501）。道具は本当に呼ぶので、gasho-daemon は、任せた数だけモックのセッションを起動します。セッションの一覧、司令塔とのつながり（`launchedBy`）、任された子の印（`subtask`）、確認のカード、worktree は、本物のときと同じに出ます。

#### 確かめる手順

1. 新しいセッション（Claude Code・Codex・Antigravity のどれか）を、オーケストレーションを On にして起動する（起動したあとに、入力から On にしてもよい）
2. 入力欄の「/」から、次のどれかを選んで送る

| 送る文 | 見えるもの |
|---|---|
| `/mock:orchestrate-read` | 同じフォルダーで動くセッションが 3 つ増える（「構成を調べる」「README を読む」「試験を調べる」）。3 つが終わると、司令塔が、それぞれのエージェント・モデル・返答を 1 行ずつ並べて答える。worktree は増えない |
| `/mock:orchestrate-worktree` | worktree が 2 つ増え（ブランチは `add-icon-<6 文字>` と `add-banner-<6 文字>`）、その中で動くセッションが 1 つずつ増える。どちらも画像を 1 つ書くので、司令塔の答えに、ブランチと「コミットしていない変更 1 件」が付く |
| `/mock:orchestrate-ask` | セッションが 2 つ増える。「許可の要る作業」が確認のカードを出して止まり、司令塔は「確認待ち」と答えてターンを終える。「許可の要る作業」を開いて許可すると、続きを書いて終わる |
| `/mock:orchestrate-mixed` | セッションが 4 つ増える。「図をかく」は 12 秒ほど作業中で、そのあと完了になる（`GASHO_MOCK_AGENTS_DELAY_MS` を大きくすると、長く作業中のまま）。「許可の要る作業」は確認待ち、「構成を調べる」は完了、「上限で止まる作業」は利用枠の上限で止まって失敗になる（モデルを指定して任せるので、次の候補には替わらない） |
| `/mock:orchestrate-limit` | 「上限で止まる作業」のセッションが 1 つ増え、利用枠の上限で止まる。続けて、次の候補のセッションが同じ名前で増え、最後まで進む。司令塔の答えに、どのモデルから、どの利用枠のために替えたかが付く。止まったセッションも一覧に残る |

- gasho-daemon を起動したばかりで、どのエージェントのセッションもまだ動かしていなくても、そのまま送れます。使えるモデルの一覧のうち、まだ読んでいないものは、道具が呼ばれたときに gasho-daemon が読みます
- `/mock:orchestrate-worktree` は、コミットのある git のリポジトリのフォルダーで起動したセッションで送ります。リポジトリでないと、2 つとも起動せず、司令塔がその理由を答えます
- `/mock:orchestrate-mixed` の 4 つは、使えるエージェントに、Claude Code・Codex・Antigravity・Qwen Code の順で 1 つずつ割り当てます（足りなければ、はじめに戻ります）。4 種とも使えれば「上限で止まる作業」は Antigravity です
- `/mock:orchestrate-mixed` の「上限で止まる作業」は、使い切った印を 5 分残します（下の「利用枠の上限」）。印のあるあいだにもう一度送ると、同じ利用枠では起動せず、ほかの利用枠では止まらずに終わるので、失敗は見えません。司令塔のモデルが同じ利用枠なら、引き継ぎの確認も出ます（下の「司令塔の引き継ぎ」）
- オーケストレーションを On にしていないセッションに同じ文を送ると、「このセッションには、オーケストレーションの道具がありません。…」と書いて止まり、セッションは増えません
- 増えたセッションと worktree は残ります。要らなくなったら、本物のときと同じに、画面から消します

#### 利用枠の上限

利用枠のために候補を替える動き（4rtofl/Gasho.Epic#1737）を確かめるシナリオです（4rtofl/Gasho.Daemon#511）。`limit` の歩みは、モックのフォルダーの `limit.json` に、どの利用枠を何 % 使ったかの印を置きます。

- 印は 5 分で消えます（リセットの時刻も 5 分後と言います）。印は 1 つだけで、新しいものが前のものに替わります
- 印のある利用枠は、使用量（Claude Code の `get_usage`、Codex の `account/rateLimits/read`、agy の `usage --json`）にも、その % とリセットの時刻で出ます。Claude Code は、Opus の週・Sonnet の週・5 時間（ほかのモデル）のうち、いま動いているモデルのもの、Codex と Antigravity は 5 時間のものです。Qwen Code は使用量を持たないので、どこにも出ません
- 使い切った印があるあいだ、ほかの利用枠のモデルは `limit` の歩みで止まらず、最後まで進みます。引き継いだセッションが、同じ文を受け取っても終われるようにするためです

確かめる手順は、次のとおりです。

1. 途中で上限に達する：オーケストレーションを On にして起動したセッションで、`/mock:orchestrate-limit` を送る。役割「実装」のはじめの候補が止まり、次の候補が続きをする
2. 前もって飛ばす：1 の 5 分以内に、もう一度 `/mock:orchestrate-limit` を送る。はじめの候補は飛ばされ、次の候補だけが起動する
3. 残りわずか：役割「実装」のはじめの候補のモデルでセッションを起動し、`/mock:limit-near` を送る。gasho-daemon が残枠を読み直したあと（長くて 5 分。画面で使用量を開いて読み直しても同じ）に、別のセッションで `/mock:orchestrate-limit` を送ると、そのモデルが飛ばされる

#### 未信頼のフォルダーの確認

利用者がまだ信頼していないフォルダーに、Claude Code の子を任せたときの確認（4rtofl/Gasho.Epic#2185）を確かめるシナリオです。`orchestration_delegate` の `folder` に `{untrusted}/<名前>` と書くと、モックのフォルダーの `untrusted/<名前>` を作って渡します。Claude Code のモックは、その中で起動するたびに、本物と同じ形で、信頼するかを尋ねます（再開のときは尋ねません）。答えは覚えないので、何度でも確かめられます。

1. オーケストレーションを On にして起動した Claude Code のセッションで、`/mock:orchestrate-trust` を送る。「このフォルダーを調べる」のセッションが 1 つ増え、司令塔に信頼の確認が 2 つ出る（`website` と `tools`。注意書きは「⚠ This folder pre-approves 2 tool permissions …」）
2. 片方で「信頼して始める」を選ぶ。その確認だけが消え、「Web サイトを調べる」か「道具を調べる」のセッションが増えて、最後まで進む
3. もう片方で「信頼しない」を選ぶ。確認が消え、セッションは増えない
4. 取り消し：もう一度送り、確認が出ているあいだに司令塔のセッションを終わらせる。確認が消え、セッションは増えない

確認のカードを出せる画面がつながっていないとき（Gasho サーバーが `app.features` を送らないときも）は、確認は出ず、司令塔が 2 つの失敗の理由を答えます。

#### 司令塔の引き継ぎ

司令塔の利用枠が残りわずかになるか上限に達したときに、確認してから、作業を新しい司令塔に引き継ぐ動き（4rtofl/Gasho.Epic#1737）を確かめるシナリオです（4rtofl/Gasho.Daemon#512）。

1. 上限で止まる：オーケストレーションを On にして起動したセッションで、`/mock:orchestrate-stop` を送る。「README を読む」のセッションが 1 つ増え、司令塔が上限で止まり、引き継ぎの確認（どの枠か、リセットの時刻、引き継ぎ先の候補）が出る
2. 引き継ぐ：候補を選ぶ。同じフォルダーに、「<前の名前> の引き継ぎ」のセッションが、選んだモデルで起動する。そのはじめの文に、当初の目的・工程・サブタスク・直近のやりとりが入り、「README を読む」のセッションはその下に移る。返事に、その結果が付く。前のセッションは、止まったまま残る
3. 残りわずか：別のセッションで、`/mock:orchestrate-near` を送る。ターンが終わると、「残りわずか」の確認が出る。「切り替えない」を選ぶと、確認が消え、同じセッションで何を送っても、その枠がリセットされるまで出ない

- 確認は、印の消える 5 分後に消えます。1 と 3 は、前の印が消えてから試します（1 は、ほかのモデルが使い切った印があるあいだは止まりません）
- 3 は、その機械で使用量を 5 分以内に読んでいると、ターンの終わりには出ません（gasho-daemon が覚えている値を使うため）。5 分おいて、もう一度文を送ると出ます
- 引き継ぎ先の候補は、使えるエージェントとモデルのうち、印の付いていない利用枠のものです

#### 任せ方

- `orchestration` の歩みは、`screen` の歩みと同じ道（上の「呼び方」）で、control socket の `orchestration.call` に送ります。道具があるかどうかも、同じ所（`gasho-daemon mcp --tools …,orchestration`）から読みます。見せ方も同じです
- シナリオのファイルには、その機械で使えるエージェントも、起動したセッションの ID も書けません。モックが、前の道具の答えから入れます（`daemon/src/mock_agents/orchestration.rs`）。`role` も `agent` も無いサブタスクは、一覧にあるエージェントに順に割り当て、それぞれの最初のモデルで動かします。3 種のエージェントが使えれば、1 つずつになります。`sessions` の無い `orchestration_collect` は、そのターンで任せたものだけを待ちます
- 任されたセッションの返し方は、渡した指示文の言葉で決まります（上の「選び方」）。「許可」なら許可を求め、「画像」なら画像を書き、ほかは「ふつう」です
- 任されたセッションの権限は、本物のときと同じ決め方で、司令塔より広くなりません（README の「ほかのエージェントとモデルに任せる道具」）。モックはどのモードでも同じ筋書きで動くので、読み取り専用のサンドボックスや確認のしかたの違いは、モックでは確かめられません

## ハードウェアモニタ

モックを有効にしているあいだ、ハードウェアモニタ（[monitor.md](monitor.md)）の値は、このマシンのものではなく、作った値になります（`daemon/src/mock_agents/monitor.rs`）。ハードウェアの無いところでも、画面を確かめられます。

- どのマシンでも同じ値で、読むたびに上がり下がりする。間隔や始め方・止め方は、本物と同じ
- GPU は 2 つ。1 つは使用率とメモリが出て、もう 1 つは、Intel の内蔵の GPU のように、動作クロックと、使用率を読めない理由（`permission`）だけが出る
- `nvidia-smi` は起こさない

## アカウントとログイン

モックは、本物と同じ口でアカウントのログインに答えます（4rtofl/Gasho.Daemon#232、`daemon/src/mock_agents/login.rs`）。gasho-daemon のアカウントの処理（`daemon/src/accounts.rs`、`docs/accounts.md`）は、本物のときと同じに動くので、アカウントの「＋」から Claude Code・Codex・Antigravity・API 接続を足し、「…」から既定にする・ログアウトするまでを触れます。Antigravity のアカウントと API 接続を画面から足せるのは、Beta 機能 `unified-accounts` が有効なときです（gasho-daemon の側で分けています。モックは分けません）。

| エージェント | ログイン | 状態・ログアウト |
|---|---|---|
| Claude Code | `claude auth login`：URL を出し、`Paste code here if prompted >` でコードを待つ。6 文字より短いコードには `Invalid code` と書いて聞き直す（ログインは続く）。6 文字以上なら何でも通り、`Login successful.` で終える | `auth status --json`（ログインしていなければ `loggedIn: false` で 1 を返す）・`auth logout` |
| Codex | app-server（stdio）の `account/login/start`（`chatgptDeviceCode`）：ページの URL とデバイスコード（`MOCK-…`）を返し、少しして（`GASHO_MOCK_AGENTS_DELAY_MS` の 40 倍。既定で 6 秒）、コードが入れられたことにして `account/login/completed` を送る。`account/login/cancel` で止める | `account/read`・`account/rateLimits/read`・`login status`・`logout` |
| Antigravity | `agy login --no-browser`：URL を出し、`Paste the authorization code …` でコードを 1 回だけ待つ。6 文字より短いコードには `Error: token exchange failed …` と書いて、1 で終える（本物の agy と同じく、聞き直さない。gasho-daemon は「ログインできませんでした。もう一度ログインを始めてください。」を出す） | `login --status`（`Signed in as <メールアドレス> (Google OAuth).`）・`logout` |

- ログインで開くページは `https://example.com/gasho-mock-login?agent=<claude|codex|agy>` です。本物のログインのページではありません。コードは、ページに関わらず、6 文字以上の文なら何でも通ります
- 足したアカウントは、エージェントごとに足した順の番号で、`claude-1@example.com`・`codex-1@example.com`・`agy-1@example.com` のメールアドレスになります。プランは、Claude Code が `pro`・`team`・`max`、Codex が `pro`・`team`・`plus` の順に回ります。Antigravity は、本物と同じくプランを言いません
- `home` は、いつも `mock@example.com`（Claude Code は `max`、Codex は `plus`）でログインしています。`home` をログアウトすると、gasho-daemon を起動し直すまで、ログインしていない状態になります
- モックの Claude Code は、モデルの一覧（`claude -p` の `initialize`）に、本物の `/model` と同じ 5 つ（`default`・`opus`・`fable`・`sonnet`・`haiku`）を答えます。どのアカウントでも同じです
- 使用量（Claude Code の `get_usage`、Codex の `account/rateLimits/read`、agy の `usage --json`）は、アカウントの番号から作った、アカウントごとの値です（`home` は今までと同じ 12%・40%）
  - agy の `usage --json` は、本物と同じ形で、2 つのグループ（`Gemini Models`・`Claude and GPT models`）の 5 時間と週の枠を答えます。モックのモデル（`Gemini 4 (mock)`）は `Gemini Models` にあり、その枠がアカウントの値です。`Claude and GPT models` の枠は、使っていない（0%）・リセット時刻なしです。ログインしていないアカウントには、本物と同じく、エラーを出して 1 で終えます
  - 画面が agy の使用量を見せるのは、Beta 機能 `antigravity-usage` が有効なときです。オーケストレーションの道具で任せるときは、それに関わらず読みます
- アカウントは、gasho-daemon が渡すフォルダー（Claude Code の `CLAUDE_CONFIG_DIR`、Codex の `CODEX_HOME`、agy の `HOME`）で分けます。ログインは、本物の CLI と同じ所のファイル（`.credentials.json`・`auth.json`・`.gemini/antigravity-cli/antigravity-oauth-token`）に、作り物のメールアドレスとプランを書きます。トークンは書きません
- そのフォルダーがモックのフォルダー（`mock-agents/`）の外なら、`home` とみなし、読みも書きもしません。本物の `~/.claude`・`~/.codex`・`~/.gemini` に触れないためです
- モックを有効にすると、gasho-daemon は、アカウントの一覧（`accounts.json`・`accounts/`）を、本物のものと分けて `mock-agents/` に置きます。Codex と Antigravity の `home` も、`mock-agents/codex/` と `mock-agents/agy-home/` にします。アカウントのフォルダーは `home` の中へのリンクを持つので、どれもモックのフォルダーの中を指します。モックを有効にしていないときは、どれも変わりません
- アカウントの切り替え（Beta 機能 `session-account-switch`。`docs/accounts.md` の「セッションのアカウントの切り替え」）も、本物と同じに動きます。切り替えは、休止の前と同じ許可のモードで起こすために、そのモードを画面から読みます。モックの Claude Code は、本物（2.1.327）と同じ形で、起動したときの `--permission-mode` のモードを入力欄の下に出します。`--permission-mode` が無いとき（Gasho から起動したとき）は `⏸ manual mode on · ? for shortcuts`、`auto` なら `⏵⏵ auto mode on (shift+tab to cycle)` です。次のように確かめます
  1. Beta 機能の画面で「セッションのアカウントの切り替え」を On にし、アカウントの「＋」から Claude Code のアカウントを 1 つ足す
  2. Claude Code のモックのセッションを起動し、何か 1 つ送る（`/mock:plain` など）。まだ会話が無いセッションは断られる
  3. 待ち状態になったら、入力欄の「＋」→「アカウントを切り替え」で、足したアカウントを選んで切り替える。同じ会話が、同じセッションとして続き、セッションのアカウントが新しいものになる
  4. ターンの最中に断られることは、`/mock:ask`（許可）を送り、権限の確認を待っているあいだに「＋」を開いて確かめる。「アカウントを切り替え」が薄くなり、「ターンの最中は、アカウントを切り替えられません。…」が出る。`/mock:long` は、`GASHO_MOCK_AGENTS_DELAY_MS` が短いとすぐ書き終わるので、その最中に「＋」を開くのは難しい
- 会話は、どのアカウントでも、モックの同じ所（`claude/`・`codex/mock-threads/`・`agy/sessions/`）に書きます。本物でも、アカウントのフォルダーは `home` の会話へのリンクを持つので、同じに見えます。Codex の app-server は、アカウントごとに、そのアカウントのフォルダーの socket で動きます

## 作り

モックは gasho-daemon 自身の隠しサブコマンド `gasho-daemon mock-agent claude|codex|agy|qwen …` です。gasho-daemon は、state のフォルダーの `mock-agents/bin/` に、これを呼ぶ `claude`・`codex`・`agy`・`qwen` を書き、本物の代わりに起動します。`qwen` は Antigravity のモック（`agy.rs`）が Qwen Code の設定の項目（「思考なし」のある `reasoning_effort`）で答えるもので、会話は `qwen/` に置きます。Beta 機能「Qwen Code」が On のときだけ使われます。見本の会話はありません。

それぞれのモックは、gasho-daemon が本物の CLI から読むものと同じ口で答えます。そのため、gasho-daemon のエージェントごとの処理（端末の画面の読み取り、フック、app-server、ACP）は、本物のときと同じに動きます。例外は、古いページの読み込みを失敗させる 1 か所だけです（上の「古いページの失敗」）。

| エージェント | モックが答える口 |
|---|---|
| Claude Code | セッションの端末に、本物と同じ形の画面（バナー、入力の箱、その下の許可のモード、許可のダイアログ）を描く。`sessions/<pid>.json` と会話の記録（`projects/<フォルダー>/<id>.jsonl`）を書く。設定のフック（`hooks relay`）と `--settings` のステータス行を、本物と同じに走らせる。`--version`・`auth status`・`auth login`・`auth logout`・`agents --json`・`-p` にも答える |
| Codex | `--version`・`login status`・`logout`、stdio の `app-server`（アカウントの読み取りとログイン）、`app-server daemon start`・`stop`。daemon start は、Unix socket の上の WebSocket で JSON-RPC を話す app-server を、切り離して起動する。本物と同じく、gasho-daemon が終わっても動き続ける |
| Antigravity | `--version`・`models`・`login --no-browser`・`login --status`・`logout`、`acp`（ACP を標準入出力で話す）。`session/load` で、過去の会話を流し直す |

### 書く場所

モックが書くのは、state のフォルダーの `mock-agents/` の下（モックで足したアカウントのフォルダーと、自動処理も、ここにある）と、本文の画像のシナリオの PNG（セッションのフォルダーの `gasho-mock/mock-image.png`）、返答の HTML のシナリオの HTML（同じく `gasho-mock-html/`）だけです。`/mock:html-lost` は、gasho-daemon が作ったその札の写し（state のフォルダーの `html/tickets/<札>/`）を消します。本物の `~/.claude`・`~/.codex`・`~/.gemini` は読みも書きもしません。

| 場所 | 中身 |
|---|---|
| `mock-agents/bin/` | モックを起動する `claude`・`codex`・`agy`。起動のたびに書き直す |
| `mock-agents/files/` | 送る見本のファイル（`send_file`） |
| `mock-agents/untrusted/` | 信頼していないことにするフォルダー（`/mock:orchestrate-trust` が任せるときに作る） |
| `mock-agents/claude/` | Claude Code のフォルダーの代わり（gasho-daemon の `GASHO_CLAUDE_DIR` もここを向く）。gasho-daemon の hook を入れた `settings.json` と、シナリオのコマンドのファイル（`commands/mock/`。起動のたびに書き直す）も置く |
| `mock-agents/codex/` | Codex の会話（`mock-threads/`）と app-server の socket |
| `mock-agents/agy/` | Antigravity の会話（`sessions/`） |
| `mock-agents/agy-hooks.json` | agy の hook のファイルの代わり |
| `mock-agents/agy-home/` | Antigravity の `home`（agy の `HOME` の代わり）。`.gemini/antigravity-cli/` を起動のたびに作る |
| `mock-agents/accounts.json`・`mock-agents/accounts/` | モックで足したアカウント（`docs/accounts.md` の `accounts.json`・`accounts/` と同じ形）。本物のものとは分ける |
| `mock-agents/logins.json` | 足したアカウントに付けた番号（エージェントごと） |
| `mock-agents/automations.json`・`automation-runs.json`・`automation-events.json` | 自動処理（Reaction）と、その記録・見た出来事（state のフォルダーのものと同じ形。`daemon/src/automations.rs`）。本物のものとは分け、モックを有効にしているあいだは、本物の自動処理は読まず、動かさない。見本の Reaction とその記録（ID が `mock-`）は、起動のたびに置き直す |
| `mock-agents/reactions/<ID>/` | Reaction の会話のセッションのフォルダー。Reaction を消すと消す |
| `mock-agents/logged-out/` | ログアウトした `home`。起動のたびに消す |
| `mock-agents/senju.json` | 仮の Senju の登録（名前・端末の id・token） |
| `mock-agents/senju-missing.txt` | 仮の Senju が無い理由。仮の Senju がつながると消す |
| `mock-agents/older-page-errors/<セッションの ID>` | `older_page_error` の歩みの印（古いページの読み込みの失敗の文）。gasho-daemon が、その読み込みで消す |

Codex の socket のパスが Unix socket の長さ（108 バイト）を超えるときは、`$XDG_RUNTIME_DIR/gasho-mock-codex-<ハッシュ>/` に置きます。

### できないこと

- AI に頼む操作（モデルの切り替えのピッカー、`/compact` など、Claude Code のスラッシュコマンド）は、モックでは何もしません。「/」のコマンドで動くのは、シナリオ（`/mock:<id>`）と、`/rename`・`/exit` だけです
- ログインのページは無く、コードは確かめません（6 文字以上なら通る）。Codex のデバイスコードは、入れなくても、少しすると通ります
- Claude Code の会話の中の使用量（ステータス行の上限）は、アカウントに関わらず同じ値です。アカウントごとに分かれるのは、アカウントの一覧で読む使用量だけです
