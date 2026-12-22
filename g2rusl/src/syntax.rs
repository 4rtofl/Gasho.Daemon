// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A text's syntax tree. Every name is a number (`Name`), so that a calculation compares numbers.
use std::collections::HashMap;
use std::sync::Arc;

use crate::catalog::{Function, Part};
use crate::value::Value;

/// Bytes of the source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct Span {
    pub at: u32,
    pub len: u32,
}

impl Span {
    pub fn new(from: usize, to: usize) -> Span {
        Span {
            at: from as u32,
            len: to.saturating_sub(from) as u32,
        }
    }
}

/// A declared or given name: its place in `Names`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Name(pub u32);

impl Name {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Default)]
pub(crate) struct Names {
    all: Vec<Arc<str>>,
    of: HashMap<Arc<str>, Name>,
}

impl Names {
    pub fn add(&mut self, text: &str) -> Name {
        if let Some(name) = self.of.get(text) {
            return *name;
        }
        let name = Name(self.all.len() as u32);
        let text: Arc<str> = text.into();
        self.all.push(text.clone());
        self.of.insert(text, name);
        name
    }

    pub fn text(&self, name: Name) -> &str {
        &self.all[name.index()]
    }

    pub fn len(&self) -> usize {
        self.all.len()
    }
}

#[derive(Debug)]
pub(crate) struct Expr {
    pub span: Span,
    /// How deep it is nested, itself included.
    pub height: u16,
    pub kind: ExprKind,
}

#[derive(Debug)]
pub(crate) enum ExprKind {
    Literal(Value),
    /// `text ${expression}`, in pieces.
    Template(Vec<Expr>),
    List(Vec<Expr>),
    Record(Vec<(Arc<str>, Expr)>),
    Name(Name),
    Field(Box<Expr>, Arc<str>),
    Index(Box<[Expr; 2]>),
    Not(Box<Expr>),
    Negate(Box<Expr>),
    /// condition ? then : otherwise
    If(Box<[Expr; 3]>),
    Binary(Operator, Box<[Expr; 2]>),
    Call(Call),
    Method(Box<Expr>, Arc<str>, Vec<Expr>),
    Lambda(Box<Lambda>),
    /// What could not be read: nothing more is said of it.
    Lost,
}

#[derive(Debug)]
pub(crate) struct Call {
    pub name: Name,
    /// The language's own function of this name.
    pub function: Option<Function>,
    pub arguments: Vec<Expr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operator {
    Or,
    And,
    Equal,
    Unequal,
    AtMost,
    AtLeast,
    Less,
    More,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
}

impl Operator {
    pub fn written(self) -> &'static str {
        match self {
            Operator::Or => "||",
            Operator::And => "&&",
            Operator::Equal => "==",
            Operator::Unequal => "!=",
            Operator::AtMost => "<=",
            Operator::AtLeast => ">=",
            Operator::Less => "<",
            Operator::More => ">",
            Operator::Add => "+",
            Operator::Subtract => "-",
            Operator::Multiply => "*",
            Operator::Divide => "/",
            Operator::Remainder => "%",
        }
    }

    pub fn compares(self) -> bool {
        matches!(
            self,
            Operator::AtMost | Operator::AtLeast | Operator::Less | Operator::More
        )
    }
}

/// (x, y) => a value, or parts.
#[derive(Debug)]
pub(crate) struct Lambda {
    pub parameters: Vec<Name>,
    pub body: Body,
}

#[derive(Debug)]
pub(crate) enum Body {
    Value(Expr),
    Part(Element),
}

#[derive(Debug)]
pub(crate) struct Element {
    pub name: Arc<str>,
    /// Its name in the tag.
    pub span: Span,
    /// None when there is no such part.
    pub part: Option<&'static Part>,
    pub attributes: Vec<Attribute>,
    pub children: Vec<Child>,
    /// Of an Each: the item's name, and its index's.
    pub item: Option<(Name, Name)>,
}

#[derive(Debug)]
pub(crate) struct Attribute {
    pub name: Arc<str>,
    pub span: Span,
    pub value: Expr,
}

#[derive(Debug)]
pub(crate) enum Child {
    Words(String, Span),
    Value(Expr),
    Part(Element),
}

impl Element {
    pub fn attribute(&self, name: &str) -> Option<&Attribute> {
        self.attributes.iter().find(|a| &*a.name == name)
    }

    pub fn value(&self, name: &str) -> Option<&Expr> {
        self.attribute(name).map(|a| &a.value)
    }

    /// The state an attribute `bind` names, as it is written there.
    pub fn bind(&self) -> Option<Name> {
        match self.value("bind")?.kind {
            ExprKind::Name(name) => Some(name),
            _ => None,
        }
    }

    pub fn parts(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|c| match c {
            Child::Part(e) => Some(e),
            _ => None,
        })
    }
}

impl Expr {
    pub fn literal(&self) -> Option<&Value> {
        match &self.kind {
            ExprKind::Literal(v) => Some(v),
            _ => None,
        }
    }

    pub fn literal_text(&self) -> Option<&str> {
        self.literal().and_then(Value::as_text)
    }

    pub fn literal_number(&self) -> Option<f64> {
        self.literal().and_then(Value::as_number)
    }

    /// The expressions right under it.
    pub fn under(&self) -> Vec<&Expr> {
        match &self.kind {
            ExprKind::Literal(_) | ExprKind::Name(_) | ExprKind::Lost => Vec::new(),
            ExprKind::Template(all) | ExprKind::List(all) => all.iter().collect(),
            ExprKind::Record(fields) => fields.iter().map(|(_, e)| e).collect(),
            ExprKind::Field(of, _) | ExprKind::Not(of) | ExprKind::Negate(of) => vec![of],
            ExprKind::Index(two) | ExprKind::Binary(_, two) => two.iter().collect(),
            ExprKind::If(three) => three.iter().collect(),
            ExprKind::Call(call) => call.arguments.iter().collect(),
            ExprKind::Method(of, _, arguments) => std::iter::once(&**of).chain(arguments).collect(),
            ExprKind::Lambda(lambda) => match &lambda.body {
                Body::Value(e) => vec![e],
                Body::Part(_) => Vec::new(),
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Keyword {
    Data,
    State,
    Let,
    Live,
}

impl Keyword {
    pub fn read(word: &str) -> Option<Keyword> {
        Some(match word {
            "data" => Keyword::Data,
            "state" => Keyword::State,
            "let" => Keyword::Let,
            "live" => Keyword::Live,
            _ => return None,
        })
    }

    pub fn written(self) -> &'static str {
        match self {
            Keyword::Data => "data",
            Keyword::State => "state",
            Keyword::Let => "let",
            Keyword::Live => "live",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Declaration {
    pub keyword: Keyword,
    pub name: Name,
    /// The name.
    pub span: Span,
    pub value: Expr,
}

impl Declaration {
    pub fn lambda(&self) -> Option<&Lambda> {
        match &self.value.kind {
            ExprKind::Lambda(lambda) => Some(lambda),
            _ => None,
        }
    }

    /// The call of a live value's source: its name and what it is given.
    pub fn source(&self) -> Option<&Call> {
        match (&self.value.kind, self.keyword) {
            (ExprKind::Call(call), Keyword::Live) => Some(call),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Document {
    pub names: Names,
    pub declarations: Vec<Declaration>,
    pub root: Option<Element>,
    /// Something could not be read, so that what seems to be missing or unused may be there.
    pub lost: bool,
    /// The parts end before they are closed.
    pub cut: bool,
}

impl Document {
    pub fn text(&self, name: Name) -> &str {
        self.names.text(name)
    }
}
