<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# エージェントへの決まり

Gasho.Daemon で作業するエージェント（Claude Code・Codex など）が守ることです。`CLAUDE.md` は、このファイルを読み込むだけです。Gasho の 10 のリポジトリで、リポジトリ名のほかは同じ文面にしています。

貢献の決まりは [Gasho.Epic の CONTRIBUTING.md](https://github.com/4rtofl/Gasho.Epic/blob/main/CONTRIBUTING.md) に、このリポジトリの必須のチェックと手元で確かめるコマンドは [CONTRIBUTING.md](CONTRIBUTING.md) にあり、エージェントもそれに従います。ここには、エージェントが作業の中で必ず守ることを抜き出します。

## Issue

- Issue は、利用者に頼まれたときだけ、Gasho.Epic にテンプレートの形で立てます。各リポジトリには、Gasho.Epic の Issue につながない Issue を立てません。各リポジトリでの作業は、取りかかる人（エージェントも含む）が、そのリポジトリに sub-issue を立て、Gasho.Epic の親の Issue につなぎます。作業は、その sub-issue で行います
- 内容が、Gasho.Epic の親の Issue を 2 つ以上に分けて進める大きさなら、それらを束ねる親も立てます。束ねる親は、題の先頭に `[EpicGames]` を付け、ラベル `EpicGames` と `board` を付けます。sub-issue が多くても、親の Issue 1 つで済むなら付けません。分け方は、立てる前に利用者に確かめます
- 取りかかるときは、作業を始める前に、作業する sub-issue に自分を Assign し、Status を「In progress」にします。親の Issue（Gasho.Epic の Issue）と、それを束ねる `[EpicGames]` の Issue にも、まだ入っていなければ自分を Assign します。2 人目以降が、同じ親の別の sub-issue に取りかかるときも同じです。親の Issue と、それを束ねる `[EpicGames]` の Issue の Status も、Backlog か Todo なら「In progress」にします。In review まで進んでいるものは戻しません
- sub-issue の無い Issue（計測や調査など、リポジトリの変更が無く、Gasho.Epic の Issue だけで進めるもの）に取りかかるときも、作業を始める前に、その Issue に自分を Assign し、Status を「In progress」にします。それを束ねる `[EpicGames]` の Issue があれば、上の項目と同じように、Assign し、Status を「In progress」にします。起票しただけで取りかからない Issue の Status は変えません

```sh
# 自分を Assign し、Status が Backlog か Todo なら In progress にする
start_issue() { # <リポジトリ> <番号>
  gh issue edit "$2" -R "4rtofl/$1" --add-assignee @me
  id=$(gh api graphql -f r="$1" -F n="$2" \
    -f query='query($r: String!, $n: Int!) { repository(owner: "4rtofl", name: $r) { issue(number: $n) { id status { name } } } }' \
    -q '.data.repository.issue | select((.status.name // "Todo") | IN("Backlog", "Todo")) | .id')
  [ -z "$id" ] || gh api graphql \
    -f query='mutation($issue: ID!) { setIssueStatus(input: {issueId: $issue, statusId: "IS_kgAE"}) { clientMutationId } }' \
    -f issue="$id"
}
# 作業する sub-issue と、その親の Issue。sub-issue の無い Issue なら、すぐ下の行を流さず、<親の番号> をその Issue の番号にする
start_issue <リポジトリ> <番号>
start_issue Gasho.Epic <親の番号>
# 束ねる [EpicGames] の Issue（無ければ何もしない）
games=$(gh api repos/4rtofl/Gasho.Epic/issues/<親の番号>/parent -q .number 2>/dev/null) && start_issue Gasho.Epic "$games"
```

`IS_kgAE` は「In progress」の ID です（値は組織 4rtofl で共通）。

## PR

- ブランチは、このリポジトリに `feat/<sub-issue の番号>-<短い名前>` で作ります。不具合を直すときは `fix/<sub-issue の番号>-<短い名前>` にします。fork からは出しません
- PR の題は、やることを日本語の「〜する」で書き、末尾に `（4rtofl/Gasho.Epic#<親の番号>）` を付けます。題の番号は、Gasho.Epic の親の Issue の番号です
- PR の本文には、作業した sub-issue を `Closes 4rtofl/Gasho.Daemon#<sub-issue の番号>` と書きます。マージで sub-issue が閉じます
- PR の本文には、`## 完了の条件と試験` の節も書きます。閉じる sub-issue の「完了の条件」を同じ番号で並べ、それぞれに `試験：`（確かめる試験のファイルと名前）か `試験にしない：`（わけと確かめ方）の行を書きます。この節が無い・項目の数が合わない・どちらの行も無い項目がある sub PR があると、Epic の PR は通りません（[Gasho.Epic#1105](https://github.com/4rtofl/Gasho.Epic/issues/1105)）
- PR は、作った人が自分を Assign します（`gh pr create --assignee @me`）。Gasho.Epic の Epic の PR には、bot が sub PR の Assignee を足します
- コミットには、エージェントの trailer を付けます（Claude Code なら `Co-Authored-By:` と `Claude-Session:`）
- 自分ではマージしません。マージは、自動マージか人が行います

## ビルドと試験

- Gasho.Daemon・Gasho.GPUI・Gasho.Senju・Gasho.Installer（Rust）、Gasho.Mobile（Gradle・Xcode）、Gasho.iOS（Rust・Xcode）、Gasho.Android（Rust・Gradle）では、ビルドと試験（`cargo build`・`cargo clippy`・`cargo test`、`./gradlew` のテストとビルド、`xcodebuild`）を手元で流しません。手元で流すのは、そのリポジトリの CONTRIBUTING.md の「手元で確かめる」にある軽い確かめ（`cargo fmt --all --check`・`reuse lint` など）だけです。ほかは PR の CI に任せ、落ちたら `gh run view <run> --log-failed` で読んで直します。Gasho.Epic の submodule の中でも同じです
- 実装前に、AI が完了の条件ごとの試験案（前提・操作・期待結果）を要求と照らし、境界値・異常系・誤った実装でも通る例を検討します。sub-issue の「## 実装前の試験レビュー」に試験案と指摘・修正を記録し、実装後に試験コードと照合した結果を PR の「## 試験レビュー」に書きます（4rtofl/Gasho.Epic#2309）
- 完了の条件ごとの試験は、実装より先のコミットに書きます。手元で試験を流すリポジトリでは、実装の前に流して、落ちることを確かめます。上の項目で手元で試験を流さないリポジトリでは、落ちることの確かめは求めません
- 試す前にマージされたくないときは、Draft の PR で CI を回します。sub PR の自動マージは Draft を対象にしません
- できたバイナリが要るとき（画面を撮る、動きを確かめる）は、手元でビルドせず、そのリポジトリの CONTRIBUTING.md の手順で GitHub Actions にビルドさせ、Artifact を `gh run download` で受け取ります
- 利用者が手元でのビルドを頼んだときと、GitHub Actions が使えないときだけ、手元でビルドします

## 承認を待つ Epic の PR を見張る

- Gasho.Epic の Epic の PR（`epic/<親の番号>`）に `review:human` が付いたら、sub PR をすべて出し終えたあとも作業を終えず、監視のタスクで Approve を待ちます。待つのは、Gasho.Epic の `.github/CODEOWNERS` の `*` の行の人の Approve が今の中身に付き、`epic-acceptance` が通るまでです。ほかの人の Approve では通りません
- Approve が付いたら、続けて、Epic の PR がマージされたか（`state` が `MERGED`）を監視のタスクで確かめます
- マージされずに止まったとき（必須のチェックが落ちた、`hold` が付いた、PR が閉じられた、Approve が外れた）は、理由を調べて利用者に知らせます
- 待つあいだは、通知や監視のタスクで待ち、短い間隔で問い合わせ続けません
- 監視のタスクでは、`gh event listen` で待ちます。PR のレビュー・マージ・CI の終わりが届くまで待つコマンドで、sub PR の CI やマージを待つときも同じです。届く出来事に中身は無く、つなぐ前と切れているあいだの出来事は届かないので、つないだ直後と出来事が届くたびに、下の `gh pr view` で今の状態を読みます。ラベル（`hold` など）の付け外しは出来事にならないので、`--timeout` で区切って読み直します。購読は 24 時間で切れ、アカウントごとに数の上限があるので、待ち終えたら `gh event subscription list` で見て、その PR の購読を `gh event subscription delete <ID>` で消します
- `gh event listen` は preview で、gh 2.105.0 以上と、GitHub Event Streams が有効なアカウントが要ります。使えないとき（`gh event` が無い、アカウントで断られる）は、`gh pr view` を間隔を空けて流す監視のタスクで待ちます
- 親の Issue が `bump:patch` で、`review:human` が付かないときは、Approve を待たずに進むので、マージの確認だけをします

```sh
gh event listen --resource https://github.com/4rtofl/Gasho.Epic/pull/<番号> --timeout 30m \
  --event com.github.pull_request.review.submitted.v1,com.github.pull_request.state.changed.v1,com.github.pull_request.check_suite.status.changed.v1
gh pr view <番号> -R 4rtofl/Gasho.Epic --json state,reviewDecision,labels,statusCheckRollup
```

## 貢献の流れを変えるとき

- 貢献の流れ（Issue のテンプレートとラベル、Status、ブランチと PR の書き方、自動マージ、Epic の PR のレビュー、リリース、ルールセットと必須のチェック、手元で確かめるコマンド）を変える作業では、Gasho.Epic の CONTRIBUTING.md も、同じ親の Issue の中で直します。直すのは、Gasho.Epic の sub-issue です。同じ親に、それを受け持つ Gasho.Epic の sub-issue が無ければ、利用者に知らせます
- このリポジトリの必須のチェックや、手元で確かめるコマンドを変えたときは、このリポジトリの CONTRIBUTING.md を、同じ PR で直します
