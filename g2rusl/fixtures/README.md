<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# G2RUSL の試験の組

`g2rusl/tests/fixtures.rs` が読みます。Gasho.GPUI も、同じ組で試します（4rtofl/Gasho.Epic#1460）。

| 場所 | 中身 |
|---|---|
| `good/<名前>.g2` | 正しい文。誤りも警告も出ない |
| `good/<名前>.json` | その文の計算の組の並び。`state`（利用者の値。`Program::restore` に渡す形）と `now`（アプリが知っている今の値）から、`text`（描いた姿の文の行）と `tree`（画面の木）になる |
| `bad.json` | 誤りのある文の並び。`source` を検査すると、`expect` の番号の誤りと警告が、その行と桁（文字で数えて 1 から）に、過不足なく出る |
| `agents/<名前>.g2`・`.txt` | エージェントに書き方だけを渡して書かせた文と、その初めの姿の文。誤りは無い |

- `tree` と `text` は、この crate の出力の写しではありません。4rtofl/Gasho.Epic#1460 の試作（JavaScript）の計算から、別に作りました。数は 100 万分の 1 の差まで同じとみなします
- `parts` は並べる・見せる・する部品、`shapes` は絵と図の部品を、ひととおり使います
