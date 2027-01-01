<!--
SPDX-FileCopyrightText: 2027 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# 実行ログ

gasho-daemon は、動いているあいだのログをファイルに残します（4rtofl/Gasho.Epic#2232）。いつ、どの版で起動し、なぜつながらず、どこで落ちたかを、あとから読むためのものです。書くのは `gasho-daemon run` だけで、ほかのコマンドと、ACP の中継（[acp-relay.md](acp-relay.md)）は書きません。

書く・読む処理は crate `gasho-log`（`log/`）にあります。Gasho.Senju と Gasho.GPUI も同じ crate を使い、gasho-hub と Gasho.iOS は同じ形のファイルを自分で書きます。

## 場所

| OS | フォルダー |
|---|---|
| Linux | `~/.local/state/gasho/logs/gasho-daemon/`（`XDG_STATE_HOME` があれば、その中の `gasho/logs/gasho-daemon/`） |
| macOS | `~/Library/Logs/gasho/gasho-daemon/` |

- `GASHO_DAEMON_RUNLOG` で変えられます。フォルダーの道を書くとそこへ、`off` と書くとファイルに書きません（`daemon.env` にも書けます）
- `GASHO_DAEMON_CONFIG` で登録のファイルを別の場所に置いた gasho-daemon は、そのファイルの隣の `logs/gasho-daemon/` に書きます。試験や 2 つめの gasho-daemon の行が、いつもの gasho-daemon のものに混ざらないためです
- フォルダーは 700、ファイルは 600 で作ります

ほかのアプリも、最後のフォルダーの名前（`gasho-hub`・`gasho-senju` など）だけを変えて、同じ所に置きます。Windows では `%LOCALAPPDATA%\gasho\logs\<アプリ>\` です。

## ファイルと行

ファイルの名前は `20270102-000.jsonl` のように、日付と番号です。1 行が 1 つの JSON です。

```json
{"at":"2027-01-02T03:04:05.678Z","level":"warn","from":"hub_client","text":"hub: cannot connect to ws://gasho:7740/ws/daemon: IO error: Connection refused (os error 111)"}
```

| 項目 | 中身 |
|---|---|
| `at` | 書いた時刻。UTC で、ミリ秒まで |
| `level` | `error`・`warn`・`info`・`debug`。gasho-daemon は `debug` を書かない |
| `from` | 書いた部分（モジュールの名前）。起動の行は `start`、panic は `panic`、ログ自身の知らせは `gasho_log` |
| `text` | 文。改行は `\n`。8 KiB を超えると切って、`…(+123 bytes)` と残りの大きさを付ける |

- `log!` の行の `level` は、文の言葉（`could not`・`cannot`・`failed` など。`daemon/src/util.rs` の `FAILURES`）で `warn` と `info` に分けます。外れることがあります
- 書けなかった行（ディスクがいっぱい、フォルダーに書けない）は捨てて、gasho-daemon は動き続けます。次に書けたときに、捨てた行の数と理由を残します。次のファイルを作れなかったときは、30 秒おきに作り直します
- 同じフォルダーに 2 つのプロセスが書いても、行は混ざりません。プロセスごとに別のファイルへ書くからです。そのため、**別のプロセスの行とのあいだの順番は、ファイルの順では分かりません**。`at` で比べます

## 切り替えと片付け

- 日付が変わるか、10 MB に達すると、次のファイルに替わります。**日付は UTC** なので、日本では朝 9 時に替わります
- 書き終わったファイルは gzip にします（`20270102-000.jsonl.gz`。`zcat` で読めます）。crate で読むときに展開するのは、1 つにつき 32 MiB までです
- 30 日を過ぎたものを消します。合計が 50 MB を超えたら、古いものから消します。いま書いているファイルは消しません
- 片付けは、起動したときとファイルが替わったときに、別のスレッドでします。gzip にしている途中のものは `20270102-000.jsonl.gz.<16 桁の英数字>.tmp` で、途中で落ちて残ったものは、あとの片付けが消します

フォルダーには、ログのほかに、中身の無いファイルが 2 つあります。同じフォルダーを使うプロセスが、ロックを取り合うためのものです。

| ファイル | 何のロックか |
|---|---|
| `.sweep` | 片付け。1 度に 1 つのプロセスだけがする |
| `.new` | 次のファイルの番号。番号を決めて作るあいだと、gzip にしたものと元のファイルを入れ替えるあいだだけ取る。1 秒待っても取れなければ、書けないときと同じに扱う |

書いているファイルも、書いているプロセスがロックしています。片付けは、ロックの外れたファイルだけを gzip にします。ロックの仕組みが無いフォルダー（一部のネットワークドライブ）では、2 日書かれていないファイルを、書き終わったものと見なします。そこでは、2 日より長く止まっていたプロセスが、gzip にしたファイルを消す直前に書き足すと、その行は残りません。

## 残る行

`log!` の行のほかに、次を残します。

- 起動：`gasho-daemon 1.12.0 started (pid 1234, linux-x64, installed)`
- 停止：`gasho-daemon 1.12.0 stopped (exit code 0)`。この行が無いまま次の起動があれば、落ちたか、止められたかです。登録されて自分を起動し直すとき（[direct-connection.md](direct-connection.md)）は `stopped, to run anew` です
- 起動できなかった理由：`cannot start: …`
- Gasho サーバーにつながらない理由：`hub: cannot connect to <URL>: <理由>`。理由が変わったときと、同じ理由が続くあいだは 10 回ごとに書きます
- panic の場所と理由。panic の行だけは、日付が変わっていても大きさを超えていても、いま開いているファイルに書きます。何かを待つと、落ちるはずのプロセスが止まったままになるためです。書きかけの行とつながらないように改行を先に付けるので、その前に空の行が 1 つ入ることがあります

## 残さないもの

**会話の中身、打った文、hook の本文、プラグインの出力は、ファイルに残しません。** 秘密かどうかを形では見分けられないからです。標準出力には、今までどおり出ます。

- コードでは、残さない部分を `aside(…)`（`daemon/src/util.rs`）で包みます。ファイルでは `…` になります。会話の最初のメッセージから付く名前も同じで、セッションは `named(…)`、端末は `terminal_label(…)` で書くと、ID だけが残ります。行の全部を残さないときは、`log!` の代わりに `log_local!` を使います
- 新しく `log!` を書くときに、外から来た文（会話・画面・プラグイン・打った文）を入れるなら、どれかを使います

トークンや鍵は、書く前に伏せて `…` にします（`log/src/redact.rs`）。

- 値で伏せるもの：この working server のトークン、`GASHO_HOOK_SECRET`、API 接続の鍵
- 形で伏せるもの：`Bearer` などの後ろ、`token=` や `"password":` などの値、URL の `?` から後ろ、`sk-` や `ghp_` などで始まる語、JWT、登録コードの形の語など。例は `log/testdata/redact.json` にあり、Gasho.Hub と Gasho.iOS も同じ例で確かめます
- フォルダーの道、セッションの ID、URL のホストと道は残します
- URL のパスワードに、符号化されていない `/` が入っていると、ふつうの URL と見分けられないことがあります。`https://u:p@q/ss@host/x` の `q/ss` と、`https://u:12/ss@host/x` のパスワードは残ります。逆に、`https://host: ` のようにホストのすぐ後ろに `:` があると、ホストまで伏せます

## 標準出力

標準出力には、今までと同じ形（`2027-01-02T03:04:05.678Z [gasho-daemon] …`）で、すべての行を出します。Linux では `journalctl --user -u gasho-daemon` で読めます。

標準出力がふつうのファイルのとき（macOS の launchd は `~/Library/Logs/gasho-daemon.log` に向けます）は、起動の行と、`warn`・`error` の行だけを出します。このファイルを短くするものが無く、増え続けるためです。すべての行は、上のフォルダーにあります。`GASHO_DAEMON_RUNLOG=off` のときは、ここにもすべての行を出します。
