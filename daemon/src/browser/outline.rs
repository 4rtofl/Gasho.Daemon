// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A page in lines, from Chromium's accessibility tree: what each thing is, its name, its state, and a number that the
// agent operates it by. A number stands for one element of one document and is never given to another, so one that is
// old finds nothing.
use std::collections::HashMap;

use serde_json::Value;

use super::read::{Frame, Trees};

/// An element that was read.
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub frame: String,
    /// The document it is in.
    pub loader: String,
    pub node: i64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub depth: usize,
    /// What comes before its number, and after.
    pub text: String,
    pub rest: String,
    pub node: Option<Node>,
}

/// The most characters of a name, of a text, and of all the lines of one answer.
const NAME: usize = 300;
const TEXT: usize = 2000;
pub const ANSWER: usize = 40_000;
/// The most choices of a <select> that are told.
const CHOICES: usize = 100;
const DEPTH: usize = 400;

/// What is said once its name is: the text in it is its name again.
const NAMED_BY_CONTENT: &[&str] = &[
    "button",
    "cell",
    "columnheader",
    "gridcell",
    "heading",
    "link",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "option",
    "rowheader",
    "tab",
    "treeitem",
    "DisclosureTriangle",
];
/// Told though it has no name.
const TOLD: &[&str] = &[
    "alert",
    "alertdialog",
    "button",
    "checkbox",
    "combobox",
    "dialog",
    "form",
    "link",
    "listbox",
    "main",
    "menu",
    "navigation",
    "radio",
    "row",
    "searchbox",
    "slider",
    "spinbutton",
    "status",
    "switch",
    "table",
    "textbox",
];
/// Not told, with all that is in it.
const DROPPED: &[&str] = &["InlineTextBox", "LineBreak", "ListMarker"];

/// Words of a page in one line, between quotation marks.
pub fn quote(s: &str, most: usize) -> String {
    let words = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = words.chars().take(most).collect();
    let more = if short.len() < words.len() { "…" } else { "" };
    let safe: String = short.chars().filter(|c| !c.is_control()).collect();
    format!("\"{}{more}\"", safe.replace('\\', "\\\\").replace('"', "\\\""))
}

struct Writer<'a> {
    trees: &'a Trees,
    /// The nodes of each open frame by their IDs.
    by_id: HashMap<&'a str, HashMap<&'a str, &'a Value>>,
    out: Vec<Line>,
}

fn role(n: &Value) -> &str {
    n["role"]["value"].as_str().unwrap_or_default()
}

fn name(n: &Value) -> &str {
    n["name"]["value"].as_str().unwrap_or_default()
}

fn prop<'a>(n: &'a Value, name: &str) -> &'a Value {
    let mut all = n["properties"].as_array().into_iter().flatten();
    all.find(|p| p["name"] == name)
        .map_or(&Value::Null, |p| &p["value"]["value"])
}

/// What is told of a node beside its name.
fn state(n: &Value) -> String {
    let is = |p: &str| *prop(n, p) == true || *prop(n, p) == "true";
    let isnt = |p: &str| *prop(n, p) == false || *prop(n, p) == "false";
    let mut out = Vec::new();
    for (when, words) in [
        (is("checked"), "チェックあり"),
        (isnt("checked"), "チェックなし"),
        (*prop(n, "checked") == "mixed", "一部にチェック"),
        (is("selected"), "選択中"),
        (is("pressed"), "押されている"),
        (is("expanded"), "開いている"),
        (isnt("expanded"), "閉じている"),
        (is("disabled"), "使えない"),
        (is("readonly"), "読むだけ"),
        (is("invalid"), "誤りがある"),
        (is("focused") && role(n) != "RootWebArea", "フォーカスがある"),
    ] {
        if when {
            out.push(words);
        }
    }
    if out.is_empty() {
        String::new()
    } else {
        format!("（{}）", out.join("、"))
    }
}

impl<'a> Writer<'a> {
    fn children(&self, frame: &str, n: &'a Value) -> Vec<&'a Value> {
        let ids = n["childIds"].as_array().into_iter().flatten();
        let nodes = self.by_id.get(frame);
        ids.filter_map(|c| nodes?.get(c.as_str()?).copied()).collect()
    }

    fn walk_all(&mut self, frame: &'a Frame, n: &'a Value, depth: usize, said: &str, deep: usize) {
        for c in self.children(&frame.id, n) {
            self.walk(frame, c, depth, said, deep + 1);
        }
    }

    /// Writes a node and what is in it. `said`: the name of the node around it that its text is part of.
    fn walk(&mut self, frame: &'a Frame, n: &'a Value, depth: usize, said: &str, deep: usize) {
        let (mut role, name) = (role(n), name(n));
        let rich = *prop(n, "editable") == "richtext" && *prop(n, "focusable") == true;
        if rich && matches!(role, "generic" | "none") {
            role = "textbox";
        }
        if deep > DEPTH || DROPPED.contains(&role) {
            return;
        }
        let plain =
            (n["ignored"] == true && !rich) || matches!(role, "" | "none" | "generic" | "paragraph" | "RootWebArea");
        if plain {
            return self.walk_all(frame, n, depth, said, deep);
        }
        if role == "StaticText" {
            let text = name.trim();
            if !text.is_empty() && !said.contains(text) {
                self.line(frame, n, depth, quote(text, TEXT), String::new());
            }
            return;
        }
        if matches!(
            role,
            "Iframe" | "IframePresentational" | "PluginObject" | "EmbeddedObject"
        ) {
            return self.frame(n, depth, deep);
        }
        if name.trim().is_empty() && !TOLD.contains(&role) {
            return self.walk_all(frame, n, depth, said, deep);
        }
        let mut text = match role {
            "DisclosureTriangle" => "summary".to_string(),
            "heading" => format!("heading {}", prop(n, "level").as_i64().unwrap_or(1)),
            r => r.to_string(),
        };
        // Of a row, the name is all its cells again.
        if !name.trim().is_empty() && role != "row" {
            text = format!("{text} {}", quote(name, NAME));
        }
        let mut rest = String::new();
        let value = &n["value"]["value"];
        let value = value
            .as_str()
            .map(str::to_string)
            .or_else(|| value.as_f64().map(|v| v.to_string()))
            // What is in a rich field is told below it.
            .filter(|v| !v.is_empty() && !rich);
        if let Some(v) = value {
            let id = n["backendDOMNodeId"].as_i64();
            if id.is_none_or(|id| self.trees.secrets.contains(&id)) {
                rest = "（入力がある。パスワードの欄なので、値は出しません）".into();
            } else {
                rest = format!(" 値: {}", quote(&v, TEXT));
            }
        }
        rest += &state(n);
        let mut inside = self.children(&frame.id, n).into_iter();
        let popup = inside.find(|c| self::role(c) == "MenuListPopup");
        if let Some(popup) = popup {
            rest += &self.choices(frame, popup);
            return self.line(frame, n, depth, text, rest);
        }
        self.line(frame, n, depth, text, rest);
        // What is in a field is its value.
        if *prop(n, "editable") == "plaintext" {
            return;
        }
        let said = if NAMED_BY_CONTENT.contains(&role) {
            name.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            said.to_string()
        };
        self.walk_all(frame, n, depth + 1, &said, deep);
    }

    fn line(&mut self, frame: &Frame, n: &Value, depth: usize, text: String, rest: String) {
        let node = n["backendDOMNodeId"].as_i64().map(|node| Node {
            frame: frame.id.clone(),
            loader: frame.loader.clone(),
            node,
            name: name(n).split_whitespace().collect::<Vec<_>>().join(" "),
        });
        self.out.push(Line {
            depth,
            text,
            rest,
            node,
        });
    }

    fn frame(&mut self, n: &'a Value, depth: usize, deep: usize) {
        let owner = n["backendDOMNodeId"].as_i64();
        let trees = self.trees;
        let inner = trees.frames.iter().find(|f| f.owner.is_some() && f.owner == owner);
        let text = match inner {
            Some(f) if f.open => match name(n).trim() {
                "" => "枠（iframe）".into(),
                name => format!("枠（iframe） {}", quote(name, NAME)),
            },
            Some(f) => {
                let site = f.site.as_deref().unwrap_or("サイトの名前の無いもの");
                format!("枠（iframe）：{site}（中は読めず、操作もできません）")
            }
            None => "枠（iframe）（中は読めません）".into(),
        };
        self.out.push(Line {
            depth,
            text,
            rest: String::new(),
            node: None,
        });
        if let Some(f) = inner.filter(|f| f.open)
            && let Some(root) = trees.nodes.get(&f.id).and_then(|n| n.first())
        {
            self.walk(f, root, depth + 1, "", deep + 1);
        }
    }

    /// The choices of a <select> whose list is closed.
    fn choices(&self, frame: &Frame, popup: &'a Value) -> String {
        let mut options = Vec::new();
        let mut waiting = vec![popup];
        while let Some(n) = waiting.pop() {
            if role(n) == "option" {
                options.push(n);
            } else {
                waiting.extend(self.children(&frame.id, n).into_iter().rev());
            }
        }
        let told = options.iter().take(CHOICES).map(|o| {
            let locked = if *prop(o, "disabled") == true {
                "（選べない）"
            } else {
                ""
            };
            format!("{}{locked}", quote(name(o), NAME))
        });
        let told = told.collect::<Vec<_>>().join("、");
        let more = options.len().saturating_sub(CHOICES);
        let more = if more > 0 {
            format!("、ほか {more} 個")
        } else {
            String::new()
        };
        format!(" 選べるもの: {told}{more}")
    }
}

/// The lines of a page.
pub fn lines(trees: &Trees) -> Vec<Line> {
    let by_id = trees.nodes.iter().map(|(frame, nodes)| {
        let ids = nodes.iter().filter_map(|n| Some((n["nodeId"].as_str()?, n)));
        (frame.as_str(), ids.collect())
    });
    let mut w = Writer {
        trees,
        by_id: by_id.collect(),
        out: Vec::new(),
    };
    if let Some(top) = trees.frames.first()
        && let Some(root) = trees.nodes.get(&top.id).and_then(|n| n.first())
    {
        w.walk(top, root, 0, "", 0);
    }
    w.out
}

/// The numbers the agent was given, each with its tab. A tab's are those of the last answer about it.
#[derive(Default)]
pub struct Numbers {
    last: u64,
    of: HashMap<u64, (String, Node)>,
}

/// A part of a page's lines, as the agent is given it.
pub struct Part {
    pub text: String,
    pub all: usize,
    /// The first line that did not fit, counted from 1.
    pub next: Option<usize>,
}

impl Numbers {
    pub fn get(&self, n: u64) -> Option<&(String, Node)> {
        self.of.get(&n)
    }

    /// Writes the lines from the `from`th on, with a number for each element: the one it had, or a new one.
    pub fn write(&mut self, tab: &str, lines: Vec<Line>, from: usize) -> Part {
        let mut before = HashMap::new();
        self.of.retain(|n, (t, node)| {
            if t == tab {
                before.insert((node.frame.clone(), node.loader.clone(), node.node), *n);
            }
            t != tab
        });
        let all = lines.len();
        let (mut text, mut room) = (String::new(), ANSWER);
        for (i, l) in lines.into_iter().enumerate().skip(from.saturating_sub(1)) {
            let number = l.node.as_ref().map(|n| {
                let had = before.get(&(n.frame.clone(), n.loader.clone(), n.node));
                had.copied().unwrap_or(self.last + 1)
            });
            let shown = number.map(|n| format!(" [{n}]")).unwrap_or_default();
            let line = format!("{}- {}{shown}{}\n", "  ".repeat(l.depth.min(20)), l.text, l.rest);
            let size = line.chars().count();
            if size > room && !text.is_empty() {
                return Part {
                    text,
                    all,
                    next: Some(i + 1),
                };
            }
            room = room.saturating_sub(size);
            text += &line;
            if let (Some(n), Some(node)) = (number, l.node) {
                self.last = self.last.max(n);
                self.of.insert(n, (tab.to_string(), node));
            }
        }
        Part { text, all, next: None }
    }
}

#[cfg(test)]
mod tests;
