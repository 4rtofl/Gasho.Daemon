<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# conformance（突き合わせの試験）

331 場面。Rust 版で録った記録と比べる。使い方・差の読み方は [conformance/README.md](../conformance/README.md)、何を確かめているかは [conformance/COVERAGE.md](../conformance/COVERAGE.md)。

## すぐ使う

```sh
npm ci
export CONFORMANCE_BIN_DIR=<gasho-daemon・gasho-terminal-host・gasho-plugin-host のあるフォルダー>
export CONFORMANCE_MOCK_BIN=<Rust 版の gasho-daemon>   # 代役のモック
npm run conformance:check
node conformance/run.ts check --only <ID かグループ>
```

手本の Rust 版は、メモリー 4 GB の枠では `--release`（LTO）が OOM で落ちるので、LTO を切った `conf` で作る（README の「準備」）。

## 確かめた結果

- Rust 版で全件を 5 回（並列 4、流し直しの仕組みを足す前）：327・330・327・327・329 件。1 回 14〜15 分
- 5 回のうち 2 回以上落ちた 2 場面は、場面の側の原因を直した（期待する記録は変えていない）
  - `control-requests/fields`：一時フォルダー名が全部小文字になると、置き換え名が変わった
  - `question/177`：hook が画面より遅れると、Rust 版は質問を「端末だけで答える」にする（下の「Rust 版の動き」）
- 「5 回続けて全件」は条件にしない（分担をしているセッションの決め、2027-01-01。ほかの作業のビルドと同時に流すため）。check は落ちた場面を並列 1 で最大 2 回流し直し、1 回目の合格・流し直しての合格・3 回とも不合格を分けて出す
- 仕上げ後の全件（並列 4）：331 件がすべて 1 回目で合格（827 秒）
- mutants 10 種類：すべて、狙った場面が 3 回とも不合格になる（`conformance/mutants/run.sh`）。最初は「POST でない要求に 200 を返す」誤りを見逃したので、場面 `hooks/methods` を足した
- Rust の試験を 1 件ずつ移した表（`status/tests-conformance.tsv`）は作っていない。この作業は Rust の試験を移すものではなく、対応は COVERAGE.md のモジュール・type・コマンドの表で示す
- `unported`：0 件（試験の側に書き残しの印はない）。場面の無い `type` は 4 つ（`transcript.append` は別の形で記録、`plugin.view.result`・`plugin.view.screen`・`plugin.operation`）。理由は COVERAGE.md

## Rust 版との違い・比べ方の決め

試験そのものの限界。実装の側は、これを「違ってよい」と読まないこと。

- WebSocket のメッセージは `type` ごとに分けて比べる。種類の違うメッセージどうしの順は確かめない
- 状態（`sessions`・`capabilities`・`plugin.status`）は、落ち着いたときのものを比べる。会話を読む前の状態（次の状態に `lastActivityAt`・`model`・`tokens`・`tokenHours` が増えただけ）は記録しない
- 毎回変わる値（時刻・ID・ポート・pid・一部の使用量）は置き換えるか、場面ごとに比べない（`unsteady`）
- 古い場面のうち `mock-agents:claude-background` は、結果が毎回違うので外した

## Rust 版の動き（次の作業が知っておくこと）

- 新しいセッションの hooks は unix socket `<state>/hooks-<port>.sock` に来る。TCP のポートは、古い daemon の質問と statusline だけを受ける
- 質問のダイアログが画面に出ているのに、そのセッションの hook がまだ来ていない状態を daemon が見ると、その質問は Gasho から答えられないものになる（あとで hook が来ても変わらない）。偽の claude は `hookFirst` で避けている
- 再起動の直後、終わりかけのプロセスを生きていると見ると、預かった入力のあるセッションは「休止（再開できなかった）」になり、自分では再開しない
- 偽の Chromium が、CDP の決まりと違う型（選択範囲に文字列）を返すと、Rust 版は panic して落ちた。偽物の側を直した
- hub への接続は、90 秒何も届かないと切ってつなぎ直す。偽のサーバーは 30 秒ごとに ping を送る

## 残したこと

- 速さ：目安の「並列 4 で 5 分以内」に届いていない（並列 4 で約 14 分、並列 8 で約 7 分）。ほとんどが場面の待ち（`settle`）の時間。縮めると揺れやすくなるので、そのままにした
- 揺れ：負荷があると 1〜3 件が 1 回目で落ちることがある。流し直して合格した場面は、実装の時機の不具合の可能性もあるので、毎回同じ場面なら調べる
- macOS では流していない
