# TypeScript 版と Rust 版の違い

突き合わせの試験（#31）で出た違いのうち、違ってよいと認めたものを書きます。1 件ごとに、場面の ID（`<元のファイル>:<行>`）、記録の中の場所（`$.<相手>[<番号>]…`）、TypeScript 版の値、Rust 版の値、理由、認めた PR を書きます。書き方は Gasho.Hub の `tests/parity/differences.md` とそろえます。

認めた違いは、`differences.json` にも書きます。Rust 版の check は、このファイルを読み、認めた違いを TypeScript 版の値に戻してから記録と比べます（`lib/differences.ts`）。1 件ごとに、場面（`scenes`）、場所（`at`）と、次のどれか 1 つを書きます。

- `value`：その場所の値が、Rust 版の値なら TypeScript 版の値に戻す
- `text`：その場所の文字列の中の、Rust 版の文を TypeScript 版の文に戻す（組をいくつか書けます）
- `order`：その場所の列で、TypeScript 版が先に送るものを Rust 版が後ろのものの並びのあとに送っていたら、その並びの前に戻す

## 認めたもの

### 常駐させずに動かしているときに出す、常駐させるコマンド

- 場面：gasho-daemon が Gasho サーバーにつながる場面すべて
- 場所：`$.<Gasho サーバー>:ws-<n>:capabilities[…].in.update.command`
- TypeScript 版：`npx @4rtofl/gasho-daemon@latest service install`
- Rust 版：`curl -fsSL https://gasho.4rtofl.org/daemon/install.sh | sh`
- 理由：入れ方の違い（「違ってよいもの」の npm に関わる入れ方）。Rust 版は npm で配らない
- 認めた PR：#32


### つながる前に溜めた hooks と、`plugin.status` の順番

- 場面：`hub-client.test.ts:136`・`hub-client.test.ts:174`（`ws-2`）
- 場所：`$.gasho:ws-<n>`（`welcome` のあと）
- TypeScript 版：`plugin.status` を送ってから、溜めた `hook` を送る
- Rust 版：溜めた `hook` を送ってから、`plugin.status` を送る
- 理由：4rtofl/Gasho の Gasho サーバー（`apps/hub/src/hub.ts`、`8720bef`）は、`plugin.status` を受けると機械の `pluginApi` を変えてプラグインの部分に渡し、`hook` を受けると出来事と通知を作ります。どちらも相手の結果を使わないので、順番に頼っていません。画面は、それぞれを別のメッセージ（`machine` と `event`・`notification`）で受け取ります
- 認めた PR：#32

### worktree を消したときの `worktree.name` と、結果の順番

- 場面：`worktrees.test.ts:60`・`75`・`88`・`116`・`136`・`188`・`206`・`241`
- 場所：`$.gasho:ws-1`（`worktree.remove` のあと）
- TypeScript 版：消した worktree の名前を外す `worktree.name` を送ってから、`command.result` を送る
- Rust 版：`command.result` を送ってから、`worktree.name` を送る
- 理由：別々のメッセージで、Gasho サーバーはどちらの順でも同じに扱う（`worktree.name` は名前を外すだけ）
- 認めた PR：#32

### AskUserQuestion の hook のコマンド

- 場面：セッションを起動する場面すべて（`launch.test.ts`・`control.test.ts`・`statusline.test.ts`・`worktrees.test.ts`）
- 場所：`$.claude[…].args`（`--settings` の `hooks.PermissionRequest`）。2 つ目からの gasho-daemon の `claude-<n>` も
- TypeScript 版：`'<node>' '<daemon-lib>/question-hook.js' 'http://127.0.0.1:<hook-port-1>/hooks'`
- Rust 版：`'<terminal-host>' 'question-hook' 'http://127.0.0.1:<hook-port-1>/hooks'`
- 理由：hook の中身を動かすプログラムの違い。どちらも同じ受け口に同じものを送り、答えを Claude Code に返す。Rust 版は Node.js を使わない
- 認めた PR：#32

### 制御ソケットに JSON でない行を送ったときの、エラーの文

- 場面：`control.test.ts:52`
- 場所：`$.control[3].res.error`
- TypeScript 版：`Unexpected token 'o', "not json" is not valid JSON`（Node.js の JSON.parse の文）
- Rust 版：`expected ident at line 1 column 2`（serde_json の文）
- 理由：読むライブラリーの文をそのまま返している。`ok: false` は同じ
- 認めた PR：#32

### doctor のヒントに出す、gasho-daemon のコマンド

- 場面：`setup.test.ts:277`・`setup.test.ts:297`
- 場所：`$.cli[…].stdout`（「登録」と「daemon」のヒント）
- TypeScript 版：`npx @4rtofl/gasho-daemon register …`、`npx @4rtofl/gasho-daemon run`、`npx @4rtofl/gasho-daemon service install`
- Rust 版：`gasho-daemon register …`、`gasho-daemon run`、`gasho-daemon service install`
- 理由：入れ方の違い（「違ってよいもの」の npm に関わる入れ方）。Rust 版は `~/.local/bin/gasho-daemon` を置くので、そのまま呼べる
- 認めた PR：#33

### 見つけ直した Gasho サーバーの URL を覚え直せること（`canFollowHub`）

- 場面：gasho-daemon が Gasho サーバーにつながる場面すべて
- 場所：`$.<Gasho サーバー>:ws-<n>:capabilities[…].in.canFollowHub`
- TypeScript 版：無い
- Rust 版：`true`（`daemon.json` の `server` につなぐとき。`GASHO_HUB_URL` でつなぐ先を決めたときは `false`）
- 理由：Rust 版だけが、登録した URL が WebSocket にならないとき `/.well-known/gasho-hub` で Gasho サーバーを見つけ直し、`daemon.json` の `server` を書き換える（4rtofl/Gasho.Epic#4）。Gasho サーバーは、これが `true` でない gasho-daemon がつながっていれば、ポートを移す更新を止める（4rtofl/Gasho.Hub#29）
- 認めた PR：#PR

## 単体試験で見つかったもの

Rust の単体試験を足したとき（#37 の 1）に見つかった違いのうち、違ってよいと認めたものです。突き合わせの場面には出ないので、`differences.json` には書きません。1 件ごとに、見つけた試験、コードの場所、TypeScript 版の振る舞い、Rust 版の振る舞い、理由、認めた PR を書きます。

### Claude の質問（AskUserQuestion）の input が配列のとき

- 見つけた試験：`transcript.test.ts` の試験を足したとき（#41）
- 場所：Rust 版は `daemon/src/transcript.rs` の `parse_record`、TypeScript 版は `apps/daemon/src/transcript.ts:509`（`8720bef`）
- TypeScript 版：input を `typeof === "object"` で見るので、配列も質問として覚える。答え待ちになり、休止を止める
- Rust 版：input が JSON のオブジェクトのときだけ質問として覚える。配列のときは覚えない
- 理由：Claude Code は AskUserQuestion の input をオブジェクトで書くので、実際の記録では起きない
- 認めた PR：#41

## まだ認めていないもの

まだありません。
