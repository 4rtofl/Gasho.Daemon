// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Makes the tree of the screen from the text's parts and the values they calculate to.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Arc;

use crate::catalog::Group;
use crate::eval::{Evaluator, Halt, Run, long_unit};
use crate::format::{self, Format, Piece, format_number};
use crate::limits;
use crate::send::{self, Runs};
use crate::state::State;
use crate::syntax::{Body as LambdaBody, Child, Element, Expr, ExprKind, Span};
use crate::tree::*;
use crate::types::is_path;
use crate::value::{Scalar, Value};

/// What a value is to be instead: where an option is gone, or a range does not take it.
#[derive(Debug)]
pub(crate) struct Settle {
    pub slot: usize,
    /// None: the first one.
    pub to: Option<Value>,
}

/// A repetition that is longer than ITEMS.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Omission {
    pub span: Span,
    pub count: usize,
}

/// A Slider or a Step whose state starts outside of its range.
#[derive(Debug)]
pub(crate) struct Outside<'a> {
    pub element: &'a Element,
    pub slot: usize,
    pub min: f64,
    pub max: f64,
}

#[derive(Default)]
pub(crate) struct Drawn<'a> {
    pub tree: Tree,
    pub settles: Vec<Settle>,
    pub omissions: Vec<Omission>,
    /// The texts of the Sends that something would run.
    pub commands: Vec<(Span, Runs)>,
    pub outsides: Vec<Outside<'a>>,
    /// The drawings and the scenes that are held to TALL.
    pub talls: Vec<&'a Element>,
    pub astrays: Vec<Astray<'a>>,
    /// The nodes that are figures.
    pub figures: Vec<(NodeId, Span)>,
    /// The Choices, and how many options each has.
    pub choices: Vec<(&'a Element, usize)>,
}

/// A state whose first value is none of its options.
#[derive(Debug)]
pub(crate) struct Astray<'a> {
    pub slot: usize,
    /// The parts that have the options.
    pub parts: Vec<&'a Element>,
}

/// Draws `root`. `art`: the card has a drawing, a scene, a plot or a sound, so it has a theme.
pub(crate) fn draw<'a>(evaluator: &mut Evaluator<'a>, root: &'a Element, state: &State, art: bool) -> Run<Drawn<'a>> {
    let mut builder = Builder {
        ev: evaluator,
        state,
        art,
        nodes: Vec::new(),
        keys: HashSet::new(),
        text: 0,
        shapes: 0,
        part_calls: 0,
        sends: 0,
        drawn: Drawn::default(),
        offers: BTreeMap::new(),
        inputs: BTreeSet::new(),
    };
    builder.part(root, &mut Vec::new())?;
    builder.take_out(root.span)?;
    let Builder { nodes, drawn, .. } = builder;
    Ok(Drawn {
        tree: Tree { nodes },
        ..drawn
    })
}

/// Coordinates and sizes stay within this, so that no app overflows on them.
const FAR: f64 = 1e7;
/// The size of a drawing or a scene that says none, and the most it may be.
pub(crate) const SIZE: (f64, f64) = (400.0, 200.0);
const LARGEST: f64 = 10_000.0;
/// The values one step compares.
const COMPARED: usize = 16;

struct Builder<'e, 'a> {
    ev: &'e mut Evaluator<'a>,
    state: &'e State,
    art: bool,
    nodes: Vec<Node>,
    keys: HashSet<Arc<str>>,
    /// The bytes of the texts so far (`limits::TEXT`).
    text: usize,
    shapes: usize,
    part_calls: usize,
    sends: usize,
    /// What is found on the way; its tree is made last.
    drawn: Drawn<'a>,
    /// By slot.
    offers: BTreeMap<usize, Offer<'a>>,
    /// The slots of the inputs so far, those with options apart.
    inputs: BTreeSet<usize>,
}

/// What the parts bound to a state offer for it.
#[derive(Default)]
struct Offer<'a> {
    values: Vec<Scalar>,
    /// The parts with options: what is chosen is to be among them.
    parts: Vec<&'a Element>,
    /// The first of their options.
    first: Option<Scalar>,
    /// By a shape or a solid.
    pressed: bool,
    /// Some options are left out.
    omitted: bool,
}

/// A state a part is bound to.
struct Bound {
    slot: usize,
    name: Arc<str>,
    value: Value,
}

impl<'a> Builder<'_, 'a> {
    /// Counts a text of the tree. Texts are shared here, but whoever shows them copies each.
    fn say(&mut self, bytes: usize, span: Span) -> Run<()> {
        self.text = self.text.saturating_add(bytes);
        if self.text > limits::TEXT {
            let message = format!(
                "画面に出す文字が多すぎます（合わせて {} KB まで）。",
                limits::TEXT / 1024
            );
            return Halt::new(span, message, "長い文をくり返さず、1 か所に 1 度だけ書きます");
        }
        Ok(())
    }

    // ---- attributes ----

    fn value(&mut self, el: &'a Element, name: &str) -> Run<Option<Value>> {
        match el.value(name) {
            Some(e) => {
                let value = self.ev.value(e)?;
                if let Value::Text(t) = &value {
                    self.say(t.len(), el.span)?;
                }
                Ok(if matches!(value, Value::None) {
                    None
                } else {
                    Some(value)
                })
            }
            None => Ok(None),
        }
    }

    fn text(&mut self, el: &'a Element, name: &str) -> Run<Option<Arc<str>>> {
        match self.value(el, name)? {
            // Counted already.
            Some(Value::Text(t)) => Ok(Some(t)),
            Some(v) => self.written(&v, el.span).map(Some),
            None => Ok(None),
        }
    }

    /// A value as words has it, counted.
    fn written(&mut self, value: &Value, span: Span) -> Run<Arc<str>> {
        let out = self.ev.written(value, span)?;
        self.say(out.len(), span)?;
        Ok(out)
    }

    /// The attribute `unit`, which is written with each number.
    fn unit(&mut self, el: &'a Element) -> Run<Option<Arc<str>>> {
        match self.some_text(el, "unit")? {
            Some(unit) if !format::short_enough(&unit) => long_unit(el.span),
            unit => Ok(unit),
        }
    }

    fn needed_text(&mut self, el: &'a Element, name: &str) -> Run<Arc<str>> {
        Ok(self.text(el, name)?.unwrap_or_default())
    }

    /// A text that says something.
    fn some_text(&mut self, el: &'a Element, name: &str) -> Run<Option<Arc<str>>> {
        Ok(self.text(el, name)?.filter(|t| !t.is_empty()))
    }

    fn number(&mut self, el: &'a Element, name: &str) -> Run<Option<f64>> {
        Ok(self.value(el, name)?.and_then(|v| v.as_number()))
    }

    /// A coordinate, or a size as large.
    fn place(&mut self, el: &'a Element, name: &str, otherwise: f64) -> Run<f64> {
        Ok(self.number(el, name)?.unwrap_or(otherwise).clamp(-FAR, FAR))
    }

    fn size(&mut self, el: &'a Element, name: &str, otherwise: f64) -> Run<f64> {
        Ok(self.place(el, name, otherwise)?.max(0.0))
    }

    /// Degrees. Those of a clock that has gone on for long are no place: beyond FAR it is only where they have turned to.
    fn turn(&mut self, el: &'a Element, name: &str, otherwise: f64) -> Run<f64> {
        let degrees = self.number(el, name)?.unwrap_or(otherwise);
        Ok(if degrees.abs() > FAR {
            degrees % 360.0 + 0.0
        } else {
            degrees
        })
    }

    fn part_of_one(&mut self, el: &'a Element, name: &str, otherwise: f64) -> Run<f64> {
        Ok(self.number(el, name)?.unwrap_or(otherwise).clamp(0.0, 1.0))
    }

    fn flag(&mut self, el: &'a Element, name: &str) -> Run<bool> {
        Ok(self.value(el, name)?.is_some_and(|v| v.holds()))
    }

    fn word<T>(&mut self, el: &'a Element, name: &str, from: fn(&str) -> Option<T>) -> Run<Option<T>> {
        Ok(self.value(el, name)?.and_then(|v| v.as_text().and_then(from)))
    }

    fn tone(&mut self, el: &'a Element) -> Run<Tone> {
        Ok(self.word(el, "tone", Tone::from_word)?.unwrap_or(Tone::Neutral))
    }

    fn color(&mut self, el: &'a Element, name: &str) -> Run<Option<Color>> {
        self.word(el, name, Color::read)
    }

    fn bound(&mut self, el: &'a Element) -> Run<Option<Bound>> {
        let state = el.value("bind").and_then(|e| self.ev.state_of(e));
        let Some(slot) = state.and_then(|name| self.ev.slot(name)) else {
            return Ok(None);
        };
        let bound = Bound {
            slot,
            name: self.state.slots()[slot].name.clone(),
            value: self.state.value(slot).clone(),
        };
        let texts = bound.value.as_list().unwrap_or(std::slice::from_ref(&bound.value));
        self.ev.spend(texts.len(), el.span)?;
        let texts: usize = texts.iter().filter_map(Value::as_text).map(str::len).sum();
        self.say(bound.name.len() + texts, el.span)?;
        Ok(Some(bound))
    }

    /// Whether the value of `bound` is a guess the text says it is, and the person has left.
    fn assumed(&mut self, el: &'a Element, bound: &Bound) -> Run<bool> {
        Ok(self.flag(el, "assumed")? && !self.state.is_set(bound.slot))
    }

    /// Whether any value is not its first one.
    fn changed(&mut self, span: Span) -> Run<bool> {
        let state = self.state;
        self.ev.spend(state.slots().len() / COMPARED, span)?;
        for (i, slot) in state.slots().iter().enumerate() {
            if state.is_set(i) && !self.ev.same(state.value(i), &slot.first, span)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Settles what is chosen where nothing bound to its state offers it any more: it is taken out of a list, of which the
    /// rest stays chosen, and one value goes back to the first, or to the first option when that is gone too.
    fn take_out(&mut self, span: Span) -> Run<()> {
        for (slot, offer) in std::mem::take(&mut self.offers) {
            // One that is left out is not gone. Of the shapes, which are is not known.
            if offer.parts.is_empty() || offer.omitted || (offer.pressed && !self.drawn.omissions.is_empty()) {
                continue;
            }
            let state = self.state;
            let offered = |ev: &mut Evaluator<'a>, value: &Value| {
                ev.spend(1 + offer.values.len() / COMPARED, span)?;
                Run::Ok(offer.values.contains(&value.scalar()))
            };
            let now = state.value(slot);
            let Value::List(chosen) = now else {
                let first = &state.slots()[slot].first;
                // Nothing chosen yet is no option, and is seen as that.
                let blank = matches!(first, Value::None) || first.as_text().is_some_and(str::is_empty);
                let stays = blank || offered(self.ev, first)?;
                if !stays && !state.is_set(slot) {
                    self.drawn.astrays.push(Astray {
                        slot,
                        parts: offer.parts.clone(),
                    });
                }
                if state.is_other(slot) || offered(self.ev, now)? {
                    continue;
                }
                let to = offer.first.clone().filter(|_| !stays).map(Value::from);
                if to.is_some() || !self.ev.same(now, first, span)? {
                    self.drawn.settles.push(Settle { slot, to });
                }
                continue;
            };
            let mut left = Vec::new();
            for value in chosen.items() {
                if offered(self.ev, value)? {
                    left.push(value.clone());
                }
            }
            if left.len() < chosen.items().len() {
                self.drawn.settles.push(Settle {
                    slot,
                    to: Value::list(left),
                });
            }
        }
        Ok(())
    }

    // ---- nodes ----

    fn put(&mut self, part: Part, key: Option<Arc<str>>, span: Span) -> Run<NodeId> {
        if self.nodes.len() >= limits::NODES {
            let message = format!("部品が多すぎます（{} 個まで）。", limits::NODES);
            return Halt::new(span, message, "くり返しを減らすか、DataTable や Canvas にまとめます");
        }
        self.say(key.as_ref().map_or(0, |k| k.len()), span)?;
        let key = key.filter(|k| self.keys.insert(k.clone()));
        self.nodes.push(Node { part, key });
        Ok(self.nodes.len() as NodeId - 1)
    }

    fn put_text(&mut self, text: Arc<str>, span: Span) -> Run<NodeId> {
        self.put(
            Part::Text(Text {
                text,
                style: Look::Normal,
                tone: Tone::Neutral,
            }),
            None,
            span,
        )
    }

    /// The words between its tags.
    fn words(&mut self, el: &'a Element) -> Run<Arc<str>> {
        let mut out = String::new();
        for child in &el.children {
            match child {
                Child::Words(text, span) => {
                    self.say(text.len(), *span)?;
                    out.push_str(text);
                }
                Child::Value(e) => {
                    let value = self.ev.value(e)?;
                    out.push_str(&self.written(&value, e.span)?);
                }
                Child::Part(_) => {}
            }
        }
        Ok(out.trim().into())
    }

    /// Runs `each` for what an If or an Each shows: how many are left out.
    fn repeat(&mut self, el: &'a Element, each: &mut dyn FnMut(&mut Self) -> Run<()>) -> Run<usize> {
        if &*el.name == "If" {
            if self.flag(el, "test")? {
                each(self)?;
            }
            return Ok(0);
        }
        let (Some(of), Some((item, index))) = (self.value(el, "of")?, el.item) else {
            return Ok(0);
        };
        let items = of.as_list().unwrap_or_default();
        for (i, value) in items.iter().take(limits::ITEMS).enumerate() {
            self.ev.spend(1, el.span)?;
            let mark = self.ev.mark();
            self.ev.bind(item, value.clone());
            self.ev.bind(index, Value::number(i as f64));
            each(self)?;
            self.ev.back(&mark);
        }
        let omitted = items.len().saturating_sub(limits::ITEMS);
        self.leave_out(omitted, el.span);
        Ok(omitted)
    }

    fn leave_out(&mut self, count: usize, span: Span) {
        if count > 0 {
            self.drawn.omissions.push(Omission { span, count });
        }
    }

    /// Runs `each` for the part a call returns, if `e` is a call of a function that returns one.
    fn called(&mut self, e: &'a Expr, each: &mut dyn FnMut(&mut Self, &'a Element) -> Run<()>) -> Run<bool> {
        let ExprKind::Call(call) = &e.kind else {
            return Ok(false);
        };
        let Some(lambda) = self.ev.function(call.name) else {
            return Ok(false);
        };
        let LambdaBody::Part(body) = &lambda.body else {
            return Ok(false);
        };
        self.part_calls += 1;
        if self.part_calls > limits::PART_CALLS {
            let message = format!("部品を返す関数を使いすぎています（{} 回まで）。", limits::PART_CALLS);
            return Halt::new(e.span, message, "くり返しを減らすか、関数の中で <Each> を使います");
        }
        let mark = self.ev.mark();
        self.ev.enter(lambda, call)?;
        each(self, body)?;
        self.ev.back(&mark);
        Ok(true)
    }

    /// Goes over what `el` holds that is not a node of its own (shapes, options, notes…): `each` for each of them,
    /// through the repetitions, conditions and functions. How many are left out.
    fn within(&mut self, el: &'a Element, each: &mut dyn FnMut(&mut Self, &'a Element) -> Run<()>) -> Run<usize> {
        let mut omitted = 0;
        for child in &el.children {
            match child {
                Child::Words(..) => {}
                Child::Part(e) => omitted += self.one_within(e, each)?,
                Child::Value(e) => {
                    let mut inner = 0;
                    self.called(e, &mut |b, body| {
                        inner += b.one_within(body, each)?;
                        Ok(())
                    })?;
                    omitted += inner;
                }
            }
        }
        Ok(omitted)
    }

    fn one_within(&mut self, el: &'a Element, each: &mut dyn FnMut(&mut Self, &'a Element) -> Run<()>) -> Run<usize> {
        if el.part.is_none_or(|p| p.group != Group::Repeat) {
            each(self, el)?;
            return Ok(0);
        }
        let mut inner = 0;
        let own = self.repeat(el, &mut |b| {
            inner += b.within(el, each)?;
            Ok(())
        })?;
        Ok(own + inner)
    }

    fn children(&mut self, el: &'a Element) -> Run<Vec<NodeId>> {
        let mut out = Vec::new();
        self.children_into(el, &mut out)?;
        Ok(out)
    }

    fn children_into(&mut self, el: &'a Element, out: &mut Vec<NodeId>) -> Run<()> {
        // Words and values side by side are one text.
        let mut text = String::new();
        for child in &el.children {
            match child {
                Child::Words(words, span) => {
                    self.say(words.len(), *span)?;
                    text.push_str(words);
                }
                Child::Part(e) => {
                    self.flush(&mut text, el.span, out)?;
                    self.part(e, out)?;
                }
                Child::Value(e) => {
                    let part = self.called(e, &mut |b, body| {
                        b.flush(&mut text, el.span, out)?;
                        b.part(body, out)
                    })?;
                    if !part {
                        let value = self.ev.value(e)?;
                        text.push_str(&self.written(&value, e.span)?);
                    }
                }
            }
        }
        self.flush(&mut text, el.span, out)
    }

    fn flush(&mut self, text: &mut String, span: Span, out: &mut Vec<NodeId>) -> Run<()> {
        let words = std::mem::take(text);
        let words = words.trim();
        if !words.is_empty() {
            out.push(self.put_text(words.into(), span)?);
        }
        Ok(())
    }

    /// Adds the nodes of a part to `out`: one, or those a repetition or a condition shows.
    fn part(&mut self, el: &'a Element, out: &mut Vec<NodeId>) -> Run<()> {
        let Some(part) = el.part else { return Ok(()) };
        if part.group == Group::Repeat {
            let omitted = self.repeat(el, &mut |b| b.children_into(el, out))?;
            if omitted > 0 {
                out.push(self.put_text(left_out(omitted), el.span)?);
            }
            return Ok(());
        }
        let mut key = None;
        let made = if part.group == Group::Figure {
            Part::Figure(self.figure(el)?)
        } else if el.value("bind").is_some() {
            let Some(bound) = self.bound(el)? else { return Ok(()) };
            key = Some(bound.name.clone());
            self.input(el, bound)?
        } else {
            self.shown(el, &mut key)?
        };
        let id = self.put(made, key, el.span)?;
        if part.group == Group::Figure {
            self.drawn.figures.push((id, el.span));
        }
        out.push(id);
        Ok(())
    }

    fn shown(&mut self, el: &'a Element, key: &mut Option<Arc<str>>) -> Run<Part> {
        Ok(match &*el.name {
            "Card" => {
                let theme = self.word(el, "theme", Theme::from_word)?.unwrap_or(Theme::Ink);
                Part::Card(Card {
                    title: self.needed_text(el, "title")?,
                    caption: self.some_text(el, "caption")?,
                    source: self.some_text(el, "source")?,
                    theme: self.art.then_some(theme),
                    children: self.children(el)?,
                })
            }
            "Stack" => Part::Stack(Stack {
                direction: self
                    .word(el, "direction", Direction::from_word)?
                    .unwrap_or(Direction::Column),
                gap: self.word(el, "gap", Gap::from_word)?.unwrap_or(Gap::Medium),
                align: self.word(el, "align", Align::from_word)?.unwrap_or(Align::Stretch),
                spread: self.flag(el, "spread")?,
                children: self.children(el)?,
            }),
            "Section" => Part::Section(Section {
                title: self.needed_text(el, "title")?,
                children: self.children(el)?,
            }),
            "Disclosure" => {
                let summary = self.needed_text(el, "summary")?;
                // No state has a name with a "#".
                *key = Some(format!("#{summary}").into());
                Part::Disclosure(Disclosure {
                    summary,
                    open: self.flag(el, "open")?,
                    children: self.children(el)?,
                })
            }
            "Divider" => Part::Divider,
            "Text" => Part::Text(Text {
                text: self.words(el)?,
                style: self.word(el, "style", Look::from_word)?.unwrap_or(Look::Normal),
                tone: self.tone(el)?,
            }),
            "Value" => Part::Value(self.shown_value(el)?),
            "Badge" => Part::Badge(Badge {
                label: self.words(el)?,
                tone: self.tone(el)?,
                icon: self.some_text(el, "icon")?,
            }),
            "Callout" => Part::Callout(Callout {
                tone: self.tone(el)?,
                title: self.some_text(el, "title")?,
                body: self.words(el)?,
            }),
            "Progress" => Part::Progress(Progress {
                label: self.needed_text(el, "label")?,
                value: self.number(el, "value")?.map(|n| n.clamp(0.0, 1.0)),
            }),
            "Code" => Part::Code(Code {
                text: self.needed_text(el, "text")?,
                language: self.some_text(el, "language")?,
            }),
            "Diff" => Part::Diff(Diff {
                text: self.needed_text(el, "text")?,
            }),
            "Time" => Part::Time(Time {
                at: self.needed_text(el, "at")?,
                format: self
                    .word(el, "format", TimeFormat::from_word)?
                    .unwrap_or(TimeFormat::DateTime),
            }),
            "Link" => {
                let (label, url) = (self.words(el)?, self.needed_text(el, "href")?);
                // One that is calculated may be anything: what cannot be opened is only its words.
                let opens = url.len() > "https://".len()
                    && url.starts_with("https://")
                    && !url.chars().any(|c| c.is_whitespace() || c.is_control());
                if opens {
                    Part::Link(Link { label, url })
                } else {
                    Part::Text(Text {
                        text: label,
                        style: Look::Normal,
                        tone: Tone::Neutral,
                    })
                }
            }
            "Rows" => Part::Rows(Rows {
                children: self.children(el)?,
            }),
            "Row" => Part::Row(Row {
                title: self.needed_text(el, "title")?,
                subtitle: self.some_text(el, "subtitle")?,
                icon: self.some_text(el, "icon")?,
                trailing: self.children(el)?,
            }),
            "Send" => {
                self.sends += 1;
                if self.sends > limits::SENDS {
                    let message = format!("会話に送るボタンは {} つまでです。", limits::SENDS);
                    return Halt::new(el.span, message, "くり返しの外に出し、選んだものを text に入れます");
                }
                *key = Some(if self.sends == 1 {
                    "#send".into()
                } else {
                    format!("#send-{}", self.sends).into()
                });
                let text: Arc<str> = send::trimmed(&self.needed_text(el, "text")?).into();
                if let Some(runs) = send::runs(&text) {
                    self.drawn
                        .commands
                        .push((el.value("text").map_or(el.span, |e| e.span), runs));
                }
                let when = el.value("when").is_none() || self.flag(el, "when")?;
                Part::Send(Send {
                    label: self.words(el)?,
                    enabled: when && !text.is_empty(),
                    text,
                    style: self
                        .word(el, "style", SendStyle::from_word)?
                        .unwrap_or(SendStyle::Primary),
                    starts: self.flag(el, "starts")?,
                })
            }
            "Reset" => {
                *key = Some("#reset".into());
                Part::Reset(Reset {
                    label: self.words(el)?,
                    enabled: self.changed(el.span)?,
                })
            }
            "Canvas" => {
                let mut shapes = Vec::new();
                let omitted = self.shapes(el, &mut shapes)?;
                let (width, height) = self.drawing(el)?;
                Part::Canvas(Canvas {
                    width,
                    height,
                    label: self.needed_text(el, "label")?,
                    shapes,
                    omitted,
                })
            }
            "Scene" => {
                let mut solids = Vec::new();
                let omitted = self.solids(el, &mut solids)?;
                let (width, height) = self.drawing(el)?;
                Part::Scene(Scene {
                    width,
                    height,
                    size: self.place(el, "size", 100.0)?.max(1e-6),
                    yaw: self.turn(el, "yaw", 30.0)?,
                    pitch: self.turn(el, "pitch", 20.0)?,
                    label: self.needed_text(el, "label")?,
                    solids,
                    omitted,
                })
            }
            "Plot" => Part::Plot(self.plot(el)?),
            _ => Part::Divider,
        })
    }

    fn shown_value(&mut self, el: &'a Element) -> Run<Shown> {
        let value = self.value(el, "value")?.unwrap_or_default();
        let given = self.value(el, "format")?;
        let number = value.as_number();
        let format = match &given {
            Some(f) => Some(self.ev.format(f, el.span)?),
            None => None,
        };
        let pieces = match &value {
            Value::Number(_) | Value::None => format_number(number, format.as_ref().unwrap_or(&Format::default())),
            _ => vec![Piece {
                text: self.ev.written(&value, el.span)?.to_string(),
                unit: false,
            }],
        };
        let text = format::join(&pieces);
        self.say(text.len(), el.span)?;
        Ok(Shown {
            label: self.needed_text(el, "label")?,
            text: text.into(),
            pieces,
            number,
            format: number.and(format),
            tone: self.tone(el)?,
            note: self.some_text(el, "note")?,
        })
    }

    // ---- inputs ----

    fn range(&mut self, el: &'a Element, bound: &Bound) -> Run<(f64, f64, f64)> {
        let min = self.number(el, "min")?.unwrap_or(0.0);
        let max = self.number(el, "max")?.unwrap_or(1.0).max(min);
        // Held in silence, the input would show another value than what is calculated with.
        if min.abs().max(max.abs()) > limits::RANGE {
            let most = format::plain(limits::RANGE);
            let message = format!("範囲が大きすぎます（-{most}〜{most} まで）。");
            return Halt::new(el.span, message, "min・max を小さくするか、万・億の単位で数えます");
        }
        let first = self.state.slots()[bound.slot].first.as_number();
        if !self.state.is_set(bound.slot) && first.is_some_and(|n| n < min || n > max) {
            self.drawn.outsides.push(Outside {
                element: el,
                slot: bound.slot,
                min,
                max,
            });
        }
        let now = bound.value.as_number().unwrap_or(min);
        let value = now.clamp(min, max);
        // What is seen is what is calculated with: the person's value, and the text's own first one.
        if value != now {
            self.drawn.settles.push(Settle {
                slot: bound.slot,
                to: Some(Value::number(value)),
            });
        }
        Ok((min, max, value))
    }

    fn input(&mut self, el: &'a Element, bound: Bound) -> Run<Part> {
        let (name, label) = (bound.name.clone(), self.needed_text(el, "label")?);
        // Those with options share what is chosen; others would each hold the value to their own.
        let shared = matches!(&*el.name, "Select" | "Segment" | "Choice" | "Checklist");
        if !shared && !self.inputs.insert(bound.slot) {
            let message = format!("「{name}」に 2 つの部品がつながっています。");
            let hint = "くり返しの外に 1 つだけ置くか、部品ごとに別の state を用意します";
            return Halt::of("T10", el.span, message, hint);
        }
        Ok(match &*el.name {
            "Slider" => {
                let (min, max, value) = self.range(el, &bound)?;
                Part::Slider(Slider {
                    name,
                    label,
                    min,
                    max,
                    step: self.number(el, "step")?.filter(|s| *s > 0.0).unwrap_or(1.0),
                    unit: self.unit(el)?,
                    value,
                    assumed: self.assumed(el, &bound)?,
                })
            }
            "Step" => {
                let (min, max, value) = self.range(el, &bound)?;
                Part::Step(Step {
                    name,
                    label,
                    min,
                    max,
                    unit: self.unit(el)?,
                    value,
                })
            }
            "Field" => {
                let number = matches!(bound.value, Value::Number(_));
                let kind = self.word(el, "kind", FieldKind::from_word)?;
                Part::Field(Field {
                    name,
                    label,
                    kind: kind.unwrap_or(if number { FieldKind::Number } else { FieldKind::Text }),
                    // As it is typed, not as it is read: no commas.
                    value: match &bound.value {
                        Value::Number(n) => n.to_string().into(),
                        Value::Text(t) => t.clone(),
                        _ => "".into(),
                    },
                    placeholder: self.some_text(el, "placeholder")?,
                    assumed: self.assumed(el, &bound)?,
                })
            }
            "Checkbox" => Part::Checkbox(Checkbox {
                name,
                label,
                checked: bound.value.holds(),
                switch: self.flag(el, "switch")?,
            }),
            "Play" => Part::Play(Play {
                name,
                label,
                on: bound.value.holds(),
            }),
            "Checklist" => {
                let (options, omitted) = self.options(el)?;
                self.offer(el, bound.slot, &options, omitted);
                let value = bound
                    .value
                    .as_list()
                    .unwrap_or_default()
                    .iter()
                    .map(Value::scalar)
                    .collect();
                Part::Checklist(Checklist {
                    name,
                    label,
                    options,
                    value,
                    omitted,
                })
            }
            "Sound" => Part::Sound(self.sound(el, name, label, bound.value.holds())?),
            "Select" => Part::Select(self.choices(el, &bound, label)?),
            "Segment" => Part::Segment(self.choices(el, &bound, label)?),
            _ => Part::Choice(self.choices(el, &bound, label)?),
        })
    }

    fn options(&mut self, el: &'a Element) -> Run<(Vec<Choosable>, usize)> {
        let mut out = Vec::new();
        let mut over = 0;
        let omitted = self.within(el, &mut |b, option| {
            if out.len() >= limits::ITEMS {
                over += 1;
                return Ok(());
            }
            let value = b.value(option, "value")?.unwrap_or_default();
            let label = match b.some_text(option, "label")? {
                Some(label) => label,
                None => b.written(&value, option.span)?,
            };
            out.push(Choosable {
                value: value.scalar(),
                label,
                note: b.some_text(option, "note")?,
                badge: b.some_text(option, "badge")?,
                tone: b.word(option, "tone", Tone::from_word)?,
                color: b.color(option, "color")?,
            });
            Ok(())
        })?;
        self.leave_out(over, el.span);
        Ok((out, omitted + over))
    }

    fn choices(&mut self, el: &'a Element, bound: &Bound, label: Arc<str>) -> Run<Choices> {
        let (options, omitted) = self.options(el)?;
        self.offer(el, bound.slot, &options, omitted);
        if &*el.name == "Choice" {
            self.drawn.choices.push((el, options.len() + omitted));
        }
        let slot = &self.state.slots()[bound.slot];
        let other = self.state.is_other(bound.slot);
        Ok(Choices {
            name: bound.name.clone(),
            label,
            options,
            takes_other: &*el.name == "Choice" && slot.other,
            other: if other {
                bound.value.as_text().map(Arc::from)
            } else {
                None
            },
            value: bound.value.scalar(),
            assumed: self.assumed(el, bound)?,
            omitted,
        })
    }

    /// Adds the options of a part to what is offered for its state.
    fn offer(&mut self, el: &'a Element, slot: usize, options: &[Choosable], omitted: usize) {
        let offer = self.offers.entry(slot).or_default();
        offer.parts.push(el);
        if offer.first.is_none() {
            offer.first = options.first().map(|o| o.value.clone());
        }
        offer.omitted |= omitted > 0;
        offer.values.extend(options.iter().map(|o| o.value.clone()));
    }

    // ---- drawings ----

    /// The width and the height of a drawing or a scene.
    fn drawing(&mut self, el: &'a Element) -> Run<(f64, f64)> {
        let width = self.place(el, "width", SIZE.0)?.clamp(1.0, LARGEST);
        let height = self.place(el, "height", SIZE.1)?.clamp(1.0, LARGEST);
        let most = width * limits::TALL;
        // One that says no height only takes what there is.
        if height > most && el.attribute("height").is_some() {
            self.drawn.talls.push(el);
        }
        Ok((width, height.min(most)))
    }

    fn count_shape(&mut self, span: Span) -> Run<()> {
        self.shapes += 1;
        if self.shapes > limits::SHAPES {
            let message = format!("絵の形が多すぎます（{} 個まで）。", limits::SHAPES);
            return Halt::new(
                span,
                message,
                "くり返しを減らすか、Path の points で 1 つの形にまとめます",
            );
        }
        Ok(())
    }

    fn press(&mut self, el: &'a Element) -> Run<Option<Press>> {
        let Some(bound) = self.bound(el)? else { return Ok(None) };
        let value = self.value(el, "value")?.unwrap_or_default();
        let offer = self.offers.entry(bound.slot).or_default();
        offer.pressed = true;
        offer.values.push(value.scalar());
        // Step by step: lists of lists take long to compare.
        let on = match &bound.value {
            Value::List(l) => {
                let mut on = false;
                for item in l.items() {
                    if self.ev.same(item, &value, el.span)? {
                        on = true;
                        break;
                    }
                }
                on
            }
            now => self.ev.same(now, &value, el.span)?,
        };
        Ok(Some(Press {
            name: bound.name,
            value: value.scalar(),
            on,
        }))
    }

    fn paint(&mut self, el: &'a Element, line: bool) -> Run<Paint> {
        let (fill, stroke) = (self.color(el, "fill")?, self.color(el, "stroke")?);
        // Nothing said: a line is drawn, and a shape is filled.
        let bare = fill.is_none() && stroke.is_none();
        let dash = self.value(el, "dash")?;
        let mut dash: Vec<f64> = dash
            .as_ref()
            .and_then(Value::as_list)
            .unwrap_or_default()
            .iter()
            .filter_map(Value::as_number)
            .take(8)
            .map(|n| n.clamp(0.0, FAR))
            .collect();
        if dash.iter().sum::<f64>() <= 0.0 {
            dash.clear();
        }
        Ok(Paint {
            fill: fill.unwrap_or(if bare && !line { Color::Ink } else { Color::None }),
            stroke: stroke.unwrap_or(if bare && line { Color::Ink } else { Color::None }),
            width: self.size(el, "width", 2.0)?,
            dash,
        })
    }

    fn points(&mut self, value: &Value, span: Span) -> Run<Vec<Point>> {
        let items = value.as_list().unwrap_or_default();
        self.ev.look_for(items, span)?;
        let at = |v: &Value, name: &str| match v {
            Value::Record(r) => r.get(name).and_then(Value::as_number).unwrap_or(0.0).clamp(-FAR, FAR),
            _ => 0.0,
        };
        Ok(items
            .iter()
            .map(|v| Point {
                x: at(v, "x"),
                y: at(v, "y"),
            })
            .collect())
    }

    fn shapes(&mut self, el: &'a Element, out: &mut Vec<Shape>) -> Run<usize> {
        let mut inner = 0;
        let omitted = self.within(el, &mut |b, e| {
            let (shape, omitted) = b.shape(e)?;
            inner += omitted;
            out.push(shape);
            Ok(())
        })?;
        Ok(omitted + inner)
    }

    fn shape(&mut self, el: &'a Element) -> Run<(Shape, usize)> {
        self.count_shape(el.span)?;
        let mut omitted = 0;
        let (x, y) = (self.place(el, "x", 0.0)?, self.place(el, "y", 0.0)?);
        let form = match &*el.name {
            "Group" => {
                let mut shapes = Vec::new();
                omitted = self.shapes(el, &mut shapes)?;
                Form::Group {
                    x,
                    y,
                    scale: self.place(el, "scale", 1.0)?,
                    shapes,
                }
            }
            "Path" => {
                let points = self.value(el, "points")?;
                let points = match &points {
                    Some(v) => self.points(v, el.span)?,
                    None => Vec::new(),
                };
                let d = self.text(el, "d")?;
                self.ev.spend(d.as_ref().map_or(0, |d| d.len()), el.span)?;
                let paint = self.paint(el, true)?;
                let d = d.filter(|d| points.is_empty() && is_path(d));
                let close = self.flag(el, "close")? || (d.is_none() && paint.fill != Color::None);
                Form::Path {
                    d,
                    points,
                    close,
                    x,
                    y,
                    paint,
                }
            }
            "Line" => Form::Line {
                x1: self.place(el, "x1", 0.0)?,
                y1: self.place(el, "y1", 0.0)?,
                x2: self.place(el, "x2", 0.0)?,
                y2: self.place(el, "y2", 0.0)?,
                arrow: self.flag(el, "arrow")?,
                paint: self.paint(el, true)?,
            },
            "Circle" => {
                let r = self.size(el, "r", 0.0)?;
                Form::Circle {
                    x,
                    y,
                    r,
                    ry: self.size(el, "ry", r)?,
                    paint: self.paint(el, false)?,
                }
            }
            "Rect" => Form::Rect {
                x,
                y,
                w: self.size(el, "w", 0.0)?,
                h: self.size(el, "h", 0.0)?,
                radius: self.size(el, "radius", 0.0)?,
                paint: self.paint(el, false)?,
            },
            "Label" => Form::Label {
                x,
                y,
                size: self.size(el, "size", 12.0)?,
                align: self.word(el, "align", Anchor::from_word)?.unwrap_or(Anchor::Start),
                weight: self.word(el, "weight", Weight::from_word)?.unwrap_or(Weight::Normal),
                fill: self.color(el, "fill")?.unwrap_or(Color::Ink),
                text: self.words(el)?,
            },
            _ => Form::Tag {
                x,
                y,
                text: self.words(el)?,
            },
        };
        let shape = Shape {
            form,
            rotate: self.turn(el, "rotate", 0.0)?,
            opacity: self.part_of_one(el, "opacity", 1.0)?,
            press: self.press(el)?,
            at: el.span,
        };
        Ok((shape, omitted))
    }

    fn solids(&mut self, el: &'a Element, out: &mut Vec<Solid>) -> Run<usize> {
        let mut inner = 0;
        let omitted = self.within(el, &mut |b, e| {
            let (solid, omitted) = b.solid(e)?;
            inner += omitted;
            out.push(solid);
            Ok(())
        })?;
        Ok(omitted + inner)
    }

    fn solid(&mut self, el: &'a Element) -> Run<(Solid, usize)> {
        self.count_shape(el.span)?;
        let mut omitted = 0;
        let (x, y, z) = (
            self.place(el, "x", 0.0)?,
            self.place(el, "y", 0.0)?,
            self.place(el, "z", 0.0)?,
        );
        let color = self.color(el, "color")?.unwrap_or(Color::Series(0));
        let form = match &*el.name {
            "Body" => {
                let mut solids = Vec::new();
                omitted = self.solids(el, &mut solids)?;
                Body::Body {
                    x,
                    y,
                    z,
                    turn_x: self.turn(el, "turnX", 0.0)?,
                    turn_y: self.turn(el, "turnY", 0.0)?,
                    turn_z: self.turn(el, "turnZ", 0.0)?,
                    scale: self.place(el, "scale", 1.0)?,
                    solids,
                }
            }
            "Sphere" => Body::Sphere {
                x,
                y,
                z,
                r: self.size(el, "r", 0.0)?,
                color,
            },
            "Box" => Body::Box {
                x,
                y,
                z,
                w: self.size(el, "w", 0.0)?,
                h: self.size(el, "h", 0.0)?,
                d: self.size(el, "d", 0.0)?,
                color,
            },
            "Tube" => {
                let r = self.size(el, "r", 0.0)?;
                Body::Tube {
                    x1: self.place(el, "x1", 0.0)?,
                    y1: self.place(el, "y1", 0.0)?,
                    z1: self.place(el, "z1", 0.0)?,
                    x2: self.place(el, "x2", 0.0)?,
                    y2: self.place(el, "y2", 0.0)?,
                    z2: self.place(el, "z2", 0.0)?,
                    r,
                    r2: self.size(el, "r2", r)?,
                    color,
                }
            }
            "Surface" => Body::Surface {
                heights: self.heights(el)?,
                w: self.size(el, "w", 0.0)?,
                d: self.size(el, "d", 0.0)?,
                x,
                y,
                z,
                color,
                color2: self.color(el, "color2")?.unwrap_or(color),
            },
            _ => Body::Mark {
                x,
                y,
                z,
                text: self.words(el)?,
            },
        };
        let solid = Solid {
            form,
            opacity: self.part_of_one(el, "opacity", 1.0)?,
            press: self.press(el)?,
        };
        Ok((solid, omitted))
    }

    /// The rows of a surface, all as long as the shortest; none where they make no surface.
    fn heights(&mut self, el: &'a Element) -> Run<Vec<Vec<f64>>> {
        let value = self.value(el, "heights")?.unwrap_or_default();
        let mut rows = Vec::new();
        for row in value.as_list().unwrap_or_default() {
            let row = row.as_list().unwrap_or_default();
            self.ev.spend(1 + row.len(), el.span)?;
            rows.push(
                row.iter()
                    .map(|h| h.as_number().unwrap_or(0.0).clamp(-FAR, FAR))
                    .collect::<Vec<f64>>(),
            );
        }
        let shortest = rows.iter().map(Vec::len).min().unwrap_or(0);
        if rows.len() < 2 || shortest < 2 {
            return Ok(Vec::new());
        }
        for row in &mut rows {
            row.truncate(shortest);
        }
        Ok(rows)
    }

    fn plot(&mut self, el: &'a Element) -> Run<Plot> {
        let mut series: Vec<Series> = Vec::new();
        let mut over = 0;
        let omitted = self.within(el, &mut |b, e| {
            if series.len() >= limits::ITEMS {
                over += 1;
                return Ok(());
            }
            let points = b.value(e, "points")?.unwrap_or_default();
            let points = points.as_list().unwrap_or_default();
            b.ev.look_for(points, e.span)?;
            let points: Vec<PlotPoint> = points
                .iter()
                .filter_map(|p| match p {
                    Value::Record(r) => Some(PlotPoint {
                        x: r.get("x").map_or(Scalar::None, Value::scalar),
                        y: r.get("y").and_then(Value::as_number),
                    }),
                    _ => None,
                })
                .collect();
            for p in &points {
                if let Scalar::Text(x) = &p.x {
                    b.say(x.len(), e.span)?;
                }
            }
            let next = Color::Series((series.len() % 6) as u8);
            series.push(Series {
                kind: b.word(e, "kind", SeriesKind::from_word)?.unwrap_or(SeriesKind::Line),
                color: b.color(e, "color")?.unwrap_or(next),
                dash: b.flag(e, "dash")?,
                label: b.some_text(e, "label")?,
                points,
            });
            Ok(())
        })?;
        self.leave_out(over, el.span);
        Ok(Plot {
            height: self.place(el, "height", 180.0)?.clamp(40.0, 1000.0),
            min: self.number(el, "min")?,
            max: self.number(el, "max")?,
            unit: self.unit(el)?,
            label: self.needed_text(el, "label")?,
            series,
            omitted: omitted + over,
        })
    }

    fn sound(&mut self, el: &'a Element, name: Arc<str>, label: Arc<str>, on: bool) -> Run<Sound> {
        let mut notes = Vec::new();
        let omitted = self.within(el, &mut |b, e| {
            // A pitch there is not is a rest.
            let Some(pitch) = b.value(e, "pitch")?.as_ref().and_then(pitch) else {
                return Ok(());
            };
            let at = b.number(e, "at")?.unwrap_or(0.0).max(0.0);
            let length = b.number(e, "length")?.unwrap_or(0.0).max(0.02);
            if notes.len() >= limits::NOTES || at + length > limits::SOUND_SECONDS {
                return too_long(e.span);
            }
            notes.push(Note {
                pitch,
                at,
                length,
                wave: b.word(e, "wave", Wave::from_word)?.unwrap_or(Wave::Sine),
                volume: b.part_of_one(e, "volume", 0.5)?,
                fade: b.flag(e, "fade")?,
            });
            Ok(())
        })?;
        let length = self.number(el, "length")?.filter(|l| *l > 0.0);
        if length.is_some_and(|l| l > limits::SOUND_SECONDS) {
            return too_long(el.span);
        }
        Ok(Sound {
            name,
            label,
            on,
            repeats: self.flag(el, "loop")?,
            length,
            notes,
            omitted,
        })
    }

    /// gasho-ui's JSON.
    fn figure(&mut self, el: &'a Element) -> Run<serde_json::Value> {
        let mut out = serde_json::Map::new();
        out.insert("v".into(), 1.into());
        let component = el.part.and_then(|p| p.figure()).unwrap_or_default();
        out.insert("component".into(), component.into());
        for a in &el.attributes {
            let Some(value) = self.value(el, &a.name)? else {
                continue;
            };
            let json = match (&*a.name, &value) {
                // A name alone, as Value takes it.
                ("format", Value::Text(_)) => {
                    let format = self.ev.format(&value, a.span)?;
                    serde_json::to_value(format).unwrap_or(serde_json::Value::Null)
                }
                _ => self.ev.json(&value, a.span)?,
            };
            self.say(texts_of(&json), a.span)?;
            out.insert(a.name.to_string(), json);
        }
        Ok(serde_json::Value::Object(out))
    }
}

fn too_long<T>(span: Span) -> Run<T> {
    let (notes, seconds) = (limits::NOTES, limits::SOUND_SECONDS);
    let message = format!("音が長すぎます（{notes} 音、{seconds} 秒まで）。");
    Halt::new(span, message, "短い形を作って loop でくり返します")
}

pub(crate) fn left_out(count: usize) -> Arc<str> {
    format!("ほか {count} 件は省いています").into()
}

/// The bytes of the texts in a figure's JSON, the names of its fields too.
fn texts_of(json: &serde_json::Value) -> usize {
    match json {
        serde_json::Value::String(t) => t.len(),
        serde_json::Value::Array(items) => items.iter().map(texts_of).sum(),
        serde_json::Value::Object(fields) => fields.iter().map(|(name, v)| name.len() + texts_of(v)).sum(),
        _ => 0,
    }
}
