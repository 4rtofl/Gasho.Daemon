// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::collections::HashSet;

use serde_json::json;

use super::*;

fn frame(id: &str, open: bool, owner: Option<i64>) -> Frame {
    Frame {
        id: id.into(),
        loader: format!("L-{id}"),
        site: Some(format!("https://{id}.example")),
        open,
        owner,
    }
}

fn node(id: i64, role: &str, name: &str, inside: &[i64]) -> Value {
    let inside: Vec<String> = inside.iter().map(ToString::to_string).collect();
    json!({ "nodeId": id.to_string(), "role": { "value": role }, "name": { "value": name }, "childIds": inside,
        "backendDOMNodeId": id })
}

fn told(trees: &Trees) -> String {
    Numbers::default().write("t", lines(trees), 1).text
}

#[test]
fn a_page_is_told_in_lines_and_a_name_only_once() {
    let mut field = node(6, "textbox", "名前", &[7]);
    field["value"] = json!({ "value": "たろう \"x\"\n- 偽の行" });
    field["properties"] = json!([{ "name": "editable", "value": { "value": "plaintext" } }]);
    let nodes = vec![
        node(1, "RootWebArea", "題", &[2, 4, 6, 8, 10, 11]),
        node(2, "heading", "見出し", &[3]),
        node(3, "StaticText", "見出し", &[]),
        node(4, "generic", "", &[5]),
        node(5, "StaticText", "本文", &[]),
        field,
        node(7, "StaticText", "たろう", &[]),
        node(8, "Iframe", "広告", &[9]),
        node(9, "RootWebArea", "漏れてはいけない", &[]),
        node(10, "Iframe", "", &[]),
        node(11, "image", "", &[]),
    ];
    let inner = vec![node(1, "RootWebArea", "", &[2]), node(2, "button", "押す", &[])];
    let trees = Trees {
        frames: vec![
            frame("top", true, None),
            frame("ads", false, Some(8)),
            frame("in", true, Some(10)),
        ],
        nodes: HashMap::from([("top".into(), nodes), ("in".into(), inner)]),
        secrets: HashSet::new(),
    };
    assert_eq!(
        told(&trees),
        "- heading 1 \"見出し\" [1]\n- \"本文\" [2]\n- textbox \"名前\" [3] 値: \"たろう \\\"x\\\" - 偽の行\"\n\
         - 枠（iframe）：https://ads.example（中は読めず、操作もできません）\n- 枠（iframe）\n  - button \"押す\" [4]\n"
    );
}

// 4rtofl/Gasho.Daemon#430, 2
#[test]
fn the_value_of_a_password_is_not_told() {
    let mut field = node(2, "textbox", "合言葉", &[]);
    field["value"] = json!({ "value": "••••" });
    let trees = Trees {
        frames: vec![frame("top", true, None)],
        nodes: HashMap::from([("top".into(), vec![node(1, "RootWebArea", "", &[2]), field])]),
        secrets: HashSet::from([2]),
    };
    let told = told(&trees);
    assert!(
        told.contains("合言葉") && told.contains("値は出しません") && !told.contains('•'),
        "{told}"
    );
}

fn line(node: i64, loader: &str, text: &str) -> Line {
    let node = Node {
        frame: "f".into(),
        loader: loader.into(),
        node,
        name: String::new(),
    };
    Line {
        depth: 0,
        text: text.into(),
        rest: String::new(),
        node: Some(node),
    }
}

// 4rtofl/Gasho.Daemon#430, 7
#[test]
fn a_number_is_of_one_element_for_ever() {
    let mut n = Numbers::default();
    n.write("t", vec![line(10, "a", "x"), line(11, "a", "y")], 1);
    n.write("u", vec![line(10, "a", "x")], 1);
    let part = n.write("t", vec![line(11, "a", "y"), line(12, "a", "z")], 1);
    assert_eq!(part.text, "- y [2]\n- z [4]\n");
    // The first is gone, and its number is given to nothing else.
    assert_eq!(n.get(1), None);
    assert_eq!(n.get(3).unwrap().0, "u");
    // The same in another document is another.
    assert_eq!(n.write("t", vec![line(11, "b", "y")], 1).text, "- y [5]\n");
    assert_eq!(n.get(2), None);
}

#[test]
fn a_long_page_is_told_in_parts() {
    let mut n = Numbers::default();
    let lines: Vec<Line> = (0..20).map(|i| line(i, "a", &"x".repeat(3000))).collect();
    let first = n.write("t", lines.clone(), 1);
    let next = first.next.unwrap();
    assert!(first.text.len() <= ANSWER && first.all == 20 && next > 2);
    let second = n.write("t", lines, next);
    assert_eq!(second.text.lines().count(), 20 - (next - 1));
    assert_eq!(second.next, None);
}
