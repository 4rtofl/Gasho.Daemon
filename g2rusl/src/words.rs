// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A tree in words: for a terminal, for a screen that cannot draw it, for reading aloud and for copying. It says what
//! the tree says, with the same values.
use std::collections::HashSet;

use serde_json::Value as Json;

use crate::draw::left_out;
use crate::format;
use crate::tree::*;
use crate::value::Scalar;

/// The points of a series, and the rows of a figure, that are written.
const POINTS: usize = 40;
const ROWS: usize = 50;

/// The tree in words, a line for each thing, indented by two spaces for what is in another.
pub fn describe(tree: &Tree) -> String {
    let mut writer = Writer { tree, out: Vec::new() };
    if let Some(last) = tree.nodes.len().checked_sub(1) {
        writer.node(last as NodeId, 0);
    }
    writer.out.join("\n")
}

struct Writer<'t> {
    tree: &'t Tree,
    out: Vec<String>,
}

fn scalar(value: &Scalar) -> String {
    match value {
        Scalar::None => format::NOTHING.into(),
        Scalar::Flag(b) => if *b { "はい" } else { "いいえ" }.into(),
        Scalar::Number(n) => format::plain(*n),
        Scalar::Text(t) => t.to_string(),
    }
}

/// `text`, or nothing where there is none.
fn also(text: Option<&str>, around: impl Fn(&str) -> String) -> String {
    text.map(around).unwrap_or_default()
}

fn guess(assumed: bool) -> &'static str {
    if assumed { "（仮）" } else { "" }
}

fn omission(omitted: usize) -> String {
    if omitted > 0 {
        format!("（{}）", left_out(omitted))
    } else {
        String::new()
    }
}

fn option(o: &Choosable) -> String {
    let badge = also(o.badge.as_deref(), |b| format!("［{b}］"));
    let note = also(o.note.as_deref(), |n| format!("：{n}"));
    format!("{}{badge}{note}", o.label)
}

impl Writer<'_> {
    fn line(&mut self, depth: usize, text: &str) {
        for line in text.lines().filter(|l| !l.is_empty()) {
            self.out.push(format!("{}{line}", "  ".repeat(depth)));
        }
    }

    fn nodes(&mut self, ids: &[NodeId], depth: usize) {
        for id in ids {
            self.node(*id, depth);
        }
    }

    fn node(&mut self, id: NodeId, depth: usize) {
        let tree = self.tree;
        let Some(node) = tree.node(id) else { return };
        if let Some(short) = short(&node.part) {
            self.line(depth, &short);
            return;
        }
        match &node.part {
            Part::Card(p) => {
                self.line(depth, &p.title);
                self.line(depth, p.caption.as_deref().unwrap_or_default());
                self.nodes(&p.children, depth);
                self.line(depth, &also(p.source.as_deref(), |s| format!("出どころ：{s}")));
            }
            Part::Stack(p) => self.nodes(&p.children, depth),
            Part::Section(p) => {
                self.line(depth, &format!("■ {}", p.title));
                self.nodes(&p.children, depth + 1);
            }
            Part::Disclosure(p) => {
                self.line(depth, &p.summary);
                self.nodes(&p.children, depth + 1);
            }
            Part::Rows(p) => self.nodes(&p.children, depth),
            Part::Row(p) => {
                let mut line = format!("・{}{}", p.title, also(p.subtitle.as_deref(), |s| format!("（{s}）")));
                let mut left = Vec::new();
                for id in &p.trailing {
                    match tree.node(*id).and_then(|n| short(&n.part)) {
                        Some(short) => line.push_str(&format!(" {short}")),
                        None => left.push(*id),
                    }
                }
                self.line(depth, &line);
                self.nodes(&left, depth + 1);
            }
            Part::Select(p) | Part::Choice(p) => self.choices(p, depth),
            Part::Checklist(p) => {
                self.line(depth, &p.label);
                for o in &p.options {
                    let mark = if p.value.contains(&o.value) { "x" } else { " " };
                    self.line(depth + 1, &format!("[{mark}] {}", option(o)));
                }
                self.left_out(p.omitted, depth + 1);
            }
            Part::Plot(p) => {
                self.line(depth, &format!("［図：{}］{}", p.label, omission(p.omitted)));
                for (i, s) in p.series.iter().enumerate() {
                    self.series(s, i, p.unit.as_deref(), depth + 1);
                }
            }
            Part::Figure(json) => self.figure(json, depth),
            _ => {}
        }
    }

    fn left_out(&mut self, omitted: usize, depth: usize) {
        if omitted > 0 {
            self.line(depth, &format!("・{}", left_out(omitted)));
        }
    }

    fn choices(&mut self, p: &Choices, depth: usize) {
        self.line(
            depth,
            &format!("{}（返事に書いてください）{}", p.label, guess(p.assumed)),
        );
        for o in &p.options {
            let now = if p.other.is_none() && o.value == p.value {
                "（今の選択）"
            } else {
                ""
            };
            self.line(depth + 1, &format!("・{}{now}", option(o)));
        }
        self.left_out(p.omitted, depth + 1);
        if let Some(other) = &p.other {
            self.line(depth + 1, &format!("・その他：{other}（今の選択）"));
        } else if p.takes_other {
            self.line(depth + 1, "・その他");
        }
    }

    fn series(&mut self, s: &Series, index: usize, unit: Option<&str>, depth: usize) {
        let points: Vec<String> = s
            .points
            .iter()
            .take(POINTS)
            .map(|p| format!("{}={}", scalar(&p.x), p.y.map_or(format::NOTHING.into(), format::plain)))
            .collect();
        let label = s
            .label
            .as_deref()
            .map_or_else(|| format!("系列 {}", index + 1), str::to_owned);
        let unit = also(unit, |u| format!("（{u}）"));
        let left = omission(s.points.len().saturating_sub(POINTS));
        self.line(depth, &format!("{label}：{}{left}{unit}", points.join("、")));
    }

    /// A figure's title and what it holds, one line for each.
    fn figure(&mut self, json: &Json, depth: usize) {
        let text = |name: &str| json.get(name).and_then(Json::as_str);
        self.line(depth, text("title").or(text("component")).unwrap_or_default());
        self.line(depth, text("caption").unwrap_or_default());
        const HELD: &[&str] = &["stats", "data", "stages", "periods", "bars", "days", "rows", "channels"];
        let rows = HELD.iter().find_map(|name| json.get(name)?.as_array());
        if let Some(rows) = rows {
            // A column that is there twice says nothing more, and would copy its cells once more.
            let mut seen = HashSet::new();
            let columns: Vec<&str> = json
                .get("columns")
                .and_then(Json::as_array)
                .map(|c| {
                    c.iter()
                        .filter_map(|c| c.get("key")?.as_str())
                        .filter(|c| seen.insert(*c))
                        .collect()
                })
                .unwrap_or_default();
            for row in rows.iter().take(ROWS) {
                self.line(depth + 1, &figure_row(row, &columns));
            }
            self.left_out(rows.len().saturating_sub(ROWS), depth + 1);
        }
        self.line(depth, &also(text("source"), |s| format!("出どころ：{s}")));
    }
}

fn figure_row(row: &Json, columns: &[&str]) -> String {
    let Json::Object(fields) = row else {
        return figure_value(row);
    };
    if !columns.is_empty() {
        let shown = columns
            .iter()
            .map(|c| fields.get(*c).map_or(format::NOTHING.into(), figure_value));
        return shown.collect::<Vec<_>>().join("｜");
    }
    // The order of JSON's fields says nothing: its name first, and the rest by theirs.
    let mut names: Vec<&str> = fields.keys().map(String::as_str).collect();
    names.sort_by_key(|n| (!matches!(*n, "label" | "name" | "date" | "time"), *n));
    names
        .iter()
        .map(|n| figure_value(&fields[*n]))
        .collect::<Vec<_>>()
        .join("｜")
}

fn figure_value(value: &Json) -> String {
    match value {
        Json::Null => format::NOTHING.into(),
        Json::Bool(b) => scalar(&Scalar::Flag(*b)),
        Json::Number(n) => n.as_f64().map_or(format::NOTHING.into(), format::plain),
        Json::String(t) => t.clone(),
        Json::Array(items) => items.iter().map(figure_value).collect::<Vec<_>>().join(" "),
        Json::Object(_) => figure_row(value, &[]),
    }
}

/// The words in a drawing, in order.
fn shape_words<'t>(shapes: &'t [Shape], out: &mut Vec<&'t str>) {
    for shape in shapes {
        match &shape.form {
            Form::Group { shapes, .. } => shape_words(shapes, out),
            Form::Label { text, .. } | Form::Tag { text, .. } if !text.is_empty() => out.push(text),
            _ => {}
        }
    }
}

fn solid_words<'t>(solids: &'t [Solid], out: &mut Vec<&'t str>) {
    for solid in solids {
        match &solid.form {
            Body::Body { solids, .. } => solid_words(solids, out),
            Body::Mark { text, .. } if !text.is_empty() => out.push(text),
            _ => {}
        }
    }
}

fn picture(what: &str, label: &str, words: &[&str], omitted: usize) -> String {
    let words = if words.is_empty() {
        String::new()
    } else {
        format!(" 文字：{}", words.join("、"))
    };
    format!("［{what}：{label}］{words}{}", omission(omitted))
}

/// A part that is one thing, in words; none for what holds more. A button's is empty: words cannot be pressed.
fn short(part: &Part) -> Option<String> {
    let unit = |unit: &Option<std::sync::Arc<str>>| also(unit.as_deref(), |u| format!(" {u}"));
    Some(match part {
        Part::Text(p) => p.text.to_string(),
        Part::Value(p) => format!(
            "{}：{}{}",
            p.label,
            p.text,
            also(p.note.as_deref(), |n| format!("（{n}）"))
        ),
        Part::Badge(p) => format!("［{}］", p.label),
        Part::Callout(p) => format!("{}{}", also(p.title.as_deref(), |t| format!("{t}：")), p.body),
        Part::Progress(p) => {
            let done = p.value.map_or("進行中".into(), |v| {
                format!("{}%", format::plain(format::round(v * 100.0, 1.0)))
            });
            format!("{}：{done}", p.label)
        }
        Part::Code(p) => p.text.to_string(),
        Part::Diff(p) => p.text.to_string(),
        Part::Time(p) => p.at.to_string(),
        Part::Link(p) => format!("{}（{}）", p.label, p.url),
        Part::Slider(p) => format!(
            "{}：{}{}{}",
            p.label,
            format::plain(p.value),
            unit(&p.unit),
            guess(p.assumed)
        ),
        Part::Field(p) => {
            let value = if p.value.is_empty() { "（空）" } else { &p.value };
            format!("{}：{value}{}", p.label, guess(p.assumed))
        }
        Part::Segment(p) => {
            let options = p.options.iter().map(|o| {
                if o.value == p.value {
                    format!("［{}］", o.label)
                } else {
                    o.label.to_string()
                }
            });
            let options = options.collect::<Vec<_>>().join(" ");
            format!("{}：{options}{}{}", p.label, omission(p.omitted), guess(p.assumed))
        }
        Part::Checkbox(p) => format!("[{}] {}", if p.checked { "x" } else { " " }, p.label),
        Part::Step(p) => {
            let (min, max) = (format::plain(p.min), format::plain(p.max));
            format!(
                "{}：{}{}（{min}〜{max}）",
                p.label,
                format::plain(p.value),
                unit(&p.unit)
            )
        }
        Part::Play(p) => format!("{}：{}", p.label, if p.on { "動いている" } else { "止まっている" }),
        Part::Canvas(p) => {
            let mut words = Vec::new();
            shape_words(&p.shapes, &mut words);
            picture("絵", &p.label, &words, p.omitted)
        }
        Part::Scene(p) => {
            let mut words = Vec::new();
            solid_words(&p.solids, &mut words);
            picture("立体", &p.label, &words, p.omitted)
        }
        Part::Sound(p) => {
            let repeats = if p.repeats { "、くり返し" } else { "" };
            format!("♪ {}（{} 音{repeats}）{}", p.label, p.notes.len(), omission(p.omitted))
        }
        Part::Divider | Part::Send(_) | Part::Reset(_) => String::new(),
        Part::Card(_)
        | Part::Stack(_)
        | Part::Section(_)
        | Part::Disclosure(_)
        | Part::Rows(_)
        | Part::Row(_)
        | Part::Select(_)
        | Part::Choice(_)
        | Part::Checklist(_)
        | Part::Plot(_)
        | Part::Figure(_) => return None,
    })
}
