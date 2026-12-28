// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

fn tab() -> Tab {
    Tab::new("t".into(), Size::new(800, 600, 1.0))
}

#[test]
fn the_console_keeps_the_newest_and_counts_the_errors_of_this_page() {
    let mut t = tab();
    for n in 0..CONSOLE + 5 {
        t.on_console(
            "Runtime.consoleAPICalled",
            &json!({ "type": if n % 2 == 0 { "error" } else { "log" },
                    "args": [{ "type": "string", "value": "n" }, { "type": "number", "value": n },
                        { "type": "object", "subtype": "null", "value": null }],
                    "stackTrace": { "callFrames": [{ "url": "http://localhost/a.js", "lineNumber": 9 }] } }),
        );
    }
    let c = t.console();
    assert_eq!((c.len(), c[0].text.as_str()), (CONSOLE, "n 5 null"));
    assert_eq!(c[0].source.as_deref(), Some("http://localhost/a.js:10"));
    assert_eq!(t.info().errors, Int(103));
    t.on_console(
        "Runtime.exceptionThrown",
        &json!({ "exceptionDetails": { "text": "Uncaught", "exception": { "description": "x".repeat(9000) } } }),
    );
    assert_eq!(t.console().last().unwrap().text.len(), CONSOLE_TEXT);
    t.begins();
    assert_eq!((t.console(), t.info().errors), (vec![], Int(0)));
}

// 4rtofl/Gasho.Daemon#429, 6: a page that goes by itself to what is not http or https
#[test]
fn a_tab_that_arrives_at_another_kind_of_address_is_put_back() {
    let mut t = tab();
    assert!(!t.arrived(&json!({ "url": "http://localhost/", "urlFragment": "#a" })));
    assert_eq!((t.info().url.as_str(), t.info().error), ("http://localhost/#a", None));
    for url in [
        "blob:http://localhost/1",
        "file:///etc/hostname",
        "chrome://version/",
        "data:text/html,x",
    ] {
        assert!(t.arrived(&json!({ "url": url })), "{url}");
        // The empty page it is put back to does not take the reason away.
        assert!(!t.arrived(&json!({ "url": "about:blank" })));
        let i = t.info();
        assert_eq!((i.url.as_str(), i.error.unwrap().kind), ("", Kind::Blocked), "{url}");
    }
    t.failure = Some(("L".into(), "net::ERR_UNSAFE_REDIRECT".into()));
    let error =
        json!({ "url": "chrome-error://chromewebdata/", "unreachableUrl": "http://localhost/r", "loaderId": "L" });
    assert!(!t.arrived(&error));
    assert_eq!(t.info().url, "http://localhost/r");
    assert_eq!(t.info().error.unwrap().kind, Kind::Blocked);
    assert!(!t.arrived(&json!({ "url": "http://localhost/" })));
    assert_eq!(t.info().error, None);
}

/// The bytes of `v` in the JSON that the Gasho server writes: Go writes these two as six characters.
fn passed_on(v: &impl serde::Serialize) -> usize {
    let text = serde_json::to_string(v).unwrap();
    text.len() + 3 * text.matches(['\u{2028}', '\u{2029}']).count()
}

/// The Gasho server passes on no message of more than 1 MB (docs/browser.md there); this leaves room for the rest of it.
const PASSES: usize = (1 << 20) - 10_000;

#[test]
fn a_console_too_large_to_be_passed_on_loses_its_oldest_and_says_so() {
    for c in ["a", "世", "😀", "\u{1}", "\u{2028}", "\"\\"] {
        let mut t = tab();
        for n in 0..CONSOLE {
            t.log(
                Level::Error,
                &format!("{n} {}", c.repeat(CONSOLE_TEXT)),
                Some(c.repeat(CONSOLE_SOURCE)),
            );
        }
        let told = t.console();
        assert!(passed_on(&told) <= PASSES, "{c:?}: {}", passed_on(&told));
        assert!(told.last().unwrap().text.starts_with("199 "), "{c:?}");
        // All of it fits, or the first says how many do not.
        let first = &told[0];
        if c == "a" {
            assert_eq!((told.len(), first.text.starts_with("0 ")), (CONSOLE, true));
        } else {
            let left_out = CONSOLE - (told.len() - 1);
            assert_eq!(
                first.text,
                format!("これより古い {left_out} 件は、長すぎるため省きました。")
            );
            assert_eq!(first.level, Level::Info);
            assert!(told[1].text.starts_with(&format!("{left_out} ")), "{c:?}");
            // Not many more than need be.
            assert!(passed_on(&told) > PASSES / 2, "{c:?}: {}", passed_on(&told));
        }
        assert_eq!(t.info().errors, Int(CONSOLE as i64));
    }
}

#[test]
fn addresses_too_long_to_be_passed_on_are_cut_and_say_so() {
    let at = |url: &str| {
        let mut t = tab();
        assert!(!t.arrived(&json!({ "url": url })));
        t.set_title(&"\u{1}".repeat(TITLE));
        t
    };
    // As many as a session may have (run.rs).
    for c in ["a", "\\", "世"] {
        let url = format!("http://localhost/?{}", c.repeat(1_200_000));
        let t = at(&url);
        let tabs = vec![t.info(); 20];
        assert!(passed_on(&tabs) <= PASSES, "{c:?}: {}", passed_on(&tabs));
        let told = &tabs[0].url;
        let start = told.strip_suffix('…').expect("does not say that it is cut");
        assert!(url.starts_with(start));
        // Too long for the Gasho server to take it back: it is never opened in place of the whole.
        assert!(told.encode_utf16().count() > 8192, "{c:?}");
        // The tab itself has the whole.
        assert_eq!(t.address(), url);
    }
    let url = format!("http://localhost/?{}", "a".repeat(20_000));
    assert_eq!(at(&url).info().url, url);
}
