// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;
use crate::g2::simplify::{note, without_note};

#[test]
fn the_notes_are_marked_as_the_gassho_modes_and_taken_off_a_message_read_back() {
    for (note, rule) in [(note_on(), ON_RULE), (note_off(), OFF_RULE)] {
        assert_eq!(
            note,
            format!("<gasho-note kind=\"gassho-mode\">\n{rule}\n</gasho-note>")
        );
        assert_eq!(without_note(&format!("発言\n\n{note}")), "発言");
    }
    // With that of 「回答を簡略化」, in any order.
    assert_eq!(without_note(&format!("発言\n\n{}\n\n{}", note(), note_on())), "発言");
    assert_eq!(without_note(&format!("発言{}{}", note_on(), note())), "発言");
}

#[test]
fn the_rule_leaves_one_emoji_for_what_is_asked_of_the_person_and_the_marks_that_have_a_use() {
    for said in [
        "🙏 だけ",
        "最大 1 回",
        "お願いするとき",
        "コード・引用・ファイル内容",
        "✅・⏳・❓",
        "Reactions",
    ] {
        assert!(ON_RULE.contains(said) && ON_RULE_KEPT.contains(said), "{said}");
    }
    // Told with each message, of its reply alone; told once, until it is told to be off.
    assert!(ON_RULE.starts_with("この発言への返答では、"));
    assert!(!ON_RULE_KEPT.contains("この発言") && ON_RULE_KEPT.contains("ここからのすべての返答では、"));
    assert!(OFF_RULE.contains("オフ") && OFF_RULE.contains("解除"));
}
