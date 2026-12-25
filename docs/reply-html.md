<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# 返答の中の HTML（gasho-daemon の側）

エージェントが作った HTML を、返答の中のカードとパネルで見て操作できるようにします（[4rtofl/Gasho.Epic#1787](https://github.com/4rtofl/Gasho.Epic/issues/1787)、4rtofl/Gasho.Daemon#521）。メッセージの形と順序は、Gasho.Hub の `docs/reply-html.md` にあります。ここには、gasho-daemon の中の作りと、決めたことを書きます。

## 作り

- `daemon/src/reply_html.rs`：全セッションの HTML を束ねる。見る口（view）のメッセージを、そのセッションの係に渡す。同時に開く数の上限もここで見る
- `reply_html/store.rs`：道具が受けたファイルを確かめて写し、札を作る。ページは写しからだけ読む
- `reply_html/run.rs`：1 つのセッションの HTML を描く。1 つのタスクが、Chromium・見る口・ページを持つ。時間のかかることの結果はメッセージで届くので、止まったページがほかを待たせない
- `reply_html/wall.rs`：外への通信を止める 2 段（下の「通信を止める」）
- `reply_html/blocked.rs`：止めた通信の件数と宛先
- `reply_html/page.js`・`main.js`：ページの高さ・フォーカス・選べるものを測る部分（ページからは見えない別の世界で動く）と、ページの世界で `alert` などを黙らせる部分
- `reply_html/tools.rs`・`text.rs`：エージェントの道具 `html_show` と、札・題・ページが決める文字の読み方

Chromium を探す・起動する・話す部品と、マウスとキーを届ける部品は、IntegratedBrowser（[docs/browser.md](browser.md)）のものを使います。Chromium のプロセスとデータのフォルダーは分けます。

## 道具と札

- `html_show` に、セッションのフォルダーの中の HTML のファイルかフォルダーの場所（`path`）を渡すと、中身を写して、札（`[html:<12 文字>]` の 1 行）を返す。エージェントが返答に札を置くと、アプリがカードにする
- 渡すのは、`session.launch` に `html: true` が付いたセッションだけ。チャットと Reaction の会話、そのセッションが起動したセッションには渡さない。渡したかどうかは gasho-daemon の記録で確かめる
- 写しは、state のフォルダーの `html/tickets/<札>/` に 0700 で置く。元のファイルを書き換えても、消しても、返答の中のページは変わらない。セッションを消すと、写しも消える（fork した先が同じ札を持つあいだは残す）
- 1 ページ 10MB、まとまり 50MB・500 ファイル・50 ページ、1 セッション 500MB まで。シンボリックリンクと、セッションのフォルダーの外は断る。フォルダーを 1 段ずつ、開いたフォルダーの中で開いていくので、途中で差し替えられても外へは出ない

## 通信を止める

HTML は信用しません。working server の中（`localhost` や LAN）も含めて、写しの中のほかには、何も届かせません。どちらか 1 段だけでも止まる形にします。

1. **ヘッダー**：どのファイルにも、CSP（まとまりの中・`data:`・`blob:` だけ）と、`Connection-Allowlist` の `webrtc=block` を付ける。CSP には WebRTC を止める指示が無い（Chrome 158 で確かめた）
2. **Chromium の側**：
   - 起動の旗：居ないプロキシだけを使わせ（`--proxy-server`、`--proxy-bypass-list=<-loopback>`）、名前を引かせず（`--host-resolver-rules`。IP アドレスあても止まる）、WebRTC にプロキシのほかの道を使わせない（`--webrtc-ip-handling-policy` と `--force-webrtc-ip-handling-policy`。Chrome と headless shell で効く名前が違うので両方）
   - ブラウザー全体の `Fetch.enable` で、すべての求めを止め、写しのファイルか断りを返す。断られた移動では、ページは元のまま残る
   - 別窓は、中が動く前に閉じる。ダウンロードと権限の求めは断り、確認の窓とファイルを選ぶ窓は出さない

2 段目だけで止まることは、ヘッダーを外して同じ手口を流す試験で確かめています。1 段目の CSP だけでは、先読みの名前解決（`dns-prefetch`）と、ページの移動は止まりません。

`--proxy-server` などは記憶でなく、実物で確かめました。試験（`reply_html/tests/leaks.rs`）は、手口の表（`tests/ways.rs`）を、手元の TCP・UDP・名前解決の待ち受けに向けて流し、1 つも届かないことを見ます。止める仕組みを外した対照では、同じページが待ち受けに届きます。

### 機械の管理のポリシー

Chrome の管理のポリシーは、起動の旗に勝ちます。Linux のコンテナで、ポリシーのファイルを置いた Chrome 158 に、ヘッダーなしで手口を流して確かめました。

- プロキシ（`ProxySettings` の direct・固定・PAC）と `DnsOverHttpsMode`：プロキシの旗は負けるが、名前解決の規則と `Fetch` が残り、1 件も届かない
- `WebRtcIPHandling`・`WebRtcIPHandlingUrl` を `default` にしたもの：WebRTC の UDP が届いた。旗と `Fetch` では止められないので、`Connection-Allowlist` のヘッダーで止める。付けると 1 件も届かない

`Connection-Allowlist` は Chrome 152 からなので、それより古い Chromium では開かず、`failed` と、新しくする案内を返します。

確かめていないこと：

- macOS の構成プロファイルで配るポリシー（同じ名前のポリシーなので、同じに止まる見込み）
- ポリシーで強制的に入る拡張（`ExtensionInstallForcelist`）。拡張はページの外で動き、ページの中身を読んで送れるものがある。機械の管理者が入れたものなので、止める対象にしていない

### 止めたと伝えられないもの

`sandbox` を付けた `iframe`（`srcdoc`）の中の WebRTC は、止まりますが、`html.blocked` の件数に入りません。Chromium が、その枠を動かし始めてから知らせるので、行き先を読む部分を先に入れられないためです。

## データを分ける

- セッションごとに Chromium を 1 つ、見る口ごとに別の入れ物（`Target.createBrowserContext`）を使う。cookie・localStorage・IndexedDB などは、ほかの見る口からも IntegratedBrowser からも読めず、見る口を閉じると消える
- ページのアドレスは、見る口ごとの、当てられない名前の `https://<名前>.invalid/` にする。アプリには、この名前を出さない

## 画面

- カードでは、ページは中でスクロールしない。アプリが見えている範囲（`range`）を伝え、gasho-daemon は、その高さの窓をページの上で動かして、見えている所だけを描く。ページの高さは 20,000px まで
- 画面は、見えていて、変わったときだけ送る。Chromium が同じ絵をもう一度出したときは、見えている所を比べて捨てる。1 秒に 30 枚まで、受け取った知らせの無いものは 3 枚まで
- gasho-hub へ書き終わっていないものが 512KB を超えるあいだは送らない（会話とターミナルを先にする）

## 止まったページ・落ちたページ

- 5 秒ごとに答えを確かめ、15 秒答えが無いページは `hung` にする。読み直せる。ほかの見る口は動き続ける
- ページが落ちたら、そのページに `crashed` を返す。読み直せる。Chromium ごと終わったら、そのセッションの見る口を `failed` で閉じる。もう一度開くと起動し直す
- Chromium が無ければ `missing`。取ってくるのは、IntegratedBrowser と同じ `browser.install` で頼まれたときだけ

## 数の上限

- 同時に開く見る口は、1 つの working server で 12 まで。超えるときは、見えていないもののうち、触っていないものを先に、隠れてからいちばん長いものを閉じる。どれも見えていれば断る（`limit`）
- 1 つの見る口で動かしておくページは、見ているページのほかに 4 まで。超えたら、触っていないものを先に、いちばん前に見たページを閉じ、次に選んだときに読み直す
- 見えていない見る口は、触っていないものは 10 分、触ったものは 60 分で閉じる（`idle`）。最後の見る口が閉じて 5 秒たつと、Chromium も終える（すぐ開き直すときに、起動し直さないため）

## 測った値

1 つのセッションで、300 行の表と canvas のページ（同じ札）を同時に開いた。GitHub Actions の Linux（4 コア）、Chrome 159、試験のビルドで 3 回。メモリーは、Chromium の全プロセスの PSS（共有する分は 1 度だけ数える）の合計。時間は、開くように頼んでから、最後の見る口に画面が届くまで（Chromium の起動を含む）。

| 開いた数 | メモリー | 画面が届くまで |
| --- | --- | --- |
| 1 | 477〜485MB | 0.6 秒（機械で初めて Chrome を起動した 1 回だけ 8.5 秒） |
| 5 | 747〜756MB | 1.3〜1.4 秒 |
| 10 | 1,172〜1,176MB | 2.4〜2.7 秒 |

Chromium そのものが 400MB ほど、見る口が 1 つ増えるごとに 80MB ほどです。上限の 12 で、1 つのセッションなら 1.3GB ほど（計算）。セッションが分かれると、Chromium の分が、その数だけ増えます。測り直すには、`daemon/src/reply_html/tests/lives.rs` の `how_much_the_pages_take` を `--ignored --nocapture` で流します。

ページの中身・打った文字・止めた宛先は、ログに書きません。
