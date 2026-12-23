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
