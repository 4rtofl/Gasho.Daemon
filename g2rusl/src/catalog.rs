// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The parts, their attributes and the functions there are: what `check` compares a text with, and what a guide of the
//! language is made from, so that the two do not part.
use crate::tree::{
    Align, Anchor, Direction, FieldKind, Gap, Look, SendStyle, SeriesKind, Theme, TimeFormat, Tone, Wave, Weight,
};

/// An enum whose values are words of the language, each written once.
macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($(#[$about:meta])* $variant:ident = $word:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($(#[$about])* $variant),+ }

        impl $name {
            pub const WORDS: &'static [&'static str] = &[$($word),+];

            pub fn from_word(word: &str) -> Option<$name> {
                match word { $($word => Some($name::$variant),)+ _ => None }
            }

            pub fn word(self) -> &'static str {
                match self { $($name::$variant => $word),+ }
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
                to.serialize_str(self.word())
            }
        }
    };
}
pub(crate) use words;

/// What an attribute takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takes {
    Text,
    Number,
    Flag,
    List,
    Record,
    /// Any value.
    Any,
    /// A role's name, c1 to c6, or #rrggbb.
    Color,
    /// One of the words.
    Word(&'static [&'static str]),
    /// A state's name, whose value is one of these (Text, Number, Flag or List).
    State(&'static [Takes]),
    /// The name a repetition gives its item.
    Name,
}

impl Takes {
    /// As a guide writes it.
    pub fn describe(self) -> String {
        match self {
            Takes::Text => "文字列".into(),
            Takes::Number => "数".into(),
            Takes::Flag => "true/false".into(),
            Takes::List => "並び".into(),
            Takes::Record => "{ }".into(),
            Takes::Any => "値".into(),
            Takes::Color => "色".into(),
            Takes::Name => "名前".into(),
            Takes::Word(words) => words.iter().map(|w| format!("\"{w}\"")).collect::<Vec<_>>().join("|"),
            Takes::State(of) => {
                format!(
                    "state の名前（{}）",
                    of.iter().map(|t| t.describe()).collect::<Vec<_>>().join("か")
                )
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Attribute {
    pub name: &'static str,
    pub takes: Takes,
    pub required: bool,
}

/// What a part has between its tags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Holds {
    Nothing,
    Words,
    /// Parts and words.
    Parts,
    /// Shapes of a drawing.
    Shapes,
    /// Solids of a scene.
    Solids,
    /// These parts only.
    Only(&'static [&'static str]),
}

/// Where a part is placed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Within {
    /// Outermost.
    Root,
    /// Anywhere parts are, and outermost.
    RootOrParts,
    /// Anywhere parts are.
    Parts,
    Canvas,
    Scene,
    /// In these parts only.
    Only(&'static [&'static str]),
    /// Wherever what it holds may be.
    Anywhere,
}

/// What a part is for: the guide's headings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Show,
    Act,
    Draw,
    Solid,
    Sound,
    /// gasho-ui's figures: what they hold is checked by gasho-daemon's visuals.
    Figure,
    Repeat,
}

#[derive(Debug)]
pub struct Part {
    pub name: &'static str,
    pub group: Group,
    pub within: Within,
    pub holds: Holds,
    attributes: &'static [&'static [Attribute]],
}

impl Part {
    pub fn attributes(&self) -> impl Iterator<Item = &'static Attribute> + use<> {
        self.attributes.iter().flat_map(|a| a.iter())
    }

    pub fn attribute(&self, name: &str) -> Option<&'static Attribute> {
        self.attributes().find(|a| a.name == name)
    }

    /// The figure's name in gasho-ui.
    pub(crate) fn figure(&self) -> Option<&'static str> {
        FIGURES.iter().find(|(name, _)| *name == self.name).map(|(_, id)| *id)
    }

    /// Whether the person changes a value with it.
    pub(crate) fn is_input(&self) -> bool {
        matches!(self.group, Group::Act | Group::Sound) && self.attribute("bind").is_some()
    }
}

use Takes::{Any, Color, Flag, List, Number, Record, State, Text, Word};

const fn need(name: &'static str, takes: Takes) -> Attribute {
    Attribute {
        name,
        takes,
        required: true,
    }
}

const fn may(name: &'static str, takes: Takes) -> Attribute {
    Attribute {
        name,
        takes,
        required: false,
    }
}

const PRESS: &[Attribute] = &[may("bind", State(&[Text, Number, Flag, List])), may("value", Any)];
const PAINT: &[Attribute] = &[
    may("fill", Color),
    may("stroke", Color),
    may("width", Number),
    may("dash", List),
    may("opacity", Number),
    may("rotate", Number),
];
const SOLID: &[Attribute] = &[may("color", Color), may("opacity", Number)];
const FIGURE: &[Attribute] = &[
    may("title", Text),
    may("caption", Text),
    may("source", Text),
    may("format", Any),
];
const CHOOSE: &[Attribute] = &[
    need("bind", State(&[Text, Number])),
    need("label", Text),
    may("assumed", Flag),
];

const fn part(
    name: &'static str,
    group: Group,
    within: Within,
    holds: Holds,
    attributes: &'static [&'static [Attribute]],
) -> Part {
    Part {
        name,
        group,
        within,
        holds,
        attributes,
    }
}

const fn show(name: &'static str, holds: Holds, attributes: &'static [&'static [Attribute]]) -> Part {
    part(name, Group::Show, Within::Parts, holds, attributes)
}

const fn act(name: &'static str, holds: Holds, attributes: &'static [&'static [Attribute]]) -> Part {
    part(name, Group::Act, Within::Parts, holds, attributes)
}

const fn shape(name: &'static str, holds: Holds, attributes: &'static [&'static [Attribute]]) -> Part {
    part(name, Group::Draw, Within::Canvas, holds, attributes)
}

const fn solid(name: &'static str, holds: Holds, attributes: &'static [&'static [Attribute]]) -> Part {
    part(name, Group::Solid, Within::Scene, holds, attributes)
}

const fn figure(name: &'static str, attributes: &'static [&'static [Attribute]]) -> Part {
    part(name, Group::Figure, Within::RootOrParts, Holds::Nothing, attributes)
}

const OPTIONS: Holds = Holds::Only(&["Option", "Each"]);

/// Every part.
pub static PARTS: &[Part] = &[
    part(
        "Card",
        Group::Show,
        Within::Root,
        Holds::Parts,
        &[&[
            need("title", Text),
            may("caption", Text),
            may("source", Text),
            may("theme", Word(Theme::WORDS)),
        ]],
    ),
    show(
        "Stack",
        Holds::Parts,
        &[&[
            may("direction", Word(Direction::WORDS)),
            may("gap", Word(Gap::WORDS)),
            may("align", Word(Align::WORDS)),
            may("spread", Flag),
        ]],
    ),
    show("Section", Holds::Parts, &[&[need("title", Text)]]),
    show(
        "Disclosure",
        Holds::Parts,
        &[&[need("summary", Text), may("open", Flag)]],
    ),
    show("Divider", Holds::Nothing, &[]),
    show(
        "Text",
        Holds::Words,
        &[&[may("style", Word(Look::WORDS)), may("tone", Word(Tone::WORDS))]],
    ),
    show(
        "Value",
        Holds::Nothing,
        &[&[
            need("label", Text),
            need("value", Any),
            may("format", Any),
            may("tone", Word(Tone::WORDS)),
            may("note", Text),
        ]],
    ),
    show(
        "Badge",
        Holds::Words,
        &[&[may("tone", Word(Tone::WORDS)), may("icon", Text)]],
    ),
    show(
        "Callout",
        Holds::Words,
        &[&[may("tone", Word(Tone::WORDS)), may("title", Text)]],
    ),
    show(
        "Progress",
        Holds::Nothing,
        &[&[need("label", Text), may("value", Number)]],
    ),
    show("Code", Holds::Nothing, &[&[need("text", Text), may("language", Text)]]),
    show("Diff", Holds::Nothing, &[&[need("text", Text)]]),
    show(
        "Time",
        Holds::Nothing,
        &[&[need("at", Text), may("format", Word(TimeFormat::WORDS))]],
    ),
    show("Link", Holds::Words, &[&[need("href", Text)]]),
    show("Rows", Holds::Only(&["Row", "Each", "If"]), &[]),
    part(
        "Row",
        Group::Show,
        Within::Only(&["Rows"]),
        Holds::Parts,
        &[&[need("title", Text), may("subtitle", Text), may("icon", Text)]],
    ),
    act(
        "Slider",
        Holds::Nothing,
        &[&[
            need("bind", State(&[Number])),
            need("label", Text),
            need("min", Number),
            need("max", Number),
            may("step", Number),
            may("unit", Text),
            may("assumed", Flag),
        ]],
    ),
    act(
        "Field",
        Holds::Nothing,
        &[CHOOSE, &[may("kind", Word(FieldKind::WORDS)), may("placeholder", Text)]],
    ),
    act("Select", OPTIONS, &[CHOOSE]),
    act("Choice", Holds::Only(&["Option"]), &[CHOOSE]),
    act(
        "Checkbox",
        Holds::Nothing,
        &[&[need("bind", State(&[Flag])), need("label", Text), may("switch", Flag)]],
    ),
    act(
        "Checklist",
        OPTIONS,
        &[&[need("bind", State(&[List])), need("label", Text)]],
    ),
    part(
        "Option",
        Group::Act,
        Within::Only(&["Choice", "Select", "Checklist", "Segment"]),
        Holds::Nothing,
        &[&[
            need("value", Any),
            may("label", Text),
            may("note", Text),
            may("badge", Text),
            may("tone", Word(Tone::WORDS)),
            may("color", Color),
        ]],
    ),
    act(
        "Send",
        Holds::Words,
        &[&[
            need("text", Text),
            may("style", Word(SendStyle::WORDS)),
            may("when", Flag),
            may("starts", Flag),
        ]],
    ),
    act("Reset", Holds::Words, &[]),
    act("Segment", OPTIONS, &[CHOOSE]),
    act(
        "Step",
        Holds::Nothing,
        &[&[
            need("bind", State(&[Number])),
            need("label", Text),
            need("min", Number),
            need("max", Number),
            may("unit", Text),
        ]],
    ),
    act(
        "Play",
        Holds::Nothing,
        &[&[need("bind", State(&[Flag])), need("label", Text)]],
    ),
    part(
        "Canvas",
        Group::Draw,
        Within::Parts,
        Holds::Shapes,
        &[&[need("width", Number), need("height", Number), need("label", Text)]],
    ),
    shape(
        "Group",
        Holds::Shapes,
        &[
            &[
                may("x", Number),
                may("y", Number),
                may("scale", Number),
                may("rotate", Number),
                may("opacity", Number),
            ],
            PRESS,
        ],
    ),
    shape(
        "Path",
        Holds::Nothing,
        &[
            &[
                may("d", Text),
                may("points", List),
                may("close", Flag),
                may("x", Number),
                may("y", Number),
            ],
            PAINT,
            PRESS,
        ],
    ),
    shape(
        "Line",
        Holds::Nothing,
        &[
            &[
                need("x1", Number),
                need("y1", Number),
                need("x2", Number),
                need("y2", Number),
                may("arrow", Flag),
            ],
            PAINT,
            PRESS,
        ],
    ),
    shape(
        "Circle",
        Holds::Nothing,
        &[
            &[
                need("x", Number),
                need("y", Number),
                need("r", Number),
                may("ry", Number),
            ],
            PAINT,
            PRESS,
        ],
    ),
    shape(
        "Rect",
        Holds::Nothing,
        &[
            &[
                need("x", Number),
                need("y", Number),
                need("w", Number),
                need("h", Number),
                may("radius", Number),
            ],
            PAINT,
            PRESS,
        ],
    ),
    shape(
        "Label",
        Holds::Words,
        &[
            &[
                need("x", Number),
                need("y", Number),
                may("size", Number),
                may("align", Word(Anchor::WORDS)),
                may("weight", Word(Weight::WORDS)),
                may("fill", Color),
                may("opacity", Number),
            ],
            PRESS,
        ],
    ),
    shape("Tag", Holds::Words, &[&[need("x", Number), need("y", Number)], PRESS]),
    part(
        "Plot",
        Group::Draw,
        Within::Parts,
        Holds::Only(&["Series", "Each", "If"]),
        &[&[
            may("height", Number),
            may("min", Number),
            may("max", Number),
            may("unit", Text),
            need("label", Text),
        ]],
    ),
    part(
        "Series",
        Group::Draw,
        Within::Only(&["Plot"]),
        Holds::Nothing,
        &[&[
            need("points", List),
            may("kind", Word(SeriesKind::WORDS)),
            may("color", Color),
            may("dash", Flag),
            may("label", Text),
        ]],
    ),
    part(
        "Scene",
        Group::Solid,
        Within::Parts,
        Holds::Solids,
        &[&[
            need("width", Number),
            need("height", Number),
            need("size", Number),
            need("label", Text),
            may("yaw", Number),
            may("pitch", Number),
        ]],
    ),
    solid(
        "Body",
        Holds::Solids,
        &[
            &[
                may("x", Number),
                may("y", Number),
                may("z", Number),
                may("turnX", Number),
                may("turnY", Number),
                may("turnZ", Number),
                may("scale", Number),
                may("opacity", Number),
            ],
            PRESS,
        ],
    ),
    solid(
        "Sphere",
        Holds::Nothing,
        &[
            &[
                need("x", Number),
                need("y", Number),
                need("z", Number),
                need("r", Number),
            ],
            SOLID,
            PRESS,
        ],
    ),
    solid(
        "Box",
        Holds::Nothing,
        &[
            &[
                need("x", Number),
                need("y", Number),
                need("z", Number),
                need("w", Number),
                need("h", Number),
                need("d", Number),
            ],
            SOLID,
            PRESS,
        ],
    ),
    solid(
        "Tube",
        Holds::Nothing,
        &[
            &[
                need("x1", Number),
                need("y1", Number),
                need("z1", Number),
                need("x2", Number),
                need("y2", Number),
                need("z2", Number),
                need("r", Number),
                may("r2", Number),
            ],
            SOLID,
            PRESS,
        ],
    ),
    solid(
        "Surface",
        Holds::Nothing,
        &[
            &[
                need("heights", List),
                need("w", Number),
                need("d", Number),
                may("x", Number),
                may("y", Number),
                may("z", Number),
                may("color2", Color),
            ],
            SOLID,
        ],
    ),
    solid(
        "Mark",
        Holds::Words,
        &[&[need("x", Number), need("y", Number), need("z", Number)], PRESS],
    ),
    part(
        "Sound",
        Group::Sound,
        Within::Parts,
        Holds::Only(&["Note", "Each", "If"]),
        &[&[
            need("bind", State(&[Flag])),
            need("label", Text),
            may("loop", Flag),
            may("length", Number),
        ]],
    ),
    part(
        "Note",
        Group::Sound,
        Within::Only(&["Sound"]),
        Holds::Nothing,
        &[&[
            need("pitch", Any),
            may("at", Number),
            need("length", Number),
            may("wave", Word(Wave::WORDS)),
            may("volume", Number),
            may("fade", Flag),
        ]],
    ),
    figure("StatCard", &[&[need("stats", List)], FIGURE]),
    figure(
        "BarChart",
        &[
            &[
                need("series", List),
                need("data", List),
                may("variant", Word(&["grouped", "stacked"])),
            ],
            FIGURE,
        ],
    ),
    figure(
        "DonutChart",
        &[&[need("data", List), may("variant", Word(&["donut", "semi"]))], FIGURE],
    ),
    figure(
        "AreaChart",
        &[
            &[
                need("ranges", Record),
                may("defaultRange", Text),
                may("goodWhen", Word(&["up", "down", "neither"])),
            ],
            FIGURE,
        ],
    ),
    figure("FunnelChart", &[&[need("stages", List)], FIGURE]),
    figure("ActivityHeatmap", &[&[need("unit", Text), need("days", List)], FIGURE]),
    figure(
        "TrafficCard",
        &[&[need("channels", List), need("ranges", List)], FIGURE],
    ),
    figure(
        "Earnings",
        &[
            &[
                need("periods", List),
                may("currency", Text),
                may("goodWhen", Word(&["up", "down"])),
            ],
            FIGURE,
        ],
    ),
    figure(
        "CandlestickChart",
        &[
            &[
                need("symbol", Text),
                may("name", Text),
                may("currency", Text),
                need("bars", List),
            ],
            FIGURE,
        ],
    ),
    figure(
        "DataTable",
        &[
            &[need("columns", List), need("rows", List), may("defaultSort", Record)],
            FIGURE,
        ],
    ),
    part(
        "If",
        Group::Repeat,
        Within::Anywhere,
        Holds::Parts,
        &[&[need("test", Any)]],
    ),
    part(
        "Each",
        Group::Repeat,
        Within::Anywhere,
        Holds::Parts,
        &[&[need("of", List), need("as", Takes::Name)]],
    ),
];

const FIGURES: &[(&str, &str)] = &[
    ("StatCard", "stat-card"),
    ("BarChart", "bar-chart"),
    ("DonutChart", "donut-chart"),
    ("AreaChart", "interactive-area-chart"),
    ("FunnelChart", "funnel-chart"),
    ("ActivityHeatmap", "activity-heatmap"),
    ("TrafficCard", "traffic-card"),
    ("Earnings", "earnings"),
    ("CandlestickChart", "candlestick-chart"),
    ("DataTable", "data-table"),
];

pub fn find(name: &str) -> Option<&'static Part> {
    PARTS.iter().find(|p| p.name == name)
}

/// The names of the parts `keep` takes, as a hint lists them.
pub(crate) fn names(keep: impl Fn(&Part) -> bool) -> String {
    PARTS
        .iter()
        .filter(|p| keep(p))
        .map(|p| p.name)
        .collect::<Vec<_>>()
        .join("・")
}

macro_rules! functions {
    ($($variant:ident = $word:literal ($($takes:expr),* ; $needed:literal) -> $gives:expr),+ $(,)?) => {
        /// The functions there are.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Function { $($variant),+ }

        impl Function {
            pub const NAMES: &'static [&'static str] = &[$($word),+];

            pub fn from_name(name: &str) -> Option<Function> {
                match name { $($word => Some(Function::$variant),)+ _ => None }
            }

            pub fn name(self) -> &'static str {
                match self { $(Function::$variant => $word),+ }
            }

            /// What it takes, in order, and how many of them it needs.
            pub fn takes(self) -> (&'static [Takes], usize) {
                match self {
                    $(Function::$variant => {
                        const TAKES: &[Takes] = &[$($takes),*];
                        (TAKES, $needed)
                    })+
                }
            }

            pub fn gives(self) -> Takes {
                match self { $(Function::$variant => $gives),+ }
            }
        }
    };
}

functions! {
    Sum = "sum"(List; 1) -> Number,
    Avg = "avg"(List; 1) -> Number,
    Count = "count"(Any; 1) -> Number,
    // Of numbers, or of a list of them: any number of them.
    Min = "min"(Any; 1) -> Number,
    Max = "max"(Any; 1) -> Number,
    Round = "round"(Number, Number; 1) -> Number,
    Floor = "floor"(Number; 1) -> Number,
    Ceil = "ceil"(Number; 1) -> Number,
    Abs = "abs"(Number; 1) -> Number,
    Clamp = "clamp"(Number, Number, Number; 3) -> Number,
    Join = "join"(List, Text; 1) -> Text,
    Includes = "includes"(Any, Any; 2) -> Flag,
    Format = "format"(Number, Any; 1) -> Text,
    Sin = "sin"(Number; 1) -> Number,
    Cos = "cos"(Number; 1) -> Number,
    Sqrt = "sqrt"(Number; 1) -> Number,
    Pow = "pow"(Number, Number; 2) -> Number,
    Mix = "mix"(Number, Number, Number; 3) -> Number,
    Range = "range"(Number, Number, Number; 2) -> List,
}

impl Function {
    /// Whether it takes any number of values.
    pub fn takes_many(self) -> bool {
        matches!(self, Function::Min | Function::Max)
    }
}

/// What `github(…)` gives.
pub const GITHUB: &[(&str, Takes)] = &[
    ("state", Text),
    ("title", Text),
    ("draft", Flag),
    ("url", Text),
    ("comments", Number),
    ("additions", Number),
    ("deletions", Number),
    ("changedFiles", Number),
    ("checks", Text),
    ("checksDone", Number),
    ("checksTotal", Number),
];

/// What `session()` gives.
pub const SESSION: &[(&str, Takes)] = &[
    ("state", Text),
    ("title", Text),
    ("model", Text),
    ("step", Text),
    ("stepsDone", Number),
    ("stepsTotal", Number),
];

/// What a name an agent brings from another language is here.
pub(crate) fn part_hint(name: &str) -> Option<&'static str> {
    Some(match name {
        "Button" | "button" => "Send（会話に送る）か Reset（値を戻す）",
        "Input" | "input" | "TextField" => "Field",
        "Textarea" | "textarea" => "Field kind=\"multiline\"",
        "Radio" | "RadioGroup" => "Choice",
        "Dropdown" | "select" => "Select",
        "Switch" | "Toggle" => "Checkbox switch",
        "div" | "Column" | "Col" | "VStack" | "section" => "Stack",
        "HStack" | "Grid" | "Flex" => "Stack direction=\"row\"",
        "span" | "p" | "Markdown" | "Paragraph" => "Text",
        "h1" | "h2" | "h3" | "Heading" | "Title" => "Text style=\"heading\"",
        "Table" | "table" => "DataTable",
        "Stat" | "Metric" => "Value",
        "Tabs" => "Segment と If",
        "svg" | "Svg" => "Canvas",
        "Cube" => "Box",
        "Cylinder" => "Tube",
        "Cone" => "Tube（r2={0}）",
        "Mesh" => "Surface",
        "Audio" | "audio" => "Sound",
        "Tone" => "Note",
        "Text3D" => "Mark",
        "g" => "Group",
        "path" | "polyline" | "polygon" | "Polygon" | "Polyline" => "Path",
        "circle" => "Circle",
        "Ellipse" | "ellipse" => "Circle（ry を書く）",
        "rect" => "Rect",
        "line" => "Line",
        "text" => "Label",
        "Chart" => "Plot と Series",
        "LineChart" => "Plot と Series kind=\"line\"",
        "PieChart" => "DonutChart",
        "Scroll" => "Disclosure（返答の中にスクロールは置けない）",
        "Image" | "img" => "返答の Markdown の画像",
        "Form" | "form" => "Stack と Send",
        "Alert" => "Callout",
        "a" => "Link",
        "For" | "for" => "Each",
        _ => return None,
    })
}

/// What an attribute an agent brings from another language is here.
pub(crate) fn attribute_hint(name: &str) -> Option<&'static str> {
    Some(match name {
        "onClick" => "イベントの関数は書けません。会話に送るなら Send の text に書きます",
        "onChange" | "onInput" => "イベントの関数は書けません。bind で state につなぎます",
        "className" | "class" | "style" => "見た目は選べません",
        "color" => "色は選べません。tone（意味の名前）を使います",
        "cx" => "x と書きます",
        "cy" => "y と書きます",
        "strokeWidth" => "width と書きます",
        "transform" => "x・y・scale・rotate で書きます",
        "fontSize" => "size と書きます",
        "textAnchor" => "align と書きます",
        "rx" => "radius（Rect）か r（Circle）と書きます",
        "value" | "name" => "state につなぐときは bind={名前} と書きます",
        "defaultValue" => "初めの値は state 名前 = 値 で書きます",
        "key" => "要りません。消します",
        _ => return None,
    })
}

/// How a method an agent brings from JavaScript is written here.
pub(crate) fn method_hint(name: &str) -> &'static str {
    match name {
        "reduce" => ".scan(初め, (前, x) => 次) を使います（途中の値が並びで返る）",
        "forEach" => "<Each of={…} as=\"x\"> を使います",
        "toFixed" => "round(値, 桁) か format(値, { digits: 桁 }) を使います",
        "toString" | "toLocaleString" => "format(値) を使います",
        "join" => "join(並び, \"、\") と書きます",
        "includes" | "some" => "includes(並び, 値) と書きます",
        "find" => "並び.filter(x => 条件)[0] と書きます",
        _ => "並びに使えるのは .filter(x => 条件)・.map(x => 値)・.scan(初め, (前, x) => 次) です",
    }
}
