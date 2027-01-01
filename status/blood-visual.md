<!--
SPDX-FileCopyrightText: 2026 4rtofl

SPDX-License-Identifier: MPL-2.0
-->

# blood-visual：G2RUSL・図・MCP・ブラウザー・画面操作

## できたこと

- G2RUSL の言語（crate `g2rusl`）：`blood/src/g2rusl/`。読み取り、型の検査、評価、描画、書式、行と桁つきのエラー、札
- セッションでの G2RUSL（`g2.rs`）：`blood/src/g2/`。`g2_guide`・`g2_check`、返答のカード（transcript とページにつないだ）、simplify の文
- 返答の図の検査（`visuals.rs`）：`blood/src/visuals/`
- `gasho-daemon mcp`（stdio）：`blood/src/mcp/`。道具の一覧の JSON は、Rust 版の `tools/list` の出力をそのまま持つ。画面の道具の一覧と、制御ソケットへの呼び出し（`call_daemon`）は `blood/src/screen/`
- 組み込みのブラウザー（CDP）：`blood/src/browser/` と `daemon/screen_browser.blood`。`page.js` は `page_js.blood` に生成し、一致を試験で見る。CDP の pipe は `native/src/pty.rs` の `gn_spawn_cdp`
- Senju の画面操作（`senju.rs`・`screen_tools`）は blood-session-run で移してあったもの。残っていた道具の一覧と `mcp` 側の呼び出しを足した

## 確かめたこと

- `sh test.sh`：1263 件すべて通り
- `sh test.sh --asan`：1263 件中 1262 件が通り、漏れ・メモリーの誤りの報告はない。落ちた 1 件は時間の上限の試験（`a claude code whose file has its id and state at once is launched within 200 ms`、208 ms）で、検査で遅くなるため
- `sh build.sh release`：通り
- 突き合わせ：`mcp` の 10 場面はすべて一致。`browser` の 4 場面と `senju` の 5 場面は一致しない。差はどれも `claude auth status` の呼び出し、`capabilities` のアカウント・agent・更新の欄、`automations` で、ほかの作業（アカウント・自動処理）の未移植
- Rust の試験：`status/tests-g2rusl.tsv`（ported 81）、`tests-g2.tsv`（ported 24、skipped 1）、`tests-mcp.tsv`（ported 28、unported 4）、`tests-browser.tsv`（ported 53）。画面の道具と senju の分は `tests-session-run.tsv`

## unported

- `tests-mcp.tsv` の 4 件：オーケストレーションの道具の引数の型（`Delegate`・`Collect`）と `profiles` は、オーケストレーション本体（ほかの作業）が移す。道具の一覧と規則の文は移した
- 自分の範囲のコードに `unported` の入口は無い

## 未移植の呼び手（相手の作業が移すときにつなぐ）

- `codex_map.rs` の `without_note`、`codex_sessions.rs` の `Cards`・`TOLD`・`CHECK`
- `antigravity.rs` の `note`・`note_of`・`without_note`・`Cards`・`is_check`
- `mock_agents` の `answer`・`line_of` などの呼び手は、mock の移植（`blood/src/mock_agents/`）でつないだ
- `orchestration.rs` の daemon 側（`Tell`・`Delegate`・`Collect` など）

## Rust 版との違い

- G2RUSL：値の中身を共有できないので、同じリストを重ねた値は大きくなる。`Heap.store` は 200,000 値で打ち切り、それより大きい値を state の初めの値にすると D09 になる。state の文は、`Arc` の同一性でなくハッシュで見分ける。誤った名前の候補を探す小文字化は、ASCII・Latin-1・ギリシャ・キリル・全角だけ
- カードの文の初回の検査は主スレッドで流れる（Rust 版はロックの外）。`Order`（検査のあいだの順番の保持）は持たない
- ブラウザー：Chromium を止めるとき、返事待ちの呼び出しをすぐ失敗させる。タブを足すとき、`Target.createTarget` と前のタブの `Page.stopScreencast` を送る順が逆

## 確かめていないこと

- 本物の Chromium（mailto、サンドボックス、描画）、本物の URL からのダウンロード、macOS
- 本物の Gasho サーバーや画面にカードが出るところ
- Rust 版のバイナリと G2RUSL の出力を並べた比較（移した試験と fixtures、`mcp` の突き合わせまで）

## 次の作業が知るべきこと

- 進め方は、言語・MCP と図・ブラウザーを別の写しで並行して移し、実ワークツリーに patch で取り込んだ（担当の Subagent は Claude Sonnet、effort medium）
- `gasho.g2.Cards`・`gasho.g2.Words` を Codex・Antigravity のセッションでも使う。`Cards.to_json`／`from_json` は Codex の保存用
- `sh test.sh` の全件は、ほかの重いビルドと重なると時間の上限の試験（`sessions_launch_tests` など）が落ちることがある
