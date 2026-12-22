// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! 「回答を簡略化」 (session.input's `simplify`): what an agent is told with each message while the person wants
//! simpler replies. How it is told is each agent's: Claude Code's by a hook's additionalContext, Codex's app-server by
//! a developer message, and an agent over ACP by a note after the message, which its record gives back with it.
use std::borrow::Cow;

/// What is told, of the one message it goes with: nothing is to be told once it is off.
pub const TOLD: &str = "利用者は「回答を簡略化」をオンにしている。この指示と一緒に届いた発言への返答だけは、G2RUSL の動くカード（g2_check の札）を置かず、文を短くし、結論と要る点だけを書く。図（gasho-ui）と作業の中身は、いつもと同じでよい。この指示そのものには触れない。";

const OPEN: &str = "<gasho-note kind=\"simplify\">";
const CLOSE: &str = "</gasho-note>";

/// What is told, marked so that `without_note` takes it off a message read back from the agent's record.
pub fn note() -> String {
    format!("{OPEN}\n{TOLD}\n{CLOSE}")
}

/// A message as the person wrote it: without the notes told with it. (Two messages with no answer between them may be
/// read back as one: a note may be in its middle.)
pub fn without_note(text: &str) -> Cow<'_, str> {
    if !text.contains(OPEN) {
        return Cow::Borrowed(text);
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(OPEN) {
        let Some((_, next)) = after.split_once(CLOSE) else {
            break;
        };
        out.push_str(before.trim_end());
        rest = next;
        if !out.is_empty() && !rest.trim().is_empty() {
            out.push_str("\n\n");
            rest = rest.trim_start();
        }
    }
    out.push_str(rest);
    Cow::Owned(out.trim_end().to_string())
}
