// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The tree of a screen: a flat list of nodes, as a Wasm plugin's (interface parts, revision 1). The last is the root;
//! a part holds only nodes before it, each held once. As JSON a node is `{"part": {"tag", "val"}, "key"}`, a name in
//! camelCase, and what is absent is left out.
//!
//! What a node says is settled: numbers are finite, words are in their final form, and defaults are filled in.
use std::fmt;
use std::sync::Arc;

use serde::{Serialize, Serializer};

use crate::catalog::words;
use crate::format::{Format, Piece};
use crate::syntax::Span;
use crate::value::{Scalar, Value};

words! {
    /// Where the children of a stack are, across it.
    Align { Start = "start", Center = "center", End = "end", Stretch = "stretch" }
}
words! {
    /// The side of a label its x is.
    Anchor { Start = "start", Center = "center", End = "end" }
}
words! { Direction { Column = "column", Row = "row" } }
words! { FieldKind { Text = "text", Multiline = "multiline", Number = "number" } }
words! { Gap { None = "none", Small = "small", Medium = "medium", Large = "large" } }
words! {
    /// The style of a text.
    Look { Normal = "normal", Muted = "muted", Strong = "strong", Small = "small", Heading = "heading" }
}
words! { SendStyle { Primary = "primary", Secondary = "secondary" } }
words! {
    SeriesKind {
        Line = "line",
        Area = "area",
        Bar = "bar",
        /// Bars that lie down.
        Row = "row",
    }
}
words! {
    /// The ground of a card with a drawing, a scene, a plot or a sound.
    Theme {
        Ink = "ink",
        Ocean = "ocean",
        Rose = "rose",
        Violet = "violet",
        Forest = "forest",
        Amber = "amber",
        Paper = "paper",
    }
}
words! { TimeFormat { Relative = "relative", Date = "date", DateTime = "date-time", TimeOfDay = "time-of-day" } }
words! {
    /// What a color means; the app has the color.
    Tone { Neutral = "neutral", Accent = "accent", Success = "success", Warning = "warning", Danger = "danger" }
}
words! {
    Wave { Sine = "sine", Triangle = "triangle", Square = "square", Sawtooth = "sawtooth", Noise = "noise" }
}
words! { Weight { Normal = "normal", Strong = "strong" } }

/// A color of a drawing: a role, whose color is the theme's, one of the series, or its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// Words, and what matters.
    Ink,
    /// Quiet lines and words.
    Soft,
    /// Faint lines.
    Faint,
    Accent,
    /// The ground.
    Ground,
    /// c1 to c6: 0 to 5.
    Series(u8),
    Rgb([u8; 3]),
    /// Not painted.
    None,
}

const SERIES: [[u8; 3]; 6] = [
    [0x4f, 0x9d, 0xff],
    [0x33, 0xc4, 0x8d],
    [0xf5, 0xa5, 0x24],
    [0xf2, 0x64, 0x7a],
    [0xa7, 0x8b, 0xfa],
    [0x22, 0xb8, 0xcf],
];

impl Color {
    /// The names; #rrggbb is one too.
    pub const NAMES: &'static [&'static str] = &[
        "ink", "soft", "faint", "accent", "bg", "c1", "c2", "c3", "c4", "c5", "c6", "none",
    ];

    pub fn read(text: &str) -> Option<Color> {
        Some(match text {
            "ink" => Color::Ink,
            "soft" => Color::Soft,
            "faint" => Color::Faint,
            "accent" => Color::Accent,
            "bg" => Color::Ground,
            "none" => Color::None,
            _ => match text.as_bytes() {
                [b'c', n @ b'1'..=b'6'] => Color::Series(n - b'1'),
                [b'#', digits @ ..] if digits.len() == 6 && digits.iter().all(u8::is_ascii_hexdigit) => {
                    let n = u32::from_str_radix(&text[1..], 16).ok()?;
                    Color::Rgb([(n >> 16) as u8, (n >> 8) as u8, n as u8])
                }
                _ => return None,
            },
        })
    }

    /// Red, green and blue on a card of `theme`; none when it is not painted.
    pub fn rgb(self, theme: Theme) -> Option<[u8; 3]> {
        let roles = theme.colors();
        Some(match self {
            Color::Ground => roles[0],
            Color::Ink => roles[1],
            Color::Soft => roles[2],
            Color::Faint => roles[3],
            Color::Accent => roles[4],
            Color::Series(n) => SERIES[usize::from(n) % SERIES.len()],
            Color::Rgb(rgb) => rgb,
            Color::None => return None,
        })
    }
}

impl fmt::Display for Color {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Color::Ink => f.write_str("ink"),
            Color::Soft => f.write_str("soft"),
            Color::Faint => f.write_str("faint"),
            Color::Accent => f.write_str("accent"),
            Color::Ground => f.write_str("bg"),
            Color::None => f.write_str("none"),
            Color::Series(n) => write!(f, "c{}", n + 1),
            Color::Rgb([r, g, b]) => write!(f, "#{r:02x}{g:02x}{b:02x}"),
        }
    }
}

impl Serialize for Color {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl Theme {
    /// The ground, ink, soft, faint and accent.
    pub fn colors(self) -> [[u8; 3]; 5] {
        const fn rgb(n: u32) -> [u8; 3] {
            [(n >> 16) as u8, (n >> 8) as u8, n as u8]
        }
        let [ground, ink, soft, faint, accent] = match self {
            Theme::Ink => [0x0a0a0a, 0xfafafa, 0xa1a1a1, 0x3a3a3a, 0x7cb7ff],
            Theme::Ocean => [0x0b5fd9, 0xffffff, 0xd3e4ff, 0x4b8bea, 0xffe59a],
            Theme::Rose => [0xf1dcdb, 0x23402f, 0x4d6656, 0xd3bab8, 0xa83a3a],
            Theme::Violet => [0x7a35e8, 0xffffff, 0xeadcff, 0x9d6af2, 0xffe59a],
            Theme::Forest => [0x12382b, 0xf0f7ea, 0xa9c7b4, 0x2f5a49, 0xffb86b],
            Theme::Amber => [0xf7d58a, 0x3a2606, 0x6b4a12, 0xe0b75f, 0xa8321a],
            Theme::Paper => [0xf7f5f0, 0x1c1b19, 0x5d5a53, 0xd9d5cb, 0x1f5fbf],
        };
        [rgb(ground), rgb(ink), rgb(soft), rgb(faint), rgb(accent)]
    }
}

/// A note's height in Hz: a number of 20 to 12000, or a name (C4, F#3, Bb1; A4 is 440).
pub(crate) fn pitch(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => (20.0..=12000.0).contains(n).then_some(*n),
        Value::Text(text) => {
            let (letter, rest) = text.as_bytes().split_first()?;
            let semitone = match letter {
                b'C' => 0,
                b'D' => 2,
                b'E' => 4,
                b'F' => 5,
                b'G' => 7,
                b'A' => 9,
                b'B' => 11,
                _ => return None,
            };
            let (shift, octave) = match rest {
                [b'#', octave] => (1, octave),
                [b'b', octave] => (-1, octave),
                [octave] => (0, octave),
                _ => return None,
            };
            let octave = i32::from(octave.checked_sub(b'0').filter(|o| *o <= 8)?);
            let from_a4 = semitone + shift + (octave - 4) * 12 - 9;
            Some(440.0 * (f64::from(from_a4) / 12.0).exp2())
        }
        _ => None,
    }
}

/// A node's place in the tree.
pub type NodeId = u32;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Tree {
    pub nodes: Vec<Node>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Node {
    pub part: Part,
    /// What it is from one tree to the next, unique in a tree: an input's is its state's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<Arc<str>>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "tag", content = "val", rename_all = "kebab-case")]
pub enum Part {
    Card(Card),
    Stack(Stack),
    Section(Section),
    Disclosure(Disclosure),
    Divider,
    Text(Text),
    Value(Shown),
    Badge(Badge),
    Callout(Callout),
    Progress(Progress),
    Code(Code),
    Diff(Diff),
    Time(Time),
    Link(Link),
    Rows(Rows),
    Row(Row),
    Slider(Slider),
    Field(Field),
    Select(Choices),
    Segment(Choices),
    Choice(Choices),
    Checkbox(Checkbox),
    Checklist(Checklist),
    Step(Step),
    Play(Play),
    Send(Send),
    Reset(Reset),
    Canvas(Canvas),
    Scene(Scene),
    Plot(Plot),
    Sound(Sound),
    /// gasho-ui's JSON (`"v": 1`), as gasho-daemon's visuals checks it: its contents are not checked here.
    Figure(serde_json::Value),
}

impl Part {
    /// The nodes it holds, in order.
    pub fn children(&self) -> &[NodeId] {
        match self {
            Part::Card(p) => &p.children,
            Part::Stack(p) => &p.children,
            Part::Section(p) => &p.children,
            Part::Disclosure(p) => &p.children,
            Part::Rows(p) => &p.children,
            Part::Row(p) => &p.trailing,
            _ => &[],
        }
    }
}

impl Tree {
    /// The outermost node.
    pub fn root(&self) -> Option<&Node> {
        self.nodes.last()
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id as usize)
    }

    /// The theme of the card.
    pub(crate) fn theme(&self) -> Theme {
        match self.root().map(|n| &n.part) {
            Some(Part::Card(card)) => card.theme.unwrap_or(Theme::Ink),
            _ => Theme::Ink,
        }
    }
}

/// Defines records of a tree: camelCase, and what is absent left out.
macro_rules! records {
    ($($(#[$doc:meta])* $name:ident { $($(#[$about:meta])* $field:ident: $of:ty),+ $(,)? })+) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq, Serialize)]
        #[serde(rename_all = "camelCase")]
        pub struct $name { $($(#[$about])* pub $field: $of),+ }
    )+};
}

records! {
    /// The root of a card. `caption` is under its title and `source` under its contents.
    Card {
        title: Arc<str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        caption: Option<Arc<str>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        source: Option<Arc<str>>,
        /// Only of a card with a drawing, a scene, a plot or a sound: the others are on the screen's own ground.
        #[serde(skip_serializing_if = "Option::is_none")]
        theme: Option<Theme>,
        children: Vec<NodeId>,
    }
    Stack { direction: Direction, gap: Gap, align: Align, spread: bool, children: Vec<NodeId> }
    Section { title: Arc<str>, children: Vec<NodeId> }
    /// `open` is how it is first.
    Disclosure { summary: Arc<str>, open: bool, children: Vec<NodeId> }
    Text { text: Arc<str>, style: Look, tone: Tone }
    /// A value with its name.
    Shown {
        label: Arc<str>,
        /// The whole of it, as it is written.
        text: Arc<str>,
        /// The same with its units apart.
        pieces: Vec<Piece>,
        /// The number, to move from one to the next.
        #[serde(skip_serializing_if = "Option::is_none")]
        number: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        format: Option<Format>,
        tone: Tone,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<Arc<str>>,
    }
    Badge {
        label: Arc<str>,
        tone: Tone,
        #[serde(skip_serializing_if = "Option::is_none")]
        icon: Option<Arc<str>>,
    }
    Callout {
        tone: Tone,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<Arc<str>>,
        body: Arc<str>,
    }
    Progress {
        label: Arc<str>,
        /// 0 to 1; none while how far it is is not known.
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<f64>,
    }
    Code {
        text: Arc<str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        language: Option<Arc<str>>,
    }
    Diff { text: Arc<str> }
    /// `at` is as the text says it: the app reads it, and shows it as it is when it cannot.
    Time { at: Arc<str>, format: TimeFormat }
    /// `url` starts with https://.
    Link { label: Arc<str>, url: Arc<str> }
    Rows { children: Vec<NodeId> }
    Row {
        title: Arc<str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        subtitle: Option<Arc<str>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        icon: Option<Arc<str>>,
        trailing: Vec<NodeId>,
    }
    /// `assumed`: the value is a guess the person has not touched.
    Slider {
        name: Arc<str>,
        label: Arc<str>,
        min: f64,
        max: f64,
        step: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        unit: Option<Arc<str>>,
        value: f64,
        assumed: bool,
    }
    Field {
        name: Arc<str>,
        label: Arc<str>,
        kind: FieldKind,
        value: Arc<str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        placeholder: Option<Arc<str>>,
        assumed: bool,
    }
    /// A Select, a Segment or a Choice.
    Choices {
        name: Arc<str>,
        label: Arc<str>,
        options: Vec<Choosable>,
        value: Scalar,
        /// Of a Choice of texts: 「その他」 is offered, and what the person writes is the value (`State::set_other`).
        takes_other: bool,
        /// The value is what the person wrote for 「その他」.
        #[serde(skip_serializing_if = "Option::is_none")]
        other: Option<Arc<str>>,
        assumed: bool,
        /// How many options are left out.
        #[serde(skip_serializing_if = "is_zero")]
        omitted: usize,
    }
    Choosable {
        value: Scalar,
        label: Arc<str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        note: Option<Arc<str>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        badge: Option<Arc<str>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        tone: Option<Tone>,
        #[serde(skip_serializing_if = "Option::is_none")]
        color: Option<Color>,
    }
    Checkbox { name: Arc<str>, label: Arc<str>, checked: bool, switch: bool }
    Checklist {
        name: Arc<str>,
        label: Arc<str>,
        options: Vec<Choosable>,
        /// What is checked.
        value: Vec<Scalar>,
        #[serde(skip_serializing_if = "is_zero")]
        omitted: usize,
    }
    Step {
        name: Arc<str>,
        label: Arc<str>,
        min: f64,
        max: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        unit: Option<Arc<str>>,
        value: f64,
    }
    Play { name: Arc<str>, label: Arc<str>, on: bool }
    /// Sends `text` as the person's words. `starts`: it starts a piece of work, so that it is pulled, not pressed.
    Send { label: Arc<str>, text: Arc<str>, style: SendStyle, enabled: bool, starts: bool }
    /// `enabled`: a value is not its first one.
    Reset { label: Arc<str>, enabled: bool }
    Canvas {
        width: f64,
        height: f64,
        label: Arc<str>,
        /// The later ones over the earlier.
        shapes: Vec<Shape>,
        #[serde(skip_serializing_if = "is_zero")]
        omitted: usize,
    }
    /// What is pressed: the state's name and the value it takes. `on`: it has the value (a list holds it).
    Press { name: Arc<str>, value: Scalar, on: bool }
    Paint {
        fill: Color,
        stroke: Color,
        width: f64,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        dash: Vec<f64>,
    }
    Point { x: f64, y: f64 }
    /// `size` is what the width holds; x is to the right, y up and z to the front. Angles are in degrees.
    Scene {
        width: f64,
        height: f64,
        size: f64,
        yaw: f64,
        pitch: f64,
        label: Arc<str>,
        solids: Vec<Solid>,
        #[serde(skip_serializing_if = "is_zero")]
        omitted: usize,
    }
    Plot {
        height: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        unit: Option<Arc<str>>,
        label: Arc<str>,
        series: Vec<Series>,
        #[serde(skip_serializing_if = "is_zero")]
        omitted: usize,
    }
    Series {
        kind: SeriesKind,
        color: Color,
        dash: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        label: Option<Arc<str>>,
        points: Vec<PlotPoint>,
    }
    /// `y` is absent where there is no value.
    PlotPoint {
        x: Scalar,
        #[serde(skip_serializing_if = "Option::is_none")]
        y: Option<f64>,
    }
    Sound {
        name: Arc<str>,
        label: Arc<str>,
        on: bool,
        #[serde(rename = "loop")]
        repeats: bool,
        /// In seconds; where it is repeated from.
        #[serde(skip_serializing_if = "Option::is_none")]
        length: Option<f64>,
        notes: Vec<Note>,
        #[serde(skip_serializing_if = "is_zero")]
        omitted: usize,
    }
    /// `at` and `length` are in seconds, `pitch` in Hz, `volume` 0 to 1. `fade`: it dies away.
    Note { pitch: f64, at: f64, length: f64, wave: Wave, volume: f64, fade: bool }
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A shape of a drawing. x is to the right and y down, from the top left; angles are in degrees, clockwise.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Shape {
    #[serde(flatten)]
    pub form: Form,
    /// Around its own middle; of a group, around its x and y.
    pub rotate: f64,
    pub opacity: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub press: Option<Press>,
    /// Where it is written.
    #[serde(skip)]
    pub(crate) at: Span,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Form {
    Group {
        x: f64,
        y: f64,
        scale: f64,
        shapes: Vec<Shape>,
    },
    /// Either `d`, a path as SVG writes it, or `points`, moved by x and y.
    Path {
        #[serde(skip_serializing_if = "Option::is_none")]
        d: Option<Arc<str>>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        points: Vec<Point>,
        close: bool,
        x: f64,
        y: f64,
        paint: Paint,
    },
    Line {
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        arrow: bool,
        paint: Paint,
    },
    /// An ellipse where `ry` is not `r`.
    Circle {
        x: f64,
        y: f64,
        r: f64,
        ry: f64,
        paint: Paint,
    },
    Rect {
        x: f64,
        y: f64,
        w: f64,
        h: f64,
        radius: f64,
        paint: Paint,
    },
    /// `y` is the middle of the words.
    Label {
        x: f64,
        y: f64,
        size: f64,
        align: Anchor,
        weight: Weight,
        fill: Color,
        text: Arc<str>,
    },
    /// A small mark with words in it, x and y its middle.
    Tag { x: f64, y: f64, text: Arc<str> },
}

/// A solid of a scene.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Solid {
    #[serde(flatten)]
    pub form: Body,
    pub opacity: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub press: Option<Press>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case", rename_all_fields = "camelCase")]
pub enum Body {
    /// Turned around z, then x, then y, each counterclockwise seen from its positive side.
    Body {
        x: f64,
        y: f64,
        z: f64,
        turn_x: f64,
        turn_y: f64,
        turn_z: f64,
        scale: f64,
        solids: Vec<Solid>,
    },
    Sphere {
        x: f64,
        y: f64,
        z: f64,
        r: f64,
        color: Color,
    },
    Box {
        x: f64,
        y: f64,
        z: f64,
        w: f64,
        h: f64,
        d: f64,
        color: Color,
    },
    /// From one point to the other, `r` wide at the first and `r2` at the second.
    Tube {
        x1: f64,
        y1: f64,
        z1: f64,
        x2: f64,
        y2: f64,
        z2: f64,
        r: f64,
        r2: f64,
        color: Color,
    },
    /// Rows from the back to the front, each of heights from the left to the right, all of one length. From `color`,
    /// the lowest, to `color2`.
    Surface {
        heights: Vec<Vec<f64>>,
        w: f64,
        d: f64,
        x: f64,
        y: f64,
        z: f64,
        color: Color,
        color2: Color,
    },
    Mark {
        x: f64,
        y: f64,
        z: f64,
        text: Arc<str>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_read_and_written() {
        for name in Color::NAMES.iter().copied().chain(["#0a1bff"]) {
            assert_eq!(Color::read(name).map(|c| c.to_string()).as_deref(), Some(name));
        }
        for wrong in ["", "red", "c0", "c7", "#fff", "#0a1bfg", "#+a1bff", "＃0a1bff", "INK"] {
            assert_eq!(Color::read(wrong), None, "{wrong}");
        }
        assert_eq!(Color::Ink.rgb(Theme::Ink), Some([0xfa; 3]));
        assert_eq!(Color::None.rgb(Theme::Ink), None);
    }

    #[test]
    fn pitches() {
        let hz = |t: &str| pitch(&Value::from(t));
        assert_eq!(hz("A4"), Some(440.0));
        assert_eq!(hz("A3"), Some(220.0));
        assert_eq!(hz("F#3"), hz("Gb3"));
        assert_eq!(hz("C4").map(f64::round), Some(262.0));
        for wrong in ["", "H4", "C", "C9", "c4", "C##4", "C44", "ド"] {
            assert_eq!(hz(wrong), None, "{wrong}");
        }
        assert_eq!(pitch(&Value::Number(55.0)), Some(55.0));
        assert_eq!(pitch(&Value::Number(5.0)), None);
    }
}
