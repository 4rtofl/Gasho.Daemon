<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# Blood 版の統合と仕上げの見直し（blood-final）

書いた人の報告に頼らず、手本の Rust と照らして直した記録です。

## 取り込み

- codex-acp（`exp/rewrite-blood-b`）と、Antigravity・Qwen・mock-agent の中身は、このブランチの元に入っていました。`exp/rewrite-blood-c`（手元のブランチ）と `origin/exp/rewrite-blood` に、確かめた時点で新しいコミットはありません。`status/blood-agents.md` はありません

## 残っていた差

- `inputs_to_type` に Antigravity・Qwen・codex-acp の待ち入力の数を足した
- 起動時の `prune_attachments`：保存ファイルを読んで ID を集める形にした（前は、ファイルの文字列に含まれれば残した）
- component が起動した Antigravity・Qwen の、既定値と警告を Codex と同じにした

## 照らし合わせて直した主なもの

- Antigravity・Qwen：日付の数字が長いと桁あふれで止まる、保存ファイルの巨大な値と不正な UTF-8、終わったスレッドが溜まる、読み取りスレッドを起こせないと返らない、モデルを読むだけの起動が中継で動く、止まらないシェルコマンドの記録、質問の順
- ACP の接続と中継：孫プロセスが出力を持つと接続のスレッドが終わらない、u64 の最大値の id、エージェントが出力し続けると期限が効かない、fd と子プロセスの残り
- mock-agent：取り消しと次の prompt の順、道具の呼び出し中にキーと信号を読めない、入力で止まる箇所
- component の子プロセス：捨てた子の fd が残り guest の stream が閉じない、終わった子のグループへのシグナル
- plugin の呼び出しに `SessionWire.run` が無かった。利用上限を、動いている codex-acp から先に読むようにした。logout の `stoppedTurns` に codex-acp のターンを数える
- **`Poll.wait` が期限より前に 0 件で返ると、時間切れにしていた**（`net/conn.blood`）。接続した直後に `hub: nothing came from … for 90 seconds` を出して切り、送るはずのメッセージが届かないことがありました。期限まで待ち直します

## 突き合わせ（331 場面、`--jobs 4`）

- 最後の実行：325 が一度で通り、3 が流し直しで通り（`control/483`・`launch/829`・`tokens/251`）、3 が 3 回とも**落ちた**（`agents/antigravity-interrupt`・`qwen-interrupt`・`codex-interrupt`）
- 中断の 3 場面の原因：手本の Hub の接続は Nagle が有効で、2 つ目の入力の `command.result` が約 40 ms 遅れるため、記録では代役の最初の文（30 ms 後）が中断より先になっています。手本の Rust も、`connect` に `TCP_NODELAY` を付ける共有ライブラリを `LD_PRELOAD` すると 3 回とも落ち、付けなければ 3 件とも通りました（試験の写しに `LD_PRELOAD` を足して確かめた）。待ちを足すだけになるので、Blood 版は変えていません。試験の側の時機への依存です
- 流し直しになった場面は、手本と Blood を同じ条件（`control`・`tokens`・`launch/829`、`--jobs 8`、6 周ずつ）で流しました
  - `control/483`：手本も 1 回落ち、差分は Blood と同じでした（会話の記録を読む前の一覧が送られる）
  - `launch/829`：手本も 1 回落ちました
  - `tokens/251`：**落ちた**のは全場面の実行の 1 回で、6 周では手本も Blood も落ちませんでした。原因は分かっていません
- この前の全場面の実行（待ちの直しの前）では 8 場面が 1 回目に**落ち**（`agents/antigravity-switches`・`background/168`・`browser/open`・`claude-status/46`・`permissions/288`・`session-cli/attach`・`session-cli/schedule-fires`・`typing/423`）、直した後はこの 8 場面が同時 8 本の 3 周とも一度で通りました

## 試験

- 計算量の直しを入れた後の全試験（`--all-reaching`、`gasho.daemon.` とそれ以外の 2 組を並列、キャッシュは別、`HOME` などは一時フォルダー）：**2,322 件（772 + 1,550）がすべて通過**。本物のネットワークが要る 1 件は飛ばします。件数は `--list` の全体と一致しました
- 1 回目は 7 件が**落ちました**（`gitgraph` 2 件、`token_days` 3 件、`tokens` 1 件、`sessions` の fork 1 件）。`Map.update_or_insert_str` は、キーが無いとき `make` の値を入れるだけで `update` を呼ばず、今回の直しで最初の 1 件が消えていました。`contains_str` と `modify` に直しました
- 突き合わせ（`agents`・`codex`・`codex-sessions`・`launch`・`managed`・`tokens` の 87 場面、`--jobs 4`）：86 が一度で通り、`agents/codex-interrupt` が 3 回とも**落ちました**（`exp-blood-agents` が調べています）
- 4,000 項目の会話を開き直す試験（codex-acp: an older page shows the turns before …）は、単独で 372 ms でした（直す前は 23.5 秒と聞いています。`--engine native`。ASan では測っていません）
- 計算量の直しの後は、`--asan` と macOS 向けの型の検査を流していません

## 対応表

- Rust の試験 2,294 件（`cargo test --workspace -- --list`。ソースの `#[test]` も 2,294 件）が、`status/tests-*.tsv` に 1 件ずつあります。漏れ 0、重なり 0、`unported` 0。ported 2,280、skipped 13、conformance 1
- 指示の 2,298 件との差 4 件は、数え方の元が分かりません
- `skipped` の 13 件は、ロックや複数スレッドを持たない作りで起きない場面、型の生成元の形だけを見る試験、Rust の試験の道具の確かめです
- 無作為の 30 件を読み、6 件が弱かったので直しました
- `// unported`・空の実装・決め打ちの答えは、`blood/src` の試験以外に見つかりませんでした

## 違うまま残したもの

- Antigravity・Qwen のターンは最後に始まったものだけを持つ。`process` の `run` は出力の上限ですぐ止める。終了の文に ` (core dumped)` が無い
- 保存ファイルの任意の欄の型が違うとき、その欄を無視する（手本はファイル全体を読み失敗にする）。→ 直した（下の「差の仕分け」）
- codex-acp のアカウント用プロセスは、すぐ SIGKILL する（手本は 3 秒待つ）
- 中継の Hello の型違いと不正な UTF-8 を通す
- `status/blood-review.md` の残り（zellij、release の manifest、OS の詳細が無いエラー文、app-server の停止など）

## 確かめていないこと

- 今回直した所の専用の試験（特に usage.get の codex-acp の経路、`SessionWire.run`、`Poll.wait` の待ち直し）
- `wasm-shim/tests/host.c` に足した確認
- 本物の Gasho サーバー、実物の agy・qwen・codex-acp、macOS での実行
- `Poll.wait` が早く返る理由（子の終了のシグナルという推測まで）

## 計算量の洗い出し（計測の前の直し）

手本より多く写す・探し直す所を、`blood/src` の試験以外で洗い出しました。機械検索と、受信・会話の記録・画面・JSON まわりの読みによるもので、全ファイルは読んでいません。手本の行を確かめていない所があります。

### 直した

| 場所 | 直す前 | 手本 |
| --- | --- | --- |
| `antigravity/inner.blood` `Session.put`・`keep` | 1 項目ごとに列を丸ごと写す | push と drain |
| `antigravity/hear.blood` `on_update`・`on_child_update`・`name_of_tool`・web 検索のまとめ | 更新ごとにセッションや会話を丸ごと写す | その場で更新（antigravity.rs:3915・4206） |
| 同・発言の断片の足し込み、`session_message`、`take_kept` | 断片ごとに文字列を作り直し、二乗 | `push_str` |
| `antigravity/say.blood`・`ops.blood`・`load.blood`・`sessions.blood` の送信・ターン終了・回答・中断・削除・ページ・fork・一覧・休止 | セッション全体を写す | 借りるか、必要な欄だけ |
| 同・`history_as`・`hibernate_idle`・`detach_all`・`attach_relays` | Vec の包含確認などで二乗 | HashSet・その場の push |
| `codex/acp_relay.blood`・`acp_rpc.blood` の行の読み | 1 行ごとに残りを写し、長い行は先頭から探し直す | BufReader |
| `codex/sessions_ops.blood` `list_job` | 他の全フォルダーの一覧を写す | insert |
| `daemon/antigravity.blood` `fill_record`、`sessions_said.blood` `record_page`・`keep_records`・`joined`・`without_reminders` | 記録を丸ごと写す、二乗 | ページ分だけ・線形 |
| `daemon/sessions_track.blood` `emit_sessions`・`emit_repos` | 挿入ソート、文字列の作り直し | ソートと push |
| `daemon` の周期の処理（画面の対象、会話の読み、トークンの数え、登録の反映、一覧の応答） | セッションごとの線形探索で二乗 | IndexMap。ループの中の索引にした |
| `daemon/shells.blood`・`plugins_node.blood`・`plugins_runs.blood`・`components/process.blood` | 受信・部分書き込みごとに残りを写す | read_until・write_all |
| `hub/hub.blood` `send_gained` | 1 件ごとに送信待ちの列を写す | VecDeque |
| `net/http.blood`・`setup/release.blood` の chunked 本文 | 受信ごとに先頭から解き直す | 逐次 |
| `browser/cdp.blood`、`accounts/stdio_rpc.blood`、`ask_copy/agy.blood`、`terminal_host/*`、`sessions/plan_usage.blood` の行の読み | 受信ごとにバッファーを写して先頭から探す | 行読み |
| `core/listen.blood`・`daemon/control_in.blood`・`hooks_in.blood` | 受信ごとに受信済みの全部を写し、改行を先頭から探す | 逐次 |
| `sessions/screen.blood` `read_screen` | escape 1 つごとに画面全体を検証 | 1 回の走査 |
| `sessions/transcript.blood` `workflow_name`、`token_days.blood`、`files/graph.blood`、`core/json.blood`・`js.blood` | 部分木や表を写す | 借りる・その場で足す |

### 直していない

| 場所 | Blood | 理由 |
| --- | --- | --- |
| `antigravity`・`codex` の `Inner.index_of`・`find`、`sessions/managed.blood` の検索、`daemon` の 1 件の更新の中の `tracked_index`・`conv_index` | セッション数に線形（手本は表で O(1) の所がある） | 状態の型に索引を足す作り替えが要る。比べるのは ID の文字列だけで、写しは起きない |
| `hooks/hooks.blood` の chunked の要求 | 受信ごとに解き直す | 手元の hook は Content-Length を使う。上限 4 MB |
| `sessions/transcript.blood`・`tokens.blood` の改行の無い長い行、`sessions/turns.blood` `begun_by`、`files/repos.blood` の `contains`、`codex/map.blood` `transcript_of`、`sessions_said.blood` `said_in_pages`、`turns_now` などの全ターンの複製 | — | 手本も同じ計算量 |
| `net/ws.blood`、HTTP のヘッダー待ち、`browser/download.blood`・`process.blood`、`g2rusl`・`g2`・`visuals`、`sessions_busy.blood` `note_prompts`、`shells.blood` `flush_tx`、状態ファイルの全件の書き直し | — | 量に上限がある |

## 順の試験（`a message sent while agy works joins the turn`）

変えていません。Blood 版は、出力を読むスレッドがそのまま状態のロックを取って記録し、主スレッドを経由する列はありません。手本（`acp_rpc.rs` の読み手がハンドラーを直接呼ぶ。`input` は届いた行を先に処理しない）にも、本番では同じ競争があります。手本の試験が落ちないのは、代役と daemon が 1 本のスレッドで動くためと読んでいます（実行では確かめていません）。

## 差の仕分け（仕上げ、2027-01-03）

`status/blood-*.md` の「違うまま残したもの」「Rust 版との違い」「unported」「残り」を、今のコードと手本に当てて分けました。「済」は直したか、古くなって済んでいたものです。

### 済んだもの（今回直した）

| 差 | 出所 | 確かめた試験 |
| --- | --- | --- |
| component の `files.*` と `sessions.messages` の記録の読み、前の会話の値の読み、長い返答の送信を主ループの外へ | review・final | `imports_tests`・`sessions_tests`・`listen_tests`（`sessions.messages` は試験なし） |
| `process` の `run` の出力の上限の止め方、` (core dumped)` | final | `components/process_tests` |
| zellij の印（入力のスレッドが zellij と知らなかった） | review | `sessions_busy_tests` |
| OS と I/O と JSON のエラー文の後半 | review・session-read | `io_words_tests` ほか。`attach` の文とログだけの所は試験なし |
| `wasm-check` の出力のキーの順 | plugins | `components/check_tests` |
| plugin-host の `check` の木、終了時の待ち、`attach` の書き込み失敗の文、`repo_files` の O_NOFOLLOW、`Views.resume` | review | 終了の待ち以外は試験なし（起こす部品が無い） |
| 添付の 200 以外で 8 MiB 超の文、retire 中の部品が早く閉じる | plugins・review | `attachments_tests`・`replace_tests` |
| hooks の応答の `date` | foundation | `hooks_in_tests` |
| G2RUSL の誤った名前の小文字化、`createTarget` と `stopScreencast` の順 | visual | `unit_tests`・`behaviour_tests` |
| `file.get`・`media.get` が最初の会話の読みを待たない | repo | `sessions_tests` |
| 保存の一覧から消えたアカウントの app-server が止まらない | review | `codex_daemon_tests` |
| セッション・会話・managed の検索を表引きに | final（計算量） | 見え方は変わらないので、既存の試験 |
| 対応表の `tests-mcp.tsv` の 8 行 | — | 名前の突き合わせで 0 件 |
| `usage.get` の codex-acp の経路、`SessionWire.run`、`Poll.wait`、タイマーの上限、大きすぎる hook、作れない正規表現の専用の試験 | review・final | 各 `_tests` |

### 済んでいたもの（直す必要が無かった）

release の manifest の不正な platform の名前、`daemon.status` の `home` と `update`、usage の自分の呼び方、`AskCopies.stop_all()`、`github_of`・`repos_of`・`worktree_of` の git（別スレッドで、手本と同じ秒数を覚える）、`unported:`（`grep` で 0 件）。

### まだ違うもの

| 差 | なぜ残したか |
| --- | --- |
| 追記の読みで、手本は 1 MiB ごとに yield する | 言語に yield が無い（解析は手本も主スレッド） |
| hooks の応答が 64 KiB を超えると、接続を残さず閉じる（手本は残す） | 長い返答は別スレッドで送って閉じる作り。応答に `connection: close` は付かない |
| HTTP として壊れた hooks の要求は、応答せず閉じる（手本は 400 などを返す） | 今回の前からの差。接続を残すかどうかとは別 |
| hook の保留中に、同じ接続で先に次の要求が届いていて client が閉じると、保留をすぐ取り下げる | Claude Code は重ねて送らないので、試していない |
| orchestration の先読みで取れなかった記録は、主スレッドで読む | 一覧を作った後に会話が変わったときだけ |
| `sessions.read_ahead` を使わない記録の読み（`steps_in` の会話のページ） | 手本も会話を追いかけて読む所で、今回の範囲外 |
| `daemon.mjs` の有無の確認（`lexists`）は主スレッド | `stat` 1 回 |
| codex-acp・中継・Antigravity・Qwen の差 | Codex・ACP の担当の範囲 |
| 中断の 3 場面（`agents/*-interrupt`） | 代役との時間の違い（`blood-agents.md`） |
| macOS は型の検査だけで、今回の直しの後は流し直していない | 実機が無い |

### 今回直した（追加の直し）

| 差 | 試験 | 直す前に落ちたか |
| --- | --- | --- |
| hooks の応答を keep-alive にする（`connection: close`、HTTP/1.0、続けての要求、分けて届く要求、途中で切れた接続、時間切れが無いこと、終了時の後始末）。制御ソケットは手本も 1 行 1 接続なので変えていない | `hooks_in_tests`（2 件） | 落ちた |
| orchestration の記録の読みを作業スレッドで行う | `orchestration_ahead_tests`、既存の orchestration の試験 | 足した試験は、直す前には無い仕組みを使うので流していない |
| 保存ファイルの欄の型違いで、手本と同じくファイル全体を読まない（subtasks・handoffs・automation-events・copy.json） | `orchestration_tests`・`reactions_tests`・`ask_copy/left_tests` | 落ちた |
| `automations.json`・`automation-runs.json` の一覧が一覧でないときのログ | なし（ログだけの差） | — |
| `daemon.mjs` の保存と古い版の削除を別スレッドで行う | `plugins_tests` | 落ちた |
| フォルダーを作れないときの文（途中がファイルなら `Not a directory`） | `plugins_tests` | 落ちた |

### 言語の作りが違うだけで、外から見えないもの

接続と中継をタスクでなく poll の 1 スレッドで回す。会話のロックと G2RUSL の `Order` が無い（状態は主スレッドだけが触り、カードの検査も手本と同じスレッド）。スレッドを起こせないときの道（手本は tokio の task）。panic hook が作れない。component の import が host のスレッドを往復する。shell の端末を主ループが fd で読む。

### 仕上げの確かめ（2027-01-03）

- 全試験（通常の版、2 組並列、`GASHO_PROBES` あり）：ほか 1,564 件は 1 回で通りました。daemon の 784 件は、1 回目に 3 件が**落ち**（表引きの直しの誤り）、直して流し直し、784 件が通りました。その後に足した `media.get` と app-server の試験は、単独で通りました
- `--asan`：daemon 786 件のうち 1 件が**落ち**ました（`wasm-check` が wasm の host を解放していなかった漏れ。直して単独で確かめた）。ほか 1,564 件のうち 1 件が**落ち**ました（`gasho.mock` の 1 件が 60 秒を超えた。単独では 35 秒で通る）。直した後の全試験の流し直しはしていません
- macOS の型の検査：3 つの実行ファイルとも通りました（daemon は 1 回目に書き方の誤りで拒まれ、直して流し直した）
- 突き合わせ（全 331 場面、`--jobs 4`）：328 が一度で一致、3 が流し直しで一致（`control/483`・`launch/829`・`codex-sessions/445`）、3 回とも不一致は 0。この実行の後に `media.get` の待ち、app-server の停止、`check_main` の解放を直していて、その分は流し直していません
- `codex-sessions/445` は揺れます。単独 5 回で、一度で一致 3、流し直しで一致 1、3 回とも不一致 1。手本の Rust 版は 8 回とも一度で一致しました。`thread/name/set` の呼び出しと `thread/status/changed` の通知の順が入れ替わります。Codex の範囲で、原因は調べていません。今回の直しで起きるようになったかも確かめていません
- 足した試験のうち、直す前に落ちることを流して確かめたのは、component の `files.*` の読みと前の会話の読みの 2 件だけです。ほかは、直す前の形で流していません（`Poll.wait` の試験は、流そうとした回がビルドの段で止まりました）

### 追加の直しの後の確かめ（2027-01-03）

- 全試験（通常の版、2 組並列、取り込み後の `0603276a`）：daemon の 797 件はすべて通りました。ほか 1,568 件は 1 件が**落ち**ました（`codex.sessions` の `a goal is set when its turn ended first and one Codex refuses leaves the message sent once`。単独で 3 回流すと 3 回とも通る。Codex の担当の範囲で、直していません）
- 取り込み前の全試験では 4 件が**落ち**ました（`antigravity` の 30 秒の時間切れ、`antigravity.cards` の Plan の戻し、`sessions_launch_tests` の fast の入力、`orchestration_asleep_tests` の記録した mode）。4 件をまとめて単独で流すと通りました。その前の回では、`orchestration_asleep_tests` の 1 件が単独でも落ちました。今回の先読みが会話の記録の探し直しを止めていた誤りで、直しています
- release ビルドは 3 つの実行ファイルとも通りました
- 突き合わせ（hooks・hook-relay・control・control-requests・orchestration・question・permissions・permission-dialog・statusline・agent-worktrees・mcp の 60 場面、`--jobs 4`）：59 が一度で一致、`control/483` が流し直しで一致、3 回とも不一致は 0
- ASan・331 場面の全体・macOS の型の検査は、流していません
