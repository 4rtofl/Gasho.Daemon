// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! 「回答を簡略化」 (session.input's `simplify`): what an agent is told with each message while the person wants
//! simpler replies. How it is told is each agent's: Claude Code's by a hook's additionalContext, Codex's app-server by
//! a developer message, and an agent over ACP by a note after the message, which its record gives back with it.
use std::borrow::Cow;

/// What is told, of the one message it goes with: nothing is to be told once it is off. "Keep it short" alone made the
/// replies longer: Claude put tables and drawn text in place of the card (measured in 4rtofl/Gasho.Daemon#421).
pub const TOLD: &str = "利用者は「回答を簡略化」をオンにしている。この指示と一緒に届いた発言への返答だけは、次のように書く。(1) 初めの 1〜2 文で、結論か答えを書く。(2) 続けるのは、それが無いと利用者が判断や操作を誤る点だけにし、箇条書きで 3 つまでにする。(3) 聞かれていない背景・例・言い換え・別の案・補足は書かない。(4) G2RUSL の動くカード（g2_check の札）を置かず、その代わりの表・文字で描いた絵・長い説明も足さない。図（gasho-ui）の使い方は、いつもと同じにする。(5) 頼まれた成果物（コード・文書・一覧など）と作業の中身は、短くせず、いつもと同じにする。この指示そのものには触れない。";

const OPEN: &str = "<gasho-note kind=\"";
const CLOSE: &str = "</gasho-note>";

/// What is told, marked so that `without_note` takes it off a message read back from the agent's record.
pub fn note() -> String {
    note_of("simplify", TOLD)
}

/// `text`, told with a message for the reason `kind`, marked as `note` is.
pub fn note_of(kind: &str, text: &str) -> String {
    format!("{OPEN}{kind}\">\n{text}\n{CLOSE}")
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
