// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Calculates the expressions. It counts its steps, a long list or text as many, so that it always ends; and it has no
//! answer (`Value::None`) where JavaScript has NaN, Infinity or undefined.
use std::sync::Arc;

use crate::catalog::Function;
use crate::diagnostic::Problem;
use crate::format::{self, Format, format_number};
use crate::limits;
use crate::syntax::*;
use crate::value::{Value, number_json};

/// The calculation ends without an answer: a limit is met, or a value makes what may not be.
#[derive(Clone, Debug)]
pub(crate) struct Halt {
    /// D09, unless what stops it is no limit.
    pub code: &'static str,
    pub span: Span,
    pub message: String,
    pub hint: String,
}

pub(crate) type Run<T> = Result<T, Box<Halt>>;

impl Halt {
    pub fn new<T>(span: Span, message: impl Into<String>, hint: impl Into<String>) -> Run<T> {
        Halt::of("D09", span, message, hint)
    }

    pub fn of<T>(code: &'static str, span: Span, message: impl Into<String>, hint: impl Into<String>) -> Run<T> {
        Err(Box::new(Halt {
            code,
            span,
            message: message.into(),
            hint: hint.into(),
        }))
    }

    pub fn problem(self) -> Problem {
        Problem::error(self.code, self.span, self.message, self.hint)
    }
}

struct Local {
    name: Name,
    value: Value,
    /// The state it is given as.
    state: Option<Name>,
}

/// Where the locals are to go back to.
pub(crate) struct Mark {
    locals: usize,
    frame: usize,
}

pub(crate) struct Evaluator<'a> {
    /// By name.
    globals: Vec<Value>,
    functions: Vec<Option<&'a Lambda>>,
    /// By name: which of the states it is, in the order they are declared.
    states: Vec<Option<usize>>,
    locals: Vec<Local>,
    /// The first of the locals that are seen: a function sees only its own.
    frame: usize,
    steps: u32,
    depth: u32,
}

/// The characters of a text one step goes over.
const TEXT_STEP: usize = 16;

impl<'a> Evaluator<'a> {
    pub fn new(document: &'a Document) -> Evaluator<'a> {
        let mut functions = vec![None; document.names.len()];
        let mut states = vec![None; document.names.len()];
        let mut count = 0;
        for d in &document.declarations {
            functions[d.name.index()] = d.lambda();
            if d.keyword == Keyword::State {
                states[d.name.index()] = Some(count);
                count += 1;
            }
        }
        Evaluator {
            globals: vec![Value::None; document.names.len()],
            functions,
            states,
            locals: Vec::new(),
            frame: 0,
            steps: 0,
            depth: 0,
        }
    }

    pub fn steps(&self) -> u32 {
        self.steps
    }

    pub fn declare(&mut self, name: Name, value: Value) {
        self.globals[name.index()] = value;
    }

    pub fn function(&self, name: Name) -> Option<&'a Lambda> {
        self.functions[name.index()]
    }

    pub fn spend(&mut self, steps: usize, span: Span) -> Run<()> {
        self.steps = self.steps.saturating_add(u32::try_from(steps).unwrap_or(u32::MAX));
        if self.steps > limits::STEPS {
            let message = format!(
                "計算が多すぎます（{} 歩まで）。",
                format::plain(f64::from(limits::STEPS))
            );
            return Halt::new(span, message, "くり返しの回数か、くり返しの中の計算を減らします");
        }
        Ok(())
    }

    fn local(&self, name: Name) -> Option<&Local> {
        self.locals[self.frame..].iter().rev().find(|l| l.name == name)
    }

    /// The state `e` is, when it is only its name (or that of what it is given as).
    pub fn state_of(&self, e: &Expr) -> Option<Name> {
        let ExprKind::Name(name) = e.kind else { return None };
        match self.local(name) {
            Some(local) => local.state,
            None => self.slot(name).map(|_| name),
        }
    }

    /// Which of the states `name` is.
    pub fn slot(&self, name: Name) -> Option<usize> {
        self.states[name.index()]
    }

    pub fn mark(&self) -> Mark {
        Mark {
            locals: self.locals.len(),
            frame: self.frame,
        }
    }

    pub fn back(&mut self, mark: &Mark) {
        self.locals.truncate(mark.locals);
        self.frame = mark.frame;
    }

    pub fn bind(&mut self, name: Name, value: Value) {
        self.locals.push(Local {
            name,
            value,
            state: None,
        });
    }

    /// Goes into a function with what the call gives it, until `back`.
    pub fn enter(&mut self, lambda: &Lambda, call: &'a Call) -> Run<()> {
        let mut given = Vec::with_capacity(call.arguments.len());
        for (name, argument) in lambda.parameters.iter().zip(&call.arguments) {
            let value = self.value(argument)?;
            given.push(Local {
                name: *name,
                value,
                state: self.state_of(argument),
            });
        }
        self.frame = self.locals.len();
        self.locals.extend(given);
        Ok(())
    }

    pub fn value(&mut self, e: &'a Expr) -> Run<Value> {
        self.spend(1, e.span)?;
        if self.depth >= limits::CALLS {
            return Halt::new(
                e.span,
                "式が込み入りすぎています。",
                "関数の中で関数を呼ぶ段を減らします",
            );
        }
        self.depth += 1;
        let out = self.calculate(e);
        self.depth -= 1;
        out
    }

    fn calculate(&mut self, e: &'a Expr) -> Run<Value> {
        Ok(match &e.kind {
            ExprKind::Lost | ExprKind::Lambda(_) => Value::None,
            ExprKind::Literal(v) => v.clone(),
            ExprKind::Template(parts) => {
                let mut out = String::new();
                for p in parts {
                    let v = self.value(p)?;
                    self.write(&v, p.span, &mut out)?;
                }
                Value::text(out)
            }
            ExprKind::List(items) => {
                let items = items.iter().map(|i| self.value(i)).collect::<Run<Vec<Value>>>()?;
                self.list(items, e.span)?
            }
            ExprKind::Record(fields) => {
                let mut out = Vec::with_capacity(fields.len());
                for (name, value) in fields {
                    out.push((name.clone(), self.value(value)?));
                }
                // A name written twice is looked for among those before it.
                self.spend(out.len() * out.len() / TEXT_STEP, e.span)?;
                match Value::record(out) {
                    Some(v) => v,
                    None => return too_nested(e.span),
                }
            }
            ExprKind::Name(name) => match self.local(*name) {
                Some(local) => local.value.clone(),
                None => self.globals[name.index()].clone(),
            },
            ExprKind::Field(of, name) => {
                let of = self.value(of)?;
                self.field(&of, name, e.span)?
            }
            ExprKind::Index(two) => {
                let of = self.value(&two[0])?;
                let by = self.value(&two[1])?;
                match (&of, &by) {
                    (_, Value::Text(name)) => self.field(&of, name, e.span)?,
                    (Value::List(l), Value::Number(n)) if *n >= 0.0 && n.fract() == 0.0 => {
                        l.items().get(*n as usize).cloned().unwrap_or_default()
                    }
                    _ => Value::None,
                }
            }
            ExprKind::Not(of) => Value::Flag(!self.value(of)?.holds()),
            ExprKind::Negate(of) => self.value(of)?.as_number().map_or(Value::None, |n| Value::number(-n)),
            ExprKind::If(three) => {
                let [test, then, otherwise] = &**three;
                let holds = self.value(test)?.holds();
                self.value(if holds { then } else { otherwise })?
            }
            ExprKind::Binary(operator, two) => self.binary(*operator, &two[0], &two[1], e.span)?,
            ExprKind::Call(call) => self.call(call, e.span)?,
            ExprKind::Method(of, name, arguments) => {
                let of = self.value(of)?;
                self.method(&of, name, arguments, e.span)?
            }
        })
    }

    fn list(&mut self, items: Vec<Value>, span: Span) -> Run<Value> {
        self.spend(items.len() / TEXT_STEP, span)?;
        Value::list(items).map_or_else(|| too_nested(span), Ok)
    }

    /// Counts looking for a field in each of `values`: a record's are gone through one by one.
    pub fn look_for(&mut self, values: &[Value], span: Span) -> Run<()> {
        for value in values {
            let fields = match value {
                Value::Record(r) => r.fields().len(),
                _ => 0,
            };
            self.spend(1 + fields / TEXT_STEP, span)?;
        }
        Ok(())
    }

    /// `of.name`; of a list, that of each of its items.
    fn field(&mut self, of: &Value, name: &str, span: Span) -> Run<Value> {
        self.look_for(std::slice::from_ref(of), span)?;
        let one = |v: &Value| match v {
            Value::Record(r) => r.get(name).cloned().unwrap_or_default(),
            _ => Value::None,
        };
        Ok(match of {
            Value::List(l) if name == "length" => Value::number(l.items().len() as f64),
            Value::Text(t) if name == "length" => {
                self.spend(t.len() / TEXT_STEP, span)?;
                Value::number(t.chars().count() as f64)
            }
            Value::None if name == "length" => Value::Number(0.0),
            Value::List(l) => {
                self.look_for(l.items(), span)?;
                self.list(l.items().iter().map(one).collect(), span)?
            }
            other => one(other),
        })
    }

    fn binary(&mut self, operator: Operator, left: &'a Expr, right: &'a Expr, span: Span) -> Run<Value> {
        let a = self.value(left)?;
        match operator {
            Operator::And if !a.holds() => return Ok(a),
            Operator::Or if a.holds() => return Ok(a),
            Operator::And | Operator::Or => return self.value(right),
            _ => {}
        }
        let b = self.value(right)?;
        match operator {
            Operator::Equal => return Ok(Value::Flag(self.same(&a, &b, span)?)),
            Operator::Unequal => return Ok(Value::Flag(!self.same(&a, &b, span)?)),
            Operator::Add if matches!(a, Value::Text(_)) || matches!(b, Value::Text(_)) => {
                let mut out = String::new();
                self.write(&a, left.span, &mut out)?;
                self.write(&b, right.span, &mut out)?;
                return Ok(Value::text(out));
            }
            _ => {}
        }
        let (Some(a), Some(b)) = (a.as_number(), b.as_number()) else {
            // Nothing is neither less nor more than anything.
            return Ok(if operator.compares() {
                Value::Flag(false)
            } else {
                Value::None
            });
        };
        Ok(match operator {
            Operator::AtMost => Value::Flag(a <= b),
            Operator::AtLeast => Value::Flag(a >= b),
            Operator::Less => Value::Flag(a < b),
            Operator::More => Value::Flag(a > b),
            Operator::Add => Value::number(a + b),
            Operator::Subtract => Value::number(a - b),
            Operator::Multiply => Value::number(a * b),
            Operator::Divide => Value::number(a / b),
            Operator::Remainder => Value::number(a % b),
            Operator::Or | Operator::And | Operator::Equal | Operator::Unequal => Value::None,
        })
    }

    /// Whether two values are the same, all through. Values of two kinds are not.
    pub fn same(&mut self, a: &Value, b: &Value, span: Span) -> Run<bool> {
        self.spend(1, span)?;
        match (a, b) {
            (Value::List(x), Value::List(y)) => {
                if Arc::ptr_eq(x, y) {
                    return Ok(true);
                }
                if x.items().len() != y.items().len() {
                    return Ok(false);
                }
                for (x, y) in x.items().iter().zip(y.items()) {
                    if !self.same(x, y, span)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (Value::Record(x), Value::Record(y)) => {
                if Arc::ptr_eq(x, y) {
                    return Ok(true);
                }
                if x.fields().len() != y.fields().len() {
                    return Ok(false);
                }
                for (name, x) in x.fields() {
                    self.spend(y.fields().len() / TEXT_STEP, span)?;
                    let Some(y) = y.get(name) else { return Ok(false) };
                    if !self.same(x, y, span)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            (Value::Text(x), Value::Text(y)) => {
                self.spend(x.len().min(y.len()) / TEXT_STEP, span)?;
                Ok(x == y)
            }
            (Value::None, _) | (Value::Flag(_), _) | (Value::Number(_), _) => Ok(a == b),
            _ => Ok(false),
        }
    }

    /// Adds a value as words has it.
    fn write(&mut self, value: &Value, span: Span, out: &mut String) -> Run<()> {
        let before = out.len();
        match value {
            Value::None | Value::Record(_) => out.push_str(format::NOTHING),
            Value::Flag(b) => out.push_str(if *b { "はい" } else { "いいえ" }),
            Value::Number(n) => out.push_str(&format::plain(*n)),
            Value::Text(t) => out.push_str(t),
            Value::List(_) => self.join(value, "、", span, out)?,
        }
        self.spend((out.len() - before) / TEXT_STEP, span)
    }

    fn join(&mut self, value: &Value, between: &str, span: Span, out: &mut String) -> Run<()> {
        for (i, item) in value.as_list().unwrap_or_default().iter().enumerate() {
            self.spend(1 + between.len() / TEXT_STEP, span)?;
            if i > 0 {
                out.push_str(between);
            }
            self.write(item, span, out)?;
        }
        Ok(())
    }

    pub fn written(&mut self, value: &Value, span: Span) -> Run<Arc<str>> {
        if let Value::Text(t) = value {
            return Ok(t.clone());
        }
        let mut out = String::new();
        self.write(value, span, &mut out)?;
        Ok(out.into())
    }

    pub fn format(&self, value: &Value, span: Span) -> Run<Format> {
        Format::read(value).map_or_else(|| long_unit(span), Ok)
    }

    /// A value as JSON.
    pub fn json(&mut self, value: &Value, span: Span) -> Run<serde_json::Value> {
        self.spend(1, span)?;
        Ok(match value {
            Value::None => serde_json::Value::Null,
            Value::Flag(b) => (*b).into(),
            Value::Number(n) => number_json(*n),
            Value::Text(t) => {
                self.spend(t.len() / TEXT_STEP, span)?;
                (**t).into()
            }
            Value::List(l) => {
                let items = l.items().iter().map(|i| self.json(i, span)).collect::<Run<Vec<_>>>()?;
                serde_json::Value::Array(items)
            }
            Value::Record(r) => {
                let mut out = serde_json::Map::new();
                for (name, v) in r.fields() {
                    self.spend(name.len() / TEXT_STEP, span)?;
                    out.insert(name.to_string(), self.json(v, span)?);
                }
                serde_json::Value::Object(out)
            }
        })
    }

    fn call(&mut self, call: &'a Call, span: Span) -> Run<Value> {
        if let Some(lambda) = self.function(call.name) {
            let Body::Value(body) = &lambda.body else {
                return Ok(Value::None);
            };
            let mark = self.mark();
            self.enter(lambda, call)?;
            let out = self.value(body);
            self.back(&mark);
            return out;
        }
        let Some(function) = call.function else {
            return Ok(Value::None);
        };
        let given = call
            .arguments
            .iter()
            .map(|a| self.value(a))
            .collect::<Run<Vec<Value>>>()?;
        self.known(function, &given, span)
    }

    fn known(&mut self, function: Function, given: &[Value], span: Span) -> Run<Value> {
        let nothing = Value::None;
        let first = given.first().unwrap_or(&nothing);
        let number = |i: usize| given.get(i).and_then(Value::as_number);
        let one = |f: fn(f64) -> f64| number(0).map_or(Value::None, |n| Value::number(f(n)));
        if let Value::List(l) = first {
            self.spend(l.items().len(), span)?;
        }
        let items = first.as_list().unwrap_or_default();
        Ok(match function {
            Function::Sum => Value::number(items.iter().filter_map(Value::as_number).sum()),
            Function::Avg => {
                let numbers: Vec<f64> = items.iter().filter_map(Value::as_number).collect();
                Value::number(numbers.iter().sum::<f64>() / numbers.len() as f64)
            }
            Function::Count => match first {
                Value::List(l) => Value::number(l.items().len() as f64),
                other => Value::Number(f64::from(u8::from(other.holds()))),
            },
            Function::Min | Function::Max => {
                let mut best: Option<f64> = None;
                for v in given {
                    let all = v.as_list().unwrap_or(std::slice::from_ref(v));
                    self.spend(all.len(), span)?;
                    for n in all.iter().filter_map(Value::as_number) {
                        best = Some(match best {
                            Some(b) if function == Function::Min => b.min(n),
                            Some(b) => b.max(n),
                            None => n,
                        });
                    }
                }
                best.map_or(Value::None, Value::number)
            }
            Function::Round => {
                let places = if given.len() > 1 { number(1) } else { Some(0.0) };
                match (number(0), places) {
                    (Some(n), Some(places)) => Value::number(format::round(n, places)),
                    _ => Value::None,
                }
            }
            Function::Floor => one(f64::floor),
            Function::Ceil => one(f64::ceil),
            Function::Abs => one(f64::abs),
            Function::Sqrt => one(|n| n.max(0.0).sqrt()),
            Function::Sin => one(|n| turn(n, f64::sin)),
            Function::Cos => one(|n| turn(n, f64::cos)),
            Function::Clamp => match (number(0), number(1), number(2)) {
                (Some(n), Some(least), Some(most)) => Value::number(n.max(least).min(most)),
                _ => Value::None,
            },
            Function::Pow => match (number(0), number(1)) {
                (Some(n), Some(by)) => Value::number(n.powf(by)),
                _ => Value::None,
            },
            Function::Mix => match (number(0), number(1), number(2)) {
                (Some(a), Some(b), Some(at)) => Value::number(a + (b - a) * at),
                _ => Value::None,
            },
            Function::Join => {
                let between = given.get(1).and_then(Value::as_text).unwrap_or("、");
                let mut out = String::new();
                self.join(first, between, span, &mut out)?;
                Value::text(out)
            }
            Function::Includes => {
                let looked = given.get(1).unwrap_or(&nothing);
                match first {
                    Value::List(l) => {
                        for item in l.items() {
                            if self.same(item, looked, span)? {
                                return Ok(Value::Flag(true));
                            }
                        }
                        Value::Flag(false)
                    }
                    Value::Text(t) => {
                        let looked = self.written(looked, span)?;
                        self.spend(t.len() / TEXT_STEP, span)?;
                        Value::Flag(t.contains(&*looked))
                    }
                    _ => Value::Flag(false),
                }
            }
            Function::Format => {
                let format = self.format(given.get(1).unwrap_or(&nothing), span)?;
                let out = format::join(&format_number(number(0), &format));
                self.spend(out.len() / TEXT_STEP, span)?;
                Value::text(out)
            }
            Function::Range => {
                let step = if given.len() > 2 { number(2) } else { Some(1.0) };
                match (number(0), number(1), step) {
                    (Some(from), Some(to), Some(step)) => self.range(from, to, step, span)?,
                    _ => self.list(Vec::new(), span)?,
                }
            }
        })
    }

    /// `from`, `from + step`, … before `to`. Each is made from its number, so that an error does not add up.
    fn range(&mut self, from: f64, to: f64, step: f64, span: Span) -> Run<Value> {
        let mut out = Vec::new();
        for i in 0.. {
            let at = from + f64::from(i) * step;
            let before = if step > 0.0 { at < to } else { step < 0.0 && at > to };
            if !before {
                break;
            }
            if out.len() >= limits::SEQUENCE {
                let message = format!("range( ) で作れるのは {} 個までです。", limits::SEQUENCE);
                return Halt::new(span, message, "終わりを小さくするか、刻みを大きくします");
            }
            self.spend(1, span)?;
            out.push(Value::number(at));
        }
        self.list(out, span)
    }

    fn method(&mut self, of: &Value, name: &str, arguments: &'a [Expr], span: Span) -> Run<Value> {
        fn lambda(e: Option<&Expr>) -> Option<&Lambda> {
            match e.map(|e| &e.kind) {
                Some(ExprKind::Lambda(l)) => Some(l),
                _ => None,
            }
        }
        let items = of.as_list().unwrap_or_default();
        let mut out = Vec::new();
        if name == "scan" {
            let (Some(first), Some(next)) = (arguments.first(), lambda(arguments.get(1))) else {
                return Ok(Value::None);
            };
            if items.len() > limits::SEQUENCE {
                let message = format!(".scan( ) でくり返せるのは {} 回までです。", limits::SEQUENCE);
                return Halt::new(span, message, "並びを短くします");
            }
            let mut before = self.value(first)?;
            out.push(before.clone());
            for item in items {
                before = self.apply(next, [before, item.clone()])?;
                out.push(before.clone());
            }
            return self.list(out, span);
        }
        let Some(each) = lambda(arguments.first()) else {
            return Ok(Value::None);
        };
        for (i, item) in items.iter().enumerate() {
            let made = self.apply(each, [item.clone(), Value::number(i as f64)])?;
            match name {
                "filter" if made.holds() => out.push(item.clone()),
                "filter" => {}
                _ => out.push(made),
            }
        }
        self.list(out, span)
    }

    /// `x => …` of a list, where the names around it are seen.
    fn apply(&mut self, lambda: &'a Lambda, given: [Value; 2]) -> Run<Value> {
        let Body::Value(body) = &lambda.body else {
            return Ok(Value::None);
        };
        let mark = self.mark();
        for (name, value) in lambda.parameters.iter().zip(given) {
            self.bind(*name, value);
        }
        let out = self.value(body);
        self.back(&mark);
        out
    }
}

/// A unit over UNIT.
pub(crate) fn long_unit<T>(span: Span) -> Run<T> {
    let message = format!("単位が長すぎます（{} 字まで）。", limits::UNIT);
    Halt::new(
        span,
        message,
        "単位は「件」「KB」のように短く書き、説明は note か Text に書きます",
    )
}

fn too_nested<T>(span: Span) -> Run<T> {
    let message = format!("値の入れ子が深すぎます（{} 段まで）。", limits::VALUE_DEPTH);
    Halt::new(span, message, "[ ] と { } の段を減らします")
}

/// sin or cos of degrees, to 12 digits: cos(90) is 0, and a text is the same on every machine.
fn turn(degrees: f64, f: fn(f64) -> f64) -> f64 {
    const PLACES: f64 = 1e12;
    (f((degrees % 360.0).to_radians()) * PLACES).round() / PLACES
}
