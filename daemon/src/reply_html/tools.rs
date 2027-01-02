// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tool of Gasho's MCP server that puts HTML in a reply (`gasho-daemon mcp --tools …,html`): how it is listed, and
// how its answer is written. A call goes to gasho-daemon as those of the browser tools do. Only a session whose start
// asked for it has it (session.launch's `html`).
use serde_json::{Value, json};

use super::Put;
use super::text::{NAME, one_line};

pub const HTML_SHOW: &str = "html_show";
pub const NAMES: [&str; 1] = [HTML_SHOW];

/// The paragraph of the rule on it.
pub const RULE_TEXT: &str = "HTML の道具（html_show）は、作った HTML を返答の中に置き、利用者がその場で操作できるようにする。使うのは、画面の案を見せるとき、操作して分かるもの（値を変えて確かめる計算、段階を追う解説、クイズ）を見せるとき、利用者が HTML を頼んだときだけ。文や gasho-ui のブロックで足りるものには使わない。HTML をセッションのフォルダーの中に書いてから、そのファイルを渡す。ほかのファイル（CSS・画像・別のページ）も使うときは、まとめて入れたフォルダーを渡す。返った札（[html:…]）を、返答の見せたい所に、そのまま 1 行で置く。ページから外への通信は、すべて止まる。ライブラリ・フォント・画像は、CDN でなくファイルに入れる。幅は 320px からに合わせ、明暗は prefers-color-scheme に合わせる。直したときは、もう一度渡して、新しい札を置く。";

pub fn list() -> Vec<Value> {
    vec![json!({
        "name": HTML_SHOW,
        "title": "返答に HTML を置く",
        "description": "HTML のファイルかフォルダーを写し、返答に置く札を返す。フォルダーは、views.json の一覧か、無ければ直下の .html をページにする。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "セッションのフォルダーの中の、.html のファイル（10MB まで。そのファイルだけを写す）か、フォルダー（合わせて 50MB まで）"
                }
            },
            "required": ["path"]
        },
        "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false }
    })]
}

/// The place that a call names.
pub fn path_of(args: &Value) -> Result<&str, &'static str> {
    args["path"]
        .as_str()
        .filter(|p| !p.trim().is_empty())
        .ok_or("path に、HTML のファイルかフォルダーの場所を文字列で渡します。")
}

pub fn answer(put: &Put) -> String {
    let titles: Vec<String> = put.pages.iter().map(|t| format!("- {}", one_line(t, NAME))).collect();
    format!(
        "写しました。返答の見せたい所に、次の 1 行をそのまま置きます（コードブロックに入れない）。\n\n{}\n\nページ：\n{}",
        put.line,
        titles.join("\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_gives_the_line_alone_and_a_call_names_a_place() {
        let put = Put {
            line: "[html:k3v9x0q27mwd]".into(),
            pages: vec!["解説\n次の行".into()],
        };
        let text = answer(&put);
        assert!(text.lines().any(|l| l == put.line), "{text}");
        assert!(text.ends_with("- 解説 次の行"), "{text}");
        assert_eq!(path_of(&json!({ "path": "a.html" })), Ok("a.html"));
        for wrong in [json!({}), json!({ "path": " " }), json!({ "path": 1 }), json!(null)] {
            assert!(path_of(&wrong).is_err(), "{wrong}");
        }
        assert_eq!(list()[0]["name"], NAMES[0]);
    }
}
