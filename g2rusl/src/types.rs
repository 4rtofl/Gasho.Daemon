// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The checks of a text that is read: its names, its types, and the rules of its parts. Nothing is calculated here;
//! what only shows when it is, `program::check` tries.
use std::borrow::Cow;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use crate::catalog::{self, Function, Group, Holds, Part, Takes, Within};
use crate::diagnostic::{self, Problem, clipped};
use crate::limits;
use crate::syntax::*;
use crate::value::Value;

mod rules;
mod uses;

pub(crate) use rules::{is_path, options_hint, too_tall};

/// What the checks learned of a text without errors.
#[derive(Debug, Default)]
pub(crate) struct Facts {
    /// The person changes or sends something.
    pub dynamic: bool,
    /// What the parts that change a state say of it.
    pub bounds: Vec<Bounds>,
    /// It has a drawing, a scene, a plot or a sound: its card has a color of its own.
    pub art: bool,
}

#[derive(Debug)]
pub(crate) struct Bounds {
    pub state: Name,
    /// Its bind's place.
    pub span: Span,
    /// What the value of an input is one of; empty for a shape, which shows none.
    pub kinds: &'static [Takes],
    /// Of a Slider or a Step, where they are written as numbers.
    pub least: Option<f64>,
    pub most: Option<f64>,
    /// It is a Choice.
    pub choice: bool,
}

pub(crate) fn check(document: &Document, problems: &mut Vec<Problem>) -> Facts {
    let mut checker = Checker {
        document,
        problems,
        globals: vec![None; document.names.len()],
        locals: Vec::new(),
        frame: 0,
        missing: HashSet::new(),
        steps: 0,
        depth: 0,
        over: false,
        busy: Vec::new(),
        part_calls: 0,
        inputs: Vec::new(),
        bound: HashSet::new(),
        sends: Vec::new(),
        art: false,
        uses: uses::Uses::new(document),
    };
    for (i, declaration) in document.declarations.iter().enumerate() {
        checker.declaration(i, declaration);
    }
    if let Some(root) = &document.root {
        let place = Place {
            container: None,
            depth: 0,
            source: root.attribute("source").is_some(),
            chosen: None,
        };
        checker.element(root, &place);
        checker.rules(root);
    }
    let bounds = checker.inputs.iter().map(|i| Bounds {
        state: i.state,
        span: i.span,
        kinds: i.kinds,
        least: i.element.value("min").and_then(Expr::literal_number),
        most: i.element.value("max").and_then(Expr::literal_number),
        choice: &*i.element.name == "Choice",
    });
    Facts {
        dynamic: !checker.inputs.is_empty() || !checker.sends.is_empty(),
        bounds: bounds.collect(),
        art: checker.art,
    }
}

#[derive(Clone, Debug)]
enum Type {
    Any,
    Nothing,
    Number,
    Text,
    Flag,
    List(Rc<ListType>),
    Record(Rc<RecordType>),
}

#[derive(Debug)]
struct ListType {
    of: Type,
    depth: u8,
}

#[derive(Debug)]
struct RecordType {
    fields: Vec<(Arc<str>, Type)>,
    depth: u8,
}

impl Type {
    fn depth(&self) -> u8 {
        match self {
            Type::List(l) => l.depth,
            Type::Record(r) => r.depth,
            _ => 0,
        }
    }

    /// A type nested deeper than a value may be is not followed: the calculation says so.
    fn list(of: Type) -> Type {
        let depth = of.depth() + 1;
        if depth > limits::VALUE_DEPTH {
            Type::Any
        } else {
            Type::List(Rc::new(ListType { of, depth }))
        }
    }

    fn record(fields: Vec<(Arc<str>, Type)>) -> Type {
        let depth = fields.iter().map(|(_, t)| t.depth()).max().unwrap_or(0) + 1;
        if depth > limits::VALUE_DEPTH {
            Type::Any
        } else {
            Type::Record(Rc::new(RecordType { fields, depth }))
        }
    }

    fn of(takes: Takes) -> Type {
        match takes {
            Takes::Number => Type::Number,
            Takes::Text => Type::Text,
            Takes::Flag => Type::Flag,
            Takes::List => Type::list(Type::Any),
            _ => Type::Any,
        }
    }

    fn of_live(fields: &[(&str, Takes)]) -> Type {
        Type::record(
            fields
                .iter()
                .map(|(name, takes)| ((*name).into(), Type::of(*takes)))
                .collect(),
        )
    }

    fn written(&self) -> &'static str {
        match self {
            Type::Any => "値",
            Type::Nothing => "null",
            Type::Number => "数",
            Type::Text => "文字列",
            Type::Flag => "true/false",
            Type::List(_) => "並び",
            Type::Record(_) => "{ } の値",
        }
    }

    fn same_kind(&self, other: &Type) -> bool {
        std::mem::discriminant(self) == std::mem::discriminant(other)
    }

    fn is_open(&self) -> bool {
        matches!(self, Type::Any | Type::Nothing)
    }

    fn is(&self, takes: Takes) -> bool {
        match takes {
            Takes::Number => matches!(self, Type::Number),
            Takes::Text => matches!(self, Type::Text),
            Takes::Flag => matches!(self, Type::Flag),
            Takes::List => matches!(self, Type::List(_)),
            Takes::Record => matches!(self, Type::Record(_)),
            _ => true,
        }
    }
}

fn field<'t>(fields: &'t [(Arc<str>, Type)], name: &str) -> Option<&'t Type> {
    fields.iter().find(|(n, _)| &**n == name).map(|(_, t)| t)
}

#[derive(Clone, Debug)]
struct Global {
    /// Its place in the declarations.
    declaration: usize,
    ty: Type,
}

#[derive(Debug)]
struct Local {
    name: Name,
    ty: Type,
    /// The state it is given as: a function that returns parts may bind it.
    state: Option<Name>,
}

/// A part that changes a state.
struct Input<'a> {
    element: &'a Element,
    state: Name,
    /// Its bind's place.
    span: Span,
    kinds: &'static [Takes],
}

/// Where a part is.
#[derive(Clone)]
struct Place {
    /// The part it is in, over the repetitions and conditions; none outermost.
    container: Option<&'static Part>,
    depth: usize,
    /// Whether what it is in says its source.
    source: bool,
    /// Of an option: the type of the state it is chosen for.
    chosen: Option<Type>,
}

/// The fields one step looks through.
const FIELDS_STEP: usize = 16;
/// The steps a diagnostic takes: its words are made each time, also where it is told already.
const TOLD_STEPS: u32 = 8;
/// The characters of a name a message has: one as long as the text would be copied each time.
const SHOWN: usize = 80;

fn shown(name: &str) -> Cow<'_, str> {
    clipped(name, SHOWN)
}

struct Checker<'a, 'p> {
    document: &'a Document,
    problems: &'p mut Vec<Problem>,
    /// By name; what is declared so far.
    globals: Vec<Option<Global>>,
    locals: Vec<Local>,
    /// The first of the locals that are seen: a function sees only its own.
    frame: usize,
    /// The names said to be missing.
    missing: HashSet<Name>,
    steps: u32,
    depth: u32,
    /// The checks have taken too long: nothing more is followed.
    over: bool,
    /// The functions being called.
    busy: Vec<Name>,
    part_calls: usize,
    inputs: Vec<Input<'a>>,
    /// The states of the inputs, the shapes that are pressed apart.
    bound: HashSet<Name>,
    sends: Vec<&'a Element>,
    art: bool,
    uses: uses::Uses<'a>,
}

impl<'a> Checker<'a, '_> {
    fn error(&mut self, code: &'static str, span: Span, message: impl Into<String>, hint: impl Into<String>) {
        self.tell(Problem::error(code, span, message, hint));
    }

    /// An error whose hint is looked for among what there is: only for one that is kept.
    fn error_with(&mut self, code: &'static str, span: Span, message: String, hint: impl FnOnce(&mut Self) -> String) {
        let problem = Problem::error(code, span, message, "");
        if diagnostic::keeps(self.problems, &problem) {
            let hint = hint(self);
            self.tell(problem.hinted(&hint));
        } else {
            self.steps = self.steps.saturating_add(TOLD_STEPS);
        }
    }

    fn tell(&mut self, problem: Problem) {
        self.steps = self.steps.saturating_add(TOLD_STEPS);
        diagnostic::add(self.problems, problem);
    }

    /// "〜 のことですか" for the one of `all` nearest to `name`, or `otherwise`. Each one is a step.
    fn perhaps(&mut self, name: &str, all: Vec<&str>, span: Span, otherwise: String) -> String {
        if self.spend_on(all.len() * FIELDS_STEP, span) {
            diagnostic::perhaps(name, all, otherwise)
        } else {
            otherwise
        }
    }

    fn warn(&mut self, code: &'static str, span: Span, message: impl Into<String>, hint: impl Into<String>) {
        self.tell(Problem::warning(code, span, message, hint));
    }

    fn text(&self, name: Name) -> &'a str {
        self.document.text(name)
    }

    fn declared(&self, name: Name) -> Option<&'a Declaration> {
        let global = self.globals.get(name.index())?.as_ref()?;
        self.document.declarations.get(global.declaration)
    }

    fn local(&self, name: Name) -> Option<&Local> {
        self.locals[self.frame..].iter().rev().find(|l| l.name == name)
    }

    /// Counts a step: whether the checks may go on.
    fn spend(&mut self, span: Span) -> bool {
        self.spend_on(0, span)
    }

    /// A step, and those of `fields` fields that are looked through.
    fn spend_on(&mut self, fields: usize, span: Span) -> bool {
        let steps = u32::try_from(1 + fields / FIELDS_STEP).unwrap_or(u32::MAX);
        self.steps = self.steps.saturating_add(steps);
        if !self.over && (self.steps > limits::STEPS || self.depth > limits::CALLS) {
            self.over = true;
            self.error(
                "D09",
                span,
                "式が込み入りすぎています。",
                "関数の中で関数を呼ぶ段や、くり返しの中の計算を減らします",
            );
        }
        !self.over
    }

    // ---- declarations ----

    fn declaration(&mut self, index: usize, d: &'a Declaration) {
        let name = self.text(d.name);
        if self.declared(d.name).is_some() {
            self.error(
                "T05",
                d.span,
                format!("「{name}」を 2 回宣言しています。"),
                "どちらかの名前を変えます",
            );
        }
        if catalog::find(name).is_some() {
            self.error(
                "T05",
                d.span,
                format!("「{name}」は部品の名前なので、宣言に使えません。"),
                "小文字で始まる別の名前にします",
            );
        }
        let ty = if d.lambda().is_some() && d.keyword == Keyword::Let {
            if Function::from_name(name).is_some() || is_live(name) {
                self.error(
                    "T05",
                    d.span,
                    format!("「{name}」は決まった関数の名前なので、使えません。"),
                    "別の名前にします",
                );
            }
            Type::Any
        } else if d.keyword == Keyword::Live {
            self.live(d)
        } else {
            self.ty(&d.value)
        };
        if matches!(d.keyword, Keyword::Data | Keyword::State) {
            self.only_data(d);
        }
        self.globals[d.name.index()] = Some(Global { declaration: index, ty });
    }

    /// What `data` and `state` say is there before anything is calculated.
    fn only_data(&mut self, d: &'a Declaration) {
        for name in self.uses.of(&d.value) {
            if let Some(used) = self.declared(name).filter(|u| u.keyword != Keyword::Data) {
                let message = match used.lambda() {
                    Some(_) => format!(
                        "{} の値に、自分で作った関数「{}」は使えません。",
                        d.keyword.written(),
                        self.text(name)
                    ),
                    None => format!("{} の値に「{}」は使えません。", d.keyword.written(), self.text(name)),
                };
                self.error("T07", d.span, message, "計算した値は let で宣言します");
            }
        }
    }

    fn live(&mut self, d: &'a Declaration) -> Type {
        const SOURCES: &str = "live pr = github(\"所有者/リポジトリ#番号\")・live s = session()・live t = clock(速さ)・live at = sound() のどれかで書きます";
        let Some(call) = d.source() else {
            if !matches!(d.value.kind, ExprKind::Lost) {
                self.error("T06", d.span, "live の元が読めません。", SOURCES);
            }
            return Type::Any;
        };
        let span = d.value.span;
        match self.text(call.name) {
            "clock" => {
                match call.arguments.as_slice() {
                    [speed] => {
                        let ty = self.ty(speed);
                        if !ty.is(Takes::Number) && !ty.is_open() {
                            let message = format!(
                                "clock( ) に渡すのは、1 秒に進める量（数）です（{}が来ています）。",
                                ty.written()
                            );
                            self.error("T06", speed.span, message, "live t = clock(moving ? 1 : 0)");
                        }
                    }
                    _ => {
                        self.error(
                            "T06",
                            span,
                            "clock( ) には、1 秒に進める量を 1 つ渡します。",
                            "live t = clock(moving ? 1 : 0)",
                        );
                    }
                }
                Type::Number
            }
            "sound" => {
                if !call.arguments.is_empty() {
                    self.error(
                        "T06",
                        span,
                        "sound( ) には何も渡しません。",
                        "live at = sound() と書きます",
                    );
                }
                Type::Number
            }
            "session" => {
                if !call.arguments.is_empty() {
                    self.error(
                        "T06",
                        span,
                        "session( ) には何も渡しません。",
                        "live s = session() と書きます",
                    );
                }
                Type::of_live(catalog::SESSION)
            }
            "github" => {
                let to = match call.arguments.as_slice() {
                    [one] => one.literal_text(),
                    _ => None,
                };
                if !to.is_some_and(is_pull_request) {
                    self.error(
                        "T06",
                        span,
                        "github( ) に渡すのは \"所有者/リポジトリ#番号\" です。",
                        "live pr = github(\"4rtofl/Gasho.GPUI#636\") のように、文字列で書きます",
                    );
                }
                Type::of_live(catalog::GITHUB)
            }
            _ => {
                self.error("T06", d.span, "live の元が読めません。", SOURCES);
                Type::Any
            }
        }
    }

    // ---- expressions ----

    fn ty(&mut self, e: &'a Expr) -> Type {
        if !self.spend(e.span) {
            return Type::Any;
        }
        self.depth += 1;
        let ty = self.ty_of(e);
        self.depth -= 1;
        ty
    }

    fn ty_of(&mut self, e: &'a Expr) -> Type {
        match &e.kind {
            ExprKind::Lost => Type::Any,
            ExprKind::Literal(v) => match v {
                Value::Number(_) => Type::Number,
                Value::Text(_) => Type::Text,
                Value::Flag(_) => Type::Flag,
                _ => Type::Nothing,
            },
            ExprKind::Template(parts) => {
                for p in parts {
                    let ty = self.ty(p);
                    self.speakable(&ty, p.span, true);
                }
                Type::Text
            }
            ExprKind::List(items) => {
                let mut of: Option<Type> = None;
                for i in items {
                    let ty = self.ty(i);
                    of = Some(match of {
                        Some(before) => self.join(before, ty),
                        None => ty,
                    });
                }
                Type::list(of.unwrap_or(Type::Any))
            }
            ExprKind::Record(fields) => {
                if !self.spend_on(fields.len() * fields.len(), e.span) {
                    return Type::Any;
                }
                let mut out: Vec<(Arc<str>, Type)> = Vec::with_capacity(fields.len());
                for (name, value) in fields {
                    let ty = self.ty(value);
                    match out.iter_mut().find(|(n, _)| n == name) {
                        Some(field) => field.1 = ty,
                        None => out.push((name.clone(), ty)),
                    }
                }
                Type::record(out)
            }
            ExprKind::Name(name) => self.name(*name, e.span),
            ExprKind::Field(of, name) => {
                let ty = self.ty(of);
                self.field(&ty, name, e.span)
            }
            ExprKind::Index(two) => {
                let [of, index] = &**two;
                let ty = self.ty(of);
                let by = self.ty(index);
                match (&ty, index.literal_text()) {
                    (Type::Record(_) | Type::List(_), Some(name)) => self.field(&ty, name, index.span),
                    (Type::List(l), None) => {
                        self.want(&by, Takes::Number, index.span, "[ ] の番号");
                        l.of.clone()
                    }
                    _ => Type::Any,
                }
            }
            ExprKind::Not(of) => {
                self.ty(of);
                Type::Flag
            }
            ExprKind::Negate(of) => {
                let ty = self.ty(of);
                self.want(&ty, Takes::Number, of.span, "- の後ろ");
                Type::Number
            }
            ExprKind::If(three) => {
                let [test, then, otherwise] = &**three;
                self.ty(test);
                let then = self.ty(then);
                let otherwise = self.ty(otherwise);
                self.join(then, otherwise)
            }
            ExprKind::Binary(operator, two) => self.binary(*operator, two, e.span),
            ExprKind::Call(call) => self.call(call, e.span),
            ExprKind::Method(of, name, arguments) => self.method(of, name, arguments, e.span),
            ExprKind::Lambda(_) => {
                self.error(
                    "S05",
                    e.span,
                    "「x => 式」は .filter( )・.map( )・.scan( ) の中か、let 名前 = (x) => 式 でだけ書けます。",
                    "値になる式を書きます",
                );
                Type::Any
            }
        }
    }

    /// The type of what is one or the other.
    fn join(&mut self, a: Type, b: Type) -> Type {
        if !self.spend(Span::default()) {
            return Type::Any;
        }
        match (a, b) {
            (Type::Nothing, other) | (other, Type::Nothing) => other,
            (Type::List(a), Type::List(b)) => {
                if Rc::ptr_eq(&a, &b) {
                    return Type::List(a);
                }
                // An empty list says nothing of its items.
                Type::list(match (&a.of, &b.of) {
                    (Type::Any, other) | (other, Type::Any) => other.clone(),
                    (a, b) => self.join(a.clone(), b.clone()),
                })
            }
            (Type::Record(a), Type::Record(b)) => {
                if Rc::ptr_eq(&a, &b) {
                    return Type::Record(a);
                }
                if !self.spend_on((a.fields.len() + 1) * (b.fields.len() + 1), Span::default()) {
                    return Type::Any;
                }
                let mut fields = a.fields.clone();
                for (name, ty) in &b.fields {
                    match fields.iter().position(|(n, _)| n == name) {
                        Some(i) => fields[i].1 = self.join(fields[i].1.clone(), ty.clone()),
                        None => fields.push((name.clone(), ty.clone())),
                    }
                }
                Type::record(fields)
            }
            (a, b) if a.same_kind(&b) => a,
            _ => Type::Any,
        }
    }

    fn name(&mut self, name: Name, span: Span) -> Type {
        if let Some(local) = self.local(name) {
            return local.ty.clone();
        }
        let text = self.text(name);
        if let Some(d) = self.declared(name) {
            if let Some(lambda) = d.lambda() {
                let message = format!("「{}」は関数です。", shown(text));
                let hint = format!("{} と呼びます", self.shown_call(name, lambda));
                self.error("T04", span, message, hint);
                return Type::Any;
            }
            return self.globals[name.index()].as_ref().map_or(Type::Any, |g| g.ty.clone());
        }
        if self.missing.insert(name) {
            let later = self.document.declarations.iter().any(|d| d.name == name);
            if later {
                let message = format!("「{}」は、ここより後で宣言しています。", shown(text));
                let hint = format!("{} の宣言を、使う所より前に移します", shown(text));
                self.error("T01", span, message, hint);
            } else {
                let message = format!("「{}」という名前はありません。", shown(text));
                self.error_with("T01", span, message, |c| {
                    c.names_near(text, span, |_| true, "先に data・state・let で宣言します".to_owned())
                });
            }
        }
        Type::Any
    }

    /// A hint to the name nearest to `text` of those seen here.
    fn names_near(&mut self, text: &str, span: Span, keep: impl Fn(&Declaration) -> bool, otherwise: String) -> String {
        let declared = self
            .document
            .declarations
            .iter()
            .filter(|d| keep(d) && self.declared(d.name).is_some())
            .map(|d| self.text(d.name));
        let locals = self.locals[self.frame..].iter().map(|l| self.text(l.name));
        let all = declared.chain(locals).collect();
        self.perhaps(text, all, span, otherwise)
    }

    fn shown_call(&self, name: Name, lambda: &Lambda) -> String {
        let parameters: Vec<_> = lambda.parameters.iter().map(|p| shown(self.text(*p))).collect();
        format!("{}({})", shown(self.text(name)), parameters.join(", "))
    }

    fn field(&mut self, of: &Type, name: &str, span: Span) -> Type {
        if name == "length" && matches!(of, Type::List(_) | Type::Text | Type::Any) {
            return Type::Number;
        }
        let (record, list) = match of {
            Type::List(l) => (&l.of, true),
            other => (other, false),
        };
        if let Type::Record(r) = record
            && !self.spend_on(r.fields.len(), span)
        {
            return Type::Any;
        }
        match record {
            Type::Record(r) => match field(&r.fields, name) {
                Some(ty) if list => Type::list(ty.clone()),
                Some(ty) => ty.clone(),
                None => {
                    let message = format!("「{}」という項目はありません。", shown(name));
                    self.error_with("T02", span, message, |c| {
                        let all: Vec<&str> = r.fields.iter().map(|(n, _)| &**n).collect();
                        let first: Vec<_> = all.iter().take(8).map(|n| shown(n)).collect();
                        let otherwise = format!("あるのは {} です", first.join("・"));
                        c.perhaps(name, all, span, otherwise)
                    });
                    Type::Any
                }
            },
            Type::Number | Type::Text | Type::Flag => {
                let what = if list {
                    format!("{}の並び", record.written())
                } else {
                    record.written().into()
                };
                self.error(
                    "T02",
                    span,
                    format!("{what}に「{}」という項目はありません。", shown(name)),
                    "{ 名前: 値 } の値から引きます",
                );
                Type::Any
            }
            _ => Type::Any,
        }
    }

    fn want(&mut self, ty: &Type, takes: Takes, span: Span, place: &str) {
        // Nothing where a text is asked is an empty one; where a number is, the calculation has no answer.
        if ty.is(takes) || matches!(ty, Type::Any) || (matches!(ty, Type::Nothing) && takes != Takes::Number) {
            return;
        }
        let hint = match (takes, ty) {
            (Takes::Number, Type::List(_)) => "sum(並び.項目) か count(並び) で数にします",
            (Takes::Number, Type::Text) => "数を \" \" で囲まずに書きます",
            (Takes::Text, Type::Number | Type::Flag) => "`${値}` と書くと文字列になります",
            (Takes::Text, Type::List(_)) => "join(並び, \"、\") で文字列にします",
            (Takes::Flag, _) => "比べる式（値 == 1・count(並び) > 0 など）で書きます",
            (Takes::List, _) => "[ ] で書くか、range(0, 回数) で並びを作ります",
            _ => "渡す値を直します",
        };
        let message = format!("{place}は{}です（{}が来ています）。", takes.describe(), ty.written());
        self.error("T03", span, message, hint);
    }

    /// Whether a value can be part of words; a list can in `…`, where it is joined.
    fn speakable(&mut self, ty: &Type, span: Span, lists: bool) {
        match ty {
            Type::List(_) if !lists => {
                self.error(
                    "T03",
                    span,
                    "並びは、そのまま文に出せません。",
                    "join(並び, \"、\") か <Each> を使います",
                );
            }
            Type::Record(_) => {
                self.error(
                    "T03",
                    span,
                    "{ } の値は、そのまま文に出せません。",
                    "値.項目 で、出す項目を選びます",
                );
            }
            _ => {}
        }
    }

    fn binary(&mut self, operator: Operator, two: &'a [Expr; 2], span: Span) -> Type {
        let left = self.ty(&two[0]);
        let right = self.ty(&two[1]);
        let written = operator.written();
        match operator {
            Operator::And | Operator::Or => return self.join(left, right),
            Operator::Equal | Operator::Unequal => {
                if !left.same_kind(&right) && !left.is_open() && !right.is_open() {
                    let message = format!("{}と{}を比べています。", left.written(), right.written());
                    self.error("T03", span, message, "いつも同じにならない比べ方です。種類をそろえます");
                }
                return Type::Flag;
            }
            Operator::Add if matches!(left, Type::Text) || matches!(right, Type::Text) => return Type::Text,
            _ => {}
        }
        if matches!(left, Type::List(_)) || matches!(right, Type::List(_)) {
            self.error(
                "T03",
                span,
                format!("並びに {written} は使えません。"),
                "sum(並び.項目) か 並び.map(x => 式) で計算します",
            );
        } else {
            self.want(&left, Takes::Number, two[0].span, &format!("{written} の左"));
            self.want(&right, Takes::Number, two[1].span, &format!("{written} の右"));
        }
        if operator.compares() { Type::Flag } else { Type::Number }
    }

    /// The function a call names, when it is one of the text's own.
    fn own_function(&self, call: &Call) -> Option<&'a Lambda> {
        self.declared(call.name).and_then(Declaration::lambda)
    }

    /// Whether as many values are given as `lambda` takes, and it is not calling itself.
    fn callable(&mut self, call: &Call, lambda: &Lambda, span: Span) -> bool {
        let text = shown(self.text(call.name));
        if self.busy.contains(&call.name) {
            self.error(
                "T04",
                span,
                format!("関数「{text}」は、自分を呼べません。"),
                "くり返しは range(0, 回数).scan(初め, (前, i) => 次) で書きます",
            );
            return false;
        }
        let (takes, given) = (lambda.parameters.len(), call.arguments.len());
        if takes != given {
            let message = format!("{text}( ) に渡す値は {takes} つです（{given} つあります）。");
            let hint = format!("{} と呼びます", self.shown_call(call.name, lambda));
            self.error("T04", span, message, hint);
            return false;
        }
        true
    }

    /// Runs `body` where only the function's own names are seen, with what is given to it.
    fn in_function<T>(&mut self, call: &'a Call, lambda: &Lambda, body: impl FnOnce(&mut Self) -> T) -> T {
        let mut given = Vec::with_capacity(call.arguments.len());
        for (name, argument) in lambda.parameters.iter().zip(&call.arguments) {
            let ty = self.ty(argument);
            given.push(Local {
                name: *name,
                ty,
                state: self.state_of(argument),
            });
        }
        let (start, frame) = (self.locals.len(), self.frame);
        self.locals.extend(given);
        self.frame = start;
        self.busy.push(call.name);
        let out = body(self);
        self.busy.pop();
        self.locals.truncate(start);
        self.frame = frame;
        out
    }

    /// The state an expression is, when it is only its name.
    fn state_of(&self, e: &Expr) -> Option<Name> {
        let ExprKind::Name(name) = e.kind else { return None };
        match self.local(name) {
            Some(local) => local.state,
            None => self
                .declared(name)
                .filter(|d| d.keyword == Keyword::State)
                .map(|d| d.name),
        }
    }

    fn call(&mut self, call: &'a Call, span: Span) -> Type {
        let text = self.text(call.name);
        if let Some(lambda) = self.own_function(call) {
            let Body::Value(body) = &lambda.body else {
                self.error(
                    "T04",
                    span,
                    format!("「{}」は部品を返す関数です。値としては使えません。", shown(text)),
                    format!("部品を並べる所に {{{}(…)}} と書きます", shown(text)),
                );
                return Type::Any;
            };
            if !self.callable(call, lambda, span) {
                return Type::Any;
            }
            return self.in_function(call, lambda, |c| c.ty(body));
        }
        let given: Vec<Type> = call.arguments.iter().map(|a| self.ty(a)).collect();
        if is_live(text) {
            let message = format!("{text}( ) は live の宣言でだけ使えます。");
            self.error(
                "T04",
                span,
                message,
                format!("live 名前 = {text}(…) と宣言して、その名前を使います"),
            );
            return Type::Any;
        }
        let Some(function) = call.function else {
            let message = format!("「{}」という関数はありません。", shown(text));
            self.error_with("T04", span, message, |c| {
                let own = c.document.declarations.iter().filter(|d| d.lambda().is_some());
                let own = own.map(|d| c.text(d.name));
                let all = Function::NAMES.iter().copied().chain(own).collect();
                let otherwise = format!("使えるのは {} です", Function::NAMES.join("・"));
                c.perhaps(text, all, span, otherwise)
            });
            return Type::Any;
        };
        self.function(function, &given, &call.arguments, span)
    }

    fn function(&mut self, function: Function, given: &[Type], arguments: &'a [Expr], span: Span) -> Type {
        let name = function.name();
        let (takes, needed) = function.takes();
        let most = if function.takes_many() { usize::MAX } else { takes.len() };
        if given.len() < needed || given.len() > most {
            let wanted = if needed == most {
                format!("{needed} 個")
            } else if most == usize::MAX {
                format!("{needed} 個以上")
            } else {
                format!("{needed}〜{most} 個")
            };
            let message = format!("{name} の引数は {wanted}です（{} 個あります）。", given.len());
            let all: Vec<String> = takes.iter().map(|t| t.describe()).collect();
            self.error("T04", span, message, format!("{name}({}) と書きます", all.join(", ")));
        }
        for ((ty, takes), argument) in given.iter().zip(takes).zip(arguments) {
            if *takes != Takes::Any {
                self.want(ty, *takes, argument.span, &format!("{name} に渡すの"));
            }
        }
        let numbers = matches!(function, Function::Sum | Function::Avg | Function::Min | Function::Max);
        if numbers
            && let (Some(Type::List(l)), Some(argument)) = (given.first(), arguments.first())
            && !matches!(l.of, Type::Number | Type::Any | Type::Nothing)
        {
            let message = format!("{name} に渡すのは数の並びです（{}の並びです）。", l.of.written());
            self.error(
                "T03",
                argument.span,
                message,
                format!("{name}(並び.項目) のように、数の項目を選びます"),
            );
        }
        match function {
            Function::Range => Type::list(Type::Number),
            f => Type::of(f.gives()),
        }
    }

    fn method(&mut self, of: &'a Expr, name: &str, arguments: &'a [Expr], span: Span) -> Type {
        if let ExprKind::Name(object) = of.kind {
            let object_text = self.text(object);
            let foreign = matches!(
                object_text,
                "Math" | "Object" | "Number" | "JSON" | "Date" | "Array" | "String"
            );
            if foreign && self.local(object).is_none() && self.declared(object).is_none() {
                let hint = match Function::from_name(name) {
                    Some(_) => format!("{name}(…) と書きます"),
                    None => format!("使えるのは {} です", Function::NAMES.join("・")),
                };
                let message = format!("{object_text}.{}() は使えません。", shown(name));
                self.error("T04", span, message, hint);
                self.arguments_only(arguments);
                return Type::Any;
            }
        }
        let ty = self.ty(of);
        let item = match &ty {
            Type::List(l) => l.of.clone(),
            _ => Type::Any,
        };
        if !matches!(name, "filter" | "map" | "scan") {
            self.error(
                "T04",
                span,
                format!("「.{}()」は使えません。", shown(name)),
                catalog::method_hint(name),
            );
            self.arguments_only(arguments);
            return Type::Any;
        }
        if !matches!(ty, Type::List(_) | Type::Any) {
            let message = format!(".{name}() は並びに使います（{}です）。", ty.written());
            self.error("T03", span, message, "回数なら range(0, 回数) で並びにします");
        }
        let lambda = |e: &'a Expr| match &e.kind {
            ExprKind::Lambda(l) => Some(&**l),
            _ => None,
        };
        if name == "scan" {
            let (Some(first), Some(next)) = (arguments.first(), arguments.get(1).and_then(lambda)) else {
                self.error(
                    "T04",
                    span,
                    ".scan( ) には、初めの値と「(前の値, x) => 次の値」を渡します。",
                    "range(0, 5).scan({ lo: 0, hi: 15 }, (s, i) => ({ … }))",
                );
                return Type::list(Type::Any);
            };
            let before = self.ty(first);
            let after = self.lambda(next, &[before.clone(), item], span);
            if !before.is_open() && !after.is_open() && !before.same_kind(&after) {
                let message = format!(
                    "次の値は、初めの値と同じ形にします（初めは{}、次は{}です）。",
                    before.written(),
                    after.written()
                );
                self.error("T03", arguments[1].span, message, "初めの値か、=> の後ろを直します");
            }
            let of = self.join(before, after);
            return Type::list(of);
        }
        let Some(each) = arguments.first().and_then(lambda) else {
            let message = format!(".{name}( ) には「x => 式」を渡します。");
            self.error("T04", span, message, format!("並び.{name}(x => 式) と書きます"));
            return Type::list(Type::Any);
        };
        let out = self.lambda(each, &[item.clone(), Type::Number], span);
        Type::list(if name == "filter" { item } else { out })
    }

    /// Follows what is given to a function there is not, for its own errors.
    fn arguments_only(&mut self, arguments: &'a [Expr]) {
        for a in arguments {
            if !matches!(a.kind, ExprKind::Lambda(_)) {
                self.ty(a);
            }
        }
    }

    /// What `x => …` gives, where the names around it are seen too.
    fn lambda(&mut self, lambda: &'a Lambda, given: &[Type], span: Span) -> Type {
        let Body::Value(body) = &lambda.body else {
            self.error(
                "T04",
                span,
                "並びから部品は作れません。",
                "<Each of={並び} as=\"x\">…</Each> でくり返します",
            );
            return Type::Any;
        };
        if lambda.parameters.len() > given.len() {
            let message = format!("=> の前に書ける名前は {} つまでです。", given.len());
            self.error("T04", span, message, "(x, i) => 式 と書きます。i は 0 からの番号です");
        }
        let start = self.locals.len();
        for (i, name) in lambda.parameters.iter().enumerate() {
            let ty = given.get(i).cloned().unwrap_or(Type::Any);
            self.locals.push(Local {
                name: *name,
                ty,
                state: None,
            });
        }
        let ty = self.ty(body);
        self.locals.truncate(start);
        ty
    }

    // ---- parts ----

    fn element(&mut self, el: &'a Element, place: &Place) {
        if !self.spend(el.span) {
            return;
        }
        if place.depth > limits::DEPTH {
            let message = format!("部品の入れ子が深すぎます（{} 段まで）。", limits::DEPTH);
            self.error("D09", el.span, message, "Section や Stack を減らして、平らに並べます");
            return;
        }
        let Some(part) = el.part else {
            let message = format!("<{}> という部品はありません。", shown(&el.name));
            self.error_with("T08", el.span, message, |c| match catalog::part_hint(&el.name) {
                Some(hint) => format!("{hint} を使います"),
                None => {
                    let all = catalog::PARTS.iter().map(|p| p.name).collect();
                    let fitting = catalog::names(|p| fits(p, place.container).is_none());
                    c.perhaps(&el.name, all, el.span, format!("使えるのは {fitting} です"))
                }
            });
            for child in el.parts() {
                self.element(
                    child,
                    &Place {
                        depth: place.depth + 1,
                        ..place.clone()
                    },
                );
            }
            return;
        };
        if let Some((code, message, hint)) = fits(part, place.container) {
            self.error(code, el.span, message, hint);
        }
        if matches!(part.name, "Canvas" | "Scene" | "Plot" | "Sound") {
            self.art = true;
        }
        // Each attribute is looked for among those before it.
        if !self.spend_on(el.attributes.len() * el.attributes.len() / 4, el.span) {
            return;
        }
        let mut of = Type::Any;
        let mut chosen = None;
        for (i, a) in el.attributes.iter().enumerate() {
            if el.attributes[..i].iter().any(|b| b.name == a.name) {
                let message = format!("{} が 2 回あります。", shown(&a.name));
                self.error("T09", a.span, message, "1 つにします");
            }
            let Some(attribute) = part.attribute(&a.name) else {
                self.no_attribute(part, a);
                continue;
            };
            match attribute.takes {
                Takes::State(kinds) => chosen = self.bind(el, part, a, kinds),
                Takes::Name => {
                    if el.item.is_none() {
                        self.error(
                            "T11",
                            a.value.span,
                            "as には、1 つずつの値に付ける名前を書きます。",
                            "as=\"x\" のように、英字で始まる文字列で書きます",
                        );
                    }
                }
                takes => {
                    let ty = self.ty(&a.value);
                    self.attribute(el, attribute, a, &ty);
                    if &*a.name == "of" {
                        of = ty;
                    } else if takes == Takes::Any && part.name == "Option" {
                        self.option_value(&ty, a.value.span, place.chosen.as_ref());
                    }
                }
            }
        }
        for attribute in part.attributes().filter(|a| a.required) {
            if !self.document.cut && el.attribute(attribute.name).is_none() {
                let hint = match (attribute.takes, attribute.name) {
                    (Takes::State(_), _) => "bind={state の名前} を書きます".to_owned(),
                    (_, "label") => "label=\"…\" に、何を変えるのか・何の絵なのかが分かる名前を書きます".to_owned(),
                    (takes, name) => format!("{name} に{}を書きます", takes.describe()),
                };
                self.error(
                    "T12",
                    el.span,
                    format!("<{}> に {} がありません。", el.name, attribute.name),
                    hint,
                );
            }
        }
        self.part_rules(el, part, place);

        let start = self.locals.len();
        if let Some((item, index)) = el.item {
            let ty = match &of {
                Type::List(l) => l.of.clone(),
                _ => Type::Any,
            };
            self.locals.push(Local {
                name: item,
                ty,
                state: None,
            });
            self.locals.push(Local {
                name: index,
                ty: Type::Number,
                state: None,
            });
        }
        let within = Place {
            container: if part.within == Within::Anywhere {
                place.container
            } else {
                Some(part)
            },
            depth: place.depth + 1,
            source: place.source || el.attribute("source").is_some(),
            chosen: chosen.or_else(|| place.chosen.clone()),
        };
        self.children(el, part, &within);
        self.locals.truncate(start);
    }

    fn children(&mut self, el: &'a Element, part: &'static Part, within: &Place) {
        let holds = within.container.map_or(Holds::Parts, |c| c.holds);
        let words = matches!(holds, Holds::Words | Holds::Parts);
        for child in &el.children {
            match child {
                Child::Part(e) => self.element(e, within),
                Child::Words(text, span) => {
                    if !words && !text.trim().is_empty() {
                        self.no_words(within, *span);
                    }
                }
                Child::Value(e) => {
                    if let ExprKind::Call(call) = &e.kind
                        && let Some(lambda) = self.own_function(call)
                        && let Body::Part(body) = &lambda.body
                    {
                        self.part_call(call, lambda, body, e.span, within);
                        continue;
                    }
                    if !words {
                        self.no_words(within, e.span);
                    }
                    let ty = self.ty(e);
                    self.speakable(&ty, e.span, false);
                }
            }
        }
        if el.children.is_empty() && !self.document.cut {
            match part.holds {
                Holds::Words => {
                    let message = format!("<{}> の中身がありません。", el.name);
                    self.error(
                        "T12",
                        el.span,
                        message,
                        format!("<{0}>文</{0}> と、間に文を書きます", el.name),
                    );
                }
                Holds::Nothing => {}
                _ if part.name == "Row" => {}
                _ => {
                    let message = format!("<{}> の中身が空です。", el.name);
                    self.warn("D08", el.span, message, "中に部品を置くか、この部品を消します");
                }
            }
        }
    }

    fn no_words(&mut self, within: &Place, span: Span) {
        let name = within.container.map_or("", |c| c.name);
        let hint = match name {
            "Canvas" | "Group" => "絵の中の文は <Label x={…} y={…}>文</Label> と書きます",
            "Scene" | "Body" => "立体の中の文は <Mark x={…} y={…} z={…}>文</Mark> と書きます",
            _ => "文を消すか、この部品の外に <Text> で書きます",
        };
        self.error("T08", span, format!("<{name}> の中に文は置けません。"), hint);
    }

    /// Parts a function returns, where they are used.
    fn part_call(&mut self, call: &'a Call, lambda: &'a Lambda, body: &'a Element, span: Span, within: &Place) {
        self.part_calls += 1;
        if self.part_calls > limits::PART_CALLS {
            if self.part_calls == limits::PART_CALLS + 1 {
                let message = format!("部品を返す関数を使いすぎています（{} 回まで）。", limits::PART_CALLS);
                self.error("D09", span, message, "<Each> でくり返します");
            }
            return;
        }
        if self.callable(call, lambda, span) {
            self.in_function(call, lambda, |c| c.element(body, within));
        }
    }

    fn no_attribute(&mut self, part: &'static Part, a: &'a Attribute) {
        let message = format!("<{}> に {} という属性はありません。", part.name, shown(&a.name));
        self.error_with("T09", a.span, message, |c| match catalog::attribute_hint(&a.name) {
            Some(hint) => hint.to_owned(),
            None => {
                let all: Vec<&str> = part.attributes().map(|a| a.name).collect();
                if all.is_empty() {
                    return "この部品に属性はありません。消します".to_owned();
                }
                let otherwise = format!("使えるのは {} です", all.join("・"));
                c.perhaps(&a.name, all, a.span, otherwise)
            }
        });
        if !matches!(a.value.kind, ExprKind::Lambda(_)) {
            self.ty(&a.value);
        }
    }

    /// The state a part is bound to: its type.
    fn bind(
        &mut self,
        el: &'a Element,
        part: &'static Part,
        a: &'a Attribute,
        kinds: &'static [Takes],
    ) -> Option<Type> {
        let span = a.value.span;
        let name = match &a.value.kind {
            ExprKind::Lost => return None,
            ExprKind::Name(name) => *name,
            ExprKind::Literal(v) => {
                let message = "bind に渡すのは、値でなく state の名前です。".to_owned();
                self.error_with("T10", span, message, |c| {
                    let declarations = &c.document.declarations;
                    let looked = c.spend_on(declarations.len(), span);
                    let there = |t: &&str| looked && declarations.iter().any(|d| c.text(d.name) == *t);
                    match v.as_text().filter(there) {
                        Some(text) => format!("bind={{{text}}} と書きます"),
                        None => "bind={state の名前} と書きます".to_owned(),
                    }
                });
                return None;
            }
            _ => {
                self.error(
                    "T10",
                    span,
                    "bind には state の名前だけを書きます。",
                    "計算した値は let で作り、bind には元の state を書きます",
                );
                return None;
            }
        };
        let text = self.text(name);
        let Some(state) = self.state_of(&a.value) else {
            if self.local(name).is_some() {
                let message = format!("「{text}」は state ではありません。");
                self.error("T10", span, message, "bind できるのは、state の名前だけです");
            } else if let Some(d) = self.declared(name) {
                let message = format!(
                    "「{text}」は {} です。bind できるのは state だけです。",
                    d.keyword.written()
                );
                self.error("T10", span, message, format!("state {text} = 初めの値 と宣言します"));
            } else {
                let message = format!("「{}」という state がありません。", shown(text));
                self.error_with("T10", span, message, |c| {
                    let otherwise = format!("state {} = 初めの値 を先に書きます", shown(text));
                    c.names_near(text, span, |d| d.keyword == Keyword::State, otherwise)
                });
            }
            return None;
        };
        let ty = self.globals[state.index()].as_ref().map_or(Type::Any, |g| g.ty.clone());
        let fits = ty.is_open() || kinds.iter().any(|k| ty.is(*k));
        if !fits {
            let wanted: Vec<String> = kinds.iter().map(|k| k.describe()).collect();
            let message = format!(
                "<{}> につなぐ state は{}です（{}です）。",
                part.name,
                wanted.join("か"),
                ty.written()
            );
            self.error(
                "T10",
                span,
                message,
                format!("state {} の初めの値の種類を変えます", self.text(state)),
            );
        }
        if part.is_input() && matches!(ty, Type::Nothing) {
            let (message, hint) = valueless(self.text(state));
            self.error("T10", span, message, hint);
        }
        if part.is_input() && !self.bound.insert(state) {
            let message = format!("「{}」に 2 つの部品がつながっています。", self.text(state));
            self.error("T10", span, message, "部品ごとに別の state を用意します");
        }
        self.inputs.push(Input {
            element: el,
            state,
            span,
            kinds: if part.is_input() { kinds } else { &[] },
        });
        // The options are not measured by a state that is wrong itself.
        fits.then_some(ty)
    }

    fn option_value(&mut self, ty: &Type, span: Span, chosen: Option<&Type>) {
        match ty {
            Type::List(_) | Type::Record(_) => {
                let message = format!("value に{}は書けません。", ty.written());
                self.error("T03", span, message, "文字列か数を書きます");
            }
            Type::Text | Type::Number | Type::Flag => {
                let Some(state) = chosen.filter(|s| matches!(s, Type::Text | Type::Number)) else {
                    return;
                };
                if !state.same_kind(ty) {
                    let message = format!(
                        "value の種類が、つないだ state と違います（state は{}です）。",
                        state.written()
                    );
                    let hint = if matches!(state, Type::Number) {
                        "value={数} と書きます"
                    } else {
                        "value=\"文字列\" と書きます"
                    };
                    self.error("T10", span, message, hint);
                }
            }
            _ => {}
        }
    }
}

/// Of a state without a value that an input is bound to: the message and the hint.
pub(crate) fn valueless(state: &str) -> (String, &'static str) {
    (
        format!(
            "「{}」の初めの値がありません。部品につなぐ state には、値が要ります。",
            shown(state)
        ),
        "選んでいない状態は \"\"、数は 0、並びは [] から始めます",
    )
}

/// What only a `live` declaration calls.
fn is_live(name: &str) -> bool {
    matches!(name, "github" | "session" | "clock" | "sound")
}

/// owner/repository#number
fn is_pull_request(text: &str) -> bool {
    let word = |w: &str| {
        (1..=100).contains(&w.len())
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    let Some((repository, number)) = text.split_once('#') else {
        return false;
    };
    let Some((owner, name)) = repository.split_once('/') else {
        return false;
    };
    word(owner) && word(name) && (1..=9).contains(&number.len()) && number.chars().all(|c| c.is_ascii_digit())
}

/// Why `part` may not be in `container`, if it may not: the code, the message and the hint.
fn fits(part: &Part, container: Option<&'static Part>) -> Option<(&'static str, String, String)> {
    let name = part.name;
    let Some(container) = container else {
        return (!matches!(part.within, Within::Root | Within::RootOrParts)).then(|| {
            let message = format!("いちばん外は Card か図です（<{name}> です）。");
            ("D01", message, "<Card title=\"…\"> の中に入れます".to_owned())
        });
    };
    let holder = container.name;
    let only = |parts: String| {
        let message = format!("<{holder}> の中に <{name}> は置けません。");
        Some(("T08", message, format!("置けるのは {parts} です")))
    };
    match container.holds {
        Holds::Only(parts) => {
            if parts.contains(&name) {
                None
            } else {
                only(parts.join("・"))
            }
        }
        Holds::Shapes if part.within == Within::Canvas => None,
        Holds::Shapes if part.within != Within::Anywhere => only(catalog::names(|p| p.within == Within::Canvas)),
        Holds::Solids if part.within == Within::Scene => None,
        Holds::Solids if part.within != Within::Anywhere => only(catalog::names(|p| p.within == Within::Scene)),
        Holds::Nothing | Holds::Words => {
            let message = format!("<{holder}> の中に部品は置けません。");
            Some(("T08", message, format!("<{name}> を <{holder}> の外に出します")))
        }
        _ => {
            let place = match part.within {
                Within::Root => {
                    let message = "Card の中に Card は置けません。".to_owned();
                    return Some(("D01", message, "Section で分けます".to_owned()));
                }
                Within::Canvas => "Canvas".to_owned(),
                Within::Scene => "Scene".to_owned(),
                Within::Only(parts) => parts.join("・"),
                Within::RootOrParts | Within::Parts | Within::Anywhere => return None,
            };
            let message = format!("<{name}> は {place} の中に置きます。");
            Some(("T08", message, format!("<{name}> を {place} の中に移します")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostic::COMPARED;

    #[test]
    fn pull_requests() {
        assert!(is_pull_request("4rtofl/Gasho.GPUI#636"));
        for wrong in [
            "",
            "a",
            "a/b",
            "a/b#",
            "a/b#x",
            "/b#1",
            "a/#1",
            "a/b/c#1",
            "https://github.com/a/b#1",
            "a/b#1234567890",
        ] {
            assert!(!is_pull_request(wrong), "{wrong}");
        }
    }

    /// Looking for what a wrong name may mean takes steps: however many names there are and however often it is wrong,
    /// no more are compared than there are steps.
    #[test]
    fn names_are_compared_within_the_steps() {
        let compared = |source: &str| {
            COMPARED.with(|c| c.set(0));
            assert!(crate::check(source).program.is_none());
            COMPARED.with(std::cell::Cell::get)
        };
        let card = |declarations: &str, body: &str| format!("{declarations}<Card title=\"t\">{body}</Card>");
        let functions: String = (0..1_200).map(|i| format!("let abcdefg{i} = x => 1\n")).collect();
        let mut doubling = String::from("let f0 = x => abcdefh(x)\n");
        for i in 1..=16 {
            doubling += &format!("let f{i} = x => f{0}(x) + f{0}(x)\n", i - 1);
        }
        let texts = [
            card(&(functions + &doubling), "<Text>{f16(1)}</Text>"),
            card(
                &(0..1_300).map(|i| format!("let abcd{i} = 1\n")).collect::<String>(),
                &(0..1_000).map(|i| format!("{{abce{i}}}")).collect::<String>(),
            ),
            card(
                &format!(
                    "let part = () => <Stack>{}</Stack>\n",
                    "<Text abc=\"1\">a</Text>".repeat(500)
                ),
                &"{part()}".repeat(200),
            ),
        ];
        for source in texts {
            let count = compared(&source);
            assert!(
                0 < count && count <= limits::STEPS as usize,
                "{count}: {}",
                &source[..60]
            );
        }
        // One that is wrong at one place is looked for once.
        let known = catalog::Function::NAMES.len();
        assert!(compared(&card("", "<Text>{rouns(1)}</Text>")) <= known);
        let twice = "let f = x => rouns(x)\n";
        assert!(compared(&card(twice, "<Text>{f(1)}{f(1)}{f(1)}</Text>")) <= known + 1);
    }

    #[test]
    fn every_group_has_parts() {
        for group in [
            Group::Show,
            Group::Act,
            Group::Draw,
            Group::Solid,
            Group::Sound,
            Group::Figure,
            Group::Repeat,
        ] {
            assert!(catalog::PARTS.iter().any(|p| p.group == group));
        }
        for part in catalog::PARTS.iter().filter(|p| p.group == Group::Figure) {
            assert!(part.figure().is_some(), "{}", part.name);
        }
    }
}
