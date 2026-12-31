<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# blood-foundation：Blood 版の土台

使い方は [blood/README.md](../blood/README.md) と [blood/ARCHITECTURE.md](../blood/ARCHITECTURE.md) にあります。

## できたもの

- 先の試し（[blood-spike.md](blood-spike.md)）と、接着のライブラリ `blood/native/`（rustls・正規表現・文字コード・NFC・環境変数）
- JSON、プロトコルの型の生成器と生成した型、`protocol/tests` の移植
- 時刻・ログ・env ファイル・JS の振る舞い・子プロセス・ファイル・設定・settings・機械の情報の読み方
- HTTP の client・WebSocket・TLS、登録、移転先の問い合わせ
- 主スレッドのイベントループ、待ち受け、Hub との接続、hooks の受け口と中継、制御ソケット
- 状態と起動のループ、Hub のすべての要求の振り分け、コマンドの振り分けと usage
- ビルド（`blood/build.sh`、3 つの実行ファイル、x86-64-v3）と試験（`blood/test.sh`）

## 確かめたこと

- `sh test.sh`：67 件すべて通る（TZ=Asia/Tokyo）。`--asan` は 48 件の時点で流し、漏れの報告なし。そのあとに足した試験は asan で流していない
- asan つきの開発用ビルドで、下の場面の起動から拒否による終了まで流し、漏れの報告なし
- 突き合わせの試験（`exp/rewrite-conformance`）はまだ push されていないので、一時フォルダーを HOME にして Rust 版のリリースビルドと並べた
  - `version`・`setting`・`worktree`・`session`・知らないコマンド：出力と終了コードが一致
  - `register`（偽の Gasho サーバー）：出力と送る内容と `daemon.json` が一致
  - `run`：hello、welcome、ping、切断と再接続、4001 の拒否、そのログが一致
  - hooks：正しい要求・秘密なし・content-type 違い・Origin あり・古いポートの応答コード、`hooks relay`、ソケットのモードが一致
  - SIGTERM：どちらもすぐ 0 で終わる

## 未移植（`// unported` の注記 24 か所）

- Hub からの要求の処理すべて（機能ごとの受け口は `blood/src/daemon/`）と `hub.features`
- 接続のたびに送る状態（sessions・capabilities・automations・予定・repos・token.days・memory・plugin.status）
- hooks：質問と権限の保留、セッションの状態の更新、status line、prompt、Stop でのプラグインへの問い合わせ
- 制御ソケットの全操作
- コマンド：`install`・`doctor`・`service`・`hooks print`/`install`・`antigravity-hooks`・`antigravity-hook`・`attach`・`session`・`worktree`・`automation`・`account`・`update`・`mcp`・`acp-relay`・`mock-agent`・`wasm-check`
- サービスとしての起動（試用中の版を戻す）、登録後のサービスの開始、モックの agent
- agent の検出（`detect_*`・`read_models`）、macOS のメモリー
- `gasho-terminal-host` と `gasho-plugin-host`（入口だけで、`unported:` を出して 1 で終わる）

## Rust 版との違い（分かっているもの）

- 起動の「no claude-plugin …」「Claude Code (…)」「cannot watch the sessions directory」「refresh failed」のログは、その機能が未移植なので出ない
- hooks の応答に `date` ヘッダーを付けず、`connection: close` を付ける
- usage に出る自分の呼び方は、`/proc/self/exe` の道。入れた版の「gasho-daemon」と macOS は未移植
- 子プロセスの標準入力は 4096 バイトずつ書く
- macOS 向けの分岐は型検査だけで、ビルドも実行もしていない

## 自分で決めたこと

- 同時に動く仕事は、状態を持つ主スレッド 1 つと、結果を投げ返すスレッドにする（ロックなし）
- 受け口（hooks・制御）は、スレッドに分けず主スレッドで監視する（所有権つきの値をイベントに入れないため）
- 環境変数は Blood の `Env`（主スレッドだけ）でなく `native/` から読む
- 依存する Blood のパッケージは無し。crate は `native/Cargo.lock` で固定し `--offline` で作る

## 次の作業が知っておくこと

- `exp/rewrite-shim` が push されている。取り込むときは `blood/native` の依存に足して、staticlib を 1 つにする
- `exp/rewrite-conformance` が push されたら `git merge` して通す
- Hub の受け口は `on_hub` の該当の variant を自分で処理するように書き換える。共有ファイル（`daemon.blood`・`dispatch.blood`・`event.blood`）は、なるべく触らない
- コンパイラーの不具合は見つからなかった。使い方で当たったものは ARCHITECTURE.md の「当たった落とし穴」にある
