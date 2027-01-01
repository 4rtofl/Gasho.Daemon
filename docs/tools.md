<!--
SPDX-FileCopyrightText: 2027 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# ソフトの導入・Git の設定・GitHub CLI のログイン

gasho-daemon は、画面から頼まれたときに、working server へエージェント（Claude Code・Codex・Antigravity CLI・Qwen Code）と GitHub CLI を入れ、Git の名前とメールアドレスを設定し、GitHub CLI にログインします（4rtofl/Gasho.Epic#2163）。頼まれないかぎり、何も入れず、何も変えません。対応は `capabilities` の `canSetUpTools` で言います。

エージェントのログインは、今までどおりアカウントのログイン（`account.login.start` など、[accounts.md](accounts.md)）です。

## 命令

形は `protocol/schema/protocol.ts` の `SetupTool` と `setup.*` にあります。

| 命令 | すること |
|---|---|
| `setup.get` | 6 つのソフトの、版・ログインの状態・進み具合を答える。見るだけで、何も変えない |
| `setup.install` | 1 つ入れる。`termsAccepted` が `true` でなければ、必ず断る。すでに入っていれば、入れ直さずに状態を答える |
| `setup.git` | Git の全体の設定（`git config --global`）の `user.name` と `user.email` を書く |
| `setup.github.login` | GitHub CLI のログインを始め、確認コード（`userCode`）と開く先（`url`）を答える |
| `setup.github.login.cancel` | そのログインをやめる |

- 進み具合と結果は、変わるたびに `setup.tool` で、そのソフトの今の状態として送る。`install.state` は、`waiting`（ほかの導入を待っている）→ `downloading` → `installing` → `checking` と進み、終わると `install` が無くなる。失敗すると `failed` になり、わけが `error` に入る
- 導入は、頼まれた順に 1 つずつ行う。公式のスクリプトは同じシェルの設定ファイルを書き換えるので、同時には動かさない。1 つが失敗しても次へ進み、失敗したものはもう一度頼める
- 進み具合は gasho-daemon のメモリーだけにある。gasho-daemon が終わると、途中の導入とログインも終わる。もう一度頼めばよい

## 入れ方

公式の入れ方に従います。どれも `~/.local/bin` に入り、管理者の権限は要りません。

| ソフト | 入れ方 | 公式の文書 |
|---|---|---|
| Claude Code | `https://claude.ai/install.sh` を `bash` で流す | https://code.claude.com/docs/en/setup |
| Codex | `https://chatgpt.com/codex/install.sh` を `sh` で流す | https://github.com/openai/codex |
| Antigravity CLI | `https://antigravity.google/cli/install.sh` を `bash` で流す | https://antigravity.google/docs/getting-started?tab=cli |
| Qwen Code | `install-qwen-standalone.sh` を `bash` で流す | https://github.com/QwenLM/qwen-code |
| GitHub CLI | GitHub Releases の最新の版を落とし、リリースの SHA-256 の一覧と照らして、`~/.local/bin/gh` に置く | https://github.com/cli/cli#installation |
| Git | 入れない。利用者が実行するコマンドを返す | https://git-scm.com/install/linux ・ https://git-scm.com/install/mac |

- スクリプトは、端末の無いプロセスとして流し、stdin は空にする。パスワードや確認を求めるスクリプトは、答えを待たずに失敗する。30 分で終わらなければ止める
- スクリプトには `curl`（か `wget`）と `tar` が要る。無いときと Git のときは、始めずに断り、`manualCommand` に、そのマシンのパッケージの道具に合わせたコマンド（`sudo apt-get update && sudo apt-get install -y git` など）を入れる。gasho-daemon が `sudo` を使うことはない
- 入れたものが、gasho-daemon の PATH に無い `~/.local/bin` にあるときは、`<state のフォルダー>/tools/bin` にリンクを置く。このフォルダーは、gasho-daemon が起動するときに PATH の最後へ足す。Gasho から何か入れるまで、フォルダーは無い。PATH のほかの場所にあるものが先に使われる
- `GASHO_CLAUDE_BIN` などで場所を指定していると、導入のあとにその場所で見つからなければ、失敗として知らせる

## ログインの状態

- エージェントは、既定のアカウントの状態を言う
- Qwen Code には、ログインの状態を答えるコマンドが無い（`qwen auth` は無くなった）。サインインの方法を選んであれば（`~/.qwen/settings.json` の `security.auth.selectedType`）`available`、無ければ `loginRequired`、読めなければ `unknown` と言う。API キーが正しいかは見ない。サインインは、Qwen Code の画面の `/auth` か、設定ファイルで行う（[qwen-code.md](qwen-code.md)）。画面からはできないので、`canLogin` を付けない
- GitHub CLI は `gh auth status` に聞く。GitHub に届かないときなど、どちらか分からないときは `unknown` と言う
- GitHub CLI のログインは `gh auth login --web` を端末なしで流す。10 分で諦める。`gh auth setup-git`（Git の認証に GitHub CLI を使う設定）は流さない

## 残さないもの

確認コード・トークン・Git の名前とメールアドレスは、gasho-daemon のログにもファイルにも書きません。トークンは GitHub CLI が自分の場所に置き、gasho-daemon は読みません。導入やログインの失敗のわけをログに書くときは、メールアドレスと、コードやトークンに見える語を伏せます。
