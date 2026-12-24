// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A view's tree (interface parts, revision 1): the checks a host makes before it sends one (`check`), its JSON in
// jco's shape (protocol's PluginTree: a variant is {"tag", "val"}, a record's fields in camelCase, an enum in WIT's
// kebab-case, an option its value or left out), and the events the screens send back (`event_from_json`).
use serde_json::{Map, Value, json};

use crate::bindings::ui_1::import::parts::*;

/// The revision of the parts these are.
pub const REVISION: u32 = 1;
/// The most nodes a tree may have.
pub const MAX_NODES: usize = 10_000;
/// The most nodes that may be inside one another: an app draws them with its stack, a node in the one that holds it.
pub const MAX_DEPTH: usize = 64;
/// The most a tree may be as JSON, in bytes.
pub const MAX_JSON: usize = 4 << 20;

pub const EMPTY_TREE: &str = "画面の木に node がありません。";

/// Why a tree of `nodes` nodes is too large.
pub(crate) fn too_many(nodes: usize) -> Result<(), String> {
    if nodes > MAX_NODES {
        return Err(format!(
            "画面の木の node が多すぎます（{nodes} 個。{MAX_NODES} 個まで）。"
        ));
    }
    Ok(())
}

/// Why a tree is too deep, where a node has `depth` nodes inside one another, itself among them.
pub(crate) fn too_deep(depth: usize) -> Result<usize, String> {
    if depth > MAX_DEPTH {
        return Err(format!(
            "画面の木の入れ子が深すぎます（{depth} 段。{MAX_DEPTH} 段まで）。"
        ));
    }
    Ok(depth)
}

/// The tree's JSON, when it is not too large.
pub(crate) fn in_size(tree: Value) -> Result<Value, String> {
    let size = serde_json::to_vec(&tree).map_or(usize::MAX, |b| b.len());
    if size > MAX_JSON {
        return Err(format!(
            "画面の木が大きすぎます（{size} バイト。{MAX_JSON} バイトまで）。"
        ));
    }
    Ok(tree)
}

/// The nodes `part` holds.
fn children(part: &Part) -> Vec<NodeId> {
    match part {
        Part::Stack(s) => s.children.clone(),
        Part::Scroll(s) => vec![s.child],
        Part::Section(s) => s.trailing.iter().chain(&s.children).copied().collect(),
        Part::Empty(e) => e.action.into_iter().collect(),
        Part::Callout(c) => c.actions.clone(),
        Part::Tabs(t) => t.tabs.iter().map(|t| t.child).collect(),
        Part::Disclosure(d) => d.children.clone(),
        Part::Form(f) => f.children.clone(),
        Part::Rows(r) => r.clone(),
        Part::Row(r) => r.trailing.clone(),
        Part::Table(t) => t.rows.iter().flatten().copied().collect(),
        Part::Board(b) => b.columns.iter().flat_map(|c| c.cards.iter().copied()).collect(),
        Part::Group(g) => g.children.clone(),
        Part::Divider
        | Part::Text(_)
        | Part::Markdown(_)
        | Part::Code(_)
        | Part::Diff(_)
        | Part::Image(_)
        | Part::Badge(_)
        | Part::Icon(_)
        | Part::Time(_)
        | Part::Progress(_)
        | Part::Button(_)
        | Part::Link(_)
        | Part::Menu(_)
        | Part::Field(_)
        | Part::Select(_)
        | Part::Checkbox(_)
        | Part::Terminal(_)
        | Part::Transcript(_)
        | Part::MessageInput(_)
        | Part::SessionItem(_)
        | Part::WorktreeItem(_) => Vec::new(),
    }
}

/// The tree as JSON, once checked: each part holds only nodes before it, a node is held at most once, and it is no
/// larger than MAX_NODES and MAX_JSON, nor deeper than MAX_DEPTH. A tree with no nodes only where `empty` may be
/// (contributions where the plugin adds nothing). Why not, for the person, otherwise.
pub fn check(tree: &Tree, empty: bool) -> Result<Value, String> {
    if tree.nodes.is_empty() && !empty {
        return Err(EMPTY_TREE.into());
    }
    too_many(tree.nodes.len())?;
    let mut held = vec![false; tree.nodes.len()];
    // How many nodes are inside one another in each, itself among them: those it holds are before it.
    let mut depth = vec![1; tree.nodes.len()];
    for (i, node) in tree.nodes.iter().enumerate() {
        for c in children(&node.part) {
            let c = c as usize;
            if c >= i {
                return Err(format!("画面の木の node {i} が、前でない node {c} を指しています。"));
            }
            if held[c] {
                return Err(format!("画面の木の node {c} が、2 か所に入っています。"));
            }
            held[c] = true;
            depth[i] = too_deep(depth[i].max(depth[c] + 1))?;
        }
    }
    in_size(to_json(tree))
}

pub(crate) fn tag(t: &str, val: Value) -> Value {
    json!({"tag": t, "val": val})
}

/// An object of `fields`, without those that are none (null).
pub(crate) fn obj(fields: Vec<(&str, Value)>) -> Value {
    let mut m = Map::new();
    for (k, v) in fields {
        if !v.is_null() {
            m.insert(k.into(), v);
        }
    }
    Value::Object(m)
}

pub(crate) fn opt<T: Into<Value> + Clone>(v: &Option<T>) -> Value {
    v.clone().map_or(Value::Null, Into::into)
}

fn tone(t: &Tone) -> &'static str {
    match t {
        Tone::Neutral => "neutral",
        Tone::Accent => "accent",
        Tone::Success => "success",
        Tone::Warning => "warning",
        Tone::Danger => "danger",
    }
}

fn session_ref(s: &SessionRef) -> Value {
    json!({"machine": s.machine, "sessionId": s.session_id})
}

fn worktree_ref(w: &WorktreeRef) -> Value {
    json!({"machine": w.machine, "path": w.path})
}

fn part_json(part: &Part) -> Value {
    match part {
        Part::Stack(s) => tag(
            "stack",
            json!({
                "direction": match s.direction { Direction::Column => "column", Direction::Row => "row" },
                "gap": match s.gap { Gap::None => "none", Gap::Small => "small", Gap::Medium => "medium", Gap::Large => "large" },
                "align": match s.align { Align::Start => "start", Align::Center => "center", Align::End => "end", Align::Stretch => "stretch" },
                "spread": s.spread,
                "children": s.children,
            }),
        ),
        Part::Scroll(s) => tag(
            "scroll",
            obj(vec![("maxHeight", opt(&s.max_height)), ("child", s.child.into())]),
        ),
        Part::Section(s) => tag(
            "section",
            json!({"title": s.title, "trailing": s.trailing, "children": s.children}),
        ),
        Part::Divider => json!({"tag": "divider"}),
        Part::Text(t) => tag(
            "text",
            obj(vec![
                ("text", t.text.clone().into()),
                (
                    "style",
                    match t.style {
                        TextStyle::Normal => "normal",
                        TextStyle::Muted => "muted",
                        TextStyle::Strong => "strong",
                        TextStyle::Small => "small",
                        TextStyle::Heading => "heading",
                    }
                    .into(),
                ),
                ("tone", tone(&t.tone).into()),
                ("maxLines", opt(&t.max_lines)),
                ("selectable", t.selectable.into()),
            ]),
        ),
        Part::Markdown(s) => tag("markdown", s.clone().into()),
        Part::Code(c) => tag(
            "code",
            obj(vec![
                ("text", c.text.clone().into()),
                ("language", opt(&c.language)),
                ("maxLines", opt(&c.max_lines)),
            ]),
        ),
        Part::Diff(s) => tag("diff", s.clone().into()),
        Part::Image(i) => tag(
            "image",
            obj(vec![
                ("src", i.src.clone().into()),
                ("alt", i.alt.clone().into()),
                ("maxWidth", opt(&i.max_width)),
            ]),
        ),
        Part::Badge(b) => tag(
            "badge",
            obj(vec![
                ("label", b.label.clone().into()),
                ("tone", tone(&b.tone).into()),
                ("icon", opt(&b.icon)),
            ]),
        ),
        Part::Icon(s) => tag("icon", s.clone().into()),
        Part::Time(t) => tag(
            "time",
            json!({
                "at": t.at,
                "format": match t.format {
                    TimeFormat::Relative => "relative",
                    TimeFormat::Date => "date",
                    TimeFormat::DateTime => "date-time",
                    TimeFormat::TimeOfDay => "time-of-day",
                },
            }),
        ),
        Part::Progress(p) => tag(
            "progress",
            obj(vec![
                ("label", opt(&p.label)),
                ("value", p.value.map_or(Value::Null, |v| json!(v))),
            ]),
        ),
        Part::Empty(e) => tag(
            "empty",
            obj(vec![
                ("title", e.title.clone().into()),
                ("body", opt(&e.body)),
                ("action", opt(&e.action)),
            ]),
        ),
        Part::Callout(c) => tag(
            "callout",
            obj(vec![
                ("tone", tone(&c.tone).into()),
                ("title", opt(&c.title)),
                ("body", c.body.clone().into()),
                ("actions", json!(c.actions)),
            ]),
        ),
        Part::Button(b) => tag(
            "button",
            obj(vec![
                ("label", b.label.clone().into()),
                ("action", b.action.clone().into()),
                (
                    "style",
                    match b.style {
                        ButtonStyle::Primary => "primary",
                        ButtonStyle::Secondary => "secondary",
                        ButtonStyle::Ghost => "ghost",
                        ButtonStyle::Danger => "danger",
                    }
                    .into(),
                ),
                ("icon", opt(&b.icon)),
                ("disabled", b.disabled.into()),
                ("confirm", opt(&b.confirm)),
            ]),
        ),
        Part::Link(l) => tag("link", json!({"label": l.label, "url": l.url})),
        Part::Menu(m) => tag(
            "menu",
            obj(vec![
                ("label", m.label.clone().into()),
                ("icon", opt(&m.icon)),
                (
                    "items",
                    Value::Array(
                        m.items
                            .iter()
                            .map(|i| {
                                obj(vec![
                                    ("label", i.label.clone().into()),
                                    ("action", i.action.clone().into()),
                                    ("icon", opt(&i.icon)),
                                    ("danger", i.danger.into()),
                                    ("disabled", i.disabled.into()),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ]),
        ),
        Part::Tabs(t) => tag(
            "tabs",
            obj(vec![
                (
                    "tabs",
                    Value::Array(
                        t.tabs
                            .iter()
                            .map(|t| {
                                obj(vec![
                                    ("id", t.id.clone().into()),
                                    ("label", t.label.clone().into()),
                                    ("badge", opt(&t.badge)),
                                    ("child", t.child.into()),
                                ])
                            })
                            .collect(),
                    ),
                ),
                ("selected", t.selected.clone().into()),
                ("onChange", opt(&t.on_change)),
            ]),
        ),
        Part::Disclosure(d) => tag(
            "disclosure",
            json!({"summary": d.summary, "open": d.open, "children": d.children}),
        ),
        Part::Form(f) => tag(
            "form",
            json!({"action": f.action, "submitLabel": f.submit_label, "children": f.children}),
        ),
        Part::Field(f) => tag(
            "field",
            obj(vec![
                ("name", f.name.clone().into()),
                ("label", f.label.clone().into()),
                (
                    "kind",
                    match f.kind {
                        FieldKind::Text => "text",
                        FieldKind::Multiline => "multiline",
                        FieldKind::Number => "number",
                        FieldKind::Search => "search",
                    }
                    .into(),
                ),
                ("value", f.value.clone().into()),
                ("placeholder", opt(&f.placeholder)),
                ("onChange", opt(&f.on_change)),
            ]),
        ),
        Part::Select(s) => tag(
            "select",
            obj(vec![
                ("name", s.name.clone().into()),
                ("label", s.label.clone().into()),
                (
                    "options",
                    Value::Array(
                        s.options
                            .iter()
                            .map(|o| json!({"value": o.value, "label": o.label}))
                            .collect(),
                    ),
                ),
                ("value", s.value.clone().into()),
                ("onChange", opt(&s.on_change)),
            ]),
        ),
        Part::Checkbox(c) => tag(
            "checkbox",
            obj(vec![
                ("name", c.name.clone().into()),
                ("label", c.label.clone().into()),
                ("checked", c.checked.into()),
                ("switch", c.switch.into()),
                ("onChange", opt(&c.on_change)),
            ]),
        ),
        Part::Rows(r) => tag("rows", json!(r)),
        Part::Row(r) => tag(
            "row",
            obj(vec![
                ("title", r.title.clone().into()),
                ("subtitle", opt(&r.subtitle)),
                ("icon", opt(&r.icon)),
                ("trailing", json!(r.trailing)),
                ("action", opt(&r.action)),
                ("selected", r.selected.into()),
            ]),
        ),
        Part::Table(t) => tag(
            "table",
            json!({
                "columns": t.columns.iter().map(|c| json!({"label": c.label, "numeric": c.numeric})).collect::<Vec<_>>(),
                "rows": t.rows,
            }),
        ),
        Part::Board(b) => tag(
            "board",
            obj(vec![
                (
                    "columns",
                    Value::Array(
                        b.columns
                            .iter()
                            .map(|c| json!({"id": c.id, "title": c.title, "cards": c.cards}))
                            .collect(),
                    ),
                ),
                ("onMove", opt(&b.on_move)),
            ]),
        ),
        Part::Terminal(s) => tag("terminal", session_ref(s)),
        Part::Transcript(s) => tag("transcript", session_ref(s)),
        Part::MessageInput(m) => tag(
            "message-input",
            obj(vec![
                ("session", session_ref(&m.session)),
                ("placeholder", opt(&m.placeholder)),
            ]),
        ),
        Part::Group(g) => tag(
            "group",
            obj(vec![
                ("id", g.id.clone().into()),
                ("title", g.title.clone().into()),
                ("icon", opt(&g.icon)),
                ("collapsed", g.collapsed.into()),
                ("children", json!(g.children)),
                ("onDrop", opt(&g.on_drop)),
            ]),
        ),
        Part::SessionItem(s) => tag("session-item", session_ref(s)),
        Part::WorktreeItem(w) => tag("worktree-item", worktree_ref(w)),
    }
}

/// The tree as JSON (protocol's PluginTree), unchecked.
pub fn to_json(tree: &Tree) -> Value {
    json!({
        "nodes": tree.nodes.iter().map(|n| obj(vec![("part", part_json(&n.part)), ("key", opt(&n.key))])).collect::<Vec<_>>(),
    })
}

pub(crate) fn str_of(v: &Value, k: &str) -> Result<String, String> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{k} がありません。"))
}

fn session_ref_of(v: &Value) -> Result<SessionRef, String> {
    Ok(SessionRef {
        machine: str_of(v, "machine")?,
        session_id: str_of(v, "sessionId")?,
    })
}

fn field_value_of(v: &Value) -> Result<FieldValue, String> {
    match v.get("tag").and_then(Value::as_str) {
        Some("text") => Ok(FieldValue::Text(
            v.get("val").and_then(Value::as_str).unwrap_or_default().into(),
        )),
        Some("flag") => Ok(FieldValue::Flag(
            v.get("val").and_then(Value::as_bool).unwrap_or_default(),
        )),
        _ => Err("フォームの値の形が正しくありません。".into()),
    }
}

/// An event from a screen (protocol's PluginUiEvent), as the WIT's ui-event.
pub fn event_from_json(v: &Value) -> Result<UiEvent, String> {
    let value = v.get("value").ok_or("value がありません。")?;
    let val = value.get("val");
    let value = match value.get("tag").and_then(Value::as_str) {
        Some("none") => EventValue::None,
        Some("text") => EventValue::Text(val.and_then(Value::as_str).unwrap_or_default().into()),
        Some("flag") => EventValue::Flag(val.and_then(Value::as_bool).unwrap_or_default()),
        Some("form") => {
            let fields = val.and_then(Value::as_array).ok_or("form の値がありません。")?;
            let mut out = Vec::new();
            for f in fields {
                let pair = f
                    .as_array()
                    .filter(|p| p.len() == 2)
                    .ok_or("form の値の形が正しくありません。")?;
                let name = pair[0].as_str().ok_or("form の値の名前がありません。")?;
                out.push((name.to_string(), field_value_of(&pair[1])?));
            }
            EventValue::Form(out)
        }
        Some("move") => {
            let m = val.ok_or("move の値がありません。")?;
            EventValue::Move(CardMove {
                card: str_of(m, "card")?,
                from_column: str_of(m, "fromColumn")?,
                to_column: str_of(m, "toColumn")?,
                index: m
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or("index がありません。")?,
            })
        }
        Some("drop") => {
            let d = val.ok_or("drop の値がありません。")?;
            let inner = d.get("val").ok_or("drop の値がありません。")?;
            EventValue::Drop(match d.get("tag").and_then(Value::as_str) {
                Some("session") => Dropped::Session(session_ref_of(inner)?),
                Some("worktree") => Dropped::Worktree(WorktreeRef {
                    machine: str_of(inner, "machine")?,
                    path: str_of(inner, "path")?,
                }),
                _ => return Err("drop の値の形が正しくありません。".into()),
            })
        }
        _ => return Err("この形の値は受けられません。".into()),
    };
    Ok(UiEvent {
        action: str_of(v, "action")?,
        key: v.get("key").and_then(Value::as_str).map(str::to_string),
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Node {
        Node {
            part: Part::Text(Text {
                text: s.into(),
                style: TextStyle::Normal,
                tone: Tone::Neutral,
                max_lines: None,
                selectable: true,
            }),
            key: None,
        }
    }

    fn column(children: Vec<u32>) -> Node {
        Node {
            part: Part::Stack(Stack {
                direction: Direction::Column,
                gap: Gap::Medium,
                align: Align::Stretch,
                spread: false,
                children,
            }),
            key: Some("root".into()),
        }
    }

    #[test]
    fn a_tree_is_jcos_json() {
        let tree = Tree {
            nodes: vec![
                text("意味"),
                Node {
                    part: Part::Divider,
                    key: None,
                },
                column(vec![0, 1]),
            ],
        };
        assert_eq!(
            check(&tree, false).unwrap(),
            json!({"nodes": [
                {"part": {"tag": "text", "val": {"text": "意味", "style": "normal", "tone": "neutral", "selectable": true}}},
                {"part": {"tag": "divider"}},
                {"part": {"tag": "stack", "val": {"direction": "column", "gap": "medium", "align": "stretch", "spread": false, "children": [0, 1]}}, "key": "root"},
            ]})
        );
    }

    // 完了の条件 9: a tree whose part names a node not before it, that holds a node twice, or that is too large is
    // not sent.
    #[test]
    fn a_tree_that_names_a_later_node_holds_one_twice_or_is_too_large_is_an_error() {
        let ahead = Tree {
            nodes: vec![column(vec![1]), text("a")],
        };
        assert!(check(&ahead, false).unwrap_err().contains("前でない node 1"));
        let itself = Tree {
            nodes: vec![column(vec![0])],
        };
        assert!(check(&itself, false).is_err());
        let twice = Tree {
            nodes: vec![text("a"), column(vec![0]), column(vec![0, 1])],
        };
        assert!(check(&twice, false).unwrap_err().contains("2 か所"));
        let many = Tree {
            nodes: (0..=MAX_NODES).map(|_| text("a")).collect(),
        };
        assert!(check(&many, false).unwrap_err().contains("多すぎ"));
        let large = Tree {
            nodes: vec![text(&"あ".repeat(MAX_JSON / 2))],
        };
        assert!(check(&large, false).unwrap_err().contains("大きすぎ"));
        assert_eq!(check(&Tree { nodes: vec![] }, false), Err(EMPTY_TREE.into()));
        assert_eq!(check(&Tree { nodes: vec![] }, true), Ok(json!({"nodes": []})));
    }

    #[test]
    fn a_tree_is_64_nodes_deep_at_most() {
        let deep = |n: u32| Tree {
            nodes: std::iter::once(text("a"))
                .chain((1..n).map(|i| column(vec![i - 1])))
                .collect(),
        };
        check(&deep(64), false).unwrap();
        assert_eq!(
            check(&deep(65), false).unwrap_err(),
            "画面の木の入れ子が深すぎます（65 段。64 段まで）。"
        );
    }

    #[test]
    fn events_from_the_screens() {
        let e = event_from_json(&json!({
            "action": "send", "key": "f",
            "value": {"tag": "form", "val": [["q", {"tag": "text", "val": "x"}], ["on", {"tag": "flag", "val": true}]]}
        }))
        .unwrap();
        assert_eq!(e.action, "send");
        assert_eq!(e.key.as_deref(), Some("f"));
        assert!(matches!(e.value, EventValue::Form(ref f) if f.len() == 2));
        let e = event_from_json(&json!({"action": "retry", "value": {"tag": "none"}})).unwrap();
        assert!(matches!(e.value, EventValue::None));
        let e = event_from_json(&json!({
            "action": "drop", "value": {"tag": "drop", "val": {"tag": "session", "val": {"machine": "m", "sessionId": "s"}}}
        }))
        .unwrap();
        assert!(matches!(e.value, EventValue::Drop(Dropped::Session(_))));
        assert!(event_from_json(&json!({"action": "x", "value": {"tag": "what"}})).is_err());
    }
}
