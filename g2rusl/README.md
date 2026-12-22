<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# g2rusl

G2RUSL（Gasho Generative Response UI Structure Language）は、エージェントが返答に置く、動く部品の言葉です（4rtofl/Gasho.Epic#1460）。この crate は、その文を読み、検査し、画面の木と文を計算します。gasho-daemon の検査と Gasho.GPUI の表示が、同じ crate を使います。

計算だけの crate です。画面・ファイル・ネットワーク・時計・スレッドに触れず、このリポジトリのほかの crate に依りません。依存は serde と serde_json だけです。

## 使い方

```rust
let checked = g2rusl::check(source); // 読んで検査する。1 つの文に 1 度だけ
let Some(program) = checked.program else {
    return Err(checked.report()); // エージェントに返す文：行と桁・その行の写し・直し方
};
let mut state = program.start(); // 利用者の値
let tree = program.run(&mut state, &now)?; // 値が変わるたびに
let words = g2rusl::describe(&tree); // 木と同じ値の文
```

- 利用者の操作は `State` の `set`・`set_other`（Choice の「その他」の文）・`press`（形を押す）・`reset` で入れます。`State` は JSON に書き出せ、`Program::restore` で読み戻せます。読み戻す値は信用せず、文に合わないものは初めの値にします
- アプリが知っている今の値（`live`）は `Now` で渡します。`clock( )` は `Program::tick` で進めます。`tick` が false を返すあいだは、毎コマ描き直す必要がありません
- `run` は、選択肢から消えた値を初めの値に戻し、動いた範囲の外の値を範囲に入れてから、木を作ります。上限を超えて止まったとき（`Stopped`）は、`State` を変えません
- `figure` の中身は gasho-ui の JSON です。中身の形は検査しないので、使う側が gasho-daemon の `visuals` で検査します
- 画面の木（`tree`）は、Wasm プラグインの画面の木（revision 1）と同じ、平らな並びです。最後が根で、部品は自分より前の node だけを番号で指します

## 数と値の決まり

JavaScript と違う所です。`tests/behavior.rs` の `numbers_have_an_answer_or_none` で確かめています。

- 数はいつも有限です。0 で割る・あふれる・答えの無い計算は「無い値」になり、そのあとの計算も無い値になります。画面と文では「—」です
- 無い項目・外れた番号・空の並びの `avg`・`min`・`max` も「無い値」です。`sum`・`avg`・`min`・`max` は、並びの中の数でないものを除きます
- 無い値は、何より大きくも小さくもありません（比べると false）
- 条件では、無い値・false・0・空の文字列に加えて、空の並びも成り立ちません
- 四捨五入は、書いたとおりの 10 進の桁で、半分を 0 から遠いほうへ丸めます（`round(1.005, 2)` は 1.01、`round(-2.5)` は -3）
- `sin`・`cos` は度で受け、12 桁に丸めます（`cos(90)` は 0）。`sqrt` は負の数を 0 とみなします
- 文字列の `length` は文字の数です

## 上限

`src/limits.rs` にあります。超えた文は誤り（D09）です。`<Each>` だけは 200 件を超えると、超えた分を省き、省いた数を警告（D18）と画面の木に出します。

## 誤りの番号

番号の意味は変えません。S・T・D01〜D05・D09・D10・D17 は誤りで、ほかの D は警告です（D04 は、選択肢ごとにボタンを並べたときだけ警告）。

| 番号 | 中身 |
|---|---|
| S01・S02 | 閉じていないコメント・文字列 |
| S03 | 読めない式 |
| S04 | `? :` の `:` が無い |
| S05 | 書けない所の `=>`、`=>` のあとの `{ }` |
| S06 | 読めない宣言 |
| S07・S08・S09 | 部品の名前・タグと属性・属性の値の囲み |
| S10 | 閉じていない部品、合わない閉じタグ |
| S11 | 部品が無い、2 つ以上ある |
| T01・T02 | 無い名前・無い項目 |
| T03 | 値の種類が違う |
| T04 | 関数の使い方 |
| T05 | 名前の重なり |
| T06・T07 | `live` の元、`data`・`state` に使えない値 |
| T08 | 無い部品、置けない所の部品と文 |
| T09・T11・T12 | 無い属性・決まった語や色でない値・足りない属性 |
| T10 | `bind` と `state` |
| T13・T14 | 点・高さ・道筋の形、音の高さ |
| D01 | いちばん外の部品 |
| D02・D03 | 範囲、選択肢 |
| D04 | 送るボタンの数 |
| D05 | https でないリンク |
| D06・D07 | 数の少ない図、出どころの無い図 |
| D08 | 空の部品 |
| D09 | 上限 |
| D10・D11 | 動かしても何も変わらない部品、使わない宣言 |
| D12・D13・D14・D15 | 絵の中の文字の色・はみ出し・重なり・大きさ |
| D16 | 作業を始める文を送るのに `starts` が無い |
| D17 | 初めから鳴る音 |
| D18 | 200 件を超えて省いたくり返し |
| D19 | Choice の「その他」を忘れた三項演算子 |
| D20 | 絵・立体・図・音の無いカードの `theme` |

## 試験

`fixtures/` の組（[fixtures/README.md](fixtures/README.md)）と、`tests/` の試験です。Gasho.GPUI も `fixtures/` の組で試します。
