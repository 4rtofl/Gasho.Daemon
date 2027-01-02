// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The reason of a panic without the text that std quotes in it. Built for wasm32 too, where a program writes the line of
// a panic itself.
use gasho_log::without_quoted;

#[test]
fn the_text_that_was_cut_is_not_told() {
    for (said, want) in [
        (
            "byte index 1 is not a char boundary; it is inside 'あ' (bytes 0..3) of `あの話`",
            "byte index 1 is not a char boundary; it is inside 'あ' (bytes 0..3)",
        ),
        (
            "begin <= end (4 <= 1) when slicing `what was said`",
            "begin <= end (4 <= 1)",
        ),
        ("no such part of `x`", "no such part of `x`"),
    ] {
        assert_eq!(without_quoted(said), want);
    }
}

// In the words of the std that this is built with.
#[test]
fn the_text_that_std_quotes_when_it_cannot_be_cut_is_not_told() {
    const SAID: &str = "あ, as of the merger with Contoso";
    for (start, end) in [(1, 4), (0, 1), (0, 1000), (1000, 1001), (4, 3)] {
        let why = std::panic::catch_unwind(move || SAID[start..end].len()).unwrap_err();
        let why = why.downcast_ref::<String>().unwrap();
        let told = without_quoted(why);
        assert!(!told.is_empty() && !told.contains("Contoso"), "{why}");
    }
}
