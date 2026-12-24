// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The trees of revision 2, held against parts-2.wit itself: a part added there and forgotten here fails.
use std::collections::BTreeSet;

use super::*;
use crate::tree::{MAX_JSON, MAX_NODES};

const WIT: &str = include_str!("../../wit/parts-2.wit");

/// The body of each `kind` ("record", "variant", "enum") of the WIT: its name, and its lines without the comments.
fn wit(kind: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    let mut inside = false;
    for line in WIT.lines().map(str::trim) {
        if line.starts_with("//") || line.is_empty() {
            continue;
        }
        if let Some(name) = line
            .strip_prefix(kind)
            .and_then(|l| l.strip_prefix(' '))
            .and_then(|l| l.strip_suffix(" {"))
        {
            out.push((name.into(), Vec::new()));
            inside = true;
        } else if line == "}" {
            inside = false;
        } else if inside {
            out.last_mut().unwrap().1.push(line.trim_end_matches(',').to_string());
        }
    }
    assert!(!out.is_empty(), "no {kind} in parts-2.wit");
    out
}

/// "side-first" as the JSON writes it.
fn camel(name: &str) -> String {
    let mut words = name.split('-');
    let mut out = words.next().unwrap().to_string();
    for w in words {
        out.push_str(&w[..1].to_uppercase());
        out.push_str(&w[1..]);
    }
    out
}

fn s(t: &str) -> String {
    t.into()
}

fn o(t: &str) -> Option<String> {
    Some(t.into())
}

fn node(part: Part) -> Node {
    Node {
        part,
        key: None,
        hints: Vec::new(),
    }
}

fn nodes(parts: Vec<Part>) -> Tree {
    Tree {
        nodes: parts.into_iter().map(node).collect(),
        header: None,
        fill: false,
    }
}

fn text(t: &str) -> Part {
    Part::Text(Text {
        text: s(t),
        style: TextStyle::Normal,
        tone: Tone::Neutral,
        max_lines: Some(1),
        selectable: true,
    })
}

fn column(children: Vec<u32>) -> Part {
    Part::Stack(Stack {
        direction: Direction::Column,
        gap: Gap::Medium,
        align: Align::Stretch,
        spread: false,
        children,
    })
}

fn an_icon() -> Option<Icon> {
    Some(Icon {
        name: s("check"),
        tone: Tone::Success,
        label: o("済み"),
    })
}

fn a_session() -> SessionRef {
    SessionRef {
        machine: s("m"),
        session_id: s("s"),
    }
}

fn a_worktree() -> WorktreeRef {
    WorktreeRef {
        machine: s("m"),
        path: s("/w"),
    }
}

fn params() -> Vec<(String, String)> {
    vec![(s("n"), s("17"))]
}

fn an_action() -> Press {
    Press::Action(s("go"))
}

fn a_confirmation() -> Option<Confirmation> {
    Some(Confirmation {
        text: s("消しますか"),
        detail: o("戻せません"),
        button: o("消す"),
    })
}

fn a_menu() -> Part {
    Part::Menu(Menu {
        label: s("menu"),
        icon: o("ellipsis"),
        style: ButtonStyle::Ghost,
        tooltip: o("ほか"),
        disabled: false,
        entries: vec![
            MenuEntry::Item(MenuItem {
                label: s("item"),
                press: an_action(),
                icon: o("x"),
                hint: o("hint"),
                checked: Some(true),
                danger: true,
                disabled: false,
                confirm: a_confirmation(),
            }),
            MenuEntry::Heading(s("heading")),
            MenuEntry::Text(MenuText {
                text: s("text"),
                tone: Tone::Danger,
            }),
            MenuEntry::Divider,
        ],
    })
}

/// A part for each field of the WIT that names nodes, which holds `at` (and nothing else) there. "view-header.actions" is
/// the tree's own.
fn holders(at: u32) -> Vec<(&'static str, Part)> {
    let split = |main, side| {
        Part::Split(Split {
            main,
            side,
            side_first: true,
            side_width: Some(240),
            main_width: Some(480),
            narrow: SplitNarrow::SideAbove,
        })
    };
    let section = |trailing, children| {
        Part::Section(Section {
            title: s("section"),
            icon: an_icon(),
            trailing,
            children,
        })
    };
    let card = |menu, children| {
        Part::Card(Card {
            tone: Tone::Merged,
            press: Some(an_action()),
            menu,
            selected: true,
            tooltip: o("tooltip"),
            children,
        })
    };
    let callout = |children, actions| {
        Part::Callout(Callout {
            tone: Tone::Warning,
            icon: an_icon(),
            title: o("title"),
            body: o("body"),
            children,
            actions,
        })
    };
    let disclosure = |trailing, children| {
        Part::Disclosure(Disclosure {
            summary: s("summary"),
            icon: an_icon(),
            image: o("https://example.com/a.png"),
            trailing,
            open: true,
            on_toggle: o("toggle"),
            children,
        })
    };
    let dialog = |children, actions| {
        Part::Dialog(Dialog {
            title: s("dialog"),
            wide: true,
            children,
            actions,
            on_close: o("close"),
        })
    };
    let form = |children, trailing| {
        Part::Form(Form {
            children,
            submits: vec![Submit {
                label: s("送る"),
                action: s("send"),
                style: ButtonStyle::Primary,
                icon: o("send"),
                disabled: false,
                confirm: a_confirmation(),
            }],
            trailing,
            submit_on: SubmitOn::ModEnter,
            disabled: false,
            busy: true,
            reset: true,
        })
    };
    let row = |meta, trailing, children, menu| {
        Part::Row(Row {
            icon: an_icon(),
            title: s("row"),
            wrap: true,
            subtitle: o("subtitle"),
            meta,
            trailing,
            children,
            press: Some(Press::Copy(s("copied"))),
            menu,
            selected: false,
            tooltip: o("tooltip"),
        })
    };
    let board = |trailing, cards| {
        Part::Board(Board {
            columns: vec![BoardColumn {
                id: s("todo"),
                title: s("Todo"),
                icon: an_icon(),
                hint: o("hint"),
                count: Some(12),
                width: Some(280),
                trailing,
                cards,
            }],
            on_move: o("move"),
        })
    };
    let one = || vec![at];
    let none = Vec::new;
    vec![
        ("stack.children", column(one())),
        // A split has both: the other one is the node before `at`.
        ("split.main", split(at, at.wrapping_sub(1))),
        ("split.side", split(at.wrapping_sub(1), at)),
        (
            "scroll-area.child",
            Part::Scroll(ScrollArea {
                max_height: Some(320),
                follow_end: true,
                child: at,
            }),
        ),
        ("section.trailing", section(one(), none())),
        ("section.children", section(none(), one())),
        ("card.menu", card(Some(at), none())),
        ("card.children", card(None, one())),
        (
            "empty.actions",
            Part::Empty(Empty {
                title: s("empty"),
                body: o("body"),
                icon: an_icon(),
                actions: one(),
            }),
        ),
        ("callout.children", callout(one(), none())),
        ("callout.actions", callout(none(), one())),
        (
            "popover.children",
            Part::Popover(Popover {
                label: s("popover"),
                icon: o("plus"),
                style: ButtonStyle::Secondary,
                tooltip: o("tooltip"),
                disabled: true,
                on_open: o("open"),
                stay_open: true,
                children: one(),
            }),
        ),
        (
            "tab.child",
            Part::Tabs(Tabs {
                tabs: vec![Tab {
                    id: s("a"),
                    label: s("A"),
                    icon: an_icon(),
                    badge: o("3"),
                    child: Some(at),
                }],
                selected: s("a"),
                on_change: o("tab"),
            }),
        ),
        ("disclosure.trailing", disclosure(one(), none())),
        ("disclosure.children", disclosure(none(), one())),
        ("dialog.children", dialog(one(), none())),
        ("dialog.actions", dialog(none(), one())),
        ("form.children", form(one(), none())),
        ("form.trailing", form(none(), one())),
        ("part.rows", Part::Rows(one())),
        ("row.meta", row(one(), none(), none(), None)),
        ("row.trailing", row(none(), one(), none(), None)),
        ("row.children", row(none(), none(), one(), None)),
        ("row.menu", row(none(), none(), none(), Some(at))),
        (
            "table.rows",
            Part::Table(Table {
                columns: vec![Column {
                    label: s("c"),
                    numeric: true,
                }],
                rows: vec![one()],
            }),
        ),
        ("board-column.trailing", board(one(), none())),
        ("board-column.cards", board(none(), one())),
        (
            "group.children",
            Part::Group(Group {
                id: s("g"),
                title: s("G"),
                subtitle: o("m"),
                tooltip: o("tooltip"),
                icon: an_icon(),
                collapsed: true,
                children: one(),
                on_drop: o("drop"),
                launch: Some(a_worktree()),
            }),
        ),
    ]
}

// 4rtofl/Gasho.Daemon#474, 3: every field that names nodes counts, those of the WIT and no less.
#[test]
fn every_place_that_holds_nodes_is_counted() {
    let mut in_wit = BTreeSet::new();
    for (record, fields) in wit("record").into_iter().chain(wit("variant")) {
        for f in fields.iter().filter(|f| f.contains("node-id")) {
            let field = f.split([':', '(']).next().unwrap();
            in_wit.insert(format!("{record}.{field}"));
        }
    }
    assert!(in_wit.remove("view-header.actions"));
    let holders = holders(5);
    let ours: BTreeSet<String> = holders.iter().map(|(name, _)| name.to_string()).collect();
    assert_eq!(ours, in_wit);
    for (name, part) in &holders {
        let mut held = children(part);
        held.sort();
        let want = if name.starts_with("split") { vec![4, 5] } else { vec![5] };
        assert_eq!(held, want, "{name}");
    }

    // Each of them, held once more by the head of the tree, or not before the part.
    for (name, part) in holders_in_a_tree() {
        assert!(check(&part(1, None)).is_ok(), "{name}: {:?}", check(&part(1, None)));
        let e = check(&part(1, Some(1))).unwrap_err();
        assert!(e.contains("2 か所"), "{name}: {e}");
        for ahead in [2, 3, u32::MAX] {
            let e = check(&part(ahead, None)).unwrap_err();
            assert!(e.contains("前でない"), "{name}: {e}");
        }
    }
}

type InATree = Box<dyn Fn(u32, Option<u32>) -> Tree>;

/// For each of `holders`, the tree [a menu, a menu, the part that holds the node given], with a head that holds a node.
fn holders_in_a_tree() -> Vec<(&'static str, InATree)> {
    let names: Vec<&'static str> = holders(1).iter().map(|(n, _)| *n).collect();
    names
        .into_iter()
        .enumerate()
        .map(|(i, name)| {
            let of = move |at: u32, header: Option<u32>| {
                let part = holders(at).swap_remove(i).1;
                let mut tree = nodes(vec![a_menu(), a_menu(), part]);
                tree.header = header.map(|n| head(vec![n]));
                tree
            };
            (name, Box::new(of) as InATree)
        })
        .collect()
}

fn head(actions: Vec<u32>) -> ViewHeader {
    ViewHeader {
        title: s("title"),
        subtitle: o("subtitle"),
        icon: an_icon(),
        back: Some(Target::Page(Place {
            id: s("list"),
            params: params(),
        })),
        actions,
    }
}

// 3: what a tree may not be.
#[test]
fn a_bad_tree_is_an_error() {
    let mut tree = nodes(vec![text("a"), column(vec![0])]);
    tree.header = Some(head(vec![2]));
    assert!(check(&tree).unwrap_err().contains("無い node 2"));
    tree.header = Some(head(vec![0]));
    assert!(check(&tree).unwrap_err().contains("2 か所"));
    let twice = nodes(vec![text("a"), column(vec![0]), column(vec![0, 1])]);
    assert!(check(&twice).unwrap_err().contains("2 か所"));

    for (name, part) in holders(0).into_iter().filter(|(n, _)| n.ends_with(".menu")) {
        let e = check(&nodes(vec![text("a"), part.clone()])).unwrap_err();
        assert!(e.contains("menu か popover"), "{name}: {e}");
        let popover = holders(0).into_iter().find(|(n, _)| *n == "popover.children");
        for opens in [a_menu(), popover.unwrap().1] {
            let mut before = vec![column(Vec::new()), opens];
            before.push(match part.clone() {
                Part::Card(c) => Part::Card(Card { menu: Some(1), ..c }),
                Part::Row(r) => Part::Row(Row { menu: Some(1), ..r }),
                _ => unreachable!(),
            });
            check(&nodes(before)).unwrap();
        }
    }

    let many = |n| nodes((0..n).map(|_| Part::Divider).collect());
    check(&many(MAX_NODES)).unwrap();
    assert!(check(&many(MAX_NODES + 1)).unwrap_err().contains("多すぎ"));
    assert_eq!(MAX_JSON, 4 << 20);
    let e = check(&nodes(vec![text(&"a".repeat(MAX_JSON))])).unwrap_err();
    assert!(e.contains("大きすぎ"), "{e}");
    check(&nodes(vec![text(&"a".repeat(MAX_JSON - 1000))])).unwrap();
}

// 3: nor deeper than the Gasho server and the screens read.
#[test]
fn a_tree_is_64_nodes_deep_at_most_under_the_head_too() {
    let deep = |n: u32| {
        let mut parts = vec![text("a")];
        parts.extend((1..n).map(|i| column(vec![i - 1])));
        nodes(parts)
    };
    check(&deep(64)).unwrap();
    let said = "画面の木の入れ子が深すぎます（65 段。64 段まで）。";
    assert_eq!(check(&deep(65)).unwrap_err(), said);
    // What the head holds, beside a root that is not deep.
    let mut in_the_head = deep(65);
    in_the_head.nodes.push(node(text("b")));
    in_the_head.header = Some(head(vec![64]));
    assert_eq!(check(&in_the_head).unwrap_err(), said);
}

// 3: a tree with no node says that there is nothing to show; it may have a head.
#[test]
fn a_tree_with_no_node_is_sent() {
    assert_eq!(check(&nodes(Vec::new())), Ok(json!({"nodes": [], "fill": false})));
    let mut tree = nodes(Vec::new());
    tree.header = Some(ViewHeader {
        title: s("t"),
        subtitle: None,
        icon: None,
        back: None,
        actions: Vec::new(),
    });
    assert_eq!(
        check(&tree),
        Ok(json!({"nodes": [], "header": {"title": "t", "actions": []}, "fill": false}))
    );
}

/// Every part, each with all it may have, and every value of every enum.
fn all_parts() -> Tree {
    let mut parts: Vec<Part> = holders(1).into_iter().map(|(_, p)| p).collect();
    let mut push = |p: Part| parts.push(p);
    push(a_menu());
    push(Part::Divider);
    for (style, tone) in [
        (TextStyle::Normal, Tone::Neutral),
        (TextStyle::Muted, Tone::Accent),
        (TextStyle::Strong, Tone::Success),
        (TextStyle::Small, Tone::Warning),
        (TextStyle::Heading, Tone::Danger),
        (TextStyle::Mono, Tone::Merged),
    ] {
        push(Part::Text(Text {
            text: s("text"),
            style,
            tone,
            max_lines: Some(2),
            selectable: true,
        }));
    }
    for (direction, gap, align) in [
        (Direction::Column, Gap::None, Align::Start),
        (Direction::Row, Gap::Small, Align::Center),
        (Direction::Row, Gap::Medium, Align::End),
        (Direction::Row, Gap::Large, Align::Stretch),
    ] {
        push(Part::Stack(Stack {
            direction,
            gap,
            align,
            spread: true,
            children: Vec::new(),
        }));
    }
    for narrow in [
        SplitNarrow::SideAbove,
        SplitNarrow::SideBelow,
        SplitNarrow::MainOnly,
        SplitNarrow::SideOnly,
    ] {
        push(Part::Split(Split {
            main: 0,
            side: 1,
            side_first: false,
            side_width: Some(1),
            main_width: None,
            narrow,
        }));
    }
    for target in [
        Target::Page(Place {
            id: s("page"),
            params: params(),
        }),
        Target::Panel(Place {
            id: s("panel"),
            params: params(),
        }),
        Target::SessionPanel(SessionPlace {
            session: a_session(),
            panel: s("panel"),
            params: params(),
        }),
        Target::WorktreeView(WorktreePlace {
            worktree: a_worktree(),
            view: s("view"),
            params: params(),
        }),
        Target::Session(a_session()),
        Target::Url(s("https://example.com/")),
        Target::Gasho(s("home")),
    ] {
        push(Part::Link(Link {
            label: s("link"),
            icon: o("link"),
            press: Press::Open(target),
        }));
    }
    for style in [
        ButtonStyle::Primary,
        ButtonStyle::Secondary,
        ButtonStyle::Ghost,
        ButtonStyle::Danger,
    ] {
        push(Part::Button(Button {
            label: s("button"),
            press: Press::Copy(s("text")),
            style,
            icon: o("copy"),
            tooltip: o("tooltip"),
            badge: o("3"),
            pressed: Some(false),
            busy: true,
            disabled: true,
            confirm: a_confirmation(),
            shortcut: Some(Shortcut {
                key: s("r"),
                hold_ms: 800,
            }),
        }));
    }
    push(Part::Markdown(Markdown {
        text: s("# a"),
        images: vec![(s("https://example.com/a.png"), s("gasho-asset:m/00"))],
        links: vec![(s("https://example.com/"), an_action())],
        on_task: o("task"),
    }));
    push(Part::Code(CodeBlock {
        text: s("a\nb"),
        language: o("rust"),
        max_lines: Some(10),
        from_end: true,
        tones: vec![(1, Tone::Danger)],
    }));
    push(Part::Diff(s("--- a\n+++ b\n")));
    push(Part::Image(Image {
        src: s("https://example.com/a.png"),
        alt: s("alt"),
        max_width: Some(100),
        round: true,
        press: Some(an_action()),
    }));
    push(Part::Badge(Badge {
        label: s("bug"),
        tone: Tone::Neutral,
        icon: o("bug"),
        image: o("https://example.com/a.png"),
        color: o("#d73a4a"),
        tooltip: o("tooltip"),
        press: Some(an_action()),
        on_remove: o("remove"),
    }));
    push(Part::Icon(an_icon().unwrap()));
    for format in [
        TimeFormat::Relative,
        TimeFormat::Date,
        TimeFormat::DateTime,
        TimeFormat::TimeOfDay,
        TimeFormat::Remaining,
        TimeFormat::Elapsed,
    ] {
        push(Part::Time(Time {
            at: 1_700_000_000_000,
            format,
        }));
    }
    push(Part::Progress(Progress {
        label: o("label"),
        value: Some(0.5),
        tone: Tone::Accent,
    }));
    push(Part::Picker(Picker {
        label: s("picker"),
        icon: o("tag"),
        style: ButtonStyle::Ghost,
        tooltip: o("tooltip"),
        disabled: false,
        placeholder: o("探す"),
        options: vec![PickerOption {
            value: s("v"),
            label: s("l"),
            hint: o("hint"),
            group: o("group"),
            icon: o("user"),
            image: o("https://example.com/a.png"),
            color: o("#d73a4a"),
            checked: true,
            disabled: false,
        }],
        multiple: true,
        on_pick: s("pick"),
        on_search: o("search"),
        on_open: o("open"),
        on_create: o("create"),
        busy: false,
        more: true,
        error: o("error"),
    }));
    for submit_on in [SubmitOn::Button, SubmitOn::Enter, SubmitOn::ModEnter] {
        push(Part::Form(Form {
            children: Vec::new(),
            submits: Vec::new(),
            trailing: Vec::new(),
            submit_on,
            disabled: false,
            busy: false,
            reset: false,
        }));
    }
    for kind in [
        FieldKind::Text,
        FieldKind::Multiline,
        FieldKind::Number,
        FieldKind::Search,
        FieldKind::Date,
    ] {
        push(Part::Field(Field {
            name: s("name"),
            label: s("label"),
            kind,
            value: s("value"),
            placeholder: o("placeholder"),
            hint: o("hint"),
            error: o("error"),
            max_length: Some(100),
            min: Some(0.5),
            max: Some(10.5),
            disabled: false,
            autofocus: true,
            keep_draft: true,
            on_change: o("change"),
            on_edit: o("edit"),
        }));
    }
    push(Part::Select(Select {
        name: s("name"),
        label: s("label"),
        options: vec![SelectOption {
            value: s("v"),
            label: s("l"),
            hint: o("hint"),
            group: o("group"),
            disabled: false,
        }],
        value: s("v"),
        hint: o("hint"),
        error: o("error"),
        disabled: false,
        on_change: o("change"),
    }));
    push(Part::Checkbox(Checkbox {
        name: s("name"),
        label: s("label"),
        checked: true,
        switch: true,
        hint: o("hint"),
        disabled: false,
        on_change: o("change"),
    }));
    push(Part::Terminal(Terminal {
        session: a_session(),
        on_exit: o("exit"),
    }));
    push(Part::Transcript(a_session()));
    push(Part::MessageInput(MessageInput {
        session: a_session(),
        placeholder: o("placeholder"),
        pickers: true,
        autofocus: true,
        on_sent: o("sent"),
    }));
    push(Part::SessionItem(a_session()));
    push(Part::WorktreeItem(a_worktree()));
    push(Part::WorktreeTab(WorktreeTab {
        view: s("view"),
        params: params(),
        label: s("label"),
        icon: an_icon(),
        badge: o("3"),
        tooltip: o("tooltip"),
    }));
    let mut tree = nodes(parts);
    tree.nodes[0].key = o("key");
    tree.nodes[0].hints = vec![(s("name"), s("value"))];
    // A card and a row with all they may have.
    for n in &mut tree.nodes {
        if let Part::Card(Card { menu, .. }) | Part::Row(Row { menu, .. }) = &mut n.part {
            *menu = Some(0);
        }
    }
    tree.header = Some(head(vec![0]));
    tree.fill = true;
    tree
}

fn each(v: &Value, f: &mut impl FnMut(&Value)) {
    f(v);
    match v {
        Value::Array(a) => a.iter().for_each(|v| each(v, f)),
        Value::Object(o) => o.values().for_each(|v| each(v, f)),
        _ => {}
    }
}

// The JSON has every part, every field and every value of the WIT, by its name there, and is the protocol's.
#[test]
fn the_json_is_that_of_the_wit_and_of_the_protocol() {
    let json = to_json(&all_parts());
    let mut objects = BTreeSet::new();
    let mut strings = BTreeSet::new();
    each(&json, &mut |v| {
        if let Some(o) = v.as_object() {
            objects.insert(o.keys().cloned().collect::<BTreeSet<_>>());
        }
        if let Some(t) = v.as_str() {
            strings.insert(t.to_string());
        }
    });
    // What the person does (ui-event) goes the other way.
    let events = ["ui-event", "task-change", "card-move"];
    for (record, fields) in wit("record") {
        if events.contains(&record.as_str()) {
            continue;
        }
        let keys: BTreeSet<String> = fields.iter().map(|f| camel(f.split(':').next().unwrap())).collect();
        assert!(objects.contains(&keys), "no {record} with {keys:?}");
    }
    for (name, cases) in wit("enum") {
        for c in cases {
            assert!(strings.contains(&c), "no {name}.{c}");
        }
    }
    for (name, cases) in wit("variant") {
        if ["event-value", "field-value", "dropped"].contains(&name.as_str()) {
            continue;
        }
        for c in cases {
            let c = c.split('(').next().unwrap();
            assert!(strings.contains(c), "no {name}.{c}");
        }
    }
    let read: gasho_protocol::PluginTree2 = serde_json::from_value(json.clone()).unwrap();
    assert_eq!(serde_json::to_value(read).unwrap(), json);
}

// 9: beside the title of a group, and where its "+" starts a session; one without them is as before.
#[test]
fn a_group_has_its_subtitle_its_tooltip_and_where_it_starts_a_session() {
    let mut group = Group {
        id: s("g"),
        title: s("G"),
        subtitle: o("m"),
        tooltip: o("m:/w"),
        icon: None,
        collapsed: false,
        children: vec![],
        on_drop: None,
        launch: Some(a_worktree()),
    };
    let json = |g: &Group| to_json(&nodes(vec![Part::Group(g.clone())]))["nodes"][0]["part"]["val"].clone();
    assert_eq!(
        json(&group),
        json!({
            "id": "g", "title": "G", "subtitle": "m", "tooltip": "m:/w", "collapsed": false, "children": [],
            "launch": {"machine": "m", "path": "/w"},
        })
    );
    (group.subtitle, group.tooltip, group.launch) = (None, None, None);
    assert_eq!(
        json(&group),
        json!({"id": "g", "title": "G", "collapsed": false, "children": []})
    );
}

// 5: the values that came with 2.2, and those of before.
#[test]
fn events_from_the_screens() {
    let of = |value: Value| event_from_json(&json!({"action": "a", "key": "k", "value": value}));
    let e = of(json!({"tag": "texts", "val": ["x", "y"]})).unwrap();
    assert_eq!((e.action.as_str(), e.key.as_deref()), ("a", Some("k")));
    assert!(matches!(e.value, EventValue::Texts(ref t) if t == &["x", "y"]));
    let e = of(json!({"tag": "task", "val": {"index": 2, "checked": true}})).unwrap();
    assert!(matches!(
        e.value,
        EventValue::Task(TaskChange {
            index: 2,
            checked: true
        })
    ));
    assert!(matches!(of(json!({"tag": "none"})).unwrap().value, EventValue::None));
    let form =
        json!({"tag": "form", "val": [["q", {"tag": "text", "val": "x"}], ["on", {"tag": "flag", "val": true}]]});
    assert!(matches!(of(form).unwrap().value, EventValue::Form(ref f) if f.len() == 2));
    let moved = json!({"tag": "move", "val": {"card": "c", "fromColumn": "a", "toColumn": "b", "index": 1}});
    assert!(matches!(of(moved).unwrap().value, EventValue::Move(ref m) if m.to_column == "b"));
    let dropped = json!({"tag": "drop", "val": {"tag": "worktree", "val": {"machine": "m", "path": "/w"}}});
    assert!(matches!(
        of(dropped).unwrap().value,
        EventValue::Drop(Dropped::Worktree(_))
    ));
    for bad in [
        json!({"tag": "texts", "val": ["x", 1]}),
        json!({"tag": "texts"}),
        json!({"tag": "task", "val": {"index": -1, "checked": true}}),
        json!({"tag": "task", "val": {"index": 1}}),
        json!({"tag": "what"}),
    ] {
        assert!(of(bad.clone()).is_err(), "{bad}");
    }
    // A part of revision 1 is not given them.
    let texts = json!({"action": "a", "value": {"tag": "texts", "val": []}});
    assert!(crate::tree::event_from_json(&texts).is_err());
}
