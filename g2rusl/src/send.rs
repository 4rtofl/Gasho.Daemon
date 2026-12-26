// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a card may not send, whatever its text or the person's values make of it: a card is an agent's, and is to reach
//! no file, network or command.

/// What does more with a text than read its words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Runs {
    /// "!…": gasho-daemon runs it in the shell.
    Shell,
    /// "/name …": a command of the agent's.
    Command,
    /// "@name": the agent reads the file, or what else is named so.
    File,
}

impl Runs {
    /// Why it is not sent.
    fn refusal(self) -> &'static str {
        match self {
            Runs::Shell => "「!」で始まる文は、シェルのコマンドとして実行されるので、カードからは送れません。",
            Runs::Command => "「/」で始まる文は、エージェントのコマンドとして実行されるので、カードからは送れません。",
            Runs::File => "「@」で始まる名前のファイルなどを、エージェントが読み込むので、カードからは送れません。",
        }
    }

    /// Of a text that sends it (D21): the message and the hint.
    pub fn problem(self) -> (&'static str, &'static str) {
        match self {
            Runs::Shell => (
                "送る文が「!」で始まるので、シェルのコマンドとして実行されます。",
                "カードからコマンドは流せません。頼むことを、言葉で書き始めます",
            ),
            Runs::Command => (
                "送る文が「/」と名前で始まるので、エージェントのコマンドとして実行されます。",
                "/compact や /model は、カードからは送れません。してほしいことを、「/」の前に言葉を置いて書きます",
            ),
            Runs::File => (
                "送る文に「@」で始まる名前があるので、エージェントがそのファイルなどを読み込みます。",
                "「@」を付けずに、名前だけを書きます（@src/main.rs は src/main.rs）",
            ),
        }
    }
}

/// Whether `c` parts words: a space of Rust's or of JavaScript's, which gasho-daemon trims by.
fn space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// Whether nothing is seen of `c`. Some of these are dropped on the way to the agent (U+FEFF by gasho-daemon, ESC by its
/// paste), so that what is after them starts the text: the spaces, the controls, and what Unicode has fonts ignore
/// (Default_Ignorable_Code_Point).
fn unseen(c: char) -> bool {
    space(c)
        || c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{34f}'
                | '\u{61c}'
                | '\u{115f}'..='\u{1160}'
                | '\u{17b4}'..='\u{17b5}'
                | '\u{180b}'..='\u{180f}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{ffa0}'
                | '\u{fff0}'..='\u{fffb}'
                | '\u{1bca0}'..='\u{1bca3}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

/// What the start of a text is, as far as it is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Opening {
    /// Nothing is seen yet.
    Blank,
    /// "/" alone.
    Slash,
    /// "/" and a name, which may go on.
    Named,
    Runs(Runs),
    /// Words: nothing after them runs.
    Words,
}

impl Opening {
    /// Whether what comes after may still tell.
    pub fn is_open(self) -> bool {
        matches!(self, Opening::Blank | Opening::Slash | Opening::Named)
    }

    /// Reads on.
    pub fn read(mut self, text: &str) -> Opening {
        for c in text.chars() {
            self = match self {
                Opening::Blank if unseen(c) => Opening::Blank,
                Opening::Blank if c == '!' => Opening::Runs(Runs::Shell),
                Opening::Blank if c == '/' => Opening::Slash,
                // A space ends the name; what is not seen may be dropped from it.
                Opening::Named if space(c) => Opening::Runs(Runs::Command),
                Opening::Slash | Opening::Named if unseen(c) && !space(c) => self,
                Opening::Slash | Opening::Named if c.is_alphanumeric() || matches!(c, '_' | ':' | '.' | '-') => {
                    Opening::Named
                }
                Opening::Blank | Opening::Slash | Opening::Named => Opening::Words,
                Opening::Runs(_) | Opening::Words => return self,
            };
        }
        self
    }

    /// What runs a text that ends here.
    pub fn end(self) -> Option<Runs> {
        match self {
            Opening::Runs(runs) => Some(runs),
            Opening::Named => Some(Runs::Command),
            Opening::Blank | Opening::Slash | Opening::Words => None,
        }
    }
}

/// What runs `text`, if anything does.
pub(crate) fn runs(text: &str) -> Option<Runs> {
    Opening::Blank
        .read(text)
        .end()
        .or(names_file(text).then_some(Runs::File))
}

/// Whether an "@" in `text` names something to read, as Claude Code finds it: one that starts a word, and one before a
/// quote wherever it is. What is not seen may be dropped on the way, so it hides neither.
fn names_file(text: &str) -> bool {
    let mut starts = true;
    let mut rest = text.chars();
    while let Some(c) = rest.next() {
        if c == '@' {
            let named = starts && rest.clone().next().is_some_and(|c| !space(c));
            let quoted = rest.clone().find(|c| space(*c) || !unseen(*c)) == Some('"');
            if named || quoted {
                return true;
            }
        }
        starts = unseen(c);
    }
    false
}

/// `text` as a Send has it: from the first character that is seen. The end only loses its spaces: what is not seen
/// there may be a part of a letter, as of an emoji.
pub(crate) fn trimmed(text: &str) -> &str {
    text.trim_start_matches(unseen).trim_end_matches(space)
}

/// Why `text` is not to be sent from a card, or None. gasho-daemon runs an input that starts with "!" in the shell, and
/// an agent runs one that starts with "/" and a name as its command; a path ("/home/a/b") is neither. It also reads the
/// file an "@" names anywhere in it. `check` finds what it can (D21), but what is sent may be made of what the person
/// writes, so an app asks this right before it sends.
pub fn refused_send(text: &str) -> Option<&'static str> {
    runs(text).map(Runs::refusal)
}
