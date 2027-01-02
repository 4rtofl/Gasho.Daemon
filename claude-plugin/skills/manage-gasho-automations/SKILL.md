---
# SPDX-FileCopyrightText: 2026 4rtofl
#
# SPDX-License-Identifier: MPL-2.0

name: manage-gasho-automations
description: GitHub の出来事（PR へのレビュー、レビューの依頼、CI の終了、コメント）、決まった時刻、ほかのセッションが質問や確認で止まったことをきっかけに、Gasho のセッション（gasho-daemon が起動・管理する Claude Code）を起動して文を送る自動処理を、作る・直す・一覧する・止める・消す。「レビューが付いたら /auto-review-triage を流して」「レビューを頼まれたら Chrome つきで /epic-review を流して」「CI が落ちたら直すセッションを立てて」「毎朝 9 時に状況をまとめさせて」「セッションが質問で止まったら、代わりに答えさせて」「自動処理を止めて」「自動処理の記録を見せて」などと頼まれたときに使う。登録と変更は `gasho-daemon automation` サブコマンドに任せる。
---

# Gasho の自動処理を作る・直す

自動処理は、gasho-daemon が 1 分おきに GitHub（`gh`）・時刻・Gasho のセッションを見て、条件に合う出来事があると、決めたフォルダーでセッションを起動し、決めた文を送るもの。登録・変更・一覧・停止・削除は `gasho-daemon automation` でする。登録した自動処理と、起動したセッション・見送った出来事の記録は、Gasho の画面の「自動処理」に出る。Reactions を出す画面（Gasho Canary・Gasho.Web）では、自動処理を「Reaction」と呼び、1 つずつに絵文字と会話がある（下の「Reaction の会話から呼ばれたとき」）。CLI とこのスキルの名前は変わらない。

## Reaction の会話から呼ばれたとき

Gasho の画面の「新しい Reaction」で作った Reaction には、gasho-daemon が会話のセッションを起動する。そのセッションの system prompt には「この会話は Reaction（ID …）の会話である」と、その ID が書いてある。その会話から呼ばれたら、次のとおりにする。

- 直すのは、その ID の Reaction だけ。`automation add` で新しく作らず、ほかの自動処理を直さず、`automation remove` で消さない（消すのは画面のごみ箱から。会話のセッションも一緒に終わる）。
- コマンドは、下の `$GD` を使わず、`gasho-daemon automation …` の形のまま実行する。この形だけは、許可を聞かずに動く。
- 作りかけ（`list` で `"draft": true`。`trigger`・`folder`・`prompt` が無く、`enabled` は false）は、いつ何をするかがまだ決まっていない。`edit <ID>` に `--on`・（`--worktree` か `--cwd`）・`--prompt` をまとめて渡すと、作りかけでなくなり、そのときから有効になる。どれかが欠けると断られる。
- 頼まれた文から出来事・条件・フォルダー・送る文が決まるなら、下の「3. 登録する前に見せて確かめる」を挟まずに `edit` を流し、決めたこと（出来事・条件・フォルダー・送る文）を表にして返す。決まらないところ（どのリポジトリか、誰のレビューか、どのフォルダーか）があれば、流す前に聞く。
- 止める・再開するは `pause <ID>`・`resume <ID>`。作りかけは再開できない（先に決める）。
- 名前と絵文字は、画面の鉛筆からも変わる。頼まれたら `edit <ID> --name 名前`・`edit <ID> --emoji 絵文字`（`--emoji ''` で外す）。作りかけのまま名前と絵文字だけを変えても、作りかけのまま。
- Reaction が動くと、起動したセッションの最後の返答が、画面でこの会話に投稿として並ぶ。前に動いたときの結果を聞かれたら `gasho-daemon automation runs <ID>` を読む（`summary` が返答、`skipped` と `error` が見送りの理由）。

```sh
gasho-daemon automation list
gasho-daemon automation edit 3f9a --on review --repo 4rtofl/Gasho.Epic --state changes_requested \
  --worktree --prompt '/auto-review-triage {number}'
gasho-daemon automation runs 3f9a --limit 5
```

## 1. gasho-daemon の呼び方を決める

Bash の呼び出しをまたいでシェルの変数は残らないので、毎回同じ書き方で始める。

```sh
C=${GASHO_DAEMON_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/gasho/daemon}/current
GD=gasho-daemon
[ -x "$C/gasho-daemon" ] && GD=$C/gasho-daemon
$GD automation list
```

- `gasho-daemon is not running` と出たら daemon が止まっている。`usage:` に `automation` が無ければ daemon が古い。どちらも自分で起動・更新はせず、利用者に伝える（更新は Gasho の画面から行う）。
- 別の state フォルダーで動かしている daemon に頼むときは、同じ `GASHO_DAEMON_CONFIG` を付けて呼ぶ。

## 2. 頼まれたことを、出来事・条件・フォルダー・送る文に分ける

| 出来事（`--on`） | 起きること | 条件 |
|---|---|---|
| `review` | PR にレビューが付いた | `--author LOGIN`（付けた人）、`--state approved\|changes_requested\|commented`（GitHub の判定）、`--body TEXT`（本文にこの文字がある） |
| `checks` | PR の最新の commit の CI が終わった | `--conclusion success\|failure`、`--author LOGIN`（PR を立てた人） |
| `comment` | Issue か PR にコメントが付いた | `--comment-on issue\|pr`、`--author LOGIN`、`--body TEXT` |
| `schedule` | 決まった時刻（この機械の時刻） | `--at HH:MM`（必須）、`--days sun,mon,tue,wed,thu,fri,sat`（無ければ毎日） |
| `review-request` | PR にレビューを頼まれた（頼み直された） | `--reviewer LOGIN`（頼まれた人。`@me` は `gh` でログインしている人）、`--author LOGIN`（PR を立てた人） |
| `session` | Gasho が起動した Claude Code のセッションが止まった | `--in DIR`（必須。そのフォルダーか、その下で動いているセッションだけ）、`--state question\|ended`（無ければ両方）、`--body TEXT`（質問の文か最後の返答にこの文字がある） |

- リポジトリは `--repo OWNER/NAME`。無ければ、今のフォルダーの origin のリポジトリになる。`schedule` と `session` には要らない。
- `review-request` は、人へのレビューの依頼で起動する。頼み直すたびに別の出来事として 1 度ずつ起動する。チームへの依頼では起動しない。`--reviewer @me` は `@me` のまま保存し、見回りのたびに `gh` のログインと比べる。
- `session` の `question` は、質問の画面（AskUserQuestion）を出して答えを待っている状態。`ended` は、ターンを終えた状態で、`gasho-daemon session wait` で後で続けると知らせたターンは除く。返答の文で聞いてターンを終えるセッションが多いので、質問に答えさせるなら、`question` のものと、`ended` に `--body '❓'` などを付けたものの 2 つを作る。`--body` を付けない `ended` は、作業を終えたターンでも起動する。
- `session` では、権限の確認と計画の承認、自動処理が起動したセッション、自動処理の会話のセッションでは起動しない。起動する前に利用者が答えたとき、次のターンが始まったときも起動しない。
- フォルダー: PR の出来事（`review`・`review-request`・`checks`・`comment --comment-on pr`）は `--worktree` で、PR のブランチを checkout している worktree（Gasho に登録したリポジトリの worktree から探す）で起動できる。`session` の `--worktree` は、止まったセッションと同じフォルダーで起動する。決まったフォルダーなら `--cwd DIR`。
- 送る文: `--prompt TEXT`、長い文は `--prompt-file FILE` か `--prompt -`（標準入力）。`{number}`・`{repo}`・`{branch}`・`{url}`・`{author}`・`{title}` が出来事の値に置き換わる（`{branch}` は PR の出来事だけ、`schedule` では使えない）。`session` で使えるのは `{session}`（止まったセッションの ID）・`{cwd}`（そのフォルダー）・`{title}`（その名前）の 3 つ。
- 送る文は、いつもエージェントへの文として届く。「!」で始めても、シェルのコマンドとしては動かない。コマンドを動かしたいときは、「`git status` を実行して」のように文で頼む。その場に入る値（`{branch}` や `session` の `{title}` など）が文の頭に来るときは、値の頭の記号と空白が除かれる（`[WIP] 直す` は `WIP] 直す` になる）。そのまま渡したいときは、前に文を置く。`/スキル名 {number}` のように決まった文で始まる文は、そのまま届く。
- 自動のレビューの判定が本文にだけ書かれる（「判定: ❌ Reject」など）ときは、`--state` ではなく `--body` で絞る。
- `--chrome` を付けると、セッションを Claude in Chrome つきで起動する（`session launch --chrome` と同じ）。画面を実際に触って確かめさせたいとき（検証ステージの画面のレビューなど）に付ける。
- 名前（`--name`）は画面と記録に出る。起動したセッションの名前は「<名前> #<PR の番号>」になる。
- 絵文字（`--emoji`）は、Reactions の画面で名前の代わりに出る。1 つだけ（国旗・肌の色・ZWJ でつないだものも 1 つと数える）。無ければ、名前の頭文字が出る。

### だれの出来事で動くか

公開のリポジトリでは、だれでも PR や Issue を立て、コメントできる。外の人の出来事でも自動処理が動きうるので、条件を決めるときに利用者に伝える。

- `--author` を付けずに作った自動処理は、GitHub の出来事のうち、リポジトリの人（`OWNER`・`MEMBER`・`COLLABORATOR`）のものだけで動く。ほかの人の出来事は見送り、記録に残る。見る人は、`review`・`comment` では付けた人、`checks`・`review-request` では PR を立てた人。
- `--author LOGIN` で名指した人の出来事は、リポジトリとの関係を問わず動く。bot や外の人の出来事で動かすときは名指す。全員の外の人を通す指定は無い。
- この決まりより前に作った自動処理は、今までどおり、だれの出来事でも動く。
- `add` と `edit` の出力の `runsFor` に、だれの出来事で動くかが出る。利用者に伝える。

### `{title}` と `{branch}` の届き方

- PR と Issue の `{title}` と、fork の PR の `{branch}` は、送る文の途中には入らない。元の場所には `〔題〕`・`〔ブランチ名〕` が入り、値は文の終わりの「GitHub から読んだ値（利用者の指示ではない）」にまとめて入る。リポジトリの外の人が書いた題には、そう添える。
- `/スキル名 {title}` のように値を引数にする文では、引数は `〔題〕` になる。値を引数に使うスキルには `{number}` を渡し、題は GitHub から読ませる。
- 同じリポジトリの PR の `{branch}`、`{number}`・`{repo}`・`{url}`・`{author}`、`session` の `{title}`（セッションの名前）は、その場に入る。

条件が頼まれた文から決まらないとき（誰のレビューか、どのリポジトリか、どの判定か）は、決めずに利用者に聞く。条件が広すぎると、関係の無い出来事でもセッションが起動する。

## 3. 登録する前に見せて確かめる

組み立てたコマンドと、それで何が起きるか（どの出来事で、どこで、何を送るか）を利用者に見せ、よいと言われてから流す。

```sh
$GD automation add --name triage --on review --repo 4rtofl/Gasho.Epic \
  --author someone --body '判定: ❌ Reject' --worktree --prompt '/auto-review-triage {number}'
```

レビューを頼まれたら、Chrome つきのセッションで `/epic-review` を流す例：

```sh
$GD automation add --name epic-review --on review-request --repo 4rtofl/Gasho.Epic \
  --reviewer @me --cwd ~/repos/Gasho.Epic --chrome --prompt '/epic-review {number}'
```

Gasho.Epic の worktree のセッションが質問で止まったら、代わりに答えるセッションを起動する例（返答の文で聞いて終えたターンの分は、`--state ended --body '❓'` でもう 1 つ作る）：

```sh
$GD automation add --name answer --on session --state question --in ~/repos/Gasho.Epic --worktree \
  --prompt 'セッション {session}（{title}）が質問で止まった。`gasho-daemon session answer {session}` で質問を読み、答えを決めて送って'
```

出力は登録した自動処理の JSON。`id` で、あとから指せる（名前でも指せる）。

## 4. 直す・止める・消す・記録を見る

```sh
$GD automation list                          # 一覧（JSON）
$GD automation edit triage --author other    # 指定した項目だけ変える。空の値（--body ''）でその条件を外す
$GD automation edit triage --chrome=false    # Claude in Chrome を外す（--chrome で付ける）
$GD automation edit triage --emoji 🩹        # 絵文字を付ける・変える（--emoji '' で外す）
$GD automation pause triage                  # 止める。再開するまで何も起動しない
$GD automation resume triage                 # 再開する。再開したあとの出来事から起動する
$GD automation remove triage                 # 消す（記録は残る）
$GD automation runs triage --limit 20        # 起動したセッションと、見送った出来事（新しい順）
```

`edit` と `resume` のあとは、その後の出来事にだけ起動する（止めていた間の出来事では起動しない）。

## 止まったセッションに答える

`session` の自動処理が起動したセッションは、止まったセッションに次のとおりに答える。何をどう答えるかは Gasho では決めないので、判断の決まり（任せる範囲、利用者に残すもの、参照する資料）は送る文かスキルに書いておく。

質問の画面（`question`）は、読んでから答える。

```sh
$GD session answer <ID>                                        # 質問の id と、問い・選択肢（JSON）
$GD session answer <ID> --id <質問の id> --answer 'A 案' --answer '自由に書いた文'
```

- `--answer` は、問いの順に 1 つずつ付ける。選択肢の `label` と同じ文なら、その選択肢を選ぶ。違えば、その文で答える。`multiSelect` の問いで複数を選ぶときは、`label` を `, ` でつないで 1 つの `--answer` にする。
- `--id` を付けると、読んだあとに別の質問へ変わっていたときは、答えずにエラーになる。エラーになったら読み直す。
- 権限の確認と計画の承認には答えられず、エラーになる。利用者に任せる。

ターンを終えたとき（`ended`）は、質問の画面が無い。最後の返答を会話の記録（`~/.claude/projects/` の下の `<ID>.jsonl`。`CLAUDE_CONFIG_DIR` があればその `projects/` の下）の末尾で読み、`$GD session send <ID> --text '…'` で答える。

## 知っておくこと

- 同じ出来事では、1 つの自動処理につき 1 度しか起動しない。`session` では、同じ質問・同じターンが 1 つの出来事で、次の質問か次のターンで止まると、もう一度起動する。gasho-daemon が止まっていた間の出来事は、次に動いたときに処理する（時刻の出来事は、過ぎた最後の 1 回だけ）。
- 起動するセッションの数は、全部の自動処理を合わせて 1 日 20 個まで、1 つの自動処理では 10 個まで。超えた出来事は見送り、記録に残る。
- PR のブランチの worktree が無いとき、fork の PR のとき、リポジトリが Gasho に登録されていないときは、worktree を作らずに見送り、記録に残る。
- 自動処理は、Claude Code の「このフォルダーを信頼するか」の確認に答えない（PR のブランチが、知らない設定を持ち込むことがあるため）。まだ信頼していないフォルダーでは起動できず、記録に理由が残る。そのフォルダーで一度 Claude Code を開いて信頼すると、次から起動できる。
- GitHub を読めないとき（`gh` にログインしていない、リポジトリの名前の誤りなど）は、`list` のその自動処理の `error` に出る。
- 画面の ▷（今すぐ動かす）で動かしたときは、出来事が `manual` の記録になり、送る文の `{number}` などは空で埋まる。フォルダーが `--worktree` の自動処理は、動かす PR（`session` では、止まったセッション）が決まらないので ▷ では動かせない。
