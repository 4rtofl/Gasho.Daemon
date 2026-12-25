// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a page was kept from: one for each kind and address without its query and fragment (docs/reply-html.md of
// Gasho.Hub, "止めた通信"). Every address here is the page's word: it is told to the app as text, and never logged.
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};

use gasho_protocol::{HtmlBlocked, HtmlBlockedKind as Kind};

use super::text::one_line;

/// How many are counted, and told by their address.
const COUNTED: usize = 10_000;
const TOLD: usize = 50;
const URL: usize = 1000;

#[derive(Default)]
pub struct Blocked {
    seen: HashSet<u64>,
    targets: Vec<HtmlBlocked>,
}

impl Blocked {
    /// True when it is one more.
    pub fn add(&mut self, kind: Kind, url: &str) -> bool {
        if self.seen.len() >= COUNTED {
            return false;
        }
        let url = without_user(url);
        let place = url.split(['?', '#']).next().unwrap_or_default();
        let mut hash = DefaultHasher::new();
        (kind, place).hash(&mut hash);
        if !self.seen.insert(hash.finish()) {
            return false;
        }
        if self.targets.len() < TOLD {
            let url = one_line(&url, URL);
            self.targets.push(HtmlBlocked { kind, url });
        }
        true
    }

    pub fn count(&self) -> usize {
        self.seen.len()
    }

    pub fn targets(&self) -> Vec<HtmlBlocked> {
        self.targets.clone()
    }
}

/// An address without the name and password in it.
fn without_user(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let end = rest.find(['/', '?', '#', '\\']).unwrap_or(rest.len());
    match rest[..end].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url.to_string(),
    }
}

/// The kind of a request that Chromium held (Fetch.requestPaused's resourceType). None: a document, of which the frame
/// that asked for it tells (Page.frameRequestedNavigation).
pub fn kind_of_resource(kind: &str) -> Option<Kind> {
    Some(match kind {
        "Document" => return None,
        "Image" | "Stylesheet" | "Script" | "Font" | "Media" | "TextTrack" | "Manifest" | "SignedExchange" => {
            Kind::Load
        }
        "XHR" | "Fetch" | "EventSource" | "WebSocket" | "Ping" | "Preflight" => Kind::Connect,
        _ => Kind::Other,
    })
}

/// The kind of what a CSP forbade, by the directive. None: a frame's, whose address the CSP tells only a part of.
pub fn kind_of_directive(directive: &str) -> Option<Kind> {
    let name = directive.split_whitespace().next().unwrap_or_default();
    Some(match name.trim_end_matches("-elem").trim_end_matches("-attr") {
        "frame-src" | "child-src" => return None,
        "img-src" | "script-src" | "style-src" | "font-src" | "media-src" | "object-src" | "worker-src"
        | "manifest-src" => Kind::Load,
        "connect-src" => Kind::Connect,
        "form-action" => Kind::Form,
        _ => Kind::Other,
    })
}

/// Whether an address is one that a request would go out to: not one of the page's own making.
pub fn goes_out(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or_default().to_ascii_lowercase();
    matches!(
        scheme.as_str(),
        "http" | "https" | "ws" | "wss" | "ftp" | "stun" | "stuns" | "turn" | "turns"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // 4rtofl/Gasho.Daemon#521, 8
    #[test]
    fn each_address_counts_once_for_its_kind_whatever_is_asked_of_it() {
        let mut b = Blocked::default();
        assert!(b.add(Kind::Connect, "https://user:pass@a.example/x?token=1#y"));
        assert!(!b.add(Kind::Connect, "https://a.example/x?token=2"));
        assert!(b.add(Kind::Load, "https://a.example/x"));
        assert!(b.add(Kind::Connect, "https://a.example/y"));
        assert_eq!(b.count(), 3);
        let first = &b.targets()[0];
        assert_eq!(
            (first.kind, first.url.as_str()),
            (Kind::Connect, "https://a.example/x?token=1#y")
        );
        for n in 0..COUNTED + 5 {
            b.add(Kind::Other, &format!("https://b.example/{n}"));
        }
        assert_eq!((b.count(), b.targets().len()), (COUNTED, TOLD));
    }

    #[test]
    fn an_address_is_told_without_its_password_and_not_too_long() {
        for (url, told) in [
            ("https://a@b@c.example/@d", "https://c.example/@d"),
            ("https://c.example?x=a@b", "https://c.example?x=a@b"),
            ("stun:c.example:3478", "stun:c.example:3478"),
            ("c.example", "c.example"),
        ] {
            assert_eq!(without_user(url), told);
        }
        let mut b = Blocked::default();
        b.add(Kind::Load, &format!("https://a.example/{}", "x".repeat(2000)));
        assert_eq!(b.targets()[0].url.chars().count(), URL);
    }
}
