// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// daemon.env next to the registration: the daemon's own settings (GASHO_HOOK_SECRET and the like), NAME=value per
// line, read as Node.js's process.loadEnvFile reads it (cli.ts). A value set in the shell wins.

/// The variables in the text of an env file, in their order. As Node.js's parser: `export ` before a name is left out,
/// `#` starts a comment outside quotes, a value in quotes ("…", '…' or `…`) may go over several lines, and `\n` in
/// double quotes is a new line.
pub fn parse(text: &str) -> Vec<(String, String)> {
    let s = text.replace("\r\n", "\n");
    let mut out: Vec<(String, String)> = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let line_end = s[i..].find('\n').map_or(s.len(), |n| i + n);
        let line = &s[i..line_end];
        let mut next = line_end + 1;
        let trimmed = line.trim_start();
        let pair = if trimmed.is_empty() || trimmed.starts_with('#') {
            None
        } else {
            line.split_once('=')
        };
        if let Some((key, _)) = pair {
            let key = key.trim();
            let key = key.strip_prefix("export ").map(str::trim).unwrap_or(key).to_string();
            // Where the value starts in `s`.
            let eq = i + line.find('=').unwrap_or(0) + 1;
            let start = eq + (s[eq..line_end].len() - s[eq..line_end].trim_start().len());
            let first = s[start..line_end]
                .chars()
                .next()
                .filter(|c| matches!(c, '"' | '\'' | '`'));
            let quoted = first.and_then(|q| s[start + 1..].find(q).map(|n| (q, start + 1 + n)));
            let value = match quoted {
                // The value goes on to the closing quote, also over several lines.
                Some((q, end)) => {
                    next = s[end..].find('\n').map_or(s.len(), |n| end + n + 1);
                    let v = &s[start + 1..end];
                    if q == '"' {
                        v.replace("\\n", "\n")
                    } else {
                        v.to_string()
                    }
                }
                None => s[start..line_end].split('#').next().unwrap_or("").trim().to_string(),
            };
            if !key.is_empty() {
                if let Some(e) = out.iter_mut().find(|(k, _)| *k == key) {
                    e.1 = value;
                } else {
                    out.push((key, value));
                }
            }
        }
        i = next;
    }
    out
}

/// Loads the env file into this process's environment, without changing a variable that is already set. A file that
/// is not there is no error.
pub fn load(file: &std::path::Path) -> std::io::Result<()> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for (k, v) in parse(&text) {
        if std::env::var_os(&k).is_none() {
            // SAFETY: called at the start of main, before any other thread runs.
            unsafe { std::env::set_var(k, v) };
        }
    }
    Ok(())
}

/// The value the env file gives `name`, if it is there and gives one.
pub fn value_in(file: &std::path::Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(file).ok()?;
    parse(&text).into_iter().find(|(k, _)| k == name).map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn p(s: &str) -> Vec<(String, String)> {
        parse(s)
    }

    #[test]
    fn reads_as_node() {
        let pairs = |v: &[(&str, &str)]| {
            v.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            p("A=1\nB = two words \n# c\n\nexport C=3"),
            pairs(&[("A", "1"), ("B", "two words"), ("C", "3")])
        );
        assert_eq!(p("A=x # comment"), pairs(&[("A", "x")]));
        assert_eq!(p("A=\"a # b\\nc\""), pairs(&[("A", "a # b\nc")]));
        assert_eq!(p("A='x\\ny'"), pairs(&[("A", "x\\ny")]));
        assert_eq!(p("A=\"one\ntwo\"\nB=2"), pairs(&[("A", "one\ntwo"), ("B", "2")]));
        assert_eq!(p("A=1\nA=2"), pairs(&[("A", "2")]));
        assert_eq!(p("NOEQUALS\n=x"), pairs(&[]));
    }
}
