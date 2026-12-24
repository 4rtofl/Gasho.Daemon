// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A view's tree of plugin API 2.2 (interface parts-2, revision 2), as tree.rs has those of revision 1: the checks a host
// makes before it sends one (`check`), its JSON (protocol's PluginTree2), and the events the screens send back.
use serde_json::{Value, json};

use crate::bindings::import::parts_2::*;
use crate::tree::{in_size, obj, opt, str_of, tag, too_deep, too_many};

/// The revision of the parts these are.
pub const REVISION: u32 = 2;

/// The nodes `part` holds. Every field of parts-2.wit that names a node is here (tests.rs reads them there).
fn children(part: &Part) -> Vec<NodeId> {
    let all = |lists: &[&[NodeId]]| lists.concat();
    match part {
        Part::Stack(s) => s.children.clone(),
        Part::Split(s) => vec![s.main, s.side],
        Part::Scroll(s) => vec![s.child],
        Part::Section(s) => all(&[&s.trailing, &s.children]),
        Part::Card(c) => all(&[c.menu.as_slice(), &c.children]),
        Part::Empty(e) => e.actions.clone(),
        Part::Callout(c) => all(&[&c.children, &c.actions]),
        Part::Popover(p) => p.children.clone(),
        Part::Tabs(t) => t.tabs.iter().filter_map(|t| t.child).collect(),
        Part::Disclosure(d) => all(&[&d.trailing, &d.children]),
        Part::Dialog(d) => all(&[&d.children, &d.actions]),
        Part::Form(f) => all(&[&f.children, &f.trailing]),
        Part::Rows(r) => r.clone(),
        Part::Row(r) => all(&[&r.meta, &r.trailing, &r.children, r.menu.as_slice()]),
        Part::Table(t) => t.rows.concat(),
        Part::Board(b) => b.columns.iter().flat_map(|c| all(&[&c.trailing, &c.cards])).collect(),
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
        | Part::Picker(_)
        | Part::Field(_)
        | Part::Select(_)
        | Part::Checkbox(_)
        | Part::Terminal(_)
        | Part::Transcript(_)
        | Part::MessageInput(_)
        | Part::SessionItem(_)
        | Part::WorktreeItem(_)
        | Part::WorktreeTab(_) => Vec::new(),
    }
}

/// The node that a press on `part` opens (card.menu, row.menu).
fn menu_of(part: &Part) -> Option<NodeId> {
    match part {
        Part::Card(c) => c.menu,
        Part::Row(r) => r.menu,
        _ => None,
    }
}

/// The tree as JSON, once checked: each part holds only nodes before it, a node is held at most once (the head of the
/// tree holds some too), what a card or a row opens is a menu or a popover, it is no larger than MAX_NODES and
/// MAX_JSON, and no deeper than MAX_DEPTH (also under the head). Why not, for the person, otherwise. A tree with no node
/// says that there is nothing to show.
pub fn check(tree: &Tree) -> Result<Value, String> {
    let n = tree.nodes.len();
    too_many(n)?;
    let mut held = vec![false; n];
    // How many nodes are inside one another in each, itself among them: those it holds are before it.
    let mut depth = vec![1; n];
    let mut hold = |c: usize| {
        if std::mem::replace(&mut held[c], true) {
            return Err(format!("画面の木の node {c} が、2 か所に入っています。"));
        }
        Ok(())
    };
    for c in tree.header.iter().flat_map(|h| &h.actions) {
        let c = *c as usize;
        if c >= n {
            return Err(format!("画面の木の header が、無い node {c} を指しています。"));
        }
        hold(c)?;
    }
    for (i, node) in tree.nodes.iter().enumerate() {
        for c in children(&node.part) {
            let c = c as usize;
            if c >= i {
                return Err(format!("画面の木の node {i} が、前でない node {c} を指しています。"));
            }
            hold(c)?;
            depth[i] = too_deep(depth[i].max(depth[c] + 1))?;
        }
        if let Some(m) = menu_of(&node.part)
            && !matches!(tree.nodes[m as usize].part, Part::Menu(_) | Part::Popover(_))
        {
            return Err(format!(
                "画面の木の node {i} の menu が、menu か popover でない node {m} を指しています。"
            ));
        }
    }
    in_size(to_json(tree))
}

fn tone(t: &Tone) -> Value {
    match t {
        Tone::Neutral => "neutral",
        Tone::Accent => "accent",
        Tone::Success => "success",
        Tone::Warning => "warning",
        Tone::Danger => "danger",
        Tone::Merged => "merged",
    }
    .into()
}

fn button_style(s: &ButtonStyle) -> Value {
    match s {
        ButtonStyle::Primary => "primary",
        ButtonStyle::Secondary => "secondary",
        ButtonStyle::Ghost => "ghost",
        ButtonStyle::Danger => "danger",
    }
    .into()
}

/// The JSON of what may be absent (null: left out by `obj`).
fn some<T>(v: &Option<T>, json: impl Fn(&T) -> Value) -> Value {
    v.as_ref().map_or(Value::Null, json)
}

fn list<T>(v: &[T], json: impl Fn(&T) -> Value) -> Value {
    Value::Array(v.iter().map(json).collect())
}

fn icon(i: &Icon) -> Value {
    obj(vec![
        ("name", i.name.clone().into()),
        ("tone", tone(&i.tone)),
        ("label", opt(&i.label)),
    ])
}

fn session_ref(s: &SessionRef) -> Value {
    json!({"machine": s.machine, "sessionId": s.session_id})
}

fn worktree_ref(w: &WorktreeRef) -> Value {
    json!({"machine": w.machine, "path": w.path})
}

fn place(p: &Place) -> Value {
    json!({"id": p.id, "params": p.params})
}

fn target(t: &Target) -> Value {
    match t {
        Target::Page(p) => tag("page", place(p)),
        Target::Panel(p) => tag("panel", place(p)),
        Target::SessionPanel(p) => tag(
            "session-panel",
            json!({"session": session_ref(&p.session), "panel": p.panel, "params": p.params}),
        ),
        Target::WorktreeView(p) => tag(
            "worktree-view",
            json!({"worktree": worktree_ref(&p.worktree), "view": p.view, "params": p.params}),
        ),
        Target::Session(s) => tag("session", session_ref(s)),
        Target::Url(u) => tag("url", u.clone().into()),
        Target::Gasho(n) => tag("gasho", n.clone().into()),
    }
}

fn press(p: &Press) -> Value {
    match p {
        Press::Action(a) => tag("action", a.clone().into()),
        Press::Open(t) => tag("open", target(t)),
        Press::Copy(t) => tag("copy", t.clone().into()),
    }
}

fn confirmation(c: &Confirmation) -> Value {
    obj(vec![
        ("text", c.text.clone().into()),
        ("detail", opt(&c.detail)),
        ("button", opt(&c.button)),
    ])
}

fn shortcut(s: &Shortcut) -> Value {
    json!({"key": s.key, "holdMs": s.hold_ms})
}

fn menu_entry(e: &MenuEntry) -> Value {
    match e {
        MenuEntry::Item(i) => tag(
            "item",
            obj(vec![
                ("label", i.label.clone().into()),
                ("press", press(&i.press)),
                ("icon", opt(&i.icon)),
                ("hint", opt(&i.hint)),
                ("checked", opt(&i.checked)),
                ("danger", i.danger.into()),
                ("disabled", i.disabled.into()),
                ("confirm", some(&i.confirm, confirmation)),
            ]),
        ),
        MenuEntry::Heading(h) => tag("heading", h.clone().into()),
        MenuEntry::Text(t) => tag("text", json!({"text": t.text, "tone": tone(&t.tone)})),
        MenuEntry::Divider => json!({"tag": "divider"}),
    }
}

fn picker_option(o: &PickerOption) -> Value {
    obj(vec![
        ("value", o.value.clone().into()),
        ("label", o.label.clone().into()),
        ("hint", opt(&o.hint)),
        ("group", opt(&o.group)),
        ("icon", opt(&o.icon)),
        ("image", opt(&o.image)),
        ("color", opt(&o.color)),
        ("checked", o.checked.into()),
        ("disabled", o.disabled.into()),
    ])
}

fn submit(s: &Submit) -> Value {
    obj(vec![
        ("label", s.label.clone().into()),
        ("action", s.action.clone().into()),
        ("style", button_style(&s.style)),
        ("icon", opt(&s.icon)),
        ("disabled", s.disabled.into()),
        ("confirm", some(&s.confirm, confirmation)),
    ])
}

/// A number; none (left out) when it is not one JSON has.
fn number(n: &Option<f64>) -> Value {
    n.map_or(Value::Null, |n| json!(n))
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
        Part::Split(s) => tag(
            "split",
            obj(vec![
                ("main", s.main.into()),
                ("side", s.side.into()),
                ("sideFirst", s.side_first.into()),
                ("sideWidth", opt(&s.side_width)),
                ("mainWidth", opt(&s.main_width)),
                (
                    "narrow",
                    match s.narrow {
                        SplitNarrow::SideAbove => "side-above",
                        SplitNarrow::SideBelow => "side-below",
                        SplitNarrow::MainOnly => "main-only",
                        SplitNarrow::SideOnly => "side-only",
                    }
                    .into(),
                ),
            ]),
        ),
        Part::Scroll(s) => tag(
            "scroll",
            obj(vec![
                ("maxHeight", opt(&s.max_height)),
                ("followEnd", s.follow_end.into()),
                ("child", s.child.into()),
            ]),
        ),
        Part::Section(s) => tag(
            "section",
            obj(vec![
                ("title", s.title.clone().into()),
                ("icon", some(&s.icon, icon)),
                ("trailing", json!(s.trailing)),
                ("children", json!(s.children)),
            ]),
        ),
        Part::Card(c) => tag(
            "card",
            obj(vec![
                ("tone", tone(&c.tone)),
                ("press", some(&c.press, press)),
                ("menu", opt(&c.menu)),
                ("selected", c.selected.into()),
                ("tooltip", opt(&c.tooltip)),
                ("children", json!(c.children)),
            ]),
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
                        TextStyle::Mono => "mono",
                    }
                    .into(),
                ),
                ("tone", tone(&t.tone)),
                ("maxLines", opt(&t.max_lines)),
                ("selectable", t.selectable.into()),
            ]),
        ),
        Part::Markdown(m) => tag(
            "markdown",
            obj(vec![
                ("text", m.text.clone().into()),
                ("images", json!(m.images)),
                ("links", list(&m.links, |(url, p)| json!([url, press(p)]))),
                ("onTask", opt(&m.on_task)),
            ]),
        ),
        Part::Code(c) => tag(
            "code",
            obj(vec![
                ("text", c.text.clone().into()),
                ("language", opt(&c.language)),
                ("maxLines", opt(&c.max_lines)),
                ("fromEnd", c.from_end.into()),
                ("tones", list(&c.tones, |(line, t)| json!([line, tone(t)]))),
            ]),
        ),
        Part::Diff(s) => tag("diff", s.clone().into()),
        Part::Image(i) => tag(
            "image",
            obj(vec![
                ("src", i.src.clone().into()),
                ("alt", i.alt.clone().into()),
                ("maxWidth", opt(&i.max_width)),
                ("round", i.round.into()),
                ("press", some(&i.press, press)),
            ]),
        ),
        Part::Badge(b) => tag(
            "badge",
            obj(vec![
                ("label", b.label.clone().into()),
                ("tone", tone(&b.tone)),
                ("icon", opt(&b.icon)),
                ("image", opt(&b.image)),
                ("color", opt(&b.color)),
                ("tooltip", opt(&b.tooltip)),
                ("press", some(&b.press, press)),
                ("onRemove", opt(&b.on_remove)),
            ]),
        ),
        Part::Icon(i) => tag("icon", icon(i)),
        Part::Time(t) => tag(
            "time",
            json!({
                "at": t.at,
                "format": match t.format {
                    TimeFormat::Relative => "relative",
                    TimeFormat::Date => "date",
                    TimeFormat::DateTime => "date-time",
                    TimeFormat::TimeOfDay => "time-of-day",
                    TimeFormat::Remaining => "remaining",
                    TimeFormat::Elapsed => "elapsed",
                },
            }),
        ),
        Part::Progress(p) => tag(
            "progress",
            obj(vec![
                ("label", opt(&p.label)),
                ("value", p.value.map_or(Value::Null, |v| json!(v))),
                ("tone", tone(&p.tone)),
            ]),
        ),
        Part::Empty(e) => tag(
            "empty",
            obj(vec![
                ("title", e.title.clone().into()),
                ("body", opt(&e.body)),
                ("icon", some(&e.icon, icon)),
                ("actions", json!(e.actions)),
            ]),
        ),
        Part::Callout(c) => tag(
            "callout",
            obj(vec![
                ("tone", tone(&c.tone)),
                ("icon", some(&c.icon, icon)),
                ("title", opt(&c.title)),
                ("body", opt(&c.body)),
                ("children", json!(c.children)),
                ("actions", json!(c.actions)),
            ]),
        ),
        Part::Button(b) => tag(
            "button",
            obj(vec![
                ("label", b.label.clone().into()),
                ("press", press(&b.press)),
                ("style", button_style(&b.style)),
                ("icon", opt(&b.icon)),
                ("tooltip", opt(&b.tooltip)),
                ("badge", opt(&b.badge)),
                ("pressed", opt(&b.pressed)),
                ("busy", b.busy.into()),
                ("disabled", b.disabled.into()),
                ("confirm", some(&b.confirm, confirmation)),
                ("shortcut", some(&b.shortcut, shortcut)),
            ]),
        ),
        Part::Link(l) => tag(
            "link",
            obj(vec![
                ("label", l.label.clone().into()),
                ("icon", opt(&l.icon)),
                ("press", press(&l.press)),
            ]),
        ),
        Part::Menu(m) => tag(
            "menu",
            obj(vec![
                ("label", m.label.clone().into()),
                ("icon", opt(&m.icon)),
                ("style", button_style(&m.style)),
                ("tooltip", opt(&m.tooltip)),
                ("disabled", m.disabled.into()),
                ("entries", list(&m.entries, menu_entry)),
            ]),
        ),
        Part::Picker(p) => tag(
            "picker",
            obj(vec![
                ("label", p.label.clone().into()),
                ("icon", opt(&p.icon)),
                ("style", button_style(&p.style)),
                ("tooltip", opt(&p.tooltip)),
                ("disabled", p.disabled.into()),
                ("placeholder", opt(&p.placeholder)),
                ("options", list(&p.options, picker_option)),
                ("multiple", p.multiple.into()),
                ("onPick", p.on_pick.clone().into()),
                ("onSearch", opt(&p.on_search)),
                ("onOpen", opt(&p.on_open)),
                ("onCreate", opt(&p.on_create)),
                ("busy", p.busy.into()),
                ("more", p.more.into()),
                ("error", opt(&p.error)),
            ]),
        ),
        Part::Popover(p) => tag(
            "popover",
            obj(vec![
                ("label", p.label.clone().into()),
                ("icon", opt(&p.icon)),
                ("style", button_style(&p.style)),
                ("tooltip", opt(&p.tooltip)),
                ("disabled", p.disabled.into()),
                ("onOpen", opt(&p.on_open)),
                ("stayOpen", p.stay_open.into()),
                ("children", json!(p.children)),
            ]),
        ),
        Part::Tabs(t) => tag(
            "tabs",
            obj(vec![
                (
                    "tabs",
                    list(&t.tabs, |t| {
                        obj(vec![
                            ("id", t.id.clone().into()),
                            ("label", t.label.clone().into()),
                            ("icon", some(&t.icon, icon)),
                            ("badge", opt(&t.badge)),
                            ("child", opt(&t.child)),
                        ])
                    }),
                ),
                ("selected", t.selected.clone().into()),
                ("onChange", opt(&t.on_change)),
            ]),
        ),
        Part::Disclosure(d) => tag(
            "disclosure",
            obj(vec![
                ("summary", d.summary.clone().into()),
                ("icon", some(&d.icon, icon)),
                ("image", opt(&d.image)),
                ("trailing", json!(d.trailing)),
                ("open", d.open.into()),
                ("onToggle", opt(&d.on_toggle)),
                ("children", json!(d.children)),
            ]),
        ),
        Part::Dialog(d) => tag(
            "dialog",
            obj(vec![
                ("title", d.title.clone().into()),
                ("wide", d.wide.into()),
                ("children", json!(d.children)),
                ("actions", json!(d.actions)),
                ("onClose", opt(&d.on_close)),
            ]),
        ),
        Part::Form(f) => tag(
            "form",
            json!({
                "children": f.children,
                "submits": list(&f.submits, submit),
                "trailing": f.trailing,
                "submitOn": match f.submit_on {
                    SubmitOn::Button => "button",
                    SubmitOn::Enter => "enter",
                    SubmitOn::ModEnter => "mod-enter",
                },
                "disabled": f.disabled,
                "busy": f.busy,
                "reset": f.reset,
            }),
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
                        FieldKind::Date => "date",
                    }
                    .into(),
                ),
                ("value", f.value.clone().into()),
                ("placeholder", opt(&f.placeholder)),
                ("hint", opt(&f.hint)),
                ("error", opt(&f.error)),
                ("maxLength", opt(&f.max_length)),
                ("min", number(&f.min)),
                ("max", number(&f.max)),
                ("disabled", f.disabled.into()),
                ("autofocus", f.autofocus.into()),
                ("keepDraft", f.keep_draft.into()),
                ("onChange", opt(&f.on_change)),
                ("onEdit", opt(&f.on_edit)),
            ]),
        ),
        Part::Select(s) => tag(
            "select",
            obj(vec![
                ("name", s.name.clone().into()),
                ("label", s.label.clone().into()),
                (
                    "options",
                    list(&s.options, |o| {
                        obj(vec![
                            ("value", o.value.clone().into()),
                            ("label", o.label.clone().into()),
                            ("hint", opt(&o.hint)),
                            ("group", opt(&o.group)),
                            ("disabled", o.disabled.into()),
                        ])
                    }),
                ),
                ("value", s.value.clone().into()),
                ("hint", opt(&s.hint)),
                ("error", opt(&s.error)),
                ("disabled", s.disabled.into()),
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
                ("hint", opt(&c.hint)),
                ("disabled", c.disabled.into()),
                ("onChange", opt(&c.on_change)),
            ]),
        ),
        Part::Rows(r) => tag("rows", json!(r)),
        Part::Row(r) => tag(
            "row",
            obj(vec![
                ("icon", some(&r.icon, icon)),
                ("title", r.title.clone().into()),
                ("wrap", r.wrap.into()),
                ("subtitle", opt(&r.subtitle)),
                ("meta", json!(r.meta)),
                ("trailing", json!(r.trailing)),
                ("children", json!(r.children)),
                ("press", some(&r.press, press)),
                ("menu", opt(&r.menu)),
                ("selected", r.selected.into()),
                ("tooltip", opt(&r.tooltip)),
            ]),
        ),
        Part::Table(t) => tag(
            "table",
            json!({
                "columns": list(&t.columns, |c| json!({"label": c.label, "numeric": c.numeric})),
                "rows": t.rows,
            }),
        ),
        Part::Board(b) => tag(
            "board",
            obj(vec![
                (
                    "columns",
                    list(&b.columns, |c| {
                        obj(vec![
                            ("id", c.id.clone().into()),
                            ("title", c.title.clone().into()),
                            ("icon", some(&c.icon, icon)),
                            ("hint", opt(&c.hint)),
                            ("count", opt(&c.count)),
                            ("width", opt(&c.width)),
                            ("trailing", json!(c.trailing)),
                            ("cards", json!(c.cards)),
                        ])
                    }),
                ),
                ("onMove", opt(&b.on_move)),
            ]),
        ),
        Part::Terminal(t) => tag(
            "terminal",
            obj(vec![("session", session_ref(&t.session)), ("onExit", opt(&t.on_exit))]),
        ),
        Part::Transcript(s) => tag("transcript", session_ref(s)),
        Part::MessageInput(m) => tag(
            "message-input",
            obj(vec![
                ("session", session_ref(&m.session)),
                ("placeholder", opt(&m.placeholder)),
                ("pickers", m.pickers.into()),
                ("autofocus", m.autofocus.into()),
                ("onSent", opt(&m.on_sent)),
            ]),
        ),
        Part::Group(g) => tag(
            "group",
            obj(vec![
                ("id", g.id.clone().into()),
                ("title", g.title.clone().into()),
                ("subtitle", opt(&g.subtitle)),
                ("tooltip", opt(&g.tooltip)),
                ("icon", some(&g.icon, icon)),
                ("collapsed", g.collapsed.into()),
                ("children", json!(g.children)),
                ("onDrop", opt(&g.on_drop)),
                ("launch", some(&g.launch, worktree_ref)),
            ]),
        ),
        Part::SessionItem(s) => tag("session-item", session_ref(s)),
        Part::WorktreeItem(w) => tag("worktree-item", worktree_ref(w)),
        Part::WorktreeTab(t) => tag(
            "worktree-tab",
            obj(vec![
                ("view", t.view.clone().into()),
                ("params", json!(t.params)),
                ("label", t.label.clone().into()),
                ("icon", some(&t.icon, icon)),
                ("badge", opt(&t.badge)),
                ("tooltip", opt(&t.tooltip)),
            ]),
        ),
    }
}

fn node_json(n: &Node) -> Value {
    obj(vec![
        ("part", part_json(&n.part)),
        ("key", opt(&n.key)),
        // Named by none most of the time.
        (
            "hints",
            if n.hints.is_empty() {
                Value::Null
            } else {
                json!(n.hints)
            },
        ),
    ])
}

/// The tree as JSON (protocol's PluginTree2), unchecked.
pub fn to_json(tree: &Tree) -> Value {
    let header = some(&tree.header, |h| {
        obj(vec![
            ("title", h.title.clone().into()),
            ("subtitle", opt(&h.subtitle)),
            ("icon", some(&h.icon, icon)),
            ("back", some(&h.back, target)),
            ("actions", json!(h.actions)),
        ])
    });
    obj(vec![
        ("nodes", list(&tree.nodes, node_json)),
        ("header", header),
        ("fill", tree.fill.into()),
    ])
}

/// An event from a screen (protocol's PluginUiEvent), as the WIT's ui-event.
pub fn event_from_json(v: &Value) -> Result<UiEvent, String> {
    use crate::bindings::ui_1::import::parts;
    let value = v.get("value").ok_or("value がありません。")?;
    let val = value.get("val");
    let value = match value.get("tag").and_then(Value::as_str) {
        Some("texts") => EventValue::Texts(
            val.and_then(Value::as_array)
                .and_then(|a| a.iter().map(|t| t.as_str().map(str::to_string)).collect())
                .ok_or("texts の値の形が正しくありません。")?,
        ),
        Some("task") => EventValue::Task(TaskChange {
            index: val
                .and_then(|t| t.get("index")?.as_u64())
                .and_then(|n| u32::try_from(n).ok())
                .ok_or("index がありません。")?,
            checked: val
                .and_then(|t| t.get("checked")?.as_bool())
                .ok_or("checked がありません。")?,
        }),
        // The others are those of revision 1.
        _ => match crate::tree::event_from_json(v)?.value {
            parts::EventValue::None => EventValue::None,
            parts::EventValue::Text(t) => EventValue::Text(t),
            parts::EventValue::Flag(f) => EventValue::Flag(f),
            parts::EventValue::Form(fields) => EventValue::Form(
                fields
                    .into_iter()
                    .map(|(name, v)| {
                        let v = match v {
                            parts::FieldValue::Text(t) => FieldValue::Text(t),
                            parts::FieldValue::Flag(f) => FieldValue::Flag(f),
                        };
                        (name, v)
                    })
                    .collect(),
            ),
            parts::EventValue::Move(m) => EventValue::Move(CardMove {
                card: m.card,
                from_column: m.from_column,
                to_column: m.to_column,
                index: m.index,
            }),
            parts::EventValue::Drop(parts::Dropped::Session(s)) => EventValue::Drop(Dropped::Session(SessionRef {
                machine: s.machine,
                session_id: s.session_id,
            })),
            parts::EventValue::Drop(parts::Dropped::Worktree(w)) => EventValue::Drop(Dropped::Worktree(WorktreeRef {
                machine: w.machine,
                path: w.path,
            })),
        },
    };
    Ok(UiEvent {
        action: str_of(v, "action")?,
        key: v.get("key").and_then(Value::as_str).map(str::to_string),
        value,
    })
}

#[cfg(test)]
mod tests;
