<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# IntegratedBrowser（gasho-daemon の側）

セッションごとに画面なしの Chromium を動かし、ページの画面をアプリのパネルに送り、マウスとキーを届けます（[4rtofl/Gasho.Epic#1554](https://github.com/4rtofl/Gasho.Epic/issues/1554)）。メッセージの形と順序は、Gasho.Hub の `docs/browser.md` にあります。ここには、gasho-daemon の中の作りと、決めたことを書きます。

## 作り

- `daemon/src/browser.rs`：全セッションのブラウザーを束ねる。見る口（view）のメッセージを、そのセッションのブラウザーに渡す。`browser.open` は、届いたらすぐ覚え（`begin`）、セッションを探すあいだに閉じられたら開かない
- `browser/run.rs`：1 つのセッションのブラウザー。1 つのタスクが、Chromium・タブ・見る口を持つ。アプリの操作も、エージェントの操作（4rtofl/Gasho.Daemon#430）も、このタスクと、タブごとの入力の列（`browser/input.rs`）を通る
- `browser/process.rs`・`cdp.rs`：Chromium の起動と、DevTools Protocol のやりとり。ファイル記述子 3 と 4 で話し、ポートは開けない
- `browser/tab.rs`・`view.rs`・`page.rs`・`page.js`：タブ、見る口、ページの中を読む部分。`page.js` は、ページからは見えない別の世界で動く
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
- gasho-daemon が終わるときは、Chromium も終える。強制終了したときも、パイプが閉じて Chromium が自分で終わる（強制終了のときを確かめる試験は無い）

## 画面

- 画面は、Chromium の screencast（JPEG）。Chromium からは出るたびに受け取り、最新の 1 枚だけを持つ。見る口ごとに、受け取った知らせの無いものが 3 枚あるあいだは送らず、知らせが来たときの最新を送る
- 要素の印があるときは、印の枠を測ってから画面を送り、測るあいだ次の画面は待つ。Chromium を終えるときは、待つのをやめる（答えはもう届かない）
- gasho-hub へ書き終わっていないものが 512KB を超えるあいだは、画面を送らない（会話とターミナルを先にする）
- 大きさと細かさはタブが持ち、最後に見た見る口のものになる。同じタブを見る口には、どれにも同じ画面を送る。細かさの違う画面が同時に見るときも同じで、アプリは `cssWidth`・`cssHeight` に合わせて伸縮して描く
- 細かさは 2 倍まで。3 倍を頼まれても、2 倍の画像を送る（Chromium を 2 倍で起動し、小さい細かさは縮めて作る。起動したあとに上げることはできない）
- Chromium がページの外の窓に描くものは、画面に入らない（下の「一覧と窓」）

## 送る大きさ

gasho-hub は、画面のほかの 1MB を超えるメッセージを中継せず、アプリには何も届かない。中身の長さをページが決められるものは、gasho-daemon が、超えないように切ってから送る。

- Console（`browser.console`）は、新しいほうから約 900KB まで。入らない古いものは省き、はじめに「これより古い N 件は、長すぎるため省きました。」という `info` の 1 件を足す
- アドレス（`browser.state` のタブと `browser.element` の `url`）は、40,000 バイトまで。長いものは切り、終わりに「…」を付ける。タブは、切らないアドレスを持ち続け、読み直しもそのまま効く。頼んで開けるアドレス（8,192 文字）より長いので、切れたものが別のページとして開かれることはない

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

打った文字、移った先、画面、要素、Console、選んだ文字は、ログに書きません。
