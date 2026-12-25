// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What keeps the HTML in a reply from every other address, in two layers, each enough without the other but for what
// is said below (4rtofl/Gasho.Daemon#521; tests/leaks.rs holds both to it with listeners on this machine):
//
// 1. The headers that each file is given with. By the CSP nothing is read, connected to or sent but the ticket's own
//    files, `data:` and `blob:`. The CSP stops no name from being resolved beforehand, no page from going elsewhere and
//    no WebRTC (Chromium has no directive for it): that is what the Connection-Allowlist is for.
// 2. Chromium itself. Its flags (FLAGS) leave it no way out: everything goes to a proxy that is not there, this
//    machine's own addresses too; no name is resolved, not even by the parts that ask no proxy; and WebRTC may use
//    nothing but the proxy. And every request is held (Fetch.enable for the whole browser) and answered here, with a
//    file of the ticket or with a refusal, so that a page that goes elsewhere stays as it was. A window that a page
//    opens is closed before it runs.
//
// A policy of who manages the machine goes before the flags, and may take away the proxy and the bounds of WebRTC, but
// not the rule for names, which holds for addresses in numbers too, but not for the UDP of WebRTC. There the headers
// alone stop WebRTC, so a Chromium that does not know them is not used (OLDEST).
use base64::Engine;
use serde_json::{Value, json};

use super::store::Bundle;

/// Where a proxy is said to be; `.invalid` is no name of any machine (RFC 6761).
pub const FLAGS: &[&str] = &[
    "--proxy-server=http://blocked.invalid:1",
    // By default this machine's own addresses and those of its link ask no proxy: they do here.
    "--proxy-bypass-list=<-loopback>",
    "--host-resolver-rules=MAP * ~NOTFOUND",
    // One of them is Chrome's name for it, the other the headless shell's.
    "--webrtc-ip-handling-policy=disable_non_proxied_udp",
    "--force-webrtc-ip-handling-policy=disable_non_proxied_udp",
];

pub const CSP: &str = "default-src 'none'; script-src 'self' 'unsafe-inline' 'unsafe-eval' data: blob:; \
style-src 'self' 'unsafe-inline' data: blob:; img-src 'self' data: blob:; font-src 'self' data: blob:; \
media-src 'self' data: blob:; connect-src 'self' data: blob:; frame-src 'self' data: blob:; \
worker-src 'self' data: blob:; object-src 'none'; base-uri 'none'; form-action 'none'";

/// Stops WebRTC, in the document and in the frames that it makes itself (`about:blank`, `srcdoc`, `data:` and `blob:`).
/// Its list lets every address be: a page that goes to one that is not on it is left on Chromium's page of errors, where
/// a request that is refused (run.rs) leaves it as it was.
pub const CONNECTIONS: &str = r#"("*://*:*/*"); webrtc=block; redirects=allow"#;

/// The first version of Chromium that does as CONNECTIONS says.
const OLDEST: u32 = 152;

/// Whether a Chromium that calls itself this (Browser.getVersion's product: "Chrome/158.0.8127.107") knows the headers.
pub fn is_recent(product: &str) -> bool {
    let version = product.rsplit('/').next().unwrap_or_default();
    let major = version.split('.').next().and_then(|v| v.parse::<u32>().ok());
    major.is_some_and(|v| v >= OLDEST)
}

/// Which layers stand: all of them, but in the tests that take some away.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wall {
    pub headers: bool,
    pub chromium: bool,
}

impl Default for Wall {
    fn default() -> Wall {
        Wall {
            headers: true,
            chromium: true,
        }
    }
}

/// The file that `url` names of the ticket whose pages are at `host`. None: the address is not one of the ticket's.
/// The name is that of one of its files, or of none; what it says beyond the place is left out.
pub fn file_of(url: &str, host: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?.strip_prefix(host)?;
    if !rest.is_empty() && !rest.starts_with(['/', '?', '#']) {
        return None;
    }
    let place = rest.split(['?', '#']).next().unwrap_or_default();
    let place = place.strip_prefix('/').unwrap_or(place);
    let mut bytes = Vec::with_capacity(place.len());
    let mut rest = place.as_bytes();
    while let [b, after @ ..] = rest {
        let hex = after
            .get(..2)
            .filter(|h| *b == b'%' && h.iter().all(u8::is_ascii_hexdigit));
        let read = hex.and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        bytes.push(read.unwrap_or(*b));
        rest = if read.is_some() { &after[2..] } else { after };
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The address of a file of the ticket whose pages are at `host`.
pub fn url_of(host: &str, file: &str) -> String {
    let mut url = format!("https://{host}/");
    for b in file.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => url.push(b.into()),
            b => url.push_str(&format!("%{b:02X}")),
        }
    }
    url
}

fn media_type(file: &str) -> &'static str {
    let end = file.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    match end.as_str() {
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" | "map" => "application/json",
        "svg" => "image/svg+xml",
        "xml" => "text/xml",
        "txt" | "md" | "yaml" | "yml" => "text/plain",
        "csv" => "text/csv",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// Fetch.fulfillRequest's words for a request of a file of the ticket: the file, or that there is none. Reads it.
pub fn answer(request: &str, bundle: &Bundle, file: &str, wall: Wall) -> Value {
    let bytes = bundle.read(file);
    let code = if bytes.is_some() { 200 } else { 404 };
    let bytes = bytes.unwrap_or_default();
    let kind = media_type(file);
    let textual = kind.starts_with("text/") || matches!(kind, "application/json" | "image/svg+xml");
    // A page that does not say how it is written is taken for UTF-8 when it is; one that is not says it itself.
    let kind = if textual && std::str::from_utf8(&bytes).is_ok() {
        format!("{kind}; charset=utf-8")
    } else {
        kind.to_string()
    };
    let mut headers = vec![
        json!({ "name": "content-type", "value": kind }),
        json!({ "name": "x-content-type-options", "value": "nosniff" }),
        json!({ "name": "cache-control", "value": "no-store" }),
        // One in a sandbox is of no site, and asks for the ticket's files as a stranger.
        json!({ "name": "access-control-allow-origin", "value": "*" }),
    ];
    if wall.headers {
        headers.push(json!({ "name": "content-security-policy", "value": CSP }));
        headers.push(json!({ "name": "connection-allowlist", "value": CONNECTIONS }));
    }
    json!({
        "requestId": request,
        "responseCode": code,
        "responseHeaders": headers,
        "body": base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chromium_that_does_not_know_the_headers_is_told_by_its_version() {
        for (product, recent) in [
            ("Chrome/158.0.8127.107", true),
            ("HeadlessChrome/152.0.1.2", true),
            ("Chrome/151.0.7000.1", false),
            ("Chrome/", false),
            ("", false),
        ] {
            assert_eq!(is_recent(product), recent, "{product}");
        }
    }

    // 4rtofl/Gasho.Daemon#521, 9: what an address names is looked for among the ticket's files, and is not a way
    #[test]
    fn an_address_names_a_file_of_its_ticket_alone() {
        let of = |url: &str| file_of(url, "a.invalid");
        assert_eq!(
            of("https://a.invalid/views/01.html?x=1#y").as_deref(),
            Some("views/01.html")
        );
        assert_eq!(
            of("https://a.invalid/%E8%A7%A3%20%g1.html").as_deref(),
            Some("解 %g1.html")
        );
        assert_eq!(of("https://a.invalid").as_deref(), Some(""));
        assert_eq!(
            of("https://a.invalid/%2e%2e/%2Fetc/passwd").as_deref(),
            Some("..//etc/passwd")
        );
        for other in [
            "https://a.invalid.example/",
            "https://b.invalid/",
            "http://a.invalid/",
            "https://a.invalid:81/",
            "https://a.invalid@b.example/",
        ] {
            assert_eq!(of(other), None, "{other}");
        }
        for file in ["index.html", "解説 #1?.html", "a%20b.html"] {
            assert_eq!(of(&url_of("a.invalid", file)).as_deref(), Some(file));
        }
    }
}
