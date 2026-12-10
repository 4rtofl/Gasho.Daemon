# アカウントの認証情報の守り方

gasho-daemon は、working server に Claude Code と Codex のアカウントを複数保存し、その中から既定を選べます（4rtofl/Gasho.Daemon#132、`daemon/src/accounts.rs`）。ここには、working server の中で、どのファイルに何があり、誰が読めて、Gasho が何を外に出さないかを書きます（4rtofl/Gasho.Epic#497）。

## 決まり

- 認証情報（トークン）は、各エージェントの CLI が書き、CLI だけが読む。gasho-daemon は認証情報のファイルを読まない・写さない・送らない
- アカウントの状態は CLI に聞く（`claude auth status --json`、Codex の app-server の `account/read`）。Gasho サーバーに送るのは、アカウントの id・メールアドレス・プラン・ログインしているか・既定か、だけ
- 置き場所は CLI に任せる。Gasho が暗号化したり、keyring に移したりはしない（CLI の読む場所が変わり、CLI のログインと食い違うため）

## ファイル

| ファイル | 中身 | モード |
|---|---|---|
| `~/.config/gasho/`（state のフォルダー。`GASHO_DAEMON_CONFIG` の置かれたフォルダー） | 下のものと、daemon のほかの状態 | 0700 |
| `daemon.json` | Gasho サーバーへの登録（マシンのトークン） | 0600 |
| `accounts.json` | アカウントの id の一覧と既定。認証情報は入らない | 0600 |
| `accounts/`・`accounts/<claude\|codex>/` | アカウントごとのフォルダーを入れる | 0700 |
| `accounts/claude/<id>/` | そのアカウントの `CLAUDE_CONFIG_DIR`。自分のものは `.credentials.json`（Claude Code のログイン。Linux では平文、macOS では Keychain の、`CLAUDE_CONFIG_DIR` ごとの項目）と `.claude.json`。ほかは `~/.claude` へのリンク | 0700 |
| `accounts/codex/<id>/` | そのアカウントの `CODEX_HOME`。自分のものは `auth.json`（Codex のログイン、平文）と app-server のソケット。ほかは `~/.codex` へのリンク | 0700 |
| `~/.claude`・`~/.codex` | アカウント `home`（Gasho より前からのログイン）。CLI が作り、モードも CLI に任せる | CLI のまま |

- gasho-daemon は、このモードでフォルダーとファイルを作る。起動のたびに、state のフォルダー・`accounts.json`・`accounts/` の下のフォルダー（リンクの先はたどらない）のモードを確かめ、広すぎれば狭めてログに出す（`daemon/src/accounts/guard.rs`）
- 狭められないとき（ほかの利用者のフォルダーなど）は、ログに出し、`gasho-daemon doctor` の「アカウントの保護」に、そのファイルと直すコマンドを出す

## 誰が読めるか

- 読めるのは、gasho-daemon を動かしている OS の利用者（と root）だけ。ほかの利用者からは、フォルダーのモードで守る
- 同じ利用者で動くもの（Gasho が起動したセッション、プラグイン、ほかのプログラム）からは守らない。どのアカウントのセッションも、ほかのアカウントのフォルダーを読める。working server の利用者は、その人自身であることを前提にしている

## 外に出さないもの

- 認証情報のファイルの中身：アカウントの一覧（`capabilities` の `accounts`）、コマンドの結果、ログのどこにも入らない。試験（`accounts/tests.rs`・`daemon/accounts.rs`）が、トークンを書いた偽の CLI で確かめている
- ログインの途中のもの
  - ログインの URL（Claude Code）と、デバイスコード（Codex）は、ログインする人がブラウザーで開くために、Gasho サーバーを通して画面に送る。ログには出さない
  - 人がページから写して貼るコード（`account.login.code` の `code`）は、Gasho サーバーから gasho-daemon を通って、CLI の端末に打ち込むだけ。ログにも、コマンドの結果にも出さない。CLI の端末はコードを表示し返すので、CLI の出力をログに出すときは、そのコードを伏せる
- CLI の言ったことをログに出すとき（ログイン・ログアウト・状態の確かめに失敗したとき、Codex の `account/login/start` の答えの形が違うとき）は、URL のクエリとフラグメントを `?…` に、コードらしい語（20 文字以上、英字と数字の混ざった 8 文字以上、6 桁以上の数字、`ABCD-EFGH` の形）を `…` にする（`redacted`）

## 対象外

- 認証情報の暗号化や、置き場所を変えること（上の「決まり」）
- 同じ OS の利用者で動くプログラムからの保護
