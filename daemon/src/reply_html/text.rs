// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What is read of texts: the tickets in an agent's reply, the title of a page and whether it answers the theme, and the
// form in which a word that a page chose is shown (Gasho.Hub's docs/reply-html.md, "ページが決める文字").

/// The most UTF-16 units of a title, a place and a file's name, and of a text that tells why.
pub const NAME: usize = 300;
pub const WHY: usize = 1000;

/// The letters and digits of a ticket.
pub const TICKET: usize = 12;
/// The most cards of one text.
const CARDS: usize = 8;

pub fn is_ticket(s: &str) -> bool {
    s.len() == TICKET && s.bytes().all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
}

/// The line that an agent puts in its reply.
pub fn line_of(ticket: &str) -> String {
    format!("[html:{ticket}]")
}

/// The tickets that `own` takes and that stand in `text` alone on a line, outside fenced code: each once, in order.
pub fn tickets_in(text: &str, own: impl Fn(&str) -> bool) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    if !text.contains("[html:") {
        return found;
    }
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        let indent = line.len() - line.trim_start_matches(' ').len();
        let line = line.trim();
        let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'));
        let run = mark.map_or(0, |m| line.chars().take_while(|c| *c == m).count());
        if let Some((m, n)) = fence {
            if mark == Some(m) && run >= n && run == line.chars().count() && indent < 4 {
                fence = None;
            }
            continue;
        }
        if let Some(m) = mark.filter(|_| run >= 3 && indent < 4) {
            // A line of backticks with one among its words is no fence, but a code span.
            if m == '~' || !line[run..].contains('`') {
                fence = Some((m, run));
            }
            continue;
        }
        let ticket = line.strip_prefix("[html:").and_then(|l| l.strip_suffix(']'));
        if let Some(t) = ticket.filter(|t| is_ticket(t) && own(t))
            && !found.iter().any(|f| f == t)
        {
            found.push(t.to_string());
            if found.len() == CARDS {
                break;
            }
        }
    }
    found
}

/// `s` as it is shown on one line: no control characters, nothing that turns the direction of the text, and `most`
/// UTF-16 units at most.
pub fn one_line(s: &str, most: usize) -> String {
    let turns =
        |c: char| matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let breaks = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    let line = s
        .chars()
        .filter(|c| !turns(*c))
        .map(|c| if breaks(c) { ' ' } else { c });
    // Long enough to know that it is too long.
    let mut units = 0;
    let line: String = line
        .take_while(|c| {
            let goes_on = units <= most;
            units += c.len_utf16();
            goes_on
        })
        .collect();
    if line.encode_utf16().count() <= most {
        return line;
    }
    let mut units = 0;
    let cut = line.chars().take_while(|c| {
        units += c.len_utf16();
        units < most
    });
    cut.chain(['…']).collect()
}

/// The words of a page's <title>; None without any.
pub fn title_of(html: &str) -> Option<String> {
    let low = html.to_ascii_lowercase();
    let mut at = 0;
    let end = low.find("<body").unwrap_or(low.len());
    while let Some(open) = low[at..end].find('<').map(|i| i + at) {
        let rest = &low[open..];
        if rest.starts_with("<!--") {
            at = open + rest.find("-->")? + 3;
        } else if let Some(skip) = ["script", "style"].iter().find(|t| rest[1..].starts_with(*t)) {
            at = open + rest.find(&format!("</{skip}"))? + 2;
        } else if rest.starts_with("<title") && rest[6..].starts_with(|c: char| c == '>' || c.is_whitespace()) {
            let from = open + rest.find('>')? + 1;
            let to = from + low[from..].find("</title")?;
            let words = plain(&html[from..to]);
            let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
            return Some(words).filter(|w| !w.is_empty());
        } else {
            at = open + 1;
        }
        if at > end {
            break;
        }
    }
    None
}

/// `s` with the characters that its references name.
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest.bytes().take(12).position(|b| b == b';');
        let named = end.and_then(|e| {
            let name = &rest[1..e];
            let number = name.strip_prefix('#').and_then(|n| match n.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => n.parse().ok(),
            });
            let c = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                "hellip" => Some('…'),
                "ndash" => Some('–'),
                "mdash" => Some('—'),
                "middot" => Some('·'),
                "copy" => Some('©'),
                _ => number.and_then(char::from_u32),
            };
            Some((c?, e + 1))
        });
        let (c, used) = named.unwrap_or(('&', 1));
        out.push(c);
        rest = &rest[used..];
    }
    out + rest
}

/// Whether the colours follow what the browser says the person prefers.
pub fn asks_media(source: &str) -> bool {
    let both = ["light dark", "dark light"].iter().any(|b| source.contains(b));
    source.contains("prefers-color-scheme")
        || source.contains("light-dark(")
        || (source.contains("color-scheme") && both)
}

/// Whether the page reads the theme from its address (`#theme=dark`), as the views of a yaml-to-html bundle do.
pub fn asks_address(source: &str) -> bool {
    source.contains("theme=") && (source.contains("location.hash") || source.contains("hashchange"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cards(text: &str) -> Vec<String> {
        tickets_in(text, |t| t != "zzzzzzzzzzzz")
    }

    #[test]
    fn a_ticket_is_a_line_of_its_own_outside_fenced_code() {
        let t = "k3v9x0q27mwd";
        assert_eq!(cards(&format!("図です。\n\n  {}  \n\n終わり", line_of(t))), [t]);
        for not in [
            "見て [html:k3v9x0q27mwd]",
            "- [html:k3v9x0q27mwd]",
            "> [html:k3v9x0q27mwd]",
            "[html:K3V9X0Q27MWD]",
            "[html:k3v9x0q27mw]",
            "[html:zzzzzzzzzzzz]",
            "```\n[html:k3v9x0q27mwd]\n```",
            "~~~~ html\n```\n[html:k3v9x0q27mwd]\n~~~\n[html:k3v9x0q27mwd]\n~~~~",
            "```\n[html:k3v9x0q27mwd]",
        ] {
            assert_eq!(cards(not), Vec::<String>::new(), "{not}");
        }
        assert_eq!(cards("```a``` b\n[html:k3v9x0q27mwd]"), [t]);
        assert_eq!(cards("```\nx\n```\n[html:k3v9x0q27mwd]\n[html:k3v9x0q27mwd]"), [t]);
        let many: Vec<String> = (0..12).map(|n| format!("aaaaaaaaaa{n:02}")).collect();
        let text: String = many.iter().map(|t| line_of(t) + "\n").collect();
        assert_eq!(cards(&text), many[..8]);
    }

    #[test]
    fn a_word_of_a_page_is_shown_on_one_line_as_it_reads() {
        assert_eq!(one_line("a\nb\u{7}c\u{2028}d", 300), "a b c d");
        assert_eq!(one_line("a\u{202e}gpj.exe\u{2069}", 300), "agpj.exe");
        assert_eq!(one_line("abcdef", 6), "abcdef");
        assert_eq!(one_line("abcdefg", 6), "abcde…");
        // No half of a pair of surrogates.
        assert_eq!(one_line("a😀😀😀", 4), "a😀…");
    }

    #[test]
    fn the_title_is_the_one_of_the_head() {
        for (html, title) in [
            (
                "<!doctype html><TITLE lang=ja> ローン\n の&nbsp;比較 &amp; &#x1F4B0;</TITLE>",
                Some("ローン の 比較 & 💰"),
            ),
            (
                "<!-- <title>違う</title> --><script>'<title>x</title>'</script><title>これ</title>",
                Some("これ"),
            ),
            ("<head></head><body><svg><title>絵</title></svg>", None),
            ("<title> </title>", None),
            ("<titles>x</titles>", None),
            ("<title>途中", None),
            ("a & b &unknown; <title>R&D &x; &#0;</title>", Some("R&D &x; \0")),
        ] {
            assert_eq!(title_of(html).as_deref(), title, "{html}");
        }
    }

    #[test]
    fn a_page_answers_the_theme_by_its_colours_or_by_its_address() {
        assert!(asks_media("@media (prefers-color-scheme: dark) {}"));
        assert!(asks_media(r#"<meta name="color-scheme" content="light dark">"#));
        assert!(!asks_media(":root { color-scheme: light }"));
        assert!(asks_address(
            "var m = (window.location.hash || '').match(/theme=(dark|light)/);"
        ));
        assert!(!asks_address("location.hash = '#step2'"));
    }
}
