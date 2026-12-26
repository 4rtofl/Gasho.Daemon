// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A text that is checked, and running it with the person's values and what the app knows now.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use serde::Deserialize;

use crate::diagnostic::{Checked, Diagnostic, Level, Problem, clipped, locate_all};
use crate::draw::{Astray, Drawn, Outside, draw};
use crate::eval::{Evaluator, Halt, Run};
use crate::limits;
use crate::look::look;
use crate::parse::parse;
use crate::reach::{Unread, Used, reached};
use crate::state::{Slot, State};
use crate::syntax::*;
use crate::tree::{Part, Tree};
use crate::types::{self, Bounds, Facts, options_hint, too_tall, valueless};
use crate::value::Value;

/// Why a tree is not made: the values make the text go over a limit (D09). The app keeps the last tree and says it.
pub type Stopped = Box<Diagnostic>;

/// Whether a text's screen changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// It stays as it is first.
    Static,
    /// It changes with what the app knows, but the person does nothing with it.
    Live,
    /// The person changes or sends something.
    Dynamic,
}

/// What a text reads from the app (`Program::lives`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Live {
    /// "owner/repository#number": goes into `Now::github`.
    Github(String),
    /// Goes into `Now::session`.
    Session,
}

/// What the app knows now. What it does not know yet is nothing in the text.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Now {
    /// By the name of a `clock(…)`: how far it is. `Program::tick` moves them.
    pub clocks: BTreeMap<String, f64>,
    /// Where the sound is, in seconds; 0 while there is none.
    pub sound: f64,
    /// By "owner/repository#number".
    pub github: BTreeMap<String, Github>,
    pub session: Option<Session>,
}

/// A pull request.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Github {
    /// "open", "closed" or "merged".
    pub state: Option<String>,
    pub title: Option<String>,
    pub draft: Option<bool>,
    pub url: Option<String>,
    pub comments: Option<f64>,
    pub additions: Option<f64>,
    pub deletions: Option<f64>,
    pub changed_files: Option<f64>,
    /// "pending", "success" or "failure".
    pub checks: Option<String>,
    pub checks_done: Option<f64>,
    pub checks_total: Option<f64>,
}

/// The session the reply is in.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Session {
    pub state: Option<String>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub step: Option<String>,
    pub steps_done: Option<f64>,
    pub steps_total: Option<f64>,
}

fn text(value: &Option<String>) -> Value {
    value.as_deref().map_or(Value::None, Value::from)
}

fn number(value: Option<f64>) -> Value {
    value.map_or(Value::None, Value::number)
}

fn record(fields: Vec<(&str, Value)>) -> Value {
    Value::record(fields.into_iter().map(|(name, value)| (name.into(), value)).collect()).unwrap_or_default()
}

impl Github {
    fn value(&self) -> Value {
        record(vec![
            ("state", text(&self.state)),
            ("title", text(&self.title)),
            ("draft", self.draft.map_or(Value::None, Value::Flag)),
            ("url", text(&self.url)),
            ("comments", number(self.comments)),
            ("additions", number(self.additions)),
            ("deletions", number(self.deletions)),
            ("changedFiles", number(self.changed_files)),
            ("checks", text(&self.checks)),
            ("checksDone", number(self.checks_done)),
            ("checksTotal", number(self.checks_total)),
        ])
    }
}

impl Session {
    fn value(&self) -> Value {
        record(vec![
            ("state", text(&self.state)),
            ("title", text(&self.title)),
            ("model", text(&self.model)),
            ("step", text(&self.step)),
            ("stepsDone", number(self.steps_done)),
            ("stepsTotal", number(self.steps_total)),
        ])
    }
}

/// A checked text. It is read once and run as often as a value changes; a copy of it is the same one.
#[derive(Clone, Debug)]
pub struct Program {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    source: String,
    document: Document,
    facts: Facts,
    /// By declaration: the value of one that no state and nothing live changes.
    settled: Vec<Option<Value>>,
    slots: Arc<Vec<Slot>>,
}

/// Reads and checks a text. Whatever it is, this ends, and says all it finds at once.
pub fn check(source: &str) -> Checked {
    if source.len() > limits::SOURCE {
        let message = format!("文が長すぎます（{} KB まで）。", limits::SOURCE / 1024);
        let long = Problem::error(
            "D09",
            Span::default(),
            message,
            "データを減らすか、2 つの返答に分けます",
        );
        return Checked {
            program: None,
            diagnostics: locate_all(source, vec![long]),
        };
    }
    let (document, mut problems) = parse(source);
    let facts = types::check(&document, &mut problems);
    let wrong = |problems: &[Problem]| problems.iter().any(|p| p.level == Level::Error);
    let mut program = None;
    if !wrong(&problems) {
        match Program::new(source, document, facts) {
            Ok(made) => {
                made.tries(&mut problems);
                program = (!wrong(&problems)).then_some(made);
            }
            Err(halt) => problems.push(halt.problem()),
        }
    }
    Checked {
        program,
        diagnostics: locate_all(source, problems),
    }
}

/// The characters of a label and a value a message has.
const SHOWN: usize = 40;

/// The declarations whose values never change, by their place.
fn steady(document: &Document) -> Vec<bool> {
    let changes = reached(document, |d| matches!(d.keyword, Keyword::State | Keyword::Live));
    let steady = |d: &Declaration| !changes[d.name.index()] && d.lambda().is_none();
    document.declarations.iter().map(steady).collect()
}

impl Program {
    fn new(source: &str, document: Document, facts: Facts) -> Run<Program> {
        let mut settled = vec![None; document.declarations.len()];
        let mut slots = Vec::new();
        let mut bounds: HashMap<Name, Vec<&Bounds>> = HashMap::new();
        for b in &facts.bounds {
            bounds.entry(b.state).or_default().push(b);
        }
        let mut evaluator = Evaluator::new(&document);
        for (i, (d, steady)) in document.declarations.iter().zip(steady(&document)).enumerate() {
            if d.keyword == Keyword::State {
                let first = evaluator.value(&d.value)?;
                let bounds = bounds.remove(&d.name).unwrap_or_default();
                let takes = |b: &Bounds| b.kinds.is_empty() || b.kinds.iter().any(|k| first.is(*k));
                if let Some(b) = bounds.iter().find(|b| !takes(b)) {
                    let name = document.text(d.name);
                    let (message, hint) = if matches!(first, Value::None) {
                        valueless(name)
                    } else {
                        let kinds: Vec<_> = b.kinds.iter().map(|k| k.describe()).collect();
                        (
                            format!("「{name}」につなぐ部品の値は{}です。", kinds.join("か")),
                            "state の初めの値の種類を変えます",
                        )
                    };
                    return Halt::of("T10", b.span, message, hint);
                }
                slots.push(Slot {
                    name: document.text(d.name).into(),
                    at: d.value.span,
                    least: bounds.iter().find_map(|b| b.least),
                    most: bounds.iter().find_map(|b| b.most),
                    other: bounds.iter().any(|b| b.choice) && matches!(first, Value::Text(_)),
                    first,
                });
            } else if steady {
                let value = evaluator.value(&d.value)?;
                evaluator.declare(d.name, value.clone());
                settled[i] = Some(value);
            }
        }
        let slots = Arc::new(slots);
        Ok(Program {
            inner: Arc::new(Inner {
                source: source.to_owned(),
                document,
                facts,
                settled,
                slots,
            }),
        })
    }

    pub fn source(&self) -> &str {
        &self.inner.source
    }

    pub fn kind(&self) -> Kind {
        let live = self
            .inner
            .document
            .declarations
            .iter()
            .any(|d| d.keyword == Keyword::Live);
        match (self.inner.facts.dynamic, live) {
            (true, _) => Kind::Dynamic,
            (false, true) => Kind::Live,
            (false, false) => Kind::Static,
        }
    }

    /// What the app is to read for it, each once.
    pub fn lives(&self) -> Vec<Live> {
        let mut out = Vec::new();
        for call in self.inner.document.declarations.iter().filter_map(Declaration::source) {
            let live = match (self.inner.document.text(call.name), call.arguments.first()) {
                ("github", Some(to)) => Live::Github(to.literal_text().unwrap_or_default().to_owned()),
                ("session", _) => Live::Session,
                _ => continue,
            };
            if !out.contains(&live) {
                out.push(live);
            }
        }
        out
    }

    /// The values it starts with.
    pub fn start(&self) -> State {
        State::new(self.inner.slots.clone())
    }

    /// The values that were written down as JSON. It is not trusted: a value the text has no state for, of another
    /// kind, too long or out of its range is left as it is first.
    pub fn restore(&self, saved: &serde_json::Value) -> State {
        State::read(self.inner.slots.clone(), saved)
    }

    /// The tree of the screen. A value that nothing bound to its state offers any more goes back to the first, or out of
    /// a Checklist's; and one out of its range goes into it: `state` has them after this. Of a value the person has not
    /// set it is the text's own that is fitted so, each time anew. While `now` has not all of what the text reads
    /// (`lives`), what there is to choose may not be all: the tree is drawn with values that fit it, and `state` stays as
    /// it was, as it does when it is `Stopped`.
    pub fn run(&self, state: &mut State, now: &Now) -> Result<Tree, Stopped> {
        let mut next = self.own(state);
        let (drawn, _) = self.settle(&mut next, now).map_err(|h| self.stopped(*h))?;
        if self.has_all(now) {
            *state = next;
        }
        Ok(drawn.tree)
    }

    /// Whether `now` has all that is read for the text.
    fn has_all(&self, now: &Now) -> bool {
        self.lives().iter().all(|live| match live {
            Live::Github(to) => now.github.contains_key(to),
            Live::Session => now.session.is_some(),
        })
    }

    /// Moves the clocks on by `seconds`. Whether any moves: while none does, nothing is to be drawn every frame.
    pub fn tick(&self, state: &State, now: &mut Now, seconds: f64) -> Result<bool, Stopped> {
        let state = self.own(state);
        let rates = self.rates(&state, now).map_err(|h| self.stopped(*h))?;
        let mut moves = false;
        for (name, rate) in rates {
            let clock = now.clocks.entry(name.to_owned()).or_default();
            let next = *clock + rate * seconds;
            if rate != 0.0 && next.is_finite() {
                *clock = next;
                moves = true;
            }
        }
        Ok(moves)
    }

    /// A copy of `state`; of another text's, what of it is this one's too.
    fn own(&self, state: &State) -> State {
        if Arc::ptr_eq(state.slots(), &self.inner.slots) {
            return state.clone();
        }
        serde_json::to_value(state).map_or_else(|_| self.start(), |saved| self.restore(&saved))
    }

    fn stopped(&self, halt: Halt) -> Stopped {
        Box::new(halt.problem().locate(&self.inner.source))
    }

    /// The values of the declarations.
    fn declared(&self, state: &State, now: &Now) -> Run<Evaluator<'_>> {
        let Inner { document, settled, .. } = &*self.inner;
        let mut evaluator = Evaluator::new(document);
        for (d, settled) in document.declarations.iter().zip(settled) {
            let value = match (settled, d.keyword) {
                (Some(value), _) => value.clone(),
                (None, Keyword::State) => match evaluator.slot(d.name) {
                    Some(slot) => state.value(slot).clone(),
                    None => Value::None,
                },
                (None, Keyword::Live) => self.live(d, now),
                _ if d.lambda().is_some() => continue,
                _ => evaluator.value(&d.value)?,
            };
            evaluator.declare(d.name, value);
        }
        Ok(evaluator)
    }

    fn live(&self, d: &Declaration, now: &Now) -> Value {
        let document = &self.inner.document;
        let Some(call) = d.source() else { return Value::None };
        match document.text(call.name) {
            "clock" => Value::number(now.clocks.get(document.text(d.name)).copied().unwrap_or(0.0)),
            "sound" => Value::number(now.sound),
            "session" => now.session.as_ref().map_or(Value::None, Session::value),
            _ => {
                let to = call.arguments.first().and_then(Expr::literal_text).unwrap_or_default();
                now.github.get(to).map_or(Value::None, Github::value)
            }
        }
    }

    /// How much each clock goes on in a second.
    fn rates(&self, state: &State, now: &Now) -> Run<Vec<(&str, f64)>> {
        let document = &self.inner.document;
        let mut evaluator = self.declared(state, now)?;
        let mut out = Vec::new();
        for d in &document.declarations {
            let Some(call) = d.source().filter(|c| document.text(c.name) == "clock") else {
                continue;
            };
            let Some(speed) = call.arguments.first() else { continue };
            out.push((
                document.text(d.name),
                evaluator.value(speed)?.as_number().unwrap_or(0.0),
            ));
        }
        Ok(out)
    }

    /// The tree, once `state` is what it says: and the steps it took.
    fn settle(&self, state: &mut State, now: &Now) -> Run<(Drawn<'_>, u32)> {
        let Inner { document, facts, .. } = &*self.inner;
        // The text's own values fit what there is now, whatever they did before.
        state.unfit();
        let mut steps = 0;
        let mut left = limits::SETTLE + state.slots().len();
        // The one that goes over it and the last are within SETTLE calculations.
        let most = (limits::SETTLE as u32 - 2) * limits::STEPS;
        loop {
            let mut evaluator = self.declared(state, now)?;
            let drawn = match &document.root {
                Some(root) => draw(&mut evaluator, root, state, facts.art)?,
                None => Drawn::default(),
            };
            steps += evaluator.steps();
            left -= 1;
            if steps > most {
                left = left.min(1);
            }
            // A value moves what it is measured by, over and over: what is drawn is as good as any.
            if drawn.settles.is_empty() || left == 0 {
                return Ok((drawn, steps));
            }
            for settle in drawn.settles {
                match settle.to {
                    // What is offered may hang on what is chosen, and taking one out takes out the next: before the
                    // last time, all of it is, and nothing that is gone is left.
                    Some(Value::List(_)) if left == 1 => {
                        state.fit(settle.slot, Value::list(Vec::new()).unwrap_or_default());
                    }
                    Some(value) => state.fit(settle.slot, value),
                    None => state.unset(settle.slot),
                }
            }
        }
    }

    /// Finds the states that do not start as the text has them, by the tree it starts with.
    fn first_values(&self, first: &Drawn, unread: &Unread, problems: &mut Vec<Problem>) {
        let slots = &self.inner.slots;
        for Astray { slot, parts } in &first.astrays {
            let mut options = Used::default();
            for part in parts {
                options.element(part);
            }
            if unread.is_in(&options) {
                continue;
            }
            let slot = &slots[*slot];
            let value = match &slot.first {
                Value::Text(t) => clipped(t, SHOWN).into_owned(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            let message = format!("「{}」の初めの値「{value}」が、選択肢にありません。", slot.name);
            let hint = "初めの値を選択肢のどれかにします。選んでいない状態で始めるなら \"\" にします";
            problems.push(Problem::error("D03", slot.at, message, hint));
        }
        let mut told = HashSet::new();
        for Outside {
            element,
            slot,
            min,
            max,
        } in &first.outsides
        {
            // A range that hangs on what the app will know is not known yet.
            let mut range = Used::default();
            for name in ["min", "max"] {
                if let Some(e) = element.value(name) {
                    range.expr(e);
                }
            }
            if unread.is_in(&range) || !told.insert(*slot) {
                continue;
            }
            let slot = &slots[*slot];
            let n = slot.first.as_number().unwrap_or_default();
            let message = format!(
                "「{}」の初めの値 {n} が、<{}> の範囲（{min}〜{max}）の外なので、{} から始まります。",
                slot.name,
                element.name,
                n.clamp(*min, *max)
            );
            let hint = "初めの値を範囲に入れるか、min・max を広げます";
            problems.push(Problem::warning("D02", slot.at, message, hint));
        }
    }

    /// Runs it with the values the person may give it, for what only shows then: a limit, what is left out, and words
    /// that are hard to read.
    fn tries(&self, problems: &mut Vec<Problem>) {
        let mut seen = HashSet::new();
        let mut omitted = HashSet::new();
        let mut commands = HashSet::new();
        let mut talls = HashSet::new();
        let mut choices = HashSet::new();
        let unread = Unread::new(&self.inner.document);
        let mut steps = 0;
        let mut one = |state: &mut State, now: &Now, when: &str, problems: &mut Vec<Problem>| -> Option<Drawn<'_>> {
            if steps > limits::TRY_STEPS {
                return None;
            }
            match self.settle(state, now) {
                Ok((drawn, took)) => {
                    steps += took;
                    for o in &drawn.omissions {
                        if omitted.insert(o.span) {
                            let message = format!(
                                "くり返しが {} を超えるので、{} 件を省いて出します（{when}）。",
                                limits::ITEMS,
                                o.count
                            );
                            problems.push(Problem::warning(
                                "D18",
                                o.span,
                                message,
                                "並びを filter で絞るか、DataTable か Plot にまとめます",
                            ));
                        }
                    }
                    for (span, runs) in &drawn.commands {
                        if commands.insert(*span) {
                            let (message, hint) = runs.problem();
                            problems.push(Problem::error("D21", *span, format!("{message}（{when}）"), hint));
                        }
                    }
                    for el in &drawn.talls {
                        if talls.insert(el.span) {
                            let message = format!(
                                "<{}> の height が width の {} 倍を超えるので、そこまでの高さで出します（{when}）。",
                                el.name,
                                limits::TALL
                            );
                            problems.push(Problem::warning("D02", el.span, message, too_tall()));
                        }
                    }
                    for (el, count) in &drawn.choices {
                        let mut used = Used::default();
                        if !(2..=5).contains(count) && choices.insert(el.span) {
                            used.element(el);
                            if !unread.is_in(&used) {
                                let message = format!("Choice の選択肢は 2〜5 個です（{when}、{count} 個あります）。");
                                problems.push(Problem::error("D03", el.span, message, options_hint(*count)));
                            }
                        }
                    }
                    look(&drawn.tree, when, &mut seen, problems);
                    Some(drawn)
                }
                Err(halt) => {
                    let Halt {
                        code,
                        span,
                        message,
                        hint,
                    } = *halt;
                    problems.push(Problem::error(code, span, format!("{message}（{when}）"), hint));
                    None
                }
            }
        };
        let now = Now::default();
        let Some(first) = one(&mut self.start(), &now, "初めの値のとき", problems) else {
            return;
        };
        self.first_values(&first, &unread, problems);
        for (name, label, value) in values_to_try(&first.tree).into_iter().take(limits::TRIES) {
            let mut state = self.start();
            if state.set(&name, value.clone()).is_err() {
                continue;
            }
            let shown = match &value {
                Value::Text(t) => clipped(t, SHOWN).into_owned(),
                Value::Number(n) => n.to_string(),
                _ => continue,
            };
            if one(
                &mut state,
                &now,
                &format!("{}が {shown} のとき", clipped(&label, SHOWN)),
                problems,
            )
            .is_none()
            {
                return;
            }
        }
        for seconds in [1.0, 3.0, 7.0, 20.0, 60.0] {
            let (mut state, mut now) = (self.start(), Now::default());
            if !matches!(self.tick(&state, &mut now, seconds), Ok(true)) {
                return;
            }
            if one(&mut state, &now, &format!("{seconds} 秒たったとき"), problems).is_none() {
                return;
            }
        }
    }
}

/// The values the inputs of a tree may give: a state's name, the input's label, and the value.
fn values_to_try(tree: &Tree) -> Vec<(Arc<str>, Arc<str>, Value)> {
    const STEPS: u8 = 12;
    let mut out = Vec::new();
    for node in &tree.nodes {
        match &node.part {
            Part::Step(p) => {
                for i in 0..STEPS {
                    let at = p.min + f64::from(i);
                    if at <= p.max {
                        out.push((p.name.clone(), p.label.clone(), Value::number(at)));
                    }
                }
            }
            Part::Slider(p) => {
                for at in [p.min, p.max] {
                    out.push((p.name.clone(), p.label.clone(), Value::number(at)));
                }
            }
            Part::Select(p) | Part::Segment(p) | Part::Choice(p) => {
                for o in &p.options {
                    out.push((p.name.clone(), p.label.clone(), Value::from(o.value.clone())));
                }
            }
            _ => {}
        }
    }
    out
}
