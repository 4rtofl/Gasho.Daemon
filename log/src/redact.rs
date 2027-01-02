// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Hides secrets in a line of the log:
//
// - What was told to be secret (add_secret), as it is and as a URL has it.
// - URLs (http, https, ws, wss): the user and the password, and everything from "?" or "#" on.
// - Values by their keys: `token: x`, `"password":"x"`, `Cookie: x`, and what follows Bearer and Basic.
// - Words by their shape: the API keys' beginnings, a JWT, Gasho's registration code and its tokens.
//
// Each of them, and each key, is looked for in the text as it is, and what they find is hidden at once, parts that overlap
// as one: so none keeps another from finding its own, as a secret that is also the name of a key would.
//
// gasho-hub (Go) and Gasho.iOS (Swift) hide the same: testdata/redact.json holds the examples all of them go by, and
// what is not in it is the same as here only as far as they were written to be. So each is a plain walk over the text,
// without regular expressions, that takes longer only as the text is longer: a line is hidden before it is cut. Secrets
// that were told and start alike are the exception: each place that starts as they do is compared with every one of them.
//
// It cannot tell a conversation, a command's output or what was typed from anything else: who logs must not pass them.
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

/// What a secret is replaced with.
const HIDDEN: &str = "…";
/// What the query and the fragment of a URL are replaced with.
const QUERY: &str = "?…";
/// How often a text is gone over at most. Once is enough but where what was hidden has made a word of its rest.
const PASSES: usize = 8;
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
///
/// In a child that was forked and has not run another program yet, `redact` may wait for a lock that no one has there:
/// `Log` does not get to it then, and neither may what calls it itself.
#[derive(Clone, Default)]
pub struct Redactor {
    /// Replaced when one is told, so that who reads it has the lock only to get at it.
    secrets: Arc<RwLock<Arc<Secrets>>>,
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
        let all = Arc::make_mut(&mut all);
        all.add(value);
        all.add(&percent_encoded(value));
    }

    /// Another number once it is told a secret that it did not know: what it hid secrets in before may have that one still.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn generation(&self) -> u64 {
        self.secrets.read().unwrap_or_else(PoisonError::into_inner).generation
    }

    /// `text` without its secrets. Hiding them again changes nothing.
    pub fn redact<'a>(&self, text: &'a str) -> Cow<'a, str> {
        let secrets = self.secrets.read().unwrap_or_else(PoisonError::into_inner).clone();
        hide(text, &secrets)
    }

    /// `redact` for a panic, which waits for nothing: None while a secret is being added, by the thread that panicked
    /// maybe.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn redact_at_once(&self, text: &str) -> Option<String> {
        use std::sync::TryLockError;
        let secrets = match self.secrets.try_read() {
            Ok(all) => all.clone(),
            Err(TryLockError::Poisoned(p)) => p.into_inner().clone(),
            Err(TryLockError::WouldBlock) => return None,
        };
        Some(hide(text, &secrets).into_owned())
    }

    /// Keeps the secrets from being read, as while one is added.
    #[cfg(all(test, not(target_family = "wasm")))]
    pub(crate) fn hold(&self) -> impl Sized + '_ {
        self.secrets.write().unwrap()
    }
}

/// What was told to be secret.
#[derive(Clone, Default)]
struct Secrets {
    /// By their first bytes, in lower case: a secret has as many at least. At each place of a text, those that start as it
    /// does are compared with it one after another, and no others: of many that start alike, as `told-secret-1` and so on,
    /// every one.
    by_start: HashMap<[u8; SHORTEST], Vec<String>>,
    /// Which bytes one of them starts with, a bit each.
    first: [u64; 4],
    /// Goes up with each that is added, and not when one is told again.
    generation: u64,
}

impl Secrets {
    fn add(&mut self, value: &str) {
        let Some(start) = value.as_bytes().first_chunk::<SHORTEST>() else {
            return;
        };
        self.first[usize::from(start[0] / 64)] |= 1 << (start[0] % 64);
        let all = self.by_start.entry(start.map(|b| b.to_ascii_lowercase())).or_default();
        if !all.iter().any(|s| s == value) {
            all.push(value.into());
            self.generation += 1;
        }
    }

    fn find(&self, text: &str, parts: &mut Vec<Part>) {
        let b = text.as_bytes();
        for (from, first) in b.iter().enumerate() {
            if (self.first[usize::from(first / 64)] >> (first % 64)) & 1 == 0 {
                continue;
            }
            let Some(start) = b[from..].first_chunk::<SHORTEST>() else {
                return;
            };
            let Some(all) = self.by_start.get(&start.map(|b| b.to_ascii_lowercase())) else {
                continue;
            };
            let found = all.iter().filter(|s| starts_with(&b[from..], s.as_bytes()));
            if let Some(longest) = found.map(String::len).max() {
                parts.push(Part {
                    from,
                    to: from + longest,
                    with: HIDDEN,
                });
            }
        }
    }
}

/// Whether `text` starts with `secret`, the two digits after a "%" in any case: a URL may have them in either.
fn starts_with(text: &[u8], secret: &[u8]) -> bool {
    let mut digits = 0;
    text.len() >= secret.len()
        && secret.iter().zip(text).all(|(s, t)| {
            if digits > 0 {
                digits -= 1;
                return s.eq_ignore_ascii_case(t);
            }
            if *s == b'%' {
                digits = 2;
            }
            s == t
        })
}

/// As a URL has it.
fn percent_encoded(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b.into());
        } else {
            let digits = [b >> 4, b & 15].map(|d| char::from(HEX[usize::from(d)]));
            out.push('%');
            out.extend(digits);
        }
    }
    out
}

fn hide<'a>(text: &'a str, secrets: &Secrets) -> Cow<'a, str> {
    let mut out = Cow::Borrowed(text);
    for _ in 0..PASSES {
        match hide_once(&out, secrets) {
            Some(hidden) => out = Cow::Owned(hidden),
            None => break,
        }
    }
    out
}

/// A part of a text that is to be hidden, and what is put in its place.
#[derive(Clone, Copy)]
struct Part {
    from: usize,
    to: usize,
    with: &'static str,
}

/// The text with its secrets hidden; None when that changes nothing.
fn hide_once(text: &str, secrets: &Secrets) -> Option<String> {
    let mut parts = Vec::new();
    urls(text, &mut parts);
    // Before the others are among them.
    let queries: Vec<Part> = parts.iter().filter(|p| p.with == QUERY).copied().collect();
    secrets.find(text, &mut parts);
    schemes(text, &mut parts);
    keys(text, &queries, &mut parts);
    shapes(text, &mut parts);
    if parts.is_empty() {
        return None;
    }
    // Of those that start at the same place, the one found first says what is put there.
    parts.sort_by_key(|p| p.from);
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut parts = parts.into_iter().peekable();
    while let Some(Part { from, mut to, with }) = parts.next() {
        while let Some(next) = parts.next_if(|next| next.from < to) {
            to = to.max(next.to);
        }
        out.push_str(&text[copied..from]);
        out.push_str(with);
        copied = to;
    }
    out.push_str(&text[copied..]);
    (out != text).then_some(out)
}

// ---- URLs ----

/// What no URL goes on past. Brackets and single quotes may be of a URL, and may close around one: they are taken for its
/// own, and hidden with its query, rather than that some of it is left.
fn ends_url(c: char) -> bool {
    c.is_whitespace() || c.is_control() || "\"<>`".contains(c)
}

/// The first URL from `from` on: where its scheme starts, and where what follows its "://" does.
fn next_url(text: &str, from: usize) -> Option<(usize, usize)> {
    let mut at = from;
    loop {
        let colon = at + text[at..].find("://")?;
        at = colon + 3;
        let scheme = SCHEMES.iter().filter(|s| ends_with(&text[from..colon], s));
        if let Some(longest) = scheme.map(|s| s.len()).max() {
            return Some((colon - longest, at));
        }
    }
}

/// Hides the user of each URL, and its query with all that follows it up to what ends a URL: other URLs too, which may be
/// of the query. Without a query, a URL ends where the next one starts.
fn urls(text: &str, parts: &mut Vec<Part>) {
    let mut url = next_url(text, 0);
    // What ends the URL.
    let mut stop = 0;
    while let Some((_, at)) = url {
        if stop < at {
            stop = at + text[at..].find(ends_url).unwrap_or(text.len() - at);
        }
        url = next_url(text, at);
        let end = url.map_or(stop, |(next, _)| next.min(stop));
        let query = text[at..end].find(['?', '#']).map_or(end, |n| at + n);
        if let Some(user) = user_end(&text[at..query]) {
            parts.push(Part {
                from: at,
                to: at + user,
                with: HIDDEN,
            });
        }
        if query < end {
            parts.push(Part {
                from: query,
                to: stop,
                with: QUERY,
            });
            url = next_url(text, stop);
        }
    }
}

/// Where the user and the password of a URL end, of what it is from after its "://" to its query. None, when it has none
/// that can be told.
fn user_end(url: &str) -> Option<usize> {
    let host = url.split('/').next().unwrap_or_default();
    if let Some(at) = host.rfind('@') {
        return Some(at);
    }
    let (_, port) = host.split_once(':')?;
    // What comes right after a port may be the line's: "not handed over to http://host:7740: why".
    let after = port.trim_start_matches(|c: char| c.is_ascii_digit());
    if after.len() < port.len() && after.chars().all(|c| ":,.;)]}'".contains(c)) {
        return None;
    }
    // After the ":" is no port, but a password with a "/" or a "?" that should have been encoded. With a "?", the "@" is
    // after it, and nothing tells what the host is; but an address of IPv6 has such a ":" itself.
    url.rfind('@')
        .or_else(|| (!host.starts_with('[')).then_some(host.len()))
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

/// Past the blanks at `at`, and past line breaks, if `lines` says so.
fn past_blanks(b: &[u8], at: usize, lines: bool) -> usize {
    let blank = |b: &&u8| matches!(b, b' ' | b'\t') || (lines && matches!(b, b'\r' | b'\n'));
    at + b[at..].iter().take_while(blank).count()
}

/// A quote, with the backslashes before it: within a string within a string, it is written `\"`.
#[derive(Clone, Copy, PartialEq)]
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

    /// Where the quote that closes this one starts, from `from` on. One within what is quoted has more backslashes. Err,
    /// when there is none: where the text ends, or the line, if it may not go on past that.
    fn closing(self, b: &[u8], from: usize, in_line: bool) -> Result<usize, usize> {
        let mut slashes = 0;
        for (i, c) in b.iter().enumerate().skip(from) {
            if *c == b'\\' {
                slashes += 1;
                continue;
            }
            if in_line && matches!(c, b'\r' | b'\n') {
                return Err(i);
            }
            if *c == self.mark && slashes % (2 * (self.slashes + 1)) == self.slashes {
                return Ok(i - self.slashes);
            }
            slashes = 0;
        }
        Err(b.len())
    }
}

/// Where the value of the key that ends at `end` starts, whether the key was in quotes, and what is between them (":" or
/// "="). None when it is no key. JSON may have a line break on either side of its ":".
fn value_of(b: &[u8], end: usize) -> Option<(usize, bool, u8)> {
    let (at, quoted) = Quote::at(b, end).map_or((end, false), |(_, past)| (past, true));
    let at = past_blanks(b, at, quoted);
    let between = *b.get(at).filter(|b| matches!(b, b':' | b'='))?;
    // A path of Rust or C++: token::Kind.
    if between == b':' && b.get(at + 1) == Some(&b':') {
        return None;
    }
    // == and =>, too.
    let at = at + 1 + b[at + 1..].iter().take_while(|b| matches!(b, b'=' | b'>')).count();
    Some((past_blanks(b, at, quoted), quoted, between))
}

/// Finds where what starts at a place ends. For each place up to there it is the same, and not looked for again: so many
/// keys within one value take no longer than one.
struct Ends {
    is_end: fn(char) -> bool,
    /// A place, and where what starts there ends.
    found: Option<(usize, usize)>,
}

impl Ends {
    /// Of a value that is not in quotes.
    fn of_word() -> Ends {
        Ends::by(|c| c.is_whitespace() || "&,;\"')".contains(c))
    }

    fn of_line() -> Ends {
        Ends::by(|c| matches!(c, '\r' | '\n'))
    }

    fn by(is_end: fn(char) -> bool) -> Ends {
        Ends { is_end, found: None }
    }

    fn after(&mut self, text: &str, at: usize) -> usize {
        if let Some((from, end)) = self.found
            && (from..=end).contains(&at)
        {
            return end;
        }
        let rest = &text[at..];
        let end = at + rest.find(self.is_end).unwrap_or(rest.len());
        self.found = Some((at, end));
        end
    }
}

/// The end of the word at `at` that a value is, with its scheme (`Bearer x`, `Bearer "x"`). `around`: the quote that what
/// it is in starts with, which is not one of the value's.
fn value_end(text: &str, at: usize, around: Option<Quote>, ends: &mut Ends) -> usize {
    let b = text.as_bytes();
    let end = ends.after(text, at);
    if !is_scheme(&text[at..end]) {
        return end;
    }
    let value = past_blanks(b, end, false);
    match quoted_value(b, end, value, around) {
        Some((quote, inner)) => quote
            .closing(b, inner, false)
            .map_or_else(|end| end, |close| close + quote.slashes + 1),
        None => ends.after(text, value),
    }
}

/// The quote that the value at `value` of a scheme that ends at `end` is in, and where what it quotes starts.
fn quoted_value(b: &[u8], end: usize, value: usize, around: Option<Quote>) -> Option<(Quote, usize)> {
    Quote::at(b, value).filter(|(quote, _)| value > end && Some(*quote) != around)
}

fn is_scheme(word: &str) -> bool {
    word.eq_ignore_ascii_case("bearer") || word.eq_ignore_ascii_case("basic")
}

/// Where each word of a text starts and ends.
fn words(b: &[u8]) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let from = at + b[at..].iter().position(|b| is_word(*b))?;
        at = word_end(b, from);
        Some((from, at))
    })
}

/// Hides what follows Bearer and Basic.
fn schemes(text: &str, parts: &mut Vec<Part>) {
    let b = text.as_bytes();
    let mut ends = Ends::of_word();
    for (from, end) in words(b) {
        if !is_scheme(&text[from..end]) {
            continue;
        }
        let value = past_blanks(b, end, false);
        if value == end {
            continue;
        }
        let around = Quote::before(b, from);
        let (value, end) = match quoted_value(b, end, value, around) {
            Some((quote, inner)) => (inner, quote.closing(b, inner, false).unwrap_or_else(|end| end)),
            None => (value, value_end(text, value, around, &mut ends)),
        };
        hide_value(value, end, parts);
    }
}

/// Hides the values of the keys, each by itself: what is of one value may be the name of another key, whose value follows.
fn keys(text: &str, queries: &[Part], parts: &mut Vec<Part>) {
    let b = text.as_bytes();
    let (mut ends, mut lines) = (Ends::of_word(), Ends::of_line());
    let mut queries = queries.iter().peekable();
    for (from, end) in words(b) {
        let word = &text[from..end];
        let of_line = LINE_KEYS.iter().any(|k| ends_with(word, k));
        if !of_line && !WORD_KEYS.iter().any(|k| ends_with(word, k)) {
            continue;
        }
        let Some((value, key_quoted, between)) = value_of(b, end) else {
            continue;
        };
        // Within the query of a URL, `cookie=x` has the line go on after it.
        while queries.next_if(|q| q.to <= from).is_some() {}
        let of_line = of_line && queries.peek().is_none_or(|q| from < q.from);
        let around = Quote::before(b, from).filter(|_| !key_quoted);
        let (value, end) = match Quote::at(b, value) {
            // `Cookie: "a"; b` goes on to the end of the line; `"cookie":"a"` and `cookie="a"` do not.
            Some((quote, inner)) if !of_line || key_quoted || between == b'=' => {
                (inner, quote.closing(b, inner, false).unwrap_or_else(|end| end))
            }
            _ if of_line => match around {
                // `'Cookie: a'`: to the quote that closes what the header is in.
                Some(quote) => (value, quote.closing(b, value, true).unwrap_or_else(|end| end)),
                None => (value, lines.after(text, value)),
            },
            _ => (value, value_end(text, value, around, &mut ends)),
        };
        hide_value(value, end, parts);
    }
}

fn hide_value(from: usize, to: usize, parts: &mut Vec<Part>) {
    if to > from {
        parts.push(Part { from, to, with: HIDDEN });
    }
}

// ---- Shapes ----

fn shapes(text: &str, parts: &mut Vec<Part>) {
    let b = text.as_bytes();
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
        parts.push(Part {
            from,
            to: at,
            with: HIDDEN,
        });
    }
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
