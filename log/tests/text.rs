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
