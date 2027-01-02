// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The addresses a tab may open: http and https, nothing else. What is asked for is read here as Chromium reads it (the
// url crate follows the same standard), and what Chromium is told to open is what this wrote. Where a page goes by
// itself is held in Chromium (tab.rs: BLOCKED).
use gasho_protocol::BrowserPageErrorKind as Kind;

/// The most characters of an address.
const LIMIT: usize = 8192;

/// The most bytes of an address that an app is told: those of all of a session's tabs go in one message (written). More
/// than LIMIT, so that one that was cut is never opened in place of the whole.
const TOLD: usize = 40_000;

pub const ONLY_WEB: &str = "開けるのは、http か https のアドレスだけです。";

/// `text` as Chromium is told it, or why it is not opened.
pub fn to_open(text: &str) -> Result<String, String> {
    match url::Url::parse(text) {
        Ok(u) if is_web(u.as_str()) && u.has_host() && u.as_str().len() <= LIMIT => Ok(u.into()),
        _ => Err(ONLY_WEB.into()),
    }
}

/// Whether `url`, as Chromium or `to_open` writes it, is of a page a tab may show.
pub fn is_web(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// What a page never opens, though something in it asks: failed as it is asked for. Chromium itself refuses a page's
/// links and redirects to these; this holds whatever way they are asked for.
pub const BLOCKED: &[&str] = &[
    "file:",
    "chrome:",
    "chrome-untrusted:",
    "chrome-extension:",
    "devtools:",
    "ftp:",
];

pub fn is_blocked(url: &str) -> bool {
    BLOCKED
        .iter()
        .any(|b| url.get(..b.len()).is_some_and(|s| s.eq_ignore_ascii_case(b)))
}

/// The site of an address: its scheme, host and port, and nothing else ("https://docs.example.com"). What the person
/// allows is told apart by it, so it is taken from the address as it is read, never from how its text begins.
pub fn site(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let web = matches!(u.scheme(), "http" | "https") && u.has_host();
    web.then(|| u.origin().ascii_serialization())
}

/// Whether a site is this working server itself, by the names that nobody else can have.
pub fn is_local(site: &str) -> bool {
    use std::net::{Ipv4Addr, Ipv6Addr};
    let Ok(u) = url::Url::parse(site) else { return false };
    match u.host() {
        Some(url::Host::Domain(d)) => d == "localhost",
        Some(url::Host::Ipv4(a)) => a == Ipv4Addr::LOCALHOST,
        Some(url::Host::Ipv6(a)) => a == Ipv6Addr::LOCALHOST,
        None => false,
    }
}

/// The text, each address in it that is not of a site that is `open` as `for_record` has it.
pub fn hush(text: &str, open: impl Fn(&str) -> bool) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let scheme = rest[..at].rfind(|c: char| !c.is_ascii_alphanumeric());
        let from = scheme.map_or(0, |i| i + rest[i..].chars().next().map_or(1, char::len_utf8));
        let ends = |c: char| c.is_whitespace() || matches!(c, '\'' | '"' | '<' | '>' | '`');
        let to = rest[at..].find(ends).map_or(rest.len(), |i| at + i);
        let url = &rest[from..to];
        out.push_str(&rest[..from]);
        if site(url).is_some_and(|s| open(&s)) {
            out.push_str(url);
        } else {
            out.push_str(&for_record(url));
        }
        rest = &rest[to..];
    }
    out + rest
}

/// An address as it may be kept in a record: without what follows `?` and `#`, and without a user's name and password.
pub fn for_record(url: &str) -> String {
    let Ok(mut u) = url::Url::parse(url) else {
        return String::new();
    };
    u.set_query(None);
    u.set_fragment(None);
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.into()
}

/// `url` as the apps are told it: a page may give itself an address of 2 MB. "…" at its end: there was more.
pub fn told(url: &str) -> String {
    let mut bytes = 0;
    let cut = url.char_indices().find(|(at, c)| {
        bytes += super::written(&url[*at..at + c.len_utf8()]);
        bytes > TOLD
    });
    match cut {
        Some((at, _)) => format!("{}…", &url[..at]),
        None => url.to_string(),
    }
}

/// Why a page did not open, from Chromium's name for it (`net::ERR_…`): its kind, and what the person is told.
pub fn why(net: &str) -> (Kind, String) {
    let name = net.trim_start_matches("net::").trim_start_matches("ERR_");
    let has = |parts: &[&str]| parts.iter().any(|p| name.contains(p));
    if has(&["TIMED_OUT"]) {
        (Kind::Timeout, "時間内に答えがありませんでした。".into())
    } else if has(&["NAME_NOT_RESOLVED", "NAME_RESOLUTION", "DNS_"]) {
        (
            Kind::Dns,
            "アドレスの名前が見つかりません。つづりを確かめてください。".into(),
        )
    } else if has(&["CERT_", "SSL_"]) {
        (
            Kind::Tls,
            format!("証明書か暗号の誤りで、つなげませんでした（{name}）。"),
        )
    } else if has(&["BLOCKED_BY", "UNSAFE_REDIRECT", "URL_SCHEME", "UNSAFE_PORT"]) {
        (Kind::Blocked, format!("このアドレスは開けません（{name}）。"))
    } else if has(&["CONNECTION_REFUSED", "CONNECTION_FAILED", "ADDRESS_", "INTERNET_"]) {
        (
            Kind::Refused,
            "つながりません。サーバーが動いているか確かめてください。".into(),
        )
    } else {
        (Kind::Failed, format!("ページを読み込めませんでした（{name}）。"))
    }
}

#[cfg(test)]
mod tests;
