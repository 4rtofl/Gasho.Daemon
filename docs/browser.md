<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# IntegratedBrowser（gasho-daemon の側）

セッションごとに画面なしの Chromium を動かし、ページの画面をアプリのパネルに送り、マウスとキーを届けます（[4rtofl/Gasho.Epic#1554](https://github.com/4rtofl/Gasho.Epic/issues/1554)）。メッセージの形と順序は、Gasho.Hub の `docs/browser.md` にあります。ここには、gasho-daemon の中の作りと、決めたことを書きます。

## 作り

- `daemon/src/browser.rs`：全セッションのブラウザーを束ねる。見る口（view）のメッセージを、そのセッションのブラウザーに渡す
- `browser/run.rs`：1 つのセッションのブラウザー。1 つのタスクが、Chromium・タブ・見る口を持つ。アプリの操作も、エージェントの操作（4rtofl/Gasho.Daemon#430）も、このタスクと、タブごとの入力の列（`browser/input.rs`）を通る
- `browser/process.rs`・`cdp.rs`：Chromium の起動と、DevTools Protocol のやりとり。ファイル記述子 3 と 4 で話し、ポートは開けない
- `browser/tab.rs`・`view.rs`・`page.rs`・`page.js`：タブ、見る口、ページの中を読む部分。`page.js` は、ページからは見えない別の世界で動く
- `browser/tools.rs`・`agent.rs`・`run/agent.rs`：エージェントの道具。引数を読む、1 回の呼び出しを進める、タブと交代の状態を持つ
- `browser/leave.rs`・`read.rs`・`outline.rs`・`png.rs`：サイトの許し、ページを読む、番号を付けて文にする、画像の枠を塗る
- `browser/chromium.rs`・`ports.rs`：Chromium を探す・取ってくる、待ち受けているポートの一覧

## Chromium

- 探す順は、環境変数 `GASHO_BROWSER_BIN`、working server に入っている Chrome・Chromium・Edge、取ってきたもの。snap のものは使わない（state のフォルダーを読めず、パイプを渡せない）
- 無ければ `missing` を返し、`browser.install` で頼まれたときだけ、Chrome for Testing の `chrome-headless-shell` を state のフォルダーの `browser/chromium/<版>/` に取ってくる。版・大きさ・SHA-256 は `chromium.rs` に書いてあり、合わなければ展開しない。新しい版にするには、この 3 つを書き換える
- sandbox は切らない。Ubuntu 23.10 からの既定の設定のように、パッケージで入れたもののほかに sandbox を使わせない working server では、取ってきたものは動かない。そのときは、取ってくる前に `failed` と、Chrome をパッケージで入れる案内を返す
- 同時に動かすのは 8 つまで。超えるときは、見られていないもののうち、いちばん古いものを終える。どれも見られていれば断る（`limit`）。見る口が無いまま 30 分たったものも終える。タブのアドレスは覚えていて、次に見たときに開き直す

## データ

- cookie などは、state のフォルダーの `browser/profiles/<名前>/data/` にセッションごとに置く（0700）。`session` のファイルに、どのセッションのものかを書く
- セッションを消すと、Chromium を終えてフォルダーごと消す。ほかの形で終わったセッションのものは、一覧から 10 分消えていたら消す
- `browser.data.clear` は、Chromium をいったん終え、`data/` を消してから起動し直す。戻る・進むの記録も消える
- gasho-daemon が終わるときは、Chromium も終える。強制終了したときも、パイプが閉じて Chromium が自分で終わる

## 画面

- 画面は、Chromium の screencast（JPEG）。Chromium からは出るたびに受け取り、最新の 1 枚だけを持つ。見る口ごとに、受け取った知らせの無いものが 3 枚あるあいだは送らず、知らせが来たときの最新を送る
- gasho-hub へ書き終わっていないものが 512KB を超えるあいだは、画面を送らない（会話とターミナルを先にする）
- 大きさと細かさはタブが持ち、最後に見た見る口のものになる。同じタブを見る口には、どれにも同じ画面を送る。細かさの違う画面が同時に見るときも同じで、アプリは `cssWidth`・`cssHeight` に合わせて伸縮して描く
- 細かさは 2 倍まで。3 倍を頼まれても、2 倍の画像を送る（Chromium を 2 倍で起動し、小さい細かさは縮めて作る。起動したあとに上げることはできない）
- Chromium がページの外の窓に描くものは、画面に入らない（下の「一覧と窓」）

## 一覧と窓

- `<select>` の一覧は、`page.js` が開くのを止め、選べるものをアプリに送る。アプリが選んだら、`page.js` が選びを変え、`input` と `change` を起こす（`isTrusted` は `false`）。ページが押すのを自分で受けて止めたときは、何もしない
- いくつも選べる `<select>` と、`appearance: base-select` の `<select>` は、Chromium がページの中に描くので、画面に写り、そのまま押せる
- 別のサイトの `<iframe>` の中の `<select>` は、アプリに送れない。キーの上下と Enter で選べる
- 日付・時刻・色を選ぶ窓と、`<datalist>` の候補は、画面に写らない。日付と時刻は、欄にキーで打って入れる。`<datalist>` の欄には、文字を打てるが、候補からは選べない。色は、キーで値は動くが、見ながら選ぶことはできない。窓が開いたままでも、次に押したものはページに届く

## キー

- アプリは、押されたとおりに送る。working server の OS の Chromium が知らない編集のキーには、編集の命令を付ける（`browser/input.rs` の `editing`）。Mac の ⌘ と ⌥ のものは、どの OS でも、Ctrl のものは macOS で付ける。命令は文字の欄の中だけで効き、外では、付けないときと同じに動く

## 開かないもの

- `http`・`https` のほかは開かない。頼まれたアドレスは `address.rs` が確かめる。リンク・転送・`iframe` は Chromium が止め、`Fetch` の決まりでも止める。それでも別の種類のページ（`blob:` など）に移ったら、空のページに戻す
- `mailto:` などのリンクは、Linux では Chromium が `xdg-open` を動かすので、何もしない `xdg-open` を PATH の先頭に置く。開いていたページは残る。`page.js` もクリックを止める。macOS では、セッションの Chromium の設定（`Default/Preferences` の `policy.url_blocklist`）に `mailto:*` を書いてから起動し、Chromium に断らせる（`browser/process.rs` の `bar_mail`）。スクリプト・転送・フォームで移ると、ページの代わりに「開けません」が出て、「戻る」で戻れる。確かめの窓なしにプログラムを開くのは `mailto:` だけで、ほかのスキームの窓には答えないので開かない。取ってくる `chrome-headless-shell` は、どのスキームでも開かない
- Mac に、管理者が決めた Chrome のポリシー `URLBlocklist` があると、そちらが使われ、`mailto:*` は効かない
- 確認の窓は、すぐ閉じる（`alert` と `beforeunload` は OK、ほかはキャンセル）。ファイルを選ぶ窓とダウンロードは、起こさない

## エージェントの道具

`browser_open`・`browser_read`・`browser_click`・`browser_type`・`browser_key`・`browser_scroll`・`browser_select`・`browser_console`・`browser_screenshot`（4rtofl/Gasho.Daemon#430）。Senju の道具と同じ道（`gasho-daemon mcp` → 制御の socket の `screen.call` → 鍵からセッションを引く）を通り、`daemon/browser.rs` が受けます。

- 渡すのは、`session.launch` に `browser: true` が付いたセッションだけ。休止からの再開・開き直し・フォークでも同じにする。そのセッションが起動したセッションには渡さない。チャットと Reaction にも渡さない。渡したかどうかは gasho-daemon の記録で確かめ、呼んだ側の言うことでは決めない
- 1 つのセッションの呼び出しは、1 つずつ進む。1 回は 180 秒まで。操作のあとは、読み込みと、押したあとの通信と、DOM の変化が落ち着くのを待ってから読み直す
- 答えの中のページの中身は、毎回変わる印の行で挟む。中の文は改行を除いて 1 行にし、引用符で囲む

### 許し

- `localhost`・`127.0.0.1`・`[::1]` は聞かない。ほかは、スキーム・ホスト・ポートの組ごとに聞く。判定は `leave.rs` だけがする
- エージェントが操作しているタブ（`led`）は、主フレームの文書の要求を `Fetch` で止め、許しが決まるまで送らない。リンク・転送・スクリプト・別窓・履歴・POST が同じ所を通る。Service Worker と先読みのページは `Fetch` に出ないので、そのあいだ使わせない。利用者が動かすタブ（代わっているあいだも）は聞かない
- どう移ったかによらず、ページを読む・操作する前に、いまの文書のオリジンをもう一度確かめる
- 答えを 60 秒待って、無ければ「待っている」と返す。問いは残り、答えが来たらセッションに 1 行知らせる。断られたサイトは、そのターンでは聞き直さない
- 許していない別のサイトの `iframe` は、名前だけを返し、撮った画像では塗りつぶし、中を押す・打つ・スクロールする操作を断る。Chromium が別のプロセスで動かす `iframe` は、許したサイトのものでも同じに扱う。中を使うには、そのサイトを `browser_open` で開く
- `browser_console` は、許していないサイトの文書が書いた行を出さない。どの文書のものか分からない行（読み込みの失敗など Chromium の文）は、許していないサイトのアドレスの `?` と `#` から後ろを落とす

### 番号

- 読んだ行の `[番号]` は、文書と要素に結びつく。使い回さない。文書が変わる・要素が消える・そのタブを読み直して別の番号になると、操作せずに読み直すよう返す
- パスワードの欄（一度でもそうだった欄）の値は出さない

### 利用者との交代

- エージェントが操作しているあいだ、そのタブへの利用者の入力は捨て、移動は断る。`browser.control` で代わると、エージェントの呼び出しは、返されるまで待つ
- 代わっているあいだは、30 秒たっても外さない。返す・ターンが終わる・代わった見る口が閉じて 30 秒たつ、のどれかで終わる
- エージェントが使い始めると、見る口はそのタブに移る。利用者が 30 秒のうちに押した・打った・スクロールしたタブを見ている見る口は移さず、`browser.state` の `agent.tab` だけを伝える
- エージェントが使っているあいだは、見る口が無くても Chromium を終えない

### 記録

- 1 回の呼び出しごとに、hook の `Gasho:browser.<道具>` を送る。何をしたか・アドレス（`?` と `#` から後ろを除く）・結果を書く。打った文字、選んだもの、要素の名前は書かない
- エージェントの CLI の hook が伝える `mcp__gasho__browser_*` の引数の要約も、送る前に消す

打った文字、移った先、画面、要素、Console、選んだ文字は、ログに書きません。
