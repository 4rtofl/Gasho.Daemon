// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The keys an agent names ("Enter", "ctrl+a", "shift+Tab"), as input.rs takes them.
use gasho_protocol::{BrowserInput, BrowserInputAction as Action, BrowserModifier as Modifier};

#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    key: String,
    code: String,
    /// What it types.
    text: Option<String>,
    modifiers: Vec<Modifier>,
}

/// The names a key goes by, in small letters, with its KeyboardEvent.key.
const NAMED: &[(&[&str], &str)] = &[
    (&["enter", "return"], "Enter"),
    (&["tab"], "Tab"),
    (&["escape", "esc"], "Escape"),
    (&["backspace"], "Backspace"),
    (&["delete", "del"], "Delete"),
    (&["insert"], "Insert"),
    (&["arrowleft", "left"], "ArrowLeft"),
    (&["arrowright", "right"], "ArrowRight"),
    (&["arrowup", "up"], "ArrowUp"),
    (&["arrowdown", "down"], "ArrowDown"),
    (&["home"], "Home"),
    (&["end"], "End"),
    (&["pageup"], "PageUp"),
    (&["pagedown"], "PageDown"),
];

/// The keys of a US keyboard that are neither letters nor digits: what each types without Shift and with it.
const SIGNS: &[(&str, &str)] = &[
    ("Minus", "-_"),
    ("Equal", "=+"),
    ("BracketLeft", "[{"),
    ("BracketRight", "]}"),
    ("Backslash", "\\|"),
    ("Semicolon", ";:"),
    ("Quote", "'\""),
    ("Backquote", "`~"),
    ("Comma", ",<"),
    ("Period", ".>"),
    ("Slash", "/?"),
    ("Space", " "),
];

fn modifier(name: &str) -> Option<Modifier> {
    Some(match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Modifier::Ctrl,
        "shift" => Modifier::Shift,
        "alt" | "option" => Modifier::Alt,
        "meta" | "cmd" | "command" | "super" | "win" => Modifier::Meta,
        _ => return None,
    })
}

/// The KeyboardEvent.key and KeyboardEvent.code of a key's name.
fn key_of(name: &str) -> Option<(String, String)> {
    let small = name.to_ascii_lowercase();
    if small == "space" {
        return Some((" ".into(), "Space".into()));
    }
    if let Some((_, key)) = NAMED.iter().find(|(names, _)| names.contains(&small.as_str())) {
        return Some((key.to_string(), key.to_string()));
    }
    if let Some(n) = small.strip_prefix('f').and_then(|n| n.parse::<u8>().ok())
        && (1..=12).contains(&n)
    {
        return Some((format!("F{n}"), format!("F{n}")));
    }
    let mut letters = name.chars();
    let (Some(c), None) = (letters.next(), letters.next()) else {
        return None;
    };
    let code = match c {
        c if c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
        c if c.is_ascii_digit() => format!("Digit{c}"),
        c => {
            let sign = SIGNS.iter().find(|(_, typed)| typed.contains(c));
            sign.map(|(code, _)| code.to_string()).unwrap_or_default()
        }
    };
    Some((c.to_string(), code))
}

impl Stroke {
    pub fn new(key: &str) -> Stroke {
        Stroke {
            key: key.into(),
            code: key.into(),
            text: None,
            modifiers: Vec::new(),
        }
    }

    /// Reads what the agent wrote: the keys held, then the key, between "+".
    pub fn read(keys: &str) -> Result<Stroke, String> {
        let wrong = || format!("このキーは分かりません：{}", crate::util::clip(keys, 40));
        // The key "+" itself.
        let (held, name) = match keys.strip_suffix("++") {
            Some(held) => (Some(held), "+"),
            None if keys == "+" => (None, "+"),
            None => match keys.trim().rsplit_once('+') {
                Some((held, name)) => (Some(held), name.trim()),
                // A space alone is a key.
                None if keys == " " => (None, keys),
                None => (None, keys.trim()),
            },
        };
        let mut modifiers = Vec::new();
        for m in held.into_iter().flat_map(|h| h.split('+')) {
            modifiers.push(modifier(m.trim()).ok_or_else(wrong)?);
        }
        let (key, code) = key_of(name).ok_or_else(wrong)?;
        let shift = modifiers.contains(&Modifier::Shift);
        let key = if shift && key.len() == 1 {
            key.to_ascii_uppercase()
        } else {
            key
        };
        let shortcut = modifiers.iter().any(|m| *m != Modifier::Shift);
        let text = (key.chars().count() == 1 && !shortcut).then(|| key.clone());
        Ok(Stroke {
            key,
            code,
            text,
            modifiers,
        })
    }

    /// Its name for a record; None when it types something, which no record has.
    pub fn name(&self) -> Option<String> {
        if self.text.is_some() {
            return None;
        }
        let held = self.modifiers.iter().filter_map(|m| match m {
            Modifier::Ctrl => Some("ctrl"),
            Modifier::Shift => Some("shift"),
            Modifier::Alt => Some("alt"),
            Modifier::Meta => Some("meta"),
            Modifier::Unrecognized => None,
        });
        Some(held.chain([self.key.as_str()]).collect::<Vec<_>>().join("+"))
    }

    pub fn inputs(&self) -> [BrowserInput; 2] {
        let key = |action, text| BrowserInput::Key {
            action,
            code: self.code.clone(),
            key: self.key.clone(),
            modifiers: Some(self.modifiers.clone()).filter(|m| !m.is_empty()),
            repeat: None,
            text,
        };
        [key(Action::Down, self.text.clone()), key(Action::Up, None)]
    }
}

#[cfg(test)]
mod tests;
