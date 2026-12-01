# Gasho.Daemon

Gasho の gasho-daemon（Claude Code のセッションを起動し、Gasho サーバーにつなぐマシンごとのプロセス）を、Rust で書くリポジトリです。
全部の機能がそろうまでは、4rtofl/Gasho の `apps/daemon` の TypeScript の gasho-daemon が動いています（切り替えの計画は #11）。

## 中身

| フォルダー | 中身 |
|---|---|
| `daemon/` | Rust の `gasho-daemon`。TS 版から段階ごとに移している途中（#11）。今は Gasho サーバーへの登録とつなぎ方、セッションの一覧、hooks と status line の報告の受け口（#2）、会話・トークン・ファイル・git・スキル（#3）、セッションの起動・文字の入力・名前の変更・終了・削除、worktree の削除、`gasho-daemon session`・`worktree`・`attach`（#4）、Codex のセッション（#6）、休止と再開・フォーク・過去の会話からの再開・モデルの一覧・フォルダーとリポジトリの操作（#5）、プラグインの daemon の部分（#7） |
| `terminal-host/` | `gasho-terminal-host`。セッションの端末、status line の中継（`statusline-relay`）、worktree の hook（`worktree-guard-hook`） |
| `protocol/` | Gasho の protocol の Rust の型（`gasho-protocol`）。TypeScript の protocol から作る。4rtofl/Gasho.Hub#2 のあとで Gasho.Hub に移す（`protocol/README.md`） |
| `protogen/` | protocol の JSON Schema から Rust の型を作る道具。`protocol/` と一緒に Gasho.Hub に移す |

`terminal-host/` は、4rtofl/Gasho の `apps/daemon/terminal-host` から履歴ごと移したものです。Rust 版に切り替えるまでは、配っている gasho-daemon は Gasho の側をビルドして使います。Gasho の側を直したときは、ここにも同じ直しを入れます。

## 確かめ方

Rust の版は `rust-toolchain.toml` で決めています。CI は、次の 3 つを Linux（x64）と Mac（arm64）で流します（fmt は Linux だけ）。

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

protocol の型（`protocol/src/generated.rs`）は、CI の `protocol` の job が、`protocol/generate.sh` で作り直したものと同じかを確かめます（Node.js が要ります）。
