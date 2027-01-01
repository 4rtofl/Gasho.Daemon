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
| Windows | `%LOCALAPPDATA%\gasho\logs\gasho-daemon\` |

- `GASHO_DAEMON_RUNLOG` で変えられます。フォルダーの道を書くとそこへ、`off` と書くとファイルに書きません（`daemon.env` にも書けます）
- `GASHO_DAEMON_CONFIG` で登録のファイルを別の場所に置いた gasho-daemon は、そのファイルの隣の `logs/gasho-daemon/` に書きます。試験や 2 つめの gasho-daemon の行が、いつもの gasho-daemon のものに混ざらないためです
- フォルダーは 700、ファイルは 600 で作ります。Windows では、フォルダーを本人と SYSTEM だけのものとして作り、ファイルはそれに従います
- `gasho-daemon uninstall`（Windows）は、ログを消しません

ほかのアプリも、最後のフォルダーの名前（`gasho-hub`・`gasho-senju` など）だけを変えて、同じ所に置きます。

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
- Gasho サーバーにつながらない理由：`hub: cannot connect to <URL>: <理由>`。理由が変わったときと、同じ理由が続くあいだは 10 回ごとに書きます。理由は、つなぐ前なら OS や HTTP のもの（`Connection refused`、`HTTP error: 404 Not Found`）、つないだ後なら WebSocket の終わりのコードと、Gasho サーバーの言った理由（`closed before it was taken (4001 invalid credentials)`）です
- panic の場所と理由。panic の行だけは、日付が変わっていても大きさを超えていても、いま開いているファイルに書きます。何かを待つと、落ちるはずのプロセスが止まったままになるためです。書きかけの行とつながらないように改行を先に付けるので、その前に空の行が 1 つ入ることがあります

## 残さないもの

**会話の中身、打った文、hook の本文、プラグインの出力、ほかのプログラムやサーバーの言った文は、ファイルに残しません。** 秘密かどうかを形では見分けられないからです。エラーの文も同じです。エージェントや端末のコマンドは、渡された文をエラーに写すことがあります。標準出力には、今までどおり出ます。

ファイルでは、その部分が `…` になります。代わりに、標準出力には無いものを足して、何が起きたかを読めるようにします。

| 何の行か | ファイルに残るもの |
|---|---|
| 名前だけのセッションと自動処理 | ID（`… (1f0c…)`）。起動の途中のセッションは、端末の名前の末尾 |
| コマンドの失敗 | 終了コード（`… (exit code 1)`）か、時間や大きさの上限で止めたこと。始められなかったときは、OS のエラーをそのまま |
| Codex・Antigravity・Qwen Code が返したエラー | エラーのコード（`… (code -32600)`）。切れた・時間切れは、そのまま |
| Codex・Antigravity・Qwen Code を起動できない・セッションを開けない理由 | どの段階で失敗したかと、そのコード（`codex app-server daemon start: … (exit code 1)`、`initialize: … (code -32600)`、`thread/start: … (code -32600)`）。モデル・思考レベル・モードの切り替えを断られたときは `session/set_config_option: … (code -32603)`。ソケットにつながらないときは、OS のエラーをそのまま |
| 頼んだモデルや Effort が無いという理由 | 頼んだ値（`モデル「gpt-x」は、この working server の Codex にありません。あるのは … です。`）。エージェントの挙げた候補と、エージェントが言った今のモデル・モードは残さない |
| 端末のホストが起動しない理由 | 端末の名前の末尾と、終了コードかシグナル。答えないまま時間が過ぎたときは `(timeout)`（標準出力には無い） |
| 読めなかった JSON のファイル | どこが読めないか。型に合わない値は、引用の代わりに行と桁（`… (a value that does not fit, at line 2 column 9)`） |
| Gasho サーバーの言った理由 | WebSocket の終わりのコードか HTTP の状態。理由は、Gasho サーバーがいつも同じ言葉で返すもの（`daemon/src/hub_client.rs` の `HUB_SAYS`）だけを残す |
| つながったあとで、どちらも閉じずに切れた理由 | OS や WebSocket のエラーを足す（標準出力は `hub: disconnected (1006 )` のまま） |

ほかのプログラムの文や名前を文字列に混ぜるときは、**混ぜる所で**次の関数で包み、`log!` にはその文字列をそのまま渡します。`log!` の所で初めて包むと、どこまでが gasho-daemon の言葉かを見分けられず、全部を `…` にするしかなくなるからです（そうしている行も残っています。何をしようとして失敗したかと ID は、行の残りで分かります）。包んだ文字列を人への返事に使うときは `shown(…)` で元の文に戻します。

コードでは、次の関数（`daemon/src/util.rs`）で書き分けます。

- `aside(…)`：標準出力だけに出す部分。外から来た文（会話・画面・プラグイン・打った文・ほかのプログラムやサーバーのエラー）を `log!` に入れるときは、必ずこれで包む
- `filed(…)`：ファイルだけに残す部分。標準出力の文は変わらない
- セッションや自動処理は、標準出力に名前と ID の両方を出すなら `named(…)`、名前だけを出すなら `by_name(…)`。端末は `terminal_label(…)`
- エラーは `RunError` と `RpcError` の `logged()`。どの段階のものかを足すなら `at_stage(…)`。JSON を読めなかったときは `json_error(…)`、panic の理由は `panic_reason(…)`。Gasho サーバーの理由は `said_by_hub(…)`
- 長さで切る文は、`shown_and_kept(…)` で標準出力の文とファイルの文に分けてから、それぞれを切る。包んだまま切ると、印が欠けて見分けられなくなる
- 行の全部を残さないときは、`log!` の代わりに `log_local!`

トークンや鍵は、書く前に伏せて `…` にします（`log/src/redact.rs`）。

- 値で伏せるもの：この working server のトークン、`GASHO_HOOK_SECRET`、API 接続の鍵
- 形で伏せるもの：`Bearer` などの後ろ、`token=` や `"password":` などの値、URL の `?` から後ろ、`sk-` や `ghp_` などで始まる語、JWT、登録コードの形の語など。例は `log/testdata/redact.json` にあり、Gasho.Hub と Gasho.iOS も同じ例で確かめます
- フォルダーの道、セッションの ID、URL のホストと道は残します
- URL のパスワードに、符号化されていない `/` が入っていると、ふつうの URL と見分けられず、次のものは残ります
  - `https://u:p@q/ss@host/x` の `q/ss`
  - `https://u:12/ss@host/x` のパスワード。`/` の前が、数字だけか、数字のあとに `:` `,` `.` `;` `)` `]` `}` `'` が続くだけのときは、ポートと見なすためです
  - `https://u:pa/ss?x@host/y` の `ss`（`https://…/ss?…` になります）
- 逆に、ホストの後ろの `:` に続くものがポートに見えないと、ホストまで伏せます。`https://host: ` のように数字が無いときと、`（http://host:7740）に` のように、ポートのすぐ後ろに上の記号でない文字が続くときです

## 標準出力

標準出力には、ファイルに残すようになる前と同じ文を、同じ形（`2027-01-02T03:04:05.678Z [gasho-daemon] …`）で、すべての行を出します。Linux では `journalctl --user -u gasho-daemon` で読めます。トークンや鍵は、標準出力でもファイルと同じように伏せます。

標準出力がふつうのファイルのとき（macOS の launchd は `~/Library/Logs/gasho-daemon.log` に、Windows の gasho-daemon-service は `%LOCALAPPDATA%\gasho\daemon\gasho-daemon.log` に向けます）は、起動の行と、`warn`・`error` の行だけを出します。動いているあいだ、このファイルを短くするものが無く、増え続けるためです。すべての行は、上のフォルダーにあります。`GASHO_DAEMON_RUNLOG=off` のときは、ここにもすべての行を出します。
