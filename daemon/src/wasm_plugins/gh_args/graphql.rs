// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The operations a GraphQL document holds, read as the grammar says (the October 2021 edition): enough of it to know
//! where each definition starts and ends, whatever its comments and strings say. A document this cannot read is refused:
//! GitHub might read it as something else.

/// What an operation does to what it is asked of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operation {
    Query,
    Mutation,
    Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token<'a> {
    /// `{ } ( ) [ ] : = ! | & $ @`
    Mark(u8),
    /// `...`
    Spread,
    Name(&'a str),
    /// A string or a number: only where values are.
    Value,
}

/// The operations of `document`, in their order; why it cannot be read otherwise. All of them count, whichever
/// `operationName` asks for. There is at least one.
pub fn operations(document: &str) -> Result<Vec<Operation>, &'static str> {
    let tokens = tokens(document)?;
    let mut r = Reader { tokens: &tokens };
    let mut out = Vec::new();
    while let Some(t) = r.peek() {
        match t {
            // `{ … }` alone is a query.
            Token::Mark(b'{') => {
                r.group()?;
                out.push(Operation::Query);
            }
            Token::Name(keyword @ ("query" | "mutation" | "subscription")) => {
                r.next();
                if matches!(r.peek(), Some(Token::Name(_))) {
                    r.next();
                }
                if r.peek() == Some(Token::Mark(b'(')) {
                    r.group()?;
                }
                r.directives()?;
                r.selection()?;
                out.push(match keyword {
                    "query" => Operation::Query,
                    "mutation" => Operation::Mutation,
                    _ => Operation::Subscription,
                });
            }
            Token::Name("fragment") => {
                r.next();
                // fragment <name> on <type>
                match (r.next(), r.next(), r.next()) {
                    (Some(Token::Name(n)), Some(Token::Name("on")), Some(Token::Name(_))) if n != "on" => {}
                    _ => return Err("fragment の形が正しくありません"),
                }
                r.directives()?;
                r.selection()?;
            }
            _ => return Err("query・mutation・fragment のほかの定義があります"),
        }
    }
    if out.is_empty() {
        return Err("query がありません");
    }
    Ok(out)
}

struct Reader<'a> {
    tokens: &'a [Token<'a>],
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<Token<'a>> {
        self.tokens.first().copied()
    }

    fn next(&mut self) -> Option<Token<'a>> {
        let (first, rest) = self.tokens.split_first()?;
        self.tokens = rest;
        Some(*first)
    }

    /// What is between a bracket and the one that closes it, with those inside it.
    fn group(&mut self) -> Result<(), &'static str> {
        let mut open = Vec::new();
        while let Some(t) = self.next() {
            match t {
                Token::Mark(b'{') => open.push(b'}'),
                Token::Mark(b'(') => open.push(b')'),
                Token::Mark(b'[') => open.push(b']'),
                Token::Mark(m @ (b'}' | b')' | b']')) if open.pop() != Some(m) => return Err("かっこが合いません"),
                _ => {}
            }
            if open.is_empty() {
                return Ok(());
            }
        }
        Err("かっこが閉じていません")
    }

    /// `@include(if: $x)`, as many as there are.
    fn directives(&mut self) -> Result<(), &'static str> {
        while self.peek() == Some(Token::Mark(b'@')) {
            self.next();
            if !matches!(self.next(), Some(Token::Name(_))) {
                return Err("@ のあとに名前がありません");
            }
            if self.peek() == Some(Token::Mark(b'(')) {
                self.group()?;
            }
        }
        Ok(())
    }

    fn selection(&mut self) -> Result<(), &'static str> {
        if self.peek() != Some(Token::Mark(b'{')) {
            return Err("{ がありません");
        }
        self.group()
    }
}

fn tokens(document: &str) -> Result<Vec<Token<'_>>, &'static str> {
    let b = document.as_bytes();
    let end_of = |from: usize, of: &dyn Fn(u8) -> bool| from + b[from..].iter().take_while(|c| of(**c)).count();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b' ' | b'\t' | b'\n' | b',' => i += 1,
            // A lone CR ends a line, and so a comment, for some readers and not for others.
            b'\r' if b.get(i + 1) == Some(&b'\n') => i += 2,
            b'#' => {
                i = end_of(i, &|c| c != b'\n' && c != b'\r');
                if b.get(i) == Some(&b'\r') && b.get(i + 1) != Some(&b'\n') {
                    return Err("改行の文字が正しくありません");
                }
            }
            b'"' => {
                i = if b[i..].starts_with(b"\"\"\"") {
                    end_of_block(b, i + 3)?
                } else {
                    end_of_string(b, i + 1)?
                };
                out.push(Token::Value);
            }
            b'.' if b[i..].starts_with(b"...") => {
                out.push(Token::Spread);
                i += 3;
            }
            c @ (b'{' | b'}' | b'(' | b')' | b'[' | b']' | b':' | b'=' | b'!' | b'|' | b'&' | b'$' | b'@') => {
                out.push(Token::Mark(c));
                i += 1;
            }
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let end = end_of(i, &|c| c.is_ascii_alphanumeric() || c == b'_');
                out.push(Token::Name(&document[i..end]));
                i = end;
            }
            c if c.is_ascii_digit() || c == b'-' => {
                i = end_of(i + 1, &|c| {
                    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'+' | b'-')
                });
                out.push(Token::Value);
            }
            _ => return Err("使えない文字があります"),
        }
    }
    Ok(out)
}

/// The end of a string that starts before `i`: on the same line, `\"` does not end it.
fn end_of_string(b: &[u8], mut i: usize) -> Result<usize, &'static str> {
    loop {
        match b.get(i) {
            Some(b'"') => return Ok(i + 1),
            Some(b'\\') if !matches!(b.get(i + 1), None | Some(b'\n' | b'\r')) => i += 2,
            None | Some(b'\\' | b'\n' | b'\r') => return Err("文字列が閉じていません"),
            Some(_) => i += 1,
        }
    }
}

/// The end of a `"""` string that starts before `i`: only `\"""` does not end it. Refused where a reader that is not
/// strict may see another end: `\\"""` and `""""`.
fn end_of_block(b: &[u8], mut i: usize) -> Result<usize, &'static str> {
    while i < b.len() {
        if b[i..].starts_with(b"\\\"\"\"") {
            if b[i - 1] == b'\\' {
                return Err("文字列の終わりがはっきりしません");
            }
            i += 4;
        } else if b[i..].starts_with(b"\"\"\"") {
            if b.get(i + 3) == Some(&b'"') {
                return Err("文字列の終わりがはっきりしません");
            }
            return Ok(i + 3);
        } else {
            i += 1;
        }
    }
    Err("文字列が閉じていません")
}
