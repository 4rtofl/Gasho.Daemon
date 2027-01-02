// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! G2RUSL in a session (4rtofl/Gasho.Epic#1460): the interactive cards an agent places in a reply. The language is the
//! crate `g2rusl`; here is what a session has of it, when its start asked for it (mcp::Tools::g2rusl):
//!
//! - `guide`: what g2_guide says, made from the crate's tables.
//! - `check`: what g2_check says of a text: the crate's check, and the check of its figures (visuals.rs).
//! - `cards`: the texts that passed in a session, kept from the record of its calls of g2_check, and the cards of a
//!   reply that places them by their tickets.
//! - `simplify`: what an agent is told while the person wants simpler replies.
pub mod cards;
pub mod check;
pub mod guide;
pub mod simplify;

pub use cards::Cards;

/// The names of its tools on Gasho's MCP server.
pub const GUIDE: &str = "g2_guide";
pub const CHECK: &str = "g2_check";

/// The paragraph of the rule on them (4rtofl/Gasho.Daemon#410): when to place a card, and in what order.
pub const RULE_TEXT: &str = "返答が次のどれかに当たるときは、文だけで済ませず、G2RUSL の動くカードを 1 つの返答に 1 枚だけ置く。(a) 条件を動かすと結果が変わる見積もりや計算を見せる。(b) 返答の終わりに、複数の案から選んで送り返してもらう。(c) 確かめる項目に印を付けてもらう。(d) 機構・座標・波形や、ソフトウェアの構成・処理の流れなどの、形・動き・仕組みを説明する。つながりや流れの図を、コードブロックの文字で描いて代わりにしない。1 文で足りるとき、数の比較や推移だけのとき（gasho-ui の図）、飾りには置かない。置く前に、必ず次の順に行う。(1) ToolSearch の道具があり、MCP の g2_guide と g2_check がまだ読み込まれていなければ、ToolSearch で 2 つを読み込む。(2) g2_guide を呼び、基本の書き方を読む。絵・立体・音・live・図を使うなら、about にその名前を渡して、続きも読む（この会話で読んだものは、もう読まない）。(3) G2RUSL の文を書き、g2_check に通す。誤りが返ったら、示された行と桁を直して、もう一度通す。(4) g2_check が返した札の行（[g2:…]）だけを、返答の中の 1 行に、そのまま置く。文そのものは返答に書かない。g2_check を通していない札や、ほかの会話の札は、カードにならない。結論は、カードの外の文に先に書く。";

/// The line of a reply that places the text of `ticket`.
pub fn placed(ticket: &str) -> String {
    format!("[g2:{ticket}]")
}

/// The line of a reply that places `source`.
pub fn line_of(source: &str) -> String {
    placed(&g2rusl::ticket(source))
}

#[cfg(test)]
pub(crate) mod tests;
