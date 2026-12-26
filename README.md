<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

<p align="center">
  <a href="https://gasho.app">
    <img src="./assets/readme/logo.svg" width="76" height="76" alt="Gasho ロゴ" />
  </a>
</p>

<h1 align="center">Gasho Daemon</h1>

<p align="center">
  <strong>各マシンで AI コーディングエージェントのセッションを動かす、Gasho の常駐プロセス</strong>
</p>

<p align="center">
  <a href="https://github.com/4rtofl/Gasho.Daemon/releases"><img src="https://img.shields.io/github/v/release/4rtofl/Gasho.Daemon?label=release&color=08C" alt="最新リリース" /></a>
  <img src="https://img.shields.io/badge/license-MPL--2.0-08C" alt="License: MPL-2.0" />
  <img src="https://img.shields.io/badge/macOS%20%7C%20Linux-4493F8" alt="対応 OS: macOS, Linux" />
  <a href="https://github.com/4rtofl/Gasho.Daemon"><img src="https://img.shields.io/github/stars/4rtofl/Gasho.Daemon?style=flat&label=%E2%98%85&color=08C" alt="GitHub stars" /></a>
</p>

<p align="center">
  <sub><strong>日本語</strong> · <a href="./README.en.md">English</a></sub>
</p>

<p align="center">
  <a href="https://gasho.app/download/"><strong>ダウンロード</strong></a> ·
  <a href="https://gasho.app/docs/">ドキュメント</a> ·
  <a href="https://gasho.app">公式サイト</a> ·
  <a href="https://github.com/4rtofl/Gasho.Epic/issues">Issues</a>
</p>

```mermaid
flowchart LR
  app["Gasho アプリ"] <--> hub["Gasho サーバー<br/>gasho-hub"]
  hub <--> d1
  hub <--> d2
  subgraph m1["マシン A"]
    d1["gasho-daemon"] <--> a1["Claude Code / Codex<br/>Antigravity / Qwen Code"]
  end
  subgraph m2["マシン B"]
    d2["gasho-daemon"] <--> a2["Claude Code / Codex<br/>Antigravity / Qwen Code"]
  end
```

**`gasho-daemon`** は、Claude Code・Codex・Antigravity・Qwen Code のセッションを起動し、管理する常駐プロセスです。エージェントを動かすマシンごとに 1 つ入れ、自分の Gasho サーバー（`gasho-hub`）につなぎます。画面での操作には [Gasho アプリ](https://github.com/4rtofl/Gasho.GPUI)を使います。

## 主な特徴

- **4 つのエージェントを同じ画面から使える。** セッションの起動・休止・再開・フォークを受け持ち、会話や確認の依頼を Gasho アプリに届けます。
- **hooks で Claude Code の状態を受け取る。** 権限の確認や質問を Gasho の画面に出します。hook の報告は、持ち主だけが使える Unix socket で受けます。
- **きっかけに合わせてセッションを始める。** PR のレビュー、CI の終了、コメント、決まった時刻などをきっかけに、セッションを起動して文を送れます。
- **エージェントに Gasho の道具を渡す。** 内蔵の MCP サーバーを通じて、エージェントが返答に図を入れたり、作業の工程を画面に出したりできます。
- **ログインは各 CLI に任せる。** Claude Code・Codex・Antigravity のアカウントを複数保存して使い分けられます。ログインの認証情報は各 CLI が管理し、`gasho-daemon` は読みません。
- **更新に失敗したら前の版に戻る。** 更新は画面かコマンドから始めます。新しい版が試しの期間に止まると、次の起動で前の版に戻ります。

## 対応環境

| OS | 常駐の仕組み |
| --- | --- |
| **macOS**（Apple シリコン） | launchd のエージェント |
| **Linux**（x86_64） | systemd のユーザーサービス |

動かしたいエージェントの CLI は、同じマシンに入れてログインしておきます。Qwen Code では、使うモデルも[設定ファイル](./docs/qwen-code.md)に書きます。エージェントごとの機能差は [エージェント対応表](https://gasho.app/agents/) を参照してください。

<p>
  <a href="https://code.claude.com/docs/ja/overview"><kbd>Claude Code</kbd></a> &nbsp;
  <a href="https://github.com/openai/codex"><kbd>Codex</kbd></a> &nbsp;
  <a href="https://antigravity.google/"><kbd>Antigravity</kbd></a> &nbsp;
  <a href="https://github.com/QwenLM/qwen-code"><kbd>Qwen Code</kbd></a>
</p>

## インストール

アプリや Gasho サーバーとまとめて入れる場合は、**[Gasho Installer](https://gasho.app/download/)** を使います。`gasho-daemon` だけを入れる場合は、次の手順で進めます。

1. Gasho サーバーのマシンで `gasho-hub pair` を実行し、登録コードを発行します。サーバーがまだ無ければ、先に [Gasho.Hub](https://github.com/4rtofl/Gasho.Hub) を入れます。

2. エージェントを動かすマシンで、`<URL>` と `<登録コード>` を置き換えて実行します。同じマシンのサーバーにつなぐなら、URL は `http://127.0.0.1:7742` です。

   ```sh
   curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh -s -- --server <URL> --code <登録コード>
   ```

3. 新しいシェルを開き、Claude Code の hooks を設定して、足りないものが無いか確かめます。

   ```sh
   gasho-daemon hooks install
   gasho-daemon doctor
   ```

`hooks install` は、`~/.claude/settings.json` に Gasho の hooks を書き足します。

> [!IMPORTANT]
> `http://` の URL では通信が暗号化されません。別のマシンのサーバーにつなぐときは、Tailscale のアドレスか `https://` の URL を使ってください。くわしくは [Gasho サーバーの URL](./docs/install.md#gasho-サーバーの-url) にあります。

## 主なコマンド

| コマンド | すること |
| --- | --- |
| `gasho-daemon doctor` | 必要なものがそろっているかを確かめる |
| `gasho-daemon session list` | Gasho が起動したセッションを一覧する |
| `gasho-daemon session launch --cwd <フォルダー> --prompt <指示>` | セッションを起動して指示を送る |
| `gasho-daemon session send <名前> --text <文>` | 起動済みのセッションに文を送る |
| `gasho-daemon attach <名前>` | セッションの端末を開く |
| `gasho-daemon worktree remove <フォルダー>` | worktree を、中のセッションごと片付ける |
| `gasho-daemon automation list` | 自動処理を一覧する |
| `gasho-daemon update` | 最新の版に更新する |

`session launch` は、`--agent codex` のように指定すると Claude Code のほかのエージェントを起動します。すべてのコマンドと引数は `gasho-daemon help` で見られます。

## ドキュメント

公式サイト：

- [クイックスタート](https://gasho.app/docs/)：導入から最初の指示送信まで
- [自動処理](https://gasho.app/automations/)：レビュー・CI・時刻をきっかけにした起動
- [仕組み・プライバシー](https://gasho.app/how-it-works/)：データの流れとセルフホスト構成
- [トラブルシューティング](https://gasho.app/docs/troubleshooting/)

このリポジトリ：

- [入れ方と更新](./docs/install.md)
- [アカウントの認証情報の守り方](./docs/accounts.md)
- [Qwen Code のセッション](./docs/qwen-code.md)
- [Codex のセッションを codex-acp で動かす](./docs/codex-acp.md)
- [ACP のエージェントの中継](./docs/acp-relay.md)

## 開発・コントリビュート

Gasho はポリレポ構成です。Issue の管理と全リポジトリ共通の決まりは [4rtofl/Gasho.Epic](https://github.com/4rtofl/Gasho.Epic) にあります。

- 貢献のルール・CI チェック：[CONTRIBUTING.md](./CONTRIBUTING.md)
- リポジトリの中身・試験・技術メモ：[docs/development.md](./docs/development.md)
- リリース・署名・公証・更新の仕組み：[docs/release.md](./docs/release.md)
- wasm のプラグイン：[docs/wasm-plugins.md](./docs/wasm-plugins.md)
- プラグインの hub の部分を動かす `gasho-plugin-host`：[docs/plugin-host.md](./docs/plugin-host.md)
- AI を呼ばずに画面を確かめるモック：[docs/mock-agents.md](./docs/mock-agents.md)

## ライセンス

[Mozilla Public License 2.0 (MPL-2.0)](./LICENSE) で公開しています。ロゴは [Twemoji](https://github.com/twitter/twemoji) の絵文字を改変したもので、CC BY 4.0 です。同梱した第三者のファイルのライセンス本文は [`LICENSES/`](./LICENSES/) にあります。
