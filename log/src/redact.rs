// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Hides secrets in a line of the log, in this order, each over what the one before left:
//
// 1. What was told to be secret (add_secret), as it is and as a URL has it.
// 2. URLs (http, https, ws, wss): the user and the password, and everything from "?" or "#" on.
// 3. Values by their keys: `token: x`, `"password":"x"`, `Cookie: x`, and the word after Bearer and Basic.
// 4. Words by their shape: the API keys' beginnings, a JWT, Gasho's registration code and its tokens.
//
// gasho-hub (Go) and Gasho.iOS (Swift) hide the same: testdata/redact.json holds the examples all of them go by, and
// what is not in it is the same as here only as far as they were written to be. So each step is a plain walk over the
// text, without regular expressions.
//
// It cannot tell a conversation, a command's output or what was typed from anything else: who logs must not pass them.
use std::borrow::Cow;
use std::sync::{Arc, PoisonError, RwLock};

/// What a secret is replaced with.
const HIDDEN: &str = "…";
/// A shorter one is not taken: it would be found in everything.
const SHORTEST: usize = 6;
const SCHEMES: [&str; 4] = ["http", "https", "ws", "wss"];
/// The ends of the keys whose value is the rest of the line.
const LINE_KEYS: [&str; 2] = ["authorization", "cookie"];
/// The ends of the keys whose value is a word, or what is in quotes.
const WORD_KEYS: [&str; 8] = [
    "token",
    "secret",
    "password",
    "passwd",
    "apikey",
    "api-key",
    "api_key",
    // The cookie of a registered browser (Gasho.Hub's go/internal/auth).
    "gasho_device",
];

/// Hides secrets in text. Its clones know the same secrets.
#[derive(Clone, Default)]
pub struct Redactor {
    /// Longest first, so that one within another does not leave the rest of it.
    secrets: Arc<RwLock<Vec<String>>>,
}

impl Redactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// From now on hides `value` wherever it is. One of less than 6 characters is not taken.
    pub fn add_secret(&self, value: &str) {
        if value.chars().count() < SHORTEST {
            return;
        }
        let mut all = self.secrets.write().unwrap_or_else(PoisonError::into_inner);
        for s in [value.to_string(), percent_encoded(value)] {
            if !all.contains(&s) {
                all.push(s);
            }
        }
        all.sort_by_key(|s| std::cmp::Reverse(s.len()));
    }

    /// `text` without its secrets. Hiding them again changes nothing.
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        hide(text, &self.secrets.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// `redact` for a panic, which waits for nothing: None while a secret is being added, by the thread that panicked
    /// maybe.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn redact_at_once(&self, text: &str) -> Option<String> {
        use std::sync::TryLockError;
        let all = match self.secrets.try_read() {
            Ok(all) => all,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        Some(hide(text, &all).into_owned())
    }

    /// Keeps the secrets from being read, as while one is added.
    #[cfg(all(test, not(target_family = "wasm")))]
    pub(crate) fn hold(&self) -> std::sync::RwLockWriteGuard<'_, Vec<String>> {
        self.secrets.write().unwrap()
    }
}

fn percent_encoded(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b.into());
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn hide<'a>(text: &'a str, secrets: &[String]) -> Cow<'a, str> {
    let mut out = Cow::Borrowed(text);
    for s in secrets {
        if out.contains(s.as_str()) {
            out = Cow::Owned(out.replace(s.as_str(), HIDDEN));
        }
    }
    for step in [urls, values, shapes] {
        if let Some(hidden) = step(&out).done() {
            out = Cow::Owned(hidden);
        }
    }
    out
}

/// A text of which some parts, from the first to the last, are replaced.
struct Hiding<'a> {
    text: &'a str,
    out: String,
    /// How far `text` is in `out`.
    copied: usize,
}

impl<'a> Hiding<'a> {
    fn of(text: &'a str) -> Self {
        Hiding {
            text,
            out: String::new(),
            copied: 0,
        }
    }

    fn replace(&mut self, from: usize, to: usize, with: &str) {
        if &self.text[from..to] != with {
            self.out.push_str(&self.text[self.copied..from]);
            self.out.push_str(with);
            self.copied = to;
        }
    }

    /// The text with the parts replaced; None when none was.
    fn done(mut self) -> Option<String> {
        if self.copied == 0 {
            return None;
        }
        self.out.push_str(&self.text[self.copied..]);
        Some(self.out)
    }
}

// ---- URLs ----

/// What no URL goes on past.
fn ends_url(c: char) -> bool {
    c.is_whitespace() || c.is_control() || "\"'<>`\\(){}[]".contains(c)
}

/// The length of the host and what is before it (the user, the password) and after (the port), at the start of `rest`.
fn authority(rest: &str) -> usize {
    let (mut host, mut in_ipv6) = (0, false);
    for (i, c) in rest.char_indices() {
        match c {
            '[' if i == host => in_ipv6 = true,
            ']' if in_ipv6 => in_ipv6 = false,
            '@' => host = i + 1,
            '/' | '?' | '#' => return i,
            c if ends_url(c) => return i,
            _ => {}
        }
    }
    rest.len()
}

fn urls(text: &str) -> Hiding<'_> {
    let mut out = Hiding::of(text);
    let mut at = 0;
    while let Some(found) = text[at..].find("://") {
        let colon = at + found;
        at = colon + 3;
        if !SCHEMES.iter().any(|s| ends_with(&text[..colon], s)) {
            continue;
        }
        let host = at + authority(&text[at..]);
        if let Some(user) = text[at..host].rfind('@') {
            out.replace(at, at + user, HIDDEN);
        }
        // The path, and then the query or the fragment: it may hold brackets, which are hidden with it.
        let path = &text[host..];
        let query = host
            + path
                .find(|c: char| c == '?' || c == '#' || ends_url(c))
                .unwrap_or(path.len());
        at = query;
        if text[query..].starts_with(['?', '#']) {
            let rest = &text[query..];
            at += rest
                .find(|c: char| ends_url(c) && !"(){}[]".contains(c))
                .unwrap_or(rest.len());
            out.replace(query, at, "?…");
        }
    }
    out
}

/// Whether `text` ends with `end`, which is in lower case, in any case.
fn ends_with(text: &str, end: &str) -> bool {
    let (text, end) = (text.as_bytes(), end.as_bytes());
    text.len() >= end.len() && text[text.len() - end.len()..].eq_ignore_ascii_case(end)
}

// ---- Values ----

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// The end of the word that is at `at`.
fn word_end(b: &[u8], at: usize) -> usize {
    at + b[at..].iter().take_while(|b| is_word(**b)).count()
}

/// Past the blanks at `at`.
fn past_blanks(b: &[u8], at: usize) -> usize {
    at + b[at..].iter().take_while(|b| matches!(b, b' ' | b'\t')).count()
}

/// A quote, with the backslashes before it: within a string within a string, it is written `\"`.
#[derive(Clone, Copy)]
struct Quote {
    mark: u8,
    slashes: usize,
}

impl Quote {
    /// The quote at `at`, and where it ends.
    fn at(b: &[u8], at: usize) -> Option<(Quote, usize)> {
        let slashes = b[at..].iter().take_while(|b| **b == b'\\').count();
        let mark = *b.get(at + slashes)?;
        matches!(mark, b'"' | b'\'').then_some((Quote { mark, slashes }, at + slashes + 1))
    }

    /// The quote that ends just before `end`.
    fn before(b: &[u8], end: usize) -> Option<Quote> {
        let mark = *b[..end].last()?;
        let slashes = b[..end - 1].iter().rev().take_while(|b| **b == b'\\').count();
        matches!(mark, b'"' | b'\'').then_some(Quote { mark, slashes })
    }

    /// Where the quote that closes this one starts, from `from` on. One within what is quoted has more backslashes.
    fn closing(self, b: &[u8], from: usize) -> Option<usize> {
        let mut slashes = 0;
        for (i, c) in b.iter().enumerate().skip(from) {
            if *c == b'\\' {
                slashes += 1;
                continue;
            }
            if *c == self.mark && slashes % (2 * (self.slashes + 1)) == self.slashes {
                return Some(i - self.slashes);
            }
            slashes = 0;
        }
        None
    }
}

/// Where the value of the key that ends at `end` starts, whether the key was in quotes, and what is between them (":" or
/// "="). None when it is no key.
fn value_of(b: &[u8], end: usize) -> Option<(usize, bool, u8)> {
    let (at, quoted) = Quote::at(b, end).map_or((end, false), |(_, past)| (past, true));
    let at = past_blanks(b, at);
    let between = *b.get(at).filter(|b| matches!(b, b':' | b'='))?;
    // A path of Rust or C++: token::Kind.
    if between == b':' && b.get(at + 1) == Some(&b':') {
        return None;
    }
    // == and =>, too.
    let at = at + 1 + b[at + 1..].iter().take_while(|b| matches!(b, b'=' | b'>')).count();
    Some((past_blanks(b, at), quoted, between))
}

/// The end of the word at `at` that a value is, with its scheme (`Bearer x`).
fn value_end(text: &str, at: usize) -> usize {
    let of = |at: usize| {
        let rest = &text[at..];
        at + rest
            .find(|c: char| c.is_whitespace() || "&,;\"')".contains(c))
            .unwrap_or(rest.len())
    };
    let end = of(at);
    if is_scheme(&text[at..end]) {
        of(past_blanks(text.as_bytes(), end))
    } else {
        end
    }
}

fn is_scheme(word: &str) -> bool {
    word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic")
}

fn values(text: &str) -> Hiding<'_> {
    let b = text.as_bytes();
    let mut out = Hiding::of(text);
    let mut at = 0;
    while at < b.len() {
        if !is_word(b[at]) {
            at += 1;
            continue;
        }
        let from = at;
        at = word_end(b, from);
        let word = &text[from..at];
        if is_scheme(word) {
            let value = past_blanks(b, at);
            let end = value_end(text, value);
            if value > at && end > value {
                out.replace(value, end, HIDDEN);
                at = end;
            }
            continue;
        }
        let line = LINE_KEYS.iter().any(|k| ends_with(word, k));
        if !line && !WORD_KEYS.iter().any(|k| ends_with(word, k)) {
            continue;
        }
        let Some((value, key_quoted, between)) = value_of(b, at) else {
            continue;
        };
        let end = match Quote::at(b, value) {
            // `Cookie: "a"; b` goes on to the end of the line; `"cookie":"a"` and `cookie="a"` do not.
            Some((quote, inner)) if !line || key_quoted || between == b'=' => {
                let end = quote.closing(b, inner).unwrap_or(b.len());
                if end > inner {
                    out.replace(inner, end, HIDDEN);
                }
                at = end;
                continue;
            }
            _ if line => {
                let eol = text[value..].find(['\r', '\n']).map_or(b.len(), |n| value + n);
                // `'Cookie: a'`: to the quote that closes what the header is in.
                let quote = Quote::before(b, from).filter(|_| !key_quoted);
                quote.and_then(|q| q.closing(&b[..eol], value)).unwrap_or(eol)
            }
            _ => value_end(text, value),
        };
        if end > value {
            out.replace(value, end, HIDDEN);
        }
        at = end.max(at);
    }
    out
}

// ---- Shapes ----

fn shapes(text: &str) -> Hiding<'_> {
    let b = text.as_bytes();
    let mut out = Hiding::of(text);
    let mut at = 0;
    while at < b.len() {
        if !is_word(b[at]) {
            at += 1;
            continue;
        }
        let from = at;
        at = word_end(b, from);
        if let Some(end) = dotted(b, from, at) {
            at = end;
        } else {
            let word = &text[from..at];
            // A folder may have any name: within a path, only what begins as a key does is hidden.
            let slash = |b: Option<&u8>| matches!(b, Some(b'/' | b'\\'));
            let in_path = slash(from.checked_sub(1).and_then(|i| b.get(i))) || slash(b.get(at));
            if !begins_as_key(word) && (in_path || !looks_like_token(word)) {
                continue;
            }
        }
        out.replace(from, at, HIDDEN);
    }
    out
}

/// The end of a JWT (eyJ….eyJ….…) or of a token of Google (ya29.…) whose first word is from `from` to `end`.
fn dotted(b: &[u8], from: usize, end: usize) -> Option<usize> {
    let next = |end: usize| (b.get(end) == Some(&b'.')).then(|| word_end(b, end + 1));
    if b[from..end].starts_with(b"eyJ") {
        let second = next(end)?;
        return b[end + 1..second].starts_with(b"eyJ").then(|| next(second)).flatten();
    }
    if &b[from..end] != b"ya29" {
        return None;
    }
    let mut last = next(end).filter(|n| *n > end + 1)?;
    while let Some(n) = next(last).filter(|n| *n > last + 1) {
        last = n;
    }
    Some(last)
}

/// An API key, by how it begins.
fn begins_as_key(word: &str) -> bool {
    let b = word.as_bytes();
    let longer = |start: &str| word.len() > start.len() && word.starts_with(start);
    (word.len() >= 20 && word.starts_with("sk-"))
        || ["ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_"]
            .into_iter()
            .any(longer)
        || (b.len() > 5 && b.starts_with(b"xox") && b[3].is_ascii_alphanumeric() && b[4] == b'-')
        || (b.len() == 20 && b.starts_with(b"AKIA") && b.iter().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit()))
        || (b.len() == 39 && b.starts_with(b"AIza"))
}

/// Gasho's registration code (ABCD-EF23), its tokens (32 bytes in base64url, 43 characters) and what is like them. A
/// UUID and a commit have no capitals, and words have no digits.
fn looks_like_token(word: &str) -> bool {
    let b = word.as_bytes();
    let code = |b: &u8| b.is_ascii_uppercase() || (b'2'..=b'9').contains(b);
    if b.len() == 9 && b[4] == b'-' && b[..4].iter().all(code) && b[5..].iter().all(code) {
        return true;
    }
    let has = |is: fn(&u8) -> bool| b.iter().any(is);
    b.len() >= 32
        && has(u8::is_ascii_uppercase)
        && has(u8::is_ascii_lowercase)
        && (b.len() == 43 || has(u8::is_ascii_digit))
}
