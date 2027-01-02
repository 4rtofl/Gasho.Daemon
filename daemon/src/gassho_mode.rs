// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The Gassho mode (session.input's and session.launch's `gasshoMode`; 4rtofl/Gasho.Epic#2263): while it is on, an
//! agent's replies have one emoji for decoration, 🙏, where they ask something of the person. How it is told is each
//! agent's, as 「回答を簡略化」 is (g2/simplify.rs): Claude Code's by a hook's additionalContext with each message, an
//! agent over ACP by a note after each message, and Codex's app-server by a developer message. That one stays in the
//! thread, so it is given only as the mode is switched: the rule once, and once that it no longer holds.
#[cfg(test)]
mod tests;

use crate::g2::simplify::note_of;

/// The rule, of the replies that `$replies` says.
macro_rules! rule {
    ($replies:literal) => {
        concat!(
            $replies,
            "、装飾や感情表現のために使う絵文字は 🙏 だけにし、ほかの絵文字は使わない（コード・引用・ファイル内容、および行頭の ✅・⏳・❓ や Reactions の指定など、機能の目印として使う絵文字は例外）。🙏 は、利用者に確認・判断・操作・承認・返答など、何らかの行動をお願いするときにだけ使い、1 つの返答につき最大 1 回までにする。利用者にお願いすることが無い返答には使わない。"
        )
    };
}

/// What is told with each message while the mode is on, of the reply to that message alone: nothing is told once it is
/// off, and what was told before stays in the conversation.
pub const ON_RULE: &str = rule!("この発言への返答では");

/// What Codex's app-server is told once as the mode is turned on: it holds until OFF_RULE.
pub const ON_RULE_KEPT: &str =
    rule!("利用者が合掌モードをオンにしました。オフにしたと伝えるまで、ここからのすべての返答では");

/// What is told once the mode is off, where ON_RULE_KEPT holds in the conversation.
pub const OFF_RULE: &str =
    "利用者が合掌モードをオフにしました。ここからの返答では、🙏 絵文字に関する合掌モードの規則を解除してください。";

const KIND: &str = "gassho-mode";

/// ON_RULE, marked so that `without_note` takes it off a message read back from the agent's record.
pub fn note_on() -> String {
    note_of(KIND, ON_RULE)
}

/// OFF_RULE, marked as `note_on` is. No agent is told by it now: over ACP each message has its own note, and none has
/// one once the mode is off.
#[allow(dead_code)]
pub fn note_off() -> String {
    note_of(KIND, OFF_RULE)
}
