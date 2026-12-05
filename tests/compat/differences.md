# ファイルの互換の試験で認めた違い

`differences.json` に書いた違いの理由です。突き合わせの試験の違い（`tests/parity/differences.md`）のうち、どの場面にも当てはまるもの（`scenes` が `"*"`）は、Rust 版が読む組み合わせにもそのまま当てはめます。ここには、それ以外のものを書きます。`pairs` は、その違いを当てはめる組み合わせです（書かなければ全部）。

## 認めたもの

### AskUserQuestion の hook のコマンド

- 場面：セッションを起動し直す場面すべて（休止から戻す、開き直す）
- 組み合わせ：Rust 版が読む `ts>rust`・`rust>rust`・`fixture>rust`
- 場所：`$.claude[…].args`（`--settings` の `hooks.PermissionRequest`）
- TypeScript 版：`'<node>' '<daemon-lib>/question-hook.js' 'http://127.0.0.1:<hook-port-1>/hooks'`
- Rust 版：`'<terminal-host>' 'question-hook' 'http://127.0.0.1:<hook-port-1>/hooks'`
- 理由：突き合わせの試験の「AskUserQuestion の hook のコマンド」と同じ。ファイルの違いではない
- 認めた PR：この PR

## まだ認めていないもの

まだありません。
