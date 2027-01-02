<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# アカウントの認証情報の守り方

gasho-daemon は、working server に Claude Code と Codex のアカウントを複数保存し、その中から既定を選べます（4rtofl/Gasho.Daemon#132、`daemon/src/accounts.rs`）。Antigravity のアカウントも同じように保存します（4rtofl/Gasho.Daemon#231）。Claude Code のアカウントには、API 接続（`daemon/src/accounts/api.rs`）も保存できます。ここには、working server の中で、どのファイルに何があり、誰が読めて、Gasho が何を外に出さないかを書きます（4rtofl/Gasho.Epic#497）。

## 決まり

- 認証情報（トークン）は、各エージェントの CLI が書き、CLI だけが読む。gasho-daemon は認証情報のファイルを読まない・写さない・送らない（ログインし直したアカウントでは、中身を読まずにファイルごと移す。下の「同じアカウントへのログインし直し」）。読むコードを足しても落ちる試験は無いので、レビューで見る
- アカウントの状態は CLI に聞く（`claude auth status --json`、Codex の app-server の `account/read`、`agy login --status`）。Claude Code のプランは、そのアカウントの `.claude.json`（`home` は `~/.claude.json`）の `oauthAccount.planDisplayName`（表示名）も読む。`claude auth status` は Ultra のプランも `max` と言うため。`pro` かどうかは `claude auth status` の答えだけで決める（4rtofl/Gasho.Epic#1122）。Gasho サーバーに送るのは、アカウントの id・メールアドレス・プラン・ログインしているか・既定か、だけ。agy はプランを言わないので、Antigravity のアカウントにはプランが無い
- 置き場所は CLI に任せる。Gasho が暗号化したり、keyring に移したりはしない（CLI の読む場所が変わり、CLI のログインと食い違うため）

## ファイル

| ファイル | 中身 | モード |
|---|---|---|
| `~/.config/gasho/`（state のフォルダー。`GASHO_DAEMON_CONFIG` の置かれたフォルダー） | 下のものと、daemon のほかの状態 | 0700 |
| `daemon.json` | Gasho サーバーへの登録（マシンのトークン） | 0600 |
| `accounts.json` | アカウントの id の一覧と既定、Claude Code のアカウントの CVP の判定（`claude.cvp`：CVP が有効と最後に判定したアカウントの id。下の「CVP の判定」）、どのアカウントのログインかの ID（`identities`）とフォルダーの別名（`names`）（下の「同じアカウントへのログインし直し」）、1 つにまとめて消えた行の id と、残した行・そのときの ID（`claude.merged`。下の「同じアカウントの行を 1 つにまとめる」）、`accounts.json` を読めなかったときにあったフォルダーとキーの id（`spared`。下の「起動のときの片付け」）。認証情報は入らない | 0600 |
| `accounts/`・`accounts/<claude\|codex\|antigravity>/` | アカウントごとのフォルダーを入れる | 0700 |
| `accounts/claude/<id>/` | そのアカウントの `CLAUDE_CONFIG_DIR`。自分のものは `.credentials.json`（Claude Code のログイン。Linux では平文、macOS では Keychain の、`CLAUDE_CONFIG_DIR` ごとの項目）と `.claude.json`（下の「初めての起動の答え」）。ほかは `~/.claude` へのリンク | 0700 |
| `accounts/claude/<id>/`（API 接続） | その API 接続の `CLAUDE_CONFIG_DIR`。自分のものは `.claude.json`（初回の設定を済ませたしるしと、下の「初めての起動の答え」）。`.credentials.json` は無く、`~/.claude` のものもリンクしない。ほかは `~/.claude` へのリンク | 0700 |
| `accounts/api-keys/<id>` | API 接続の API キー（平文、1 行）。`accounts.json` には、名前・URL・モデル名・コンテキストのトークン数を入れ、キーは入れない | 0600（フォルダーは 0700） |
| `accounts/merged/<消えた行の id>/` | 1 つにまとめて消えた行のフォルダーにあり、残す側に置けなかったもの（`.claude.json`、名前のぶつかったものなど。下の「同じアカウントの行を 1 つにまとめる」）。gasho-daemon は消さない | フォルダーは 0700、ファイルは元のまま |
| `accounts/api-conversations.json` | API 接続で動いた会話の id と、その API 接続の id。Gasho から消したあとに開き直した会話を、既定のアカウントへ送らないため | 0600 |
| `terminals/<名前>.json` | セッションの端末の設定。API 接続のセッションでは、環境の `ANTHROPIC_AUTH_TOKEN` にキーが入る。セッションが終わると消える | 0600（フォルダーは 0700） |
| `acp-relays/<antigravity\|qwen\|codex>/<名前>.json`・`.sock`・`.kept`・`.log` | ACP のエージェントを動かす中継（`docs/acp-relay.md`）の設定（エージェントのコマンドと環境。アカウントの `HOME`・`CODEX_HOME` が入る。認証情報は入らない）・ソケット・gasho-daemon が離れていたあいだの出力・ログ。中継が終わると消える | 0600（フォルダーは 0700） |
| `codex-app-servers.json` | gasho-daemon が起動した Codex の app-server の、アカウントの id・ソケット・見分けるしるし（systemd の scope の名前。scope が無い機械では、ソケットのファイルの inode と作った時刻）。app-server は gasho-daemon の更新や再起動のあとも動き続け、次の gasho-daemon が、使われなくなったものとログアウトしたアカウントのものをこれで見分けて止める。別に起動し直されたものは止めない。認証情報は入らない | 0600 |
| `accounts/codex/<id>/` | そのアカウントの `CODEX_HOME`。自分のものは `auth.json`（Codex のログイン、平文）と app-server のソケット。ほかは `~/.codex` へのリンク | 0700 |
| `accounts/antigravity/<id>/` | そのアカウントの agy の `HOME`（下の「Antigravity のアカウント」）。自分のものは `.gemini/antigravity-cli/antigravity-oauth-token`（agy のログイン、平文）と `.gemini/antigravity-cli/cache/`。ほかは、各段で home へのリンク | 0700 |
| `model-catalog/` | Claude Code に、アカウントの選べるモデルを聞くときの作業フォルダー（下の「アカウントの選べるモデル」）。空のまま | 0700 |
| `~/.claude`・`~/.codex`・`~/.gemini` | アカウント `home`（Gasho より前からのログイン）。CLI が作り、モードも CLI に任せる | CLI のまま |

- gasho-daemon は、このモードでフォルダーとファイルを作る。起動のたびに、state のフォルダー・`accounts.json`・`accounts/` の下のフォルダー（リンクの先はたどらない）・API 接続のキーのファイルのモードを確かめ、広すぎれば狭めてログに出す（`daemon/src/accounts/guard.rs`）
- 狭められないとき（ほかの利用者のフォルダーなど）は、ログに出し、`gasho-daemon doctor` の「アカウントの保護」に、そのファイルと直すコマンドを出す

## 起動のときの片付け（4rtofl/Gasho.Epic#2265）

gasho-daemon は、起動のたびに、`accounts.json` に無いアカウントのフォルダーと API 接続のキーを消します。ログインや保存の途中で止まったときの余りです。

- `accounts.json` が無いときは、アカウントが無いものとして片付ける
- `accounts.json` が壊れているか読めないときは、どれが余りか分からないので消さない。home のアカウントだけで動き、そのときにあったフォルダーとキーの id を、エージェントごとの `spared` に入れる。`spared` は、次に一覧が保存されるときに `accounts.json` に入り、そのあとの起動でも、その id のものは消さない
- 一覧は元に戻さない。残したフォルダーとキーは、画面のアカウントには出ない
- `accounts.json` は、一時ファイルに書き終わってから置き換える。書けなかったときは、前のものが残る

## 初めての起動の答え（4rtofl/Gasho.Epic#1325）

Claude Code は、`.claude.json` に初めての起動の答えが無いと、テーマや Claude in Chrome の画面を出して待ちます。アカウントのフォルダーの `.claude.json` は home のものと別なので、そのままでは、足したアカウントのセッションが起動できません。

- gasho-daemon は、home の `~/.claude.json` から、決めた名前の答え（`daemon/src/accounts.rs` の `CLAUDE_FIRST_START`。初めての起動を済ませたしるし、Claude in Chrome を使うか、見た案内、Claude Code の入れ方と自動更新）だけを写す。`oauthAccount`・`userID`・`projects`・キャッシュなど、ほかの項目は写さない
- 写すのは、ログインで足したアカウントを保存するとき、API 接続を足すとき、home でないアカウントでセッションを起動する前（起動・起動し直し・fork）。フォルダーにすでにある値は変えず、home に無い答えは足さない。足すものが無ければ書かない
- どちらかの `.claude.json` を読めないときは、ログに出し、そのまま起動する。home の `~/.claude.json` には書かない

## 記憶の場所（4rtofl/Gasho.Epic#1744）

Claude Code は、記憶の場所を `<CLAUDE_CONFIG_DIR>/projects/<プロジェクト>/memory` と案内します。home でないアカウントでは、これが `~/.claude` へのリンクを通る道になり、書くたびに、auto mode でも許可の確認が出ます。gasho-daemon は、home でないアカウントのセッションに、`--settings` の `autoMemoryDirectory` で、実体の道 `~/.claude/projects/<プロジェクト>/memory` を渡します（`daemon/src/accounts/memory.rs`。起動・起動し直し・fork で同じ）。

`<プロジェクト>` は、Claude Code が home で選ぶ名前と同じでないと、今までの記憶が見えなくなります。決まりは公式の説明に無いので、Claude Code 2.1.358 で確かめたものを写しています。

- 名前は、もとになる実体の道の、ASCII の英数字以外を `-` に替えたもの（UTF-16 の 1 単位ごとに 1 つ）。200 字を超えると、200 字で切られてハッシュが付く
- もとになる道は、リポジトリの中では、リポジトリの根。ワークツリーでは、元のリポジトリの根（元が bare なら、そのフォルダー）。submodule では、submodule のフォルダー。submodule から作ったワークツリーでは、git のフォルダー（`…/.git/modules/<名前>`）。git でないフォルダーでは、そのフォルダー

次のときは渡さず、Claude Code に任せます（確認は、今までどおり出ます）。

- 名前が 200 字を超える。`.git` がリンクか、git の書いたものと読めない。ワークツリーを、元のリポジトリが今の場所で知らない（手で動かしたものなど）
- 利用者の `settings.json` か、作業フォルダーからリポジトリの根までの `.claude/settings.json`・`.claude/settings.local.json` に、`autoMemoryDirectory` がある（`--settings` の値は、どちらにも勝つ）か、その設定を読めない
- 環境に `CLAUDE_CODE_PROJECT_DIR_NAME`・`CLAUDE_CODE_REMOTE_MEMORY_DIR`・`CLAUDE_COWORK_MEMORY_PATH_OVERRIDE` がある
- 別のエージェントのセッションが任せたサブタスク（4rtofl/Gasho.Daemon#500）で、任せた側が、確認なしで記憶に書ける権限を持たない

決まりが変わっていないかは、フォルダーごとに次を流し、起動時の出力の `memory_paths.auto` を読んで確かめます。`ANTHROPIC_BASE_URL` を誰も待っていない所に向けるので、モデルには届きません（1 行目が出たら止めてよい）。

```sh
ANTHROPIC_BASE_URL=http://127.0.0.1:9 timeout 20 claude -p --no-session-persistence --strict-mcp-config \
  --output-format stream-json --verbose x </dev/null | grep -m1 -o '"memory_paths":{[^}]*}'
```

## 同じアカウントへのログインし直し（4rtofl/Gasho.Epic#1446）

一覧にあるアカウントに「＋」からもう一度ログインしたときは、行を足しません（`daemon/src/accounts/again.rs`）。

- 「＋」から足した行と同じなら、その行のログインを新しいものに替える。id・既定・CVP の判定と、その行で動くセッションのアカウントは変わらない。同じアカウントの行が 2 つ以上あるとき（前の版で増えたもの）は、ログアウトしている行、既定の行、先に足した行の順に 1 つを選んで替える。Claude Code では、そのあと 1 つにまとまる（下の「同じアカウントの行を 1 つにまとめる」）。Codex と Antigravity では、ほかの行に触れず、まとめることもしない
- 足した行には無く、ログイン済みの `home` と同じなら、新しいログインは使わずに片付ける。`home` は利用者自身のログインなので、書き換えない。`home` がログアウトしていれば、行を足す
- 同じかどうかは、次の ID がすべて等しいかで決める。どれかを読めないときは、新しい行として足す
  - Claude Code：`.claude.json` の `oauthAccount` の `accountUuid` と `organizationUuid`
  - Codex：app-server の `account/read` の `userId` と `workspaceRouting.chatgptAccountId`（experimental の欄なので、`experimentalApi` を伝えて読む。0.170.0 で確かめた）。1 人が複数の workspace に、1 つの workspace に複数の人がいるので、両方を比べる。`auth.json` は読まない
  - Antigravity：`agy login --status` のメールアドレス。agy（1.6.2）がログインについて言うのはこれだけ。ログインは Google だけで、1 つのアドレスは 1 つの Google アカウントを指す
- ID は、ログインを保存するときに `accounts.json` の `identities` にも残す。切れたログインでは、Codex と agy が ID を言わないため。Gasho サーバーにもログにも出さない
- 新しいログインは、別のフォルダーで済ませてから、ログインのファイルだけを行のフォルダーへ移す（同じファイルシステムの中の rename。中身は読まない）。途中で失敗しても、行には古いログインか新しいログインのどちらかがある。`.claude.json` は行のものを残し、`oauthAccount` だけを、違うときに新しいものにする
- macOS の Claude Code は、ログインを Keychain の、`CLAUDE_CONFIG_DIR` の文字列から決まる名前の項目に置くので、ファイルを移しても替わらない。そこで、新しいログインのフォルダーを、行のフォルダーへのリンクに替え、次に起動するセッションからは、そのリンクの名前を `CLAUDE_CONFIG_DIR` に渡す（`accounts.json` の `names`）。動いているセッションは、起動したときの名前とログインのまま続く。行をログアウトすると、別名のログインもログアウトし、リンクも消す
- 使わなかったログインには、CLI のログアウトを呼ばない（同じアカウントのほかのログインまで無効になるかを、確かめられていないため）。macOS で `home` と同じアカウントにログインしたときは、使わなかったログインの項目が Keychain に残る

## 同じアカウントの行を 1 つにまとめる（4rtofl/Gasho.Epic#2156）

Claude Code の行が 2 つ以上、同じアカウント（上の `accountUuid` と `organizationUuid` がどちらも同じ）のとき、gasho-daemon は、それを使うセッションごと 1 行にまとめます（行とフォルダーは `daemon/src/accounts/merge.rs`、セッションは `daemon/src/asleep/merge.rs`）。前の版で増えた行と、あとから `home` が同じアカウントでログインした行が対象です。Codex と Antigravity の行、API 接続、ID を読めない行はまとめません。

- 残すのは、`home`、既定の行、先に足した行の順
- 確かめるのは、gasho-daemon の起動が終わったあとと、アカウントを読み直すたび（5 分ごと、ログイン・ログアウト・既定の切り替えのあと）。更新の直後の試用のあいだはしない（前の版に戻ると、まとめたことが分からないため）。ID は毎回 `.claude.json` から読み、`identities` では決めない。残す行が claude.ai にログインしていると `claude auth status --json` で確かめられなければ、何も変えない。`home` が同じ組にいてログアウトしているときは、足した行どうしもまとめない
- 消える行をセッションが使っているあいだは、待つ。一覧には 2 行とも出る。待つあいだに、既定は残す行に移り、消える行を指定した起動・fork・再開・切り替えは、残す行で始まる（`Accounts::kept`）
- 動いているセッションは、まとめるために終わらせない（プロンプトキャッシュが切れるため）。使われずに休止したときに移り、次に使うときに残す行で起きる。休止を切っている機械（`GASHO_HIBERNATE=off`）だけは、60 分使われていないものを 1 回だけ起こし直す。どちらも、休止と同じ条件（ターン・バックグラウンドの作業・予約・答え待ち・打ちかけの文・開いている端末が無い）を満たすまで待つ。残す行で起こせなかったセッションは元の行に戻し、gasho-daemon が次に起動するまで移さない
- 移したセッションを最初に起こすときに、Claude Code がフォルダーを信頼するかを尋ねたら、消える行の `.claude.json` に、そのフォルダー（ワークツリーなら元のリポジトリも）を信頼した記録（`projects` の `hasTrustDialogAccepted`）があるときだけ「はい」と答える（`Daemon::trusted_before`）。信頼の記録はアカウントごとにあり、そのままでは再開できないため。記録が無い・読めないときと、ホームのフォルダーまで信頼する質問には答えず、再開できない理由を出す
- 片付けの順番は、既定を移す、休止中のセッションのアカウントを替えて `managed.json` に書く、使うものが無いことを確かめる、フォルダーの中身を移す、`accounts.json` から行を外して `merged` に書く、残りを移してフォルダーを消す。外す前に止まれば、行が残っているので次の起動で続ける。外したあとに止まれば、次の起動で `merged` を見て、残りを移してから消す
- 使うものは、gasho-daemon のセッションのほかに、そのフォルダーを `CLAUDE_CONFIG_DIR` にして動くプロセスも見る（Linux は `/proc`、macOS は `ps`）
- フォルダーの中身のうち、`~/.claude` の同じ名前へのリンクと、`.credentials.json`（ログイン）は、フォルダーと一緒に消える。ログインの中身は読まない。ほかは残す側へ移し、同じ名前のフォルダーは中を合わせる。上書きはしない。名前のぶつかったものと、`.` で始まるもの（`.claude.json`、CLI のロックなど、残す側の動きを変えうるもの）は、`accounts/merged/<消えた行の id>/` に置く。`.claude.json` には MCP サーバーの環境の値などが入りうるので、人が dotfiles として共有することのある `~/.claude` には置かない。1 つでも移せなければ、行もフォルダーも残し、次の機会にやり直す
- 消えた行の id を画面や設定が指しているときは、残した行と読み替える。残した行の今の ID が、まとめたときと同じと確かめられるときだけで、別の人や組織でログインし直されていれば、保存されていないアカウントとして扱う
- CLI のログアウトは呼ばない（残す行のログインまで無効になるかを、確かめられていないため）。macOS では、消えた行のログインの項目が Keychain に残る
- 消えた行の `.claude.json` にだけある MCP サーバーの登録などは、残す行に引き継がない。ファイルは `accounts/merged/` に残る
- ID は `accounts.json` の中だけに置き、Gasho サーバーにもログにも出さない

## Antigravity のアカウント（4rtofl/Gasho.Daemon#231）

agy には、設定のフォルダーを変える環境変数が無く、ログインを `~/.gemini/antigravity-cli/antigravity-oauth-token` に置きます。そこで、Gasho から足したアカウントは、そのアカウントのフォルダーを agy の `HOME` にして分けます（本物の agy 1.5.30 で確かめた）。

- アカウントのフォルダー `accounts/antigravity/<id>/` を、そのアカウントの agy（`agy acp`・`agy login`・`agy logout`・`agy login --status`・`agy models`）の `HOME` にする。`home` は今までどおり、gasho-daemon の `HOME` のまま動かし、何も足さない
- フォルダーの中は 3 つの段に分ける。自分のものは、`.gemini/antigravity-cli/` の `antigravity-oauth-token`（ログイン）と `cache/`（サインインの方法・オンボーディング・Google Cloud のプロジェクトなど、アカウントごとの状態）だけ。ほかは、各段で home のものへのリンクにする
  - `.gemini/antigravity-cli/` の残り（`conversations/`・`brain/`・`conversation_summaries.db` など）：会話は、どのアカウントからも見え、続けられる
  - `.gemini/` の残り（`config/`：設定・hooks・スキル・MCP）
  - `HOME` の直下の残り（`.gitconfig`・`.ssh`・`.config` など）
- リンクは、セッションを起動するたびに、home に増えた項目の分を足し、home から消えた項目の分を外す（Claude Code・Codex と同じ）
- そのアカウントの agy には、`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` も渡す。agy はログインを OS の keyring（macOS の Keychain、Linux の Secret Service）に先に置こうとし、keyring は `HOME` で分かれないため、ファイルに置かせる
- 違うアカウントのセッションは、別の agy のプロセスで動くので、並行して動かせる
- セッションの中のコマンドの `HOME` も、そのアカウントのフォルダーになる。直下の項目はリンクなので、`~/.gitconfig` などの読み書きは home に届くが、`~` に新しく作ったファイルやフォルダーは、そのアカウントのフォルダーに残り、ログアウトでフォルダーと一緒に消える
- ログインは `agy login --no-browser` を、空のアカウントのフォルダーを `HOME` にして端末（pty）で起動し、出た URL を画面に送り、ページに出た認可コードを打ち込む。agy は、通らなかったコードで終わる（聞き直さない）ので、そのログインは終わる。ログインのあと、自分のもののほかに agy が書いたもの（ログなど）を消して、リンクを張る
- `home` のログアウトは、まず `agy logout` を流し、keyring の無い機械で失敗したら、`AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1` を付けて流し直す（ファイルのログインを消す）
- トークンのファイルを入れ替える形は採らない。gasho-daemon が認証情報を写すことになり、home のログインを書き換え、違うアカウントを並行して動かせないため
- macOS では確かめていない（`AGY_CLI_FORCE_FILE_TOKEN_STORAGE` は agy の中の文字列から見つけ、Linux で動くことを確かめた）

## API 接続（4rtofl/Gasho.Epic#715）

- `gasho-daemon account add-api` で、Anthropic 互換の API の URL・モデル名・API キーを、Claude Code のアカウントの 1 つとして保存する。キーはファイル（`--key-file`）か標準入力（`--key-stdin`）から読み、引数では受け取らない（プロセスの一覧とシェルの履歴に残るため）。CLI は control socket（0600）で、動いている gasho-daemon に渡す
- 画面からも足せる（`account.api.add`、4rtofl/Gasho.Epic#777）。キーは、ブラウザーから Gasho サーバーを通って gasho-daemon に届く。Gasho サーバーは、キーを保存せず、ログ・エラー・ほかのブラウザーへの中継のどこにも出さない。gasho-daemon は、CLI から受けたときと同じに検査し、同じ所（`accounts/api-keys/<id>`、0600）にだけ置く。答え（`CommandResult`）には足した API 接続の id だけを入れ、エラーにも URL とキーを入れない
- URL は https か、http ならこのマシン・プライベートアドレス・Tailscale のアドレスだけ。ユーザー名やパスワードを含む URL は断る
- セッションには、環境の `ANTHROPIC_BASE_URL`・`ANTHROPIC_AUTH_TOKEN`・`ANTHROPIC_MODEL`・`ANTHROPIC_DEFAULT_{OPUS,SONNET,HAIKU,FABLE}_MODEL`（どれも登録したモデル名）で渡す。`--context-tokens` があれば、`CLAUDE_CODE_MAX_CONTEXT_TOKENS` と `CLAUDE_CODE_AUTO_COMPACT_WINDOW` も渡す。引数には載せない。gasho-daemon 自身の環境の `ANTHROPIC_API_KEY` と `CLAUDE_CODE_OAUTH_TOKEN` は渡さない
- そのセッションのために動く claude（ターンの題、`claude agents`）も同じ環境で動かし、会話の中身を別の接続先に送らない。プランの使用量は読まない。API 接続は既定にできない
- 使っているセッション（休止中も含む）がある API 接続は、`account remove` でも、Gasho の画面からのログアウトでも消せない。消すと、そのキーのファイルとフォルダーも消える

## プラグインが動かすエージェント（4rtofl/Gasho.Daemon#311）

- プラグインの daemon の部分は、`ctx.session.run`（Plugin API 1.31）で、セッションのエージェント（claude・codex・agy）を、そのセッションのアカウント・接続先の環境で動かせる（`daemon/session_run.rs`）
- どのアカウントで動かすかは、セッションの起動と同じに gasho-daemon が決める。Claude Code は `claude_account_of`（API 接続で動いた会話は、その API 接続）、Codex はそのスレッドのアカウント、Antigravity はセッションに保存したアカウント。環境は、gasho-daemon 自身の環境を掃除したもの（`own_clean_env`）に、`Accounts::prepare` の値を足して作る。`ANTHROPIC_API_KEY` と `CLAUDE_CODE_OAUTH_TOKEN` は渡らない
- 動かすプログラムは gasho-daemon が選ぶ（`GASHO_CLAUDE_BIN`・`GASHO_CODEX_BIN`・`GASHO_AGY_BIN`）。プラグインが渡すのは引数と、動かすフォルダーと、標準入力だけ
- 環境の値（アカウントのフォルダー・API 接続の URL とキー）は、プラグインのプロセスに送らない。プラグインに送るのは、エージェントの出力と終了コードと、使えないときの理由（ログアウト済み、API 接続のキーが読めない、など）だけ。ログには、プラグイン・プログラムの名前・セッション・pid だけを出し、引数（会話の中身を含みうる）も環境も出さない
- 1 つの daemon の部分で、同時に 16 まで。どれも自分のプロセスグループで動かし、止めるとき（`run.stop`、時間切れ、daemon の部分のプロセスが終わったとき）と、エージェントが終わったあとに残ったものには、グループに SIGTERM、5 秒たっても終わらなければ SIGKILL を送る（`plugin_runs.rs`）

## セッションのアカウントの切り替え（4rtofl/Gasho.Epic#994）

動いている Claude Code のセッションを、別のアカウントで続け直せます（`session.switchAccount`、`daemon/src/asleep/switch.rs`）。capabilities の `canSwitchAccount` で知らせます。

- 中の動きは、休止（`hibernate`）して、指定したアカウントで起こす（`claude --resume`）だけ。どのアカウントのフォルダーも `~/.claude` の会話へのリンクを持つので、同じ会話が、同じセッションとして続く。認証情報は読まない・写さない。プロンプトキャッシュは切れるので、次のターンは会話をすべて読み直す
- 切り替えたアカウントは `ManagedSession.account` に保存し、そのあとの休止・起床・フォーク・開き直しも、そのアカウントで動く
- 休止する前に、次を確かめる。どれかに当たれば、セッションに触れずに断り、セッションは今のアカウントのまま動き続ける
  - Gasho から起動した Claude Code のセッションであること（Codex・Antigravity・Qwen Code は断る）
  - 指定したアカウントが保存されていて、ログインしていること。ログインは、切り替えの直前に `claude auth status --json` で確かめる。API 接続はログインが無いので、保存されていれば通す
  - API 接続で動いている会話（`claude_account_of` が API 接続を返すもの）ではないこと。会話の中身を別の接続先へ送らない決まりを守るため、ほかの API 接続へも切り替えない。その接続がもう保存されていなくても、同じに断る（使うセッションが残っているあいだ、API 接続だったことを `accounts/api-conversations.json` に覚えておく）。API 接続ではない会話から API 接続への切り替えはできる
  - ターンの最中ではないこと（`hibernate.rs` の `switch_refused`）。セッションの状態が `idle` でない（作業中、許可や質問の答え待ち、Gasho が打ち込んでいる最中）、送る順番を待っている指示がある、バックグラウンドの作業（シェル・モニター・サブエージェント）が動いている、セッションの中で予約した作業（CronCreate・ScheduleWakeup）がある、のどれかなら断る。休止すると、それらが失われるため。自動の休止と違い、しばらく使われていないこと・入力欄が空であること・端末を誰も開いていないことは求めない
  - まだ会話が無い・端末を起動できない・許可のモードを画面から読めない（休止の前と同じモードで起こせない）・古い gasho-daemon が zellij で起動した、のどれでもないこと
- 休止中のセッションに送られたときは、起こさずに、アカウントだけを替える。次に起きるときに、そのアカウントで起きる
- 指定したアカウントで起こせなかったときは、元のアカウントに戻して起こし直し、起こせなかった理由を返す
- セッションのアカウントがログアウトされて、もう保存されていないとき（4rtofl/Gasho.Epic#2155）は、`ManagedSession.account` と `SessionInfo.account` に、無くなったアカウントの id を残す。自動でほかのアカウントへは移さず、起こそうとすると、アカウントを選ぶように断る。切り替えでは、既定のアカウントで動いているとは見なさないので、既定のアカウントも、ほかのログインしているアカウントも選べる。まだ動いているセッションを、選んだアカウントで起こせなかったときは、戻す先が無いので、休止したままにして理由を返す
- CLI（`gasho-daemon session`）には足していない。画面から使う機能で、セッションの中のエージェントが自分を切り替えようとしても、ターンの最中なので必ず断られるため

## アカウントの選べるモデル（4rtofl/Gasho.Epic#1159）

Claude Code のアカウントごとに、選べるモデルの一覧を読み、Gasho サーバーに送ります（`daemon/src/model_catalog.rs`、`Accounts::refresh_catalogs`）。CVP のアカウントなら、Mythos 5.2 などが入ります。

- 読み方：アカウントの環境（`Accounts::prepare`。`CLAUDE_CONFIG_DIR` はそのアカウントのフォルダー、`home` は無し）で、`claude -p --input-format stream-json --output-format stream-json --verbose --no-session-persistence --strict-mcp-config --settings '{"disableAllHooks":true}'` を起動し、標準入力に `initialize` の `control_request` を 1 行送って閉じる。返事（`control_response`）の `models` を読む。モデルには何も聞かないので、プランの使用量は減らない。hook（`SessionEnd` が、無いセッションとして gasho-daemon に届く）・MCP サーバー・transcript は動かさない・残さない。30 秒で答えなければ止める
- 作業フォルダー：state のフォルダーの `model-catalog/`（空）。プロジェクトの設定や `CLAUDE.md` を読ませないため、どのリポジトリでもない所で起動する
- 読む頻度：Claude Code のアカウントを読み直すとき（起動時と 5 分ごと、ログイン・ログアウト・既定の切り替えのあと）に、ログインしているアカウント（API 接続は除く）のうち、まだ読んでいない・1 日たった・ログイン（メールアドレスかプラン）が変わった・同じアカウントにログインし直した（上の「同じアカウントへのログインし直し」）ものだけを読む。読めなかったときは 1 時間後に読み直し、それまでに同じログインで読めた一覧があれば、それを使い続ける。ログアウトしたアカウントの一覧は忘れる
- 送るもの：`capabilities` の `accounts.claude.accounts[].modelCatalog`（アカウントごと）と `modelCatalog`（既定のアカウントの一覧。新しいセッションが使う）。モデルの `value`・`resolvedModel`・`displayName`・`description`・`overflow`・`effortLevels`・`fast` だけで、返事の `account`（メールアドレスなど）は読まない・送らない
- 読めないアカウントには一覧が無く、画面は今までどおり `models`（/model の選択画面から読む 5 つ）を使う
- 一覧のモデル（`claude-mythos-5-2` など、別名でない `SessionModel`）でも、セッションを始められる（`--model`）・既定のモデルにできる。切り替え（session.input の `model`）は /model の選択画面で、表に無いモデルは「More models」で Enter を押して開き、一覧の `displayName` の行を選んで `s`（このセッションだけ）を押す。Enter はモデルの行では押さない（既定のモデルが保存されるため）。一覧に無いモデル・一覧を読めていないアカウントでは、別名でないモデルに切り替えない

### CVP の判定（4rtofl/Gasho.Epic#1442）

Claude Code のアカウント（API 接続は除く）が CVP（Cyber Verification Program）で有効かは、人が設定するのではなく、読んだ一覧から判定します（`Accounts::refresh_catalogs`、`model_catalog::has_mythos`）。CVP はどの段階でも Mythos を含み、ほかのアカウントの一覧には出ないためです。

- 一覧を読めたら、`value` か `resolvedModel` が `claude-mythos` で始まるモデルがあれば有効、無ければ無効とする。モデルには何も聞かない
- 判定は `accounts.json` の `claude.cvp` に保存し、変わったときだけ書く。gasho-daemon の起動の直後と、一覧を読めなかったときは、保存した判定を使う。前の gasho-daemon で人が入れた値も同じ所にあり、最初に読めたときの判定で上書きする
- ログアウトしたアカウント（Gasho の外でログアウトしたものも含む）の判定は消す。ログインの状態を読めなかっただけなら、消さない
- 別の人（メールアドレス）のログインに替わり、その人の一覧を読めなかったときも、前の人の判定は消す。gasho-daemon が止まっているあいだに替わったときは、前の人が分からないので、一覧を読めるまで（読み直しは 1 時間ごと）保存した判定のままになる
- 同じアカウントにログインし直して、行のログインを替えたときは、一覧をすぐに読み直して判定する。同じ人なので、一覧を読めないあいだは、メールアドレスが変わっていても判定を残す（ログアウトの扱いになって消えた判定は、読めるまで戻らない）
- 判定が変わったら、`capabilities`（`accounts.claude.accounts[].cvp`）と、そのアカウントのセッション（`SessionInfo.cvp`、`source` は `account`）をすぐに送り直す
- Mythos があるかは手がかりで、CVP の状態そのものではない。CVP が承認された・外れたことは、次に一覧を読むまで（最大で 1 日ほど）分からない

## 誰が読めるか

- 読めるのは、gasho-daemon を動かしている OS の利用者（と root）だけ。ほかの利用者からは、フォルダーのモードで守る
- 同じ利用者で動くもの（Gasho が起動したセッション、プラグイン、ほかのプログラム）からは守らない。どのアカウントのセッションも、ほかのアカウントのフォルダーを読める。working server の利用者は、その人自身であることを前提にしている

## 外に出さないもの

- API 接続の URL とキー：`capabilities`・`account list`・コマンドの結果・ログ・プロセスの引数のどこにも入らない。Gasho サーバーには名前とモデル名だけを送る。画面から足したときも同じ（試験の `daemon/accounts.rs` が、キーが結果・capabilities・ログに出ないことを確かめている）
- 認証情報のファイルの中身：アカウントの一覧（`capabilities` の `accounts`）、コマンドの結果、ログのどこにも入らない。試験（`accounts/tests.rs`・`daemon/accounts.rs`）が、トークンを書いた偽の CLI で確かめている
- ログインの途中のもの
  - ログインの URL（Claude Code・Antigravity）と、デバイスコード（Codex）は、ログインする人がブラウザーで開くために、Gasho サーバーを通して画面に送る。ログには出さない
  - 人がページから写して貼るコード（`account.login.code` の `code`。Claude Code と Antigravity）は、Gasho サーバーから gasho-daemon を通って、CLI の端末に打ち込むだけ。ログにも、コマンドの結果にも出さない。CLI の端末はコードを表示し返すので、CLI の出力をログに出すときは、そのコードを伏せる
- CLI の言ったことをログに出すとき（ログイン・ログアウト・状態の確かめに失敗したとき、Codex の `account/login/start` の答えの形が違うとき。agy の出力も同じ）は、URL のクエリとフラグメントを `?…` に、コードらしい語（20 文字以上、英字と数字の混ざった 8 文字以上、6 桁以上の数字、`ABCD-EFGH` の形）を `…` にする（`redacted`）

## 対象外

- 認証情報の暗号化や、置き場所を変えること（上の「決まり」）
- 同じ OS の利用者で動くプログラムからの保護
