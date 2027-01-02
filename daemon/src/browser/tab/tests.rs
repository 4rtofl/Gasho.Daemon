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

/// A tab whose pictures are taken, and what Chromium is told.
fn cast_tab() -> (Tab, tokio::io::DuplexStream) {
    let (ours, chromium) = tokio::io::duplex(1 << 20);
    let (read, write) = tokio::io::split(ours);
    let mut t = tab();
    t.at = "http://localhost/".into();
    t.take(Cdp::over(read, write).0, "T".into(), "S".into());
    t.cast(true);
    (t, chromium)
}

/// How often the pictures were begun since this was last asked.
async fn begun(t: &Tab, chromium: &mut tokio::io::DuplexStream) -> usize {
    use tokio::io::AsyncReadExt;
    t.tell("End.ofThese", json!({}));
    let mut told = Vec::new();
    while !String::from_utf8_lossy(&told).contains("End.ofThese") {
        chromium.read_buf(&mut told).await.unwrap();
    }
    String::from_utf8_lossy(&told).matches("Page.startScreencast").count()
}

fn picture(n: u64, data: &str) -> Frame {
    Frame {
        n,
        data: data.into(),
        width: 800,
        height: 600,
        css_width: 800.0,
        css_height: 600.0,
        scroll: (0.0, 0.0),
    }
}

// 4rtofl/Gasho.Daemon#670
#[tokio::test]
async fn after_a_row_of_pictures_it_is_looked_once_whether_the_last_was_dropped() {
    let (mut t, mut chromium) = cast_tab();
    let soon = Duration::from_millis(1);
    assert_eq!(begun(&t, &mut chromium).await, 1);
    let latest = |t: &Tab| t.latest.as_ref().map(|f| f.n);

    // Fewer than Chromium has on their way: none was dropped.
    t.show(picture(1, "a"));
    t.show(picture(2, "b"));
    t.recast(Instant::now() + LULL * 10);
    assert_eq!(begun(&t, &mut chromium).await, 0);

    // Not while they come.
    t.show(picture(3, "c"));
    t.recast(Instant::now());
    assert_eq!(begun(&t, &mut chromium).await, 0);
    t.recast(Instant::now() + LULL + soon);
    assert_eq!(begun(&t, &mut chromium).await, 1);
    // The page is not as it was last seen: it is shown.
    t.show(picture(4, "d"));
    assert_eq!(latest(&t), Some(4));
    t.recast(Instant::now() + LULL * 10);
    assert_eq!(begun(&t, &mut chromium).await, 0);

    // Another row, whose last came: the same picture is not another.
    t.show(picture(5, "e"));
    t.show(picture(6, "f"));
    t.recast(Instant::now() + LULL + soon);
    assert_eq!(begun(&t, &mut chromium).await, 1);
    t.show(picture(7, "f"));
    assert_eq!(latest(&t), Some(6));
    t.recast(Instant::now() + LULL * 10);
    assert_eq!(begun(&t, &mut chromium).await, 0);
    // But one that Chromium gives by itself is.
    t.show(picture(8, "f"));
    assert_eq!(latest(&t), Some(8));
}

#[tokio::test]
async fn a_look_that_chromium_does_not_answer_is_made_again() {
    let (mut t, mut chromium) = cast_tab();
    for n in 1..=3 {
        t.show(picture(n, "a"));
    }
    let mut at = Instant::now() + LULL * 2;
    t.recast(at);
    for _ in 0..3 {
        at += RECAST * 20;
        t.recast(at);
    }
    assert_eq!(begun(&t, &mut chromium).await, 1 + 1 + 3);
}

// On a slow machine the picture of a look comes after it was made again: each of them gives one.
#[tokio::test]
async fn the_same_picture_from_each_look_made_again_is_not_another() {
    let (mut t, mut chromium) = cast_tab();
    for n in 1..=3 {
        t.show(picture(n, "a"));
    }
    let at = Instant::now() + LULL * 2;
    t.recast(at);
    t.recast(at + RECAST * 20);
    assert_eq!(begun(&t, &mut chromium).await, 3);
    t.show(picture(4, "a"));
    t.show(picture(5, "a"));
    assert_eq!(t.latest.as_ref().map(|f| f.n), Some(3));
    // Those looks have given theirs: what comes now is Chromium's own.
    t.show(picture(6, "a"));
    assert_eq!(t.latest.as_ref().map(|f| f.n), Some(6));
}
