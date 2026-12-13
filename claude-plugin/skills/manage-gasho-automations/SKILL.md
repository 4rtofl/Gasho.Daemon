---
name: manage-gasho-automations
description: GitHub の出来事（PR へのレビュー、レビューの依頼、CI の終了、コメント）か決まった時刻をきっかけに、Gasho のセッション（gasho-daemon が起動・管理する Claude Code）を起動して文を送る自動処理を、作る・直す・一覧する・止める・消す。「レビューが付いたら /auto-review-triage を流して」「レビューを頼まれたら Chrome つきで /epic-review を流して」「CI が落ちたら直すセッションを立てて」「毎朝 9 時に状況をまとめさせて」「自動処理を止めて」「自動処理の記録を見せて」などと頼まれたときに使う。登録と変更は `gasho-daemon automation` サブコマンドに任せる。
---

# Gasho の自動処理を作る・直す

自動処理は、gasho-daemon が 1 分おきに GitHub（`gh`）と時刻を見て、条件に合う出来事があると、決めたフォルダーでセッションを起動し、決めた文を送るもの。登録・変更・一覧・停止・削除は `gasho-daemon automation` でする。登録した自動処理と、起動したセッション・見送った出来事の記録は、Gasho の画面の「自動処理」に出る。

自動処理は Beta 機能「GitHub の出来事で起動する自動処理」（`github-automations`）が有効なときだけ動く。出来事 `review-request` の自動処理は、さらに Beta 機能 `review-request-automations` も有効なときだけ動く。

## 1. gasho-daemon の呼び方を決める

Bash の呼び出しをまたいでシェルの変数は残らないので、毎回同じ書き方で始める。

```sh
C=${GASHO_DAEMON_HOME:-${XDG_DATA_HOME:-$HOME/.local/share}/gasho/daemon}/current
GD=gasho-daemon
[ -x "$C/gasho-daemon" ] && GD=$C/gasho-daemon
$GD automation list
```

- `gasho-daemon is not running` と出たら daemon が止まっている。`usage:` に `automation` が無ければ daemon が古い。どちらも自分で起動・更新はせず、利用者に伝える（更新は Gasho の画面から行う）。
- `list` の `active` が `false` のとき（stderr にも出る）は、Beta 機能が有効になっていない。登録はできるが動かないので、Gasho の設定の「Beta 機能」で「GitHub の出来事で起動する自動処理」を有効にするよう利用者に伝える。
- `list` の `reviewRequestActive` が `false` のとき（`review-request` の自動処理があれば stderr にも出る）は、Beta 機能 `review-request-automations` が有効になっていない。`review-request` の自動処理は登録できるが動かないので、Gasho の設定の「Beta 機能」で有効にするよう利用者に伝える。
- 別の state フォルダーで動かしている daemon に頼むときは、同じ `GASHO_DAEMON_CONFIG` を付けて呼ぶ。

## 2. 頼まれたことを、出来事・条件・フォルダー・送る文に分ける

| 出来事（`--on`） | 起きること | 条件 |
|---|---|---|
| `review` | PR にレビューが付いた | `--author LOGIN`（付けた人）、`--state approved\|changes_requested\|commented`（GitHub の判定）、`--body TEXT`（本文にこの文字がある） |
| `checks` | PR の最新の commit の CI が終わった | `--conclusion success\|failure` |
| `comment` | Issue か PR にコメントが付いた | `--comment-on issue\|pr`、`--author LOGIN`、`--body TEXT` |
| `schedule` | 決まった時刻（この機械の時刻） | `--at HH:MM`（必須）、`--days sun,mon,tue,wed,thu,fri,sat`（無ければ毎日） |
| `review-request` | PR にレビューを頼まれた（頼み直された） | `--reviewer LOGIN`（頼まれた人。`@me` は `gh` でログインしている人）、`--author LOGIN`（PR を立てた人） |

- リポジトリは `--repo OWNER/NAME`。無ければ、今のフォルダーの origin のリポジトリになる。`schedule` には要らない。
- `review-request` は、人へのレビューの依頼で起動する。頼み直すたびに別の出来事として 1 度ずつ起動する。チームへの依頼では起動しない。`--reviewer @me` は `@me` のまま保存し、見回りのたびに `gh` のログインと比べる。
- フォルダー: PR の出来事（`review`・`review-request`・`checks`・`comment --comment-on pr`）は `--worktree` で、PR のブランチを checkout している worktree（Gasho に登録したリポジトリの worktree から探す）で起動できる。決まったフォルダーなら `--cwd DIR`。
- 送る文: `--prompt TEXT`、長い文は `--prompt-file FILE` か `--prompt -`（標準入力）。`{number}`・`{repo}`・`{branch}`・`{url}`・`{author}`・`{title}` が出来事の値に置き換わる（`{branch}` は PR の出来事だけ、`schedule` では使えない）。
- 自動のレビューの判定が本文にだけ書かれる（「判定: ❌ Reject」など）ときは、`--state` ではなく `--body` で絞る。
- `--chrome` を付けると、セッションを Claude in Chrome つきで起動する（`session launch --chrome` と同じ）。画面を実際に触って確かめさせたいとき（検証ステージの画面のレビューなど）に付ける。
- 名前（`--name`）は画面と記録に出る。起動したセッションの名前は「<名前> #<PR の番号>」になる。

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

出力は登録した自動処理の JSON。`id` で、あとから指せる（名前でも指せる）。

## 4. 直す・止める・消す・記録を見る

```sh
$GD automation list                          # 一覧（JSON）
$GD automation edit triage --author other    # 指定した項目だけ変える。空の値（--body ''）でその条件を外す
$GD automation edit triage --chrome=false    # Claude in Chrome を外す（--chrome で付ける）
$GD automation pause triage                  # 止める。再開するまで何も起動しない
$GD automation resume triage                 # 再開する。再開したあとの出来事から起動する
$GD automation remove triage                 # 消す（記録は残る）
$GD automation runs triage --limit 20        # 起動したセッションと、見送った出来事（新しい順）
```

`edit` と `resume` のあとは、その後の出来事にだけ起動する（止めていた間の出来事では起動しない）。

## 知っておくこと

- 同じ出来事では、1 つの自動処理につき 1 度しか起動しない。gasho-daemon が止まっていた間の出来事は、次に動いたときに処理する（時刻の出来事は、過ぎた最後の 1 回だけ）。
- 起動するセッションの数は、全部の自動処理を合わせて 1 日 20 個まで。超えた出来事は見送り、記録に残る。
- PR のブランチの worktree が無いとき、fork の PR のとき、リポジトリが Gasho に登録されていないときは、worktree を作らずに見送り、記録に残る。
- 自動処理は、Claude Code の「このフォルダーを信頼するか」の確認に答えない（PR のブランチが、知らない設定を持ち込むことがあるため）。まだ信頼していないフォルダーでは起動できず、記録に理由が残る。そのフォルダーで一度 Claude Code を開いて信頼すると、次から起動できる。
- GitHub を読めないとき（`gh` にログインしていない、リポジトリの名前の誤りなど）は、`list` のその自動処理の `error` に出る。
