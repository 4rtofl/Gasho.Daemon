// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

// 4rtofl/Gasho.Daemon#429, 6: an address opened directly
#[test]
fn only_http_and_https_are_opened() {
    for bad in [
        "file:///etc/hostname",
        "FILE:///etc/hostname",
        " file:/etc/hostname",
        "chrome://version",
        "chrome-extension://abc/x.html",
        "about:blank",
        "javascript:alert(1)",
        "java\nscript:alert(1)",
        "data:text/html,hi",
        "blob:http://localhost/1",
        "view-source:http://localhost/",
        "devtools://devtools/bundled/inspector.html",
        "ftp://localhost/",
        "mailto:a@example.com",
        "localhost:3000",
        "",
        "http://",
        "https://[1",
        "http://a b/",
    ] {
        assert_eq!(to_open(bad), Err(ONLY_WEB.into()), "{bad:?}");
    }
    assert!(to_open(&format!("http://localhost/{}", "a".repeat(LIMIT))).is_err());
    assert_eq!(
        to_open(" HTTP://Example.com/日本 ").as_deref(),
        Ok("http://example.com/%E6%97%A5%E6%9C%AC")
    );
}

#[test]
fn why_a_page_did_not_open_is_told_by_its_kind() {
    for (net, kind) in [
        ("net::ERR_CONNECTION_REFUSED", Kind::Refused),
        ("net::ERR_NAME_NOT_RESOLVED", Kind::Dns),
        ("net::ERR_CONNECTION_TIMED_OUT", Kind::Timeout),
        ("net::ERR_CERT_AUTHORITY_INVALID", Kind::Tls),
        ("net::ERR_SSL_PROTOCOL_ERROR", Kind::Tls),
        ("net::ERR_UNSAFE_REDIRECT", Kind::Blocked),
        ("net::ERR_BLOCKED_BY_CLIENT", Kind::Blocked),
        ("net::ERR_EMPTY_RESPONSE", Kind::Failed),
    ] {
        assert_eq!(why(net).0, kind, "{net}");
    }
}

#[test]
fn the_addresses_in_a_text_are_told_whole_only_when_their_site_is_open() {
    let open = |site: &str| site == "https://a.example";
    for (text, told) in [
        (
            "Failed to load resource: net::ERR_FAILED",
            "Failed to load resource: net::ERR_FAILED",
        ),
        (
            "Access to fetch at 'https://ads.example/x?token=1#f' from origin 'https://a.example' is blocked、https://a.example/y?z=1",
            "Access to fetch at 'https://ads.example/x' from origin 'https://a.example' is blocked、https://a.example/y?z=1",
        ),
        ("https://me:pw@ads.example/a.js?k=1:10", "https://ads.example/a.js"),
        ("wss://a.example.evil.example/?k=1", "wss://a.example.evil.example/"),
        ("広告https://ads.example/?k=広告", "広告https://ads.example/"),
        // What cannot be read as an address is left out.
        (":// と https://", " と "),
    ] {
        assert_eq!(hush(text, open), told);
    }
}
