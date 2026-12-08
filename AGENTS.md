# エージェントへの決まり

Gasho.Daemon で作業するエージェント（Claude Code・Codex など）が守ることです。`CLAUDE.md` は、このファイルを読み込むだけです。決まりの中身は [Gasho.Epic の `AGENTS.md`](https://github.com/4rtofl/Gasho.Epic/blob/main/AGENTS.md) と同じです。

## Issue

- 変更は、どのリポジトリのものでも、Gasho.Epic（[4rtofl/Gasho.Epic](https://github.com/4rtofl/Gasho.Epic)）の Issue から始めます。このリポジトリには Issue を立てません。このリポジトリでの作業は、Gasho.Epic のトリアージの bot が sub-issue として立てます（[Gasho.Epic の README の「Issue の分け方」](https://github.com/4rtofl/Gasho.Epic#issue-の分け方)）。作業はその sub-issue で行います
- Issue に取りかかるときは、作業を始める前に、作業する sub-issue に自分を Assign し、Status を「In progress」にします。親の Issue（Gasho.Epic の Issue）も、最初の sub-issue に取りかかるときに、同じようにします

```sh
gh issue edit <番号> -R 4rtofl/<リポジトリ> --add-assignee @me
gh api graphql \
  -f query='mutation($issue: ID!) { setIssueStatus(input: {issueId: $issue, statusId: "IS_kgAE"}) { clientMutationId } }' \
  -f issue="$(gh issue view <番号> -R 4rtofl/<リポジトリ> --json id -q .id)"
```

`IS_kgAE` は「In progress」の ID です（値は組織 4rtofl で共通）。決まりの元は [Gasho.Epic の README の「Issue を担当する」](https://github.com/4rtofl/Gasho.Epic#issue-を担当する) です。

## PR

- PR の本文には、作業した sub-issue を `Closes 4rtofl/Gasho.Daemon#<番号>` と書きます。マージで sub-issue が閉じます
