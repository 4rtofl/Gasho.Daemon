// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A line as a person reads it: what `<program> logs` prints, and what an app saves as a .log. Built for wasm32 too.
use gasho_log::{Level, Line, line_text};

/// 2027-01-02T03:04:05.678Z
const AT: i64 = 1_798_859_045_678;
const MINUTE: i64 = 60_000;

#[test]
fn a_line_has_the_time_where_the_person_is() {
    for (offset, want) in [
        (9 * 60, "2027-01-02 12:04:05.678"),
        (0, "2027-01-02 03:04:05.678"),
        (-210, "2027-01-01 23:34:05.678"),
    ] {
        let line = line_text(AT, offset * MINUTE, Level::Warn, "hub", "つながりません");
        assert_eq!(line, format!("{want} warn hub: つながりません"));
    }
}

#[test]
fn a_text_of_more_lines_is_set_in_and_what_a_terminal_acts_on_is_not_written() {
    for (text, want) in [
        ("a\nb\r\n\nc", "a\n    b\n    \n    c"),
        ("a\ttab and あ", "a\ttab and あ"),
        (
            "\u{1b}[31mred\u{7}\u{9b}\rx\u{7f}",
            "\u{fffd}[31mred\u{fffd}\u{fffd}\u{fffd}x\u{fffd}",
        ),
    ] {
        let line = line_text(AT, 0, Level::Info, "x", text);
        assert_eq!(line, format!("2027-01-02 03:04:05.678 info x: {want}"));
    }
    let line = line_text(AT, 0, Level::Info, "a\n\u{1b}b", "x");
    assert_eq!(line, "2027-01-02 03:04:05.678 info a\u{fffd}\u{fffd}b: x");
}

// What is said after one of them would be shown in another order than it is written, and so as what it is not.
#[test]
fn what_turns_the_direction_of_a_text_is_not_written() {
    let turns = "\u{61c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}";
    for c in turns.chars() {
        let line = line_text(AT, 0, Level::Info, &format!("a{c}b"), &format!("c{c}\n{c}d"));
        let want = "2027-01-02 03:04:05.678 info a\u{fffd}b: c\u{fffd}\n    \u{fffd}d";
        assert_eq!(line, want, "{:x}", u32::from(c));
    }
    // Letters that are read from the right, what joins an emoji, and those next to the ones above.
    let kept = "\u{5d0}\u{628}👩\u{200d}💻\u{200b}\u{2010}\u{2029}\u{202f}\u{2065}\u{206a}";
    let line = line_text(AT, 0, Level::Info, "x", kept);
    assert_eq!(line, format!("2027-01-02 03:04:05.678 info x: {kept}"));
}

#[test]
fn the_time_of_a_line_is_told_in_milliseconds() {
    let of = |at: &str| {
        let line = Line {
            at: at.into(),
            level: Level::Info,
            from: "x".into(),
            text: String::new(),
        };
        line.at_ms()
    };
    assert_eq!(of("2027-01-02T03:04:05.678Z"), Some(AT));
    assert_eq!(of("2027-01-02 03:04:05"), None);
}
