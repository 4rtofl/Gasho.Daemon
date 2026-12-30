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
