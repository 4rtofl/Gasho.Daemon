// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Reads a text into its syntax tree. It goes on after an error where it can, so that one check tells them all.
use std::sync::Arc;

use crate::catalog::{self, Function, Holds};
use crate::diagnostic::{self, Problem};
use crate::limits;
use crate::syntax::*;
use crate::value::Value;

/// The problem is said already; whoever can goes on after it.
struct Stop;
type Read<T> = Result<T, Stop>;

pub(crate) fn parse(source: &str) -> (Document, Vec<Problem>) {
    let mut parser = Parser {
        source,
        at: 0,
        names: Names::default(),
        problems: Vec::new(),
        depth: 0,
        tags: 0,
        lost: false,
        cut: false,
        read: 0,
        stopped: false,
    };
    let declarations = parser.declarations();
    let root = parser.root();
    let Parser {
        names,
        problems,
        lost,
        cut,
        ..
    } = parser;
    (
        Document {
            names,
            declarations,
            root,
            lost,
            cut,
        },
        problems,
    )
}

struct Parser<'a> {
    source: &'a str,
    /// Always at a character's start.
    at: usize,
    names: Names,
    problems: Vec<Problem>,
    /// How deep the reading has recursed into expressions.
    depth: u16,
    /// How many tags are open, those in functions too.
    tags: usize,
    lost: bool,
    cut: bool,
    /// The bytes gone over so far, those read again too.
    read: usize,
    /// READING is met: nothing more is read, as at the end of the text.
    stopped: bool,
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn is_word_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        if self.stopped { "" } else { &self.source[self.at..] }
    }

    /// Goes on over `bytes`: the only way on, so that whatever is read again ends too.
    fn go(&mut self, bytes: usize) {
        self.at += bytes;
        self.read += bytes;
        if self.read > limits::READING && !self.stopped {
            self.problems.push(Problem::error(
                "D09",
                Span::default(),
                "読めない所が入り組んでいるので、途中で読むのをやめました。",
                "ほかの誤りを直してから、もう一度検査します",
            ));
            self.stopped = true;
            self.cut = true;
            self.lost = true;
        }
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn after(&self) -> Option<char> {
        self.rest().chars().nth(1)
    }

    fn sees(&self, text: &str) -> bool {
        self.rest().starts_with(text)
    }

    /// Goes over the next character.
    fn step(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.go(c.len_utf8());
        Some(c)
    }

    fn take(&mut self, text: &str) -> bool {
        let there = self.sees(text);
        if there {
            self.go(text.len());
        }
        there
    }

    fn ended(&self) -> bool {
        self.rest().is_empty()
    }

    fn while_is(&mut self, is: impl Fn(char) -> bool) -> &'a str {
        let from = self.at;
        while self.peek().is_some_and(&is) {
            self.step();
        }
        &self.source[from..self.at]
    }

    /// What is next, for a message.
    fn next_shown(&self) -> String {
        self.peek().map_or("終わり".into(), String::from)
    }

    /// The span of the next character.
    fn here(&self) -> Span {
        Span::new(self.at, self.at + self.peek().map_or(0, char::len_utf8))
    }

    fn since(&self, from: usize) -> Span {
        Span::new(from, self.at)
    }

    fn report(&mut self, code: &'static str, span: Span, message: impl Into<String>, hint: impl Into<String>) {
        // What the end that is not one makes wrong is not the text's.
        if !self.stopped {
            diagnostic::add(&mut self.problems, Problem::error(code, span, message, hint));
        }
    }

    fn fail<T>(
        &mut self,
        code: &'static str,
        span: Span,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Read<T> {
        self.report(code, span, message, hint);
        Err(Stop)
    }

    /// Goes over spaces and comments.
    fn space(&mut self) -> Read<()> {
        loop {
            self.while_is(is_space);
            if self.sees("//") {
                self.while_is(|c| c != '\n');
            } else if self.sees("/*") {
                let span = Span::new(self.at, self.at + 2);
                let Some(length) = self.rest()[2..].find("*/") else {
                    return self.fail("S01", span, "コメントが閉じていません。", "*/ で閉じます");
                };
                self.go(2 + length + 2);
            } else {
                return Ok(());
            }
        }
    }

    // ---- expressions ----

    fn expr(&mut self, span: Span, kind: ExprKind) -> Read<Expr> {
        let expr = Expr { span, height: 0, kind };
        let height = expr.under().iter().map(|e| e.height).max().unwrap_or(0) + 1;
        if height > limits::EXPRESSION {
            return self.too_deep(span);
        }
        Ok(Expr { height, ..expr })
    }

    fn too_deep<T>(&mut self, span: Span) -> Read<T> {
        self.fail("D09", span, "式の入れ子が深すぎます。", "途中の値を let に分けます")
    }

    /// Runs `read` one level deeper, or fails where the text is nested too deep to read.
    fn deeper<T>(&mut self, read: impl FnOnce(&mut Self) -> Read<T>) -> Read<T> {
        if self.depth >= limits::EXPRESSION {
            let here = self.here();
            return self.too_deep(here);
        }
        self.depth += 1;
        let out = read(self);
        self.depth -= 1;
        out
    }

    fn expression(&mut self) -> Read<Expr> {
        self.deeper(Self::conditional)
    }

    fn conditional(&mut self) -> Read<Expr> {
        let test = self.binary(0)?;
        self.space()?;
        if !self.sees("?") || self.sees("?.") || self.sees("??") {
            return Ok(test);
        }
        let from = self.at;
        self.go(1);
        let span = self.since(from);
        let then = self.expression()?;
        self.space()?;
        if !self.take(":") {
            let here = self.here();
            return self.fail(
                "S04",
                here,
                "「条件 ? 値 : 値」の : がありません。",
                ": のあとに、条件が合わないときの値を書きます",
            );
        }
        let otherwise = self.expression()?;
        self.expr(span, ExprKind::If(Box::new([test, then, otherwise])))
    }

    /// The operator that is next, and how tightly it binds.
    fn operator(&self) -> Option<(Operator, usize, u8)> {
        const ALL: &[(&str, Operator, u8)] = &[
            ("||", Operator::Or, 0),
            ("&&", Operator::And, 1),
            ("===", Operator::Equal, 2),
            ("!==", Operator::Unequal, 2),
            ("==", Operator::Equal, 2),
            ("!=", Operator::Unequal, 2),
            ("<=", Operator::AtMost, 3),
            (">=", Operator::AtLeast, 3),
            ("<", Operator::Less, 3),
            (">", Operator::More, 3),
            ("+", Operator::Add, 4),
            ("-", Operator::Subtract, 4),
            ("*", Operator::Multiply, 5),
            ("/", Operator::Divide, 5),
            ("%", Operator::Remainder, 5),
        ];
        let (written, operator, level) = ALL.iter().find(|(written, ..)| self.sees(written))?;
        let next = self.rest()[written.len()..].chars().next();
        let tag = match operator {
            // `a />` ends a tag, and `let x = a` is followed by <Card …> on a line of its own.
            Operator::Divide => next == Some('>'),
            Operator::Less => {
                let new_line = self.source[..self.at]
                    .chars()
                    .rev()
                    .take_while(|c| is_space(*c))
                    .any(|c| c == '\n');
                next == Some('/')
                    || next.is_some_and(|c| c.is_ascii_uppercase())
                    || (new_line && next.is_some_and(is_word_start))
            }
            _ => false,
        };
        (!tag).then_some((*operator, written.len(), *level))
    }

    fn binary(&mut self, least: u8) -> Read<Expr> {
        let mut left = self.unary()?;
        loop {
            self.space()?;
            let Some((operator, length, level)) = self.operator().filter(|(_, _, level)| *level >= least) else {
                return Ok(left);
            };
            let from = self.at;
            self.go(length);
            let span = self.since(from);
            let right = self.binary(level + 1)?;
            left = self.expr(span, ExprKind::Binary(operator, Box::new([left, right])))?;
        }
    }

    fn unary(&mut self) -> Read<Expr> {
        self.space()?;
        let from = self.at;
        if self.take("-") {
            let of = self.deeper(Self::unary)?;
            let span = Span::new(from, (of.span.at + of.span.len) as usize);
            // -45 is a number, so that what reads a literal sees one.
            if let Some(n) = of.literal_number() {
                return self.expr(span, ExprKind::Literal(Value::number(-n)));
            }
            return self.expr(Span::new(from, from + 1), ExprKind::Negate(Box::new(of)));
        }
        if self.sees("!") && !self.sees("!=") {
            self.go(1);
            let of = self.deeper(Self::unary)?;
            return self.expr(Span::new(from, from + 1), ExprKind::Not(Box::new(of)));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Read<Expr> {
        let mut of = self.primary()?;
        loop {
            self.space()?;
            if self.sees("?.") && self.rest()[2..].chars().next().is_some_and(is_word_start) {
                let span = Span::new(self.at, self.at + 2);
                self.report(
                    "S03",
                    span,
                    "?. は書けません。",
                    ". と書きます（無い値は、そのまま空になります）",
                );
                self.go(1);
            }
            if self.sees(".") && self.after().is_some_and(is_word_start) {
                self.go(1);
                let from = self.at;
                let name: Arc<str> = self.while_is(is_word).into();
                let span = self.since(from);
                self.space()?;
                let kind = if self.sees("(") {
                    let arguments = self.arguments()?;
                    ExprKind::Method(Box::new(of), name, arguments)
                } else {
                    ExprKind::Field(Box::new(of), name)
                };
                of = self.expr(span, kind)?;
            } else if self.sees("[") {
                let from = self.at;
                self.go(1);
                let index = self.expression()?;
                self.closed("]", Span::new(from, from + 1))?;
                of = self.expr(Span::new(from, from + 1), ExprKind::Index(Box::new([of, index])))?;
            } else {
                return Ok(of);
            }
        }
    }

    /// Goes over `closing`, which closes what was opened at `opened`.
    fn closed(&mut self, closing: &str, opened: Span) -> Read<()> {
        self.space()?;
        if self.take(closing) {
            return Ok(());
        }
        let open = &self.source[opened.at as usize..(opened.at + opened.len) as usize];
        if self.ended() {
            return self.fail(
                "S03",
                opened,
                format!("{open} が閉じていません。"),
                format!("{closing} で閉じます"),
            );
        }
        let (here, next) = (self.here(), self.next_shown());
        let hint = if self.sees("=") {
            "代入は書けません。同じかどうかを比べるなら == と書きます".into()
        } else if self.sees("?") {
            "?? は書けません。値 ? 値 : 値 と書きます".into()
        } else {
            format!("{closing} で閉じるか、+ や , でつなぎます")
        };
        self.fail("S03", here, format!("式の続きが読めません（「{next}」）。"), hint)
    }

    /// Values between `(` or `[` and `closing`, with commas between them.
    fn values(&mut self, closing: &str, lambdas: bool) -> Read<Vec<Expr>> {
        let opened = Span::new(self.at, self.at + 1);
        self.go(1);
        let mut out = Vec::new();
        loop {
            self.space()?;
            if self.take(closing) {
                return Ok(out);
            }
            if self.ended() {
                return self.closed(closing, opened).map(|()| out);
            }
            out.push(if lambdas {
                self.lambda_or_expression()?
            } else {
                self.expression()?
            });
            self.space()?;
            if !self.take(",") {
                self.closed(closing, opened)?;
                return Ok(out);
            }
        }
    }

    fn arguments(&mut self) -> Read<Vec<Expr>> {
        self.values(")", true)
    }

    /// The parameters of `x =>` or `(x, y) =>`, if that is next; otherwise nothing is read.
    fn lambda_head(&mut self) -> Option<Vec<Name>> {
        let from = self.at;
        let mut words: Vec<(&'a str, Span)> = Vec::new();
        let one = |p: &mut Self| {
            p.while_is(is_space);
            let from = p.at;
            let word = if p.peek().is_some_and(is_word_start) {
                p.while_is(is_word)
            } else {
                ""
            };
            let span = p.since(from);
            p.while_is(is_space);
            (word, span)
        };
        let read = if self.take("(") {
            loop {
                let word = one(self);
                if !word.0.is_empty() {
                    words.push(word);
                }
                if self.take(")") {
                    break true;
                }
                if word.0.is_empty() || !self.take(",") {
                    break false;
                }
            }
        } else {
            let word = one(self);
            words.push(word);
            !word.0.is_empty()
        };
        self.while_is(is_space);
        if read && self.take("=>") {
            return Some(self.parameters(words));
        }
        self.at = from;
        None
    }

    /// The names a function takes: a few, and each once.
    fn parameters(&mut self, mut words: Vec<(&'a str, Span)>) -> Vec<Name> {
        if let Some((_, span)) = words.get(limits::PARAMETERS) {
            let message = format!("関数の引数が多すぎます（{} 個まで）。", limits::PARAMETERS);
            self.report("D09", *span, message, "{ 名前: 値 } にまとめて渡します");
            words.truncate(limits::PARAMETERS);
        }
        for (i, (word, span)) in words.iter().enumerate() {
            if words[..i].iter().any(|(before, _)| before == word) {
                let message = format!("引数の「{word}」が 2 つあります。");
                self.report("T05", *span, message, "どちらかの名前を変えます");
            }
        }
        words.into_iter().map(|(word, _)| self.names.add(word)).collect()
    }

    fn lambda_or_expression(&mut self) -> Read<Expr> {
        self.deeper(Self::lambda_or_conditional)
    }

    fn lambda_or_conditional(&mut self) -> Read<Expr> {
        self.space()?;
        let from = self.at;
        let Some(parameters) = self.lambda_head() else {
            return self.conditional();
        };
        let span = self.since(from);
        self.space()?;
        if self.sees("{") {
            let here = self.here();
            return self.fail(
                "S05",
                here,
                "=> の後ろに { } の中身は書けません。",
                "値になる式を 1 つ書きます。{ } の値は ({ … }) と囲みます",
            );
        }
        // Parts may be in ( ), as in JSX.
        let before = self.at;
        let held = self.take("(");
        if held {
            self.space()?;
        }
        let body = if self.sees_tag() {
            let element = self.element(&mut Vec::new());
            if self.cut {
                return Err(Stop);
            }
            if held {
                self.closed(")", Span::new(before, before + 1))?;
            }
            Body::Part(element)
        } else {
            self.at = before;
            Body::Value(self.expression()?)
        };
        self.expr(span, ExprKind::Lambda(Box::new(Lambda { parameters, body })))
    }

    fn sees_tag(&self) -> bool {
        self.sees("<") && self.after().is_some_and(|c| c.is_ascii_alphabetic())
    }

    fn primary(&mut self) -> Read<Expr> {
        self.space()?;
        let from = self.at;
        let Some(c) = self.peek() else {
            let end = Span::new(from, from);
            return self.fail(
                "S03",
                end,
                "式の途中で終わっています。",
                "値を書いて、開いたものを閉じます",
            );
        };
        match c {
            '"' | '\'' => self.string(),
            '`' => self.template(),
            '0'..='9' => self.number(),
            '(' => {
                self.go(1);
                let inner = self.expression()?;
                self.closed(")", Span::new(from, from + 1))?;
                Ok(inner)
            }
            '[' => {
                let items = self.values("]", false)?;
                self.expr(Span::new(from, from + 1), ExprKind::List(items))
            }
            '{' => self.record(),
            _ if is_word_start(c) => {
                let word = self.while_is(is_word);
                let span = self.since(from);
                match word {
                    "true" | "false" => return self.expr(span, ExprKind::Literal(Value::Flag(word == "true"))),
                    "null" | "undefined" => return self.expr(span, ExprKind::Literal(Value::None)),
                    _ => {}
                }
                let name = self.names.add(word);
                self.space()?;
                if self.sees("(") {
                    let arguments = self.arguments()?;
                    let call = Call {
                        name,
                        function: Function::from_name(word),
                        arguments,
                    };
                    return self.expr(span, ExprKind::Call(call));
                }
                self.expr(span, ExprKind::Name(name))
            }
            _ => {
                let hint = if self.sees_tag() {
                    "式の中に部品は書けません。出す・出さないは <If test={条件}>、くり返しは <Each of={並び} as=\"x\"> で書きます"
                } else {
                    "数・\"文字列\"・名前・( )・[ ]・{ } のどれかを書きます"
                };
                let here = self.here();
                self.fail("S03", here, format!("ここに式がありません（「{c}」）。"), hint)
            }
        }
    }

    fn number(&mut self) -> Read<Expr> {
        let from = self.at;
        let digits = |p: &mut Self| p.while_is(|c| c.is_ascii_digit() || c == '_').len();
        digits(self);
        if self.sees(".") && self.after().is_some_and(|c| c.is_ascii_digit()) {
            self.go(1);
            digits(self);
        }
        let mantissa = self.at;
        if self.take("e") || self.take("E") {
            let _ = self.take("+") || self.take("-");
            if self.while_is(|c| c.is_ascii_digit()).is_empty() {
                self.at = mantissa;
            }
        }
        let span = self.since(from);
        let n: f64 = self.source[from..self.at].replace('_', "").parse().unwrap_or(f64::NAN);
        if !n.is_finite() {
            return self.fail("S03", span, "数が大きすぎます。", "1e300 より小さい数で書きます");
        }
        self.expr(span, ExprKind::Literal(Value::number(n)))
    }

    /// The character after a backslash.
    fn escaped(&mut self) -> Option<char> {
        self.step().map(|c| match c {
            'n' => '\n',
            't' => '\t',
            c => c,
        })
    }

    fn string(&mut self) -> Read<Expr> {
        let from = self.at;
        let quote = self.step();
        let mut text = String::new();
        loop {
            match self.peek() {
                None | Some('\n') => {
                    let span = Span::new(from, from + 1);
                    let quote = quote.unwrap_or('"');
                    return self.fail(
                        "S02",
                        span,
                        "文字列が閉じていません。",
                        format!("同じ行の中で {quote} で閉じます。改行を入れるなら \\n と書きます"),
                    );
                }
                c if c == quote => {
                    self.step();
                    let span = self.since(from);
                    return self.expr(span, ExprKind::Literal(Value::text(text)));
                }
                Some('\\') => {
                    self.step();
                    text.extend(self.escaped());
                }
                Some(c) => {
                    self.step();
                    text.push(c);
                }
            }
        }
    }

    fn template(&mut self) -> Read<Expr> {
        let from = self.at;
        self.step();
        let mut parts = Vec::new();
        let mut text = String::new();
        let mut text_from = self.at;
        loop {
            if self.sees("`") || self.sees("${") {
                if !text.is_empty() {
                    let span = self.since(text_from);
                    parts.push(self.expr(span, ExprKind::Literal(Value::text(std::mem::take(&mut text))))?);
                }
                if self.take("`") {
                    let span = self.since(from);
                    return self.expr(span, ExprKind::Template(parts));
                }
                let opened = Span::new(self.at, self.at + 2);
                self.go(2);
                parts.push(self.expression()?);
                self.closed("}", opened)?;
                text_from = self.at;
                continue;
            }
            match self.step() {
                None => {
                    let span = Span::new(from, from + 1);
                    return self.fail("S02", span, "文字列が閉じていません。", "` で閉じます");
                }
                Some('\\') => text.extend(self.escaped()),
                Some(c) => text.push(c),
            }
        }
    }

    fn record(&mut self) -> Read<Expr> {
        let opened = Span::new(self.at, self.at + 1);
        self.go(1);
        let mut fields = Vec::new();
        loop {
            self.space()?;
            if self.take("}") {
                return self.expr(opened, ExprKind::Record(fields));
            }
            if self.ended() {
                return self.fail("S03", opened, "{ が閉じていません。", "} で閉じます");
            }
            let from = self.at;
            let key: Arc<str> = if self.sees("\"") || self.sees("'") {
                self.string()?.literal_text().unwrap_or_default().into()
            } else if self.peek().is_some_and(is_word_start) {
                self.while_is(is_word).into()
            } else {
                let (here, next) = (self.here(), self.next_shown());
                return self.fail(
                    "S03",
                    here,
                    format!("項目の名前が読めません（「{next}」）。"),
                    "{ 名前: 値 } と書きます",
                );
            };
            let span = self.since(from);
            self.space()?;
            let value = if self.take(":") {
                self.expression()?
            } else {
                let name = self.names.add(&key);
                self.expr(span, ExprKind::Name(name))?
            };
            fields.push((key, value));
            self.space()?;
            if !self.take(",") {
                self.closed("}", opened)?;
                return self.expr(opened, ExprKind::Record(fields));
            }
        }
    }

    // ---- declarations ----

    fn declarations(&mut self) -> Vec<Declaration> {
        let mut out = Vec::new();
        loop {
            if self.space().is_err() {
                // The comment goes on to the end.
                self.lost = true;
                self.at = self.source.len();
            }
            if self.ended() || self.sees("<") {
                return out;
            }
            if self.declaration(&mut out).is_err() {
                self.lost = true;
                self.resume();
            }
        }
    }

    fn declaration(&mut self, out: &mut Vec<Declaration>) -> Read<()> {
        const FORM: &str = "data・state・let・live の宣言のあとに、部品を 1 つ書きます";
        let from = self.at;
        let word = self.while_is(is_word);
        let span = self.since(from);
        let keyword = match (Keyword::read(word), word) {
            (Some(keyword), _) => keyword,
            (None, "const" | "var") => {
                self.report(
                    "S06",
                    span,
                    format!("{word} という宣言はありません。"),
                    "data（決まった値）・state（操作で変わる値）・let（計算した値）のどれかで書きます",
                );
                Keyword::Data
            }
            (None, "") => {
                let (here, next) = (self.here(), self.next_shown());
                return self.fail(
                    "S06",
                    here,
                    format!("ここに宣言か部品がありません（「{next}」）。"),
                    FORM,
                );
            }
            _ => return self.fail("S06", span, format!("「{word}」で始まる行が読めません。"), FORM),
        };
        self.space()?;
        let from = self.at;
        let word = if self.peek().is_some_and(is_word_start) {
            self.while_is(is_word)
        } else {
            ""
        };
        if word.is_empty() {
            let here = self.here();
            let hint = format!("{} 名前 = 値 と書きます。名前は英字で始めます", keyword.written());
            return self.fail("S06", here, "宣言に名前がありません。", hint);
        }
        let span = self.since(from);
        let name = self.names.add(word);
        let mut read = || -> Read<Expr> {
            self.space()?;
            if !self.sees("=") || self.sees("==") {
                let here = self.here();
                let hint = format!("{} {word} = 値 と書きます", keyword.written());
                return self.fail("S06", here, format!("「{word}」のあとに = がありません。"), hint);
            }
            self.go(1);
            if keyword == Keyword::Let {
                self.lambda_or_expression()
            } else {
                self.expression()
            }
        };
        let read = read();
        let failed = read.is_err();
        // A name whose value cannot be read is still declared: the rest is not to say it is missing.
        let value = read.unwrap_or(Expr {
            span,
            height: 1,
            kind: ExprKind::Lost,
        });
        out.push(Declaration {
            keyword,
            name,
            span,
            value,
        });
        if failed {
            return Err(Stop);
        }
        self.space()?;
        self.take(";");
        Ok(())
    }

    /// Goes on to the next line a declaration or a part starts.
    fn resume(&mut self) {
        while let Some(line) = self.rest().find('\n') {
            self.go(line + 1);
            let next = self.rest().trim_start_matches(|c: char| is_space(c) && c != '\n');
            let word = next.split(|c: char| !is_word(c)).next().unwrap_or_default();
            let declares = Keyword::read(word).is_some() || word == "const" || word == "var";
            let mut tag = next.chars();
            if declares || (tag.next() == Some('<') && tag.next().is_some_and(|c| c.is_ascii_alphabetic())) {
                return;
            }
        }
        self.at = self.source.len();
    }

    // ---- parts ----

    fn root(&mut self) -> Option<Element> {
        const ONE: &str = "宣言のあとに Card か図を 1 つ書きます";
        if self.ended() {
            if !self.lost {
                let end = Span::new(self.source.len(), self.source.len());
                self.report("S11", end, "部品がありません。", ONE);
            }
            return None;
        }
        let root = self.element(&mut Vec::new());
        if self.cut {
            self.lost = true;
        } else if self.space().is_ok() && !self.ended() {
            let from = self.at;
            let line = self.rest().lines().next().unwrap_or_default().len();
            let message = if self.sees_tag() {
                "部品が 2 つ以上並んでいます。"
            } else {
                "部品のあとに、ほかの文があります。"
            };
            let hint = if self.sees_tag() {
                "1 つの Card の中に入れます"
            } else {
                "宣言は部品の前に書き、文は Card の中に入れます"
            };
            self.report("S11", Span::new(from, from + line), message, hint);
        }
        Some(root)
    }

    /// The part whose `<` is next. When the text ends in it, or cannot be read on, it is what was read of it, and
    /// `cut` is set.
    fn element(&mut self, open: &mut Vec<Arc<str>>) -> Element {
        let from = self.at;
        self.go(1);
        let name: Arc<str> = self.while_is(|c| is_word(c) || c == '-').into();
        let span = Span::new(from + 1, self.at);
        let mut element = Element {
            part: catalog::find(&name),
            name,
            span,
            attributes: Vec::new(),
            children: Vec::new(),
            item: None,
        };
        if self.tags >= limits::READ {
            self.report(
                "D09",
                span,
                "部品の入れ子が深すぎます。",
                format!("{} 段までにします", limits::DEPTH),
            );
            self.cut = true;
            return element;
        }
        if element.name.is_empty() {
            let span = Span::new(from, from + 1);
            self.report(
                "S07",
                span,
                "< のあとに部品の名前がありません。",
                "文の中の < は {\"<\"} と書きます",
            );
            self.cut = true;
            return element;
        }
        self.tags += 1;
        match self.attributes(&mut element) {
            Ok(true) => {
                open.push(element.name.clone());
                self.children(&mut element, open);
                open.pop();
            }
            Ok(false) => {}
            Err(Stop) => self.cut = true,
        }
        self.tags -= 1;
        element
    }

    /// The attributes, and the end of the tag: whether something is between its tags.
    fn attributes(&mut self, element: &mut Element) -> Read<bool> {
        let tag = element.name.clone();
        loop {
            self.space()?;
            if self.ended() {
                let message = format!("<{tag}> の終わりの > がありません。");
                return self.fail("S08", element.span, message, "/> か > で終えます");
            }
            if self.take("/>") {
                return Ok(false);
            }
            if self.take(">") {
                return Ok(true);
            }
            let from = self.at;
            let name = self.while_is(|c| is_word(c) || c == '-');
            if name.is_empty() {
                let (here, next) = (self.here(), self.next_shown());
                let message = format!("<{tag}> の属性が読めません（「{next}」）。");
                self.report("S08", here, message, "名前=\"文字列\" か 名前={式} と書きます");
                self.lost = true;
                self.step();
                self.while_is(|c| !is_space(c) && c != '>' && c != '/');
                continue;
            }
            let span = self.since(from);
            self.space()?;
            let value = if self.take("=") {
                self.space()?;
                self.attribute_value(name)?
            } else {
                self.expr(span, ExprKind::Literal(Value::Flag(true)))?
            };
            if &*tag == "Each" && name == "as" {
                let word = value
                    .literal_text()
                    .filter(|w| w.starts_with(is_word_start) && w.chars().all(is_word));
                if let Some(word) = word {
                    let index = format!("{word}_index");
                    element.item = Some((self.names.add(word), self.names.add(&index)));
                }
            }
            element.attributes.push(Attribute {
                name: name.into(),
                span,
                value,
            });
        }
    }

    fn attribute_value(&mut self, name: &str) -> Read<Expr> {
        if self.sees("\"") || self.sees("'") {
            return self.string();
        }
        if self.sees("{") {
            return self.braced(true);
        }
        let from = self.at;
        self.while_is(|c| !is_space(c) && c != '>' && c != '/');
        let span = self.since(from);
        self.report(
            "S09",
            span,
            format!("{name} の値を \" \" か {{ }} で囲んでいません。"),
            format!("{name}={{…}} と書きます"),
        );
        self.lost = true;
        self.expr(span, ExprKind::Lost)
    }

    /// `{expression}`. One that cannot be read is gone over, where its end is found; otherwise nothing more is read.
    fn braced(&mut self, lambdas: bool) -> Read<Expr> {
        let from = self.at;
        let opened = Span::new(from, from + 1);
        self.go(1);
        let read = if lambdas {
            self.lambda_or_expression()
        } else {
            self.expression()
        };
        match read.and_then(|e| self.closed("}", opened).map(|()| e)) {
            Ok(expr) => Ok(expr),
            Err(Stop) => {
                self.lost = true;
                if self.cut {
                    return Err(Stop);
                }
                let reached = self.at;
                self.at = from;
                let ended = self.skip_braces();
                // An end before what was read is none (a brace in the words of a part): what is after it would be
                // read again, and each part in another would double that.
                if ended.is_err() || self.at < reached {
                    self.at = self.at.max(reached);
                    return Err(Stop);
                }
                Ok(Expr {
                    span: self.since(from),
                    height: 1,
                    kind: ExprKind::Lost,
                })
            }
        }
    }

    /// Goes over `{ … }`, with what is nested in it, and its strings and comments.
    fn skip_braces(&mut self) -> Read<()> {
        let mut nested = 0usize;
        let mut quote = None;
        while let Some(c) = self.step() {
            match quote {
                Some(_) if c == '\\' => {
                    self.step();
                }
                Some(q) => {
                    if c == q || (c == '\n' && q != '`') {
                        quote = None;
                    }
                }
                None => match c {
                    '/' if self.sees("/") => {
                        self.while_is(|c| c != '\n');
                    }
                    '/' if self.sees("*") => match self.rest()[1..].find("*/") {
                        Some(length) => self.go(1 + length + 2),
                        None => {
                            self.at = self.source.len();
                            return Err(Stop);
                        }
                    },
                    '"' | '\'' | '`' => quote = Some(c),
                    '{' => nested += 1,
                    '}' => {
                        nested -= 1;
                        if nested == 0 {
                            return Ok(());
                        }
                    }
                    _ => {}
                },
            }
        }
        Err(Stop)
    }

    fn children(&mut self, element: &mut Element, open: &mut Vec<Arc<str>>) {
        let name = element.name.clone();
        let words = element.part.is_some_and(|p| p.holds == Holds::Words);
        let mut text = String::new();
        let mut from = self.at;
        loop {
            if self.ended() {
                self.flush(element, &mut text, from, words);
                let message = format!("<{name}> が閉じていません。");
                self.report("S10", element.span, message, format!("</{name}> で閉じます"));
                return;
            }
            if self.sees("</") {
                self.flush(element, &mut text, from, words);
                if self.closing(element, open) {
                    return;
                }
                from = self.at;
            } else if self.sees_tag() {
                self.flush(element, &mut text, from, words);
                let child = self.element(open);
                element.children.push(Child::Part(child));
                if self.cut {
                    return;
                }
                from = self.at;
            } else if self.sees("{") {
                if self.sees("{/*") {
                    let Some(end) = self.rest().find("*/}") else {
                        let span = Span::new(self.at, self.at + 3);
                        self.report("S01", span, "コメントが閉じていません。", "*/} で閉じます");
                        self.cut = true;
                        return;
                    };
                    self.go(end + 3);
                    continue;
                }
                self.flush(element, &mut text, from, words);
                match self.braced(false) {
                    Ok(expr) => element.children.push(Child::Value(expr)),
                    Err(Stop) => {
                        self.cut = true;
                        return;
                    }
                }
                from = self.at;
            } else {
                text.extend(self.step());
            }
        }
    }

    /// Reads a closing tag: whether it ends `element`.
    fn closing(&mut self, element: &Element, open: &[Arc<str>]) -> bool {
        let from = self.at;
        self.go(2);
        self.while_is(is_space);
        let closed = self.while_is(|c| is_word(c) || c == '-');
        self.while_is(is_space);
        let ended = self.take(">");
        let span = self.since(from);
        let name = &element.name;
        if closed.is_empty() || closed == &**name {
            if !ended {
                let message = format!("</{name}> の終わりの > がありません。");
                self.report("S08", span, message, format!("</{name}> と書きます"));
            }
            return true;
        }
        if open[..open.len().saturating_sub(1)].iter().any(|n| **n == *closed) {
            let message = format!("<{name}> が閉じないうちに </{closed}> が来ました。");
            self.report("S10", element.span, message, format!("先に </{name}> で閉じます"));
            // It closes the one it names.
            self.at = from;
            return true;
        }
        let message = format!("</{closed}> に合う <{closed}> がありません。");
        self.report("S10", span, message, format!("<{name}> を閉じるなら </{name}> です"));
        false
    }

    /// Adds the words read since `from`: spaces and line ends are one space, as in JSX, and nothing but spaces is kept
    /// only between what is on one line.
    fn flush(&mut self, element: &mut Element, text: &mut String, from: usize, words: bool) {
        let read = std::mem::take(text);
        let blank = read.chars().all(is_space);
        if read.is_empty() || (blank && (element.children.is_empty() || read.contains('\n'))) {
            return;
        }
        // Between parts, a space says nothing.
        if blank && !words && matches!(element.children.last(), Some(Child::Part(_))) {
            return;
        }
        let mut out = String::with_capacity(read.len());
        for c in read.chars() {
            if !is_space(c) {
                out.push(c);
            } else if !out.ends_with(' ') {
                out.push(' ');
            }
        }
        // From the first letter, for a diagnostic.
        let lead: usize = read.chars().take_while(|c| is_space(*c)).map(char::len_utf8).sum();
        let from = from + if blank { 0 } else { lead };
        element.children.push(Child::Words(out, Span::new(from, self.at)));
    }
}
