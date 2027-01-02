// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

fn input(v: Value) -> BrowserInput {
    serde_json::from_value(v).unwrap()
}

fn one(hand: &mut Hand, v: Value) -> Value {
    let mut c = hand.commands(input(v));
    assert_eq!(c.len(), 1);
    c.remove(0).1
}

#[test]
fn moves_and_scrolls_in_a_row_become_one_and_nothing_passes_another() {
    let mut q = VecDeque::new();
    let mouse = |a: &str, x: i32| input(json!({ "type": "mouse", "action": a, "x": x, "y": 0, "button": "left" }));
    let wheel = |dy: i32, y: i32| input(json!({ "type": "wheel", "x": 1, "y": y, "dx": 0, "dy": dy }));
    for i in [
        mouse("move", 1),
        mouse("move", 2),
        mouse("down", 2),
        mouse("move", 3),
        mouse("move", 4),
        mouse("up", 4),
        wheel(10, 5),
        wheel(-3, 6),
        mouse("move", 5),
        wheel(1, 7),
    ] {
        add(&mut q, Step::Input(i));
    }
    let q: Vec<_> = q
        .into_iter()
        .map(|s| match s {
            Step::Input(i) => i,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        q,
        [
            mouse("move", 2),
            mouse("down", 2),
            mouse("move", 4),
            mouse("up", 4),
            wheel(7, 6),
            mouse("move", 5),
            wheel(1, 7),
        ]
    );
}

#[test]
fn the_button_that_is_down_is_told_while_it_drags() {
    let mut hand = Hand::default();
    let mouse = |a: &str| json!({ "type": "mouse", "action": a, "x": 5, "y": 6, "button": "left", "clicks": 2 });
    let down = one(&mut hand, mouse("down"));
    assert_eq!(
        (&down["type"], &down["buttons"], &down["clickCount"]),
        (&json!("mousePressed"), &json!(1), &json!(2))
    );
    let moved = one(&mut hand, json!({ "type": "mouse", "action": "move", "x": 7, "y": 8 }));
    assert_eq!((&moved["button"], &moved["buttons"]), (&json!("left"), &json!(1)));
    assert_eq!(one(&mut hand, mouse("up"))["buttons"], 0);
    let left = one(&mut hand, mouse("leave"));
    assert_eq!((&left["x"], &left["button"]), (&json!(-1.0), &json!("none")));
}

// 4rtofl/Gasho.Daemon#430: an agent takes a tab over while its person drags
#[test]
fn buttons_that_are_down_are_let_go_where_the_mouse_is() {
    let mut hand = Hand::default();
    assert!(hand.release().is_empty());
    for (action, button) in [("down", "left"), ("down", "right")] {
        one(
            &mut hand,
            json!({ "type": "mouse", "action": action, "x": 5, "y": 6, "button": button }),
        );
    }
    one(&mut hand, json!({ "type": "mouse", "action": "move", "x": 7, "y": 8 }));
    let let_go: Vec<_> = hand
        .release()
        .into_iter()
        .map(|(_, v)| {
            (
                v["type"].clone(),
                v["button"].clone(),
                v["x"].clone(),
                v["buttons"].clone(),
            )
        })
        .collect();
    let of = |button: &str, left: u8| (json!("mouseReleased"), json!(button), json!(7.0), json!(left));
    assert_eq!(let_go, [of("left", 2), of("right", 0)]);
    assert!(hand.release().is_empty());
}

#[test]
fn keys_are_told_as_a_keyboard_tells_them() {
    let mut hand = Hand::default();
    let mut key = |key: &str, code: &str, text: Option<&str>, held: &[&str]| {
        let mut v = json!({ "type": "key", "action": "down", "key": key, "code": code, "modifiers": held });
        if let Some(t) = text {
            v["text"] = t.into();
        }
        hand.commands(input(v))
    };
    let a = key("A", "KeyA", Some("A"), &["shift"]).remove(0).1;
    assert_eq!(
        (&a["type"], &a["text"], &a["windowsVirtualKeyCode"], &a["modifiers"]),
        (&json!("keyDown"), &json!("A"), &json!(65), &json!(8))
    );
    let left = key("ArrowLeft", "ArrowLeft", None, &[]).remove(0).1;
    assert_eq!(
        (&left["type"], &left["windowsVirtualKeyCode"], &left["location"]),
        (&json!("rawKeyDown"), &json!(37), &json!(0))
    );
    assert_eq!(key("Enter", "Enter", None, &[])[0].1["text"], "\r");
    assert_eq!(key("Shift", "ShiftRight", None, &["shift"])[0].1["location"], 2);
    assert_eq!(key("5", "Numpad5", Some("5"), &[])[0].1["windowsVirtualKeyCode"], 101);
    assert_eq!(key("F5", "F5", None, &[])[0].1["windowsVirtualKeyCode"], 116);
    assert_eq!(key("a", "KeyA", None, &["meta"])[0].1["commands"], json!(["selectAll"]));
    assert_eq!(key("v", "KeyV", None, &["meta"])[0].1.get("commands"), None);
    let up = key("ArrowUp", "ArrowUp", None, &["meta", "shift"]).remove(0).1;
    assert_eq!(up["commands"], json!(["moveToBeginningOfDocumentAndModifySelection"]));
    let long = key("x", "KeyX", Some("👨‍👩‍👧"), &[]);
    assert_eq!((long.len(), long[1].0), (2, "Input.insertText"));
}

// 4rtofl/Gasho.Daemon#429, 19: which keys are given a command on which system
#[test]
fn the_editing_keys_of_the_other_system_are_told_as_commands() {
    const ALT: u8 = 1;
    const CTRL: u8 = 2;
    const META: u8 = 4;
    const SHIFT: u8 = 8;
    for mac in [true, false] {
        assert_eq!(editing("ArrowLeft", META, mac), Some("moveToLeftEndOfLine"));
        assert_eq!(
            editing("ArrowRight", ALT | SHIFT, mac),
            Some("moveWordRightAndModifySelection")
        );
        assert_eq!(editing("Backspace", META, mac), Some("deleteToBeginningOfLine"));
        for (key, held) in [
            ("ArrowLeft", 0),
            ("ArrowLeft", ALT | META),
            ("ArrowUp", ALT),
            ("End", 0),
        ] {
            assert_eq!(editing(key, held, mac), None, "{key} {held}");
        }
    }
    // Chromium knows these where they are its own.
    for (key, held, command) in [
        ("ArrowLeft", CTRL, "moveWordLeft"),
        ("Delete", CTRL, "deleteWordForward"),
        ("End", CTRL | SHIFT, "moveToEndOfDocumentAndModifySelection"),
        ("a", CTRL, "selectAll"),
    ] {
        assert_eq!(
            (editing(key, held, true), editing(key, held, false)),
            (Some(command), None)
        );
    }
}
