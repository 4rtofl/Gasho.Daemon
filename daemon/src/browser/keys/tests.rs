// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

fn down(keys: &str) -> (String, String, Option<String>, usize) {
    let [first, last] = Stroke::read(keys).unwrap().inputs();
    assert!(matches!(
        last,
        BrowserInput::Key {
            action: Action::Up,
            text: None,
            ..
        }
    ));
    match first {
        BrowserInput::Key {
            code,
            key,
            modifiers,
            text,
            ..
        } => (key, code, text, modifiers.map_or(0, |m| m.len())),
        other => panic!("{other:?}"),
    }
}

#[test]
fn keys_are_read_as_agents_write_them() {
    let s = String::from;
    assert_eq!(down("Enter"), (s("Enter"), s("Enter"), None, 0));
    assert_eq!(down("esc"), (s("Escape"), s("Escape"), None, 0));
    assert_eq!(down("ctrl+a"), (s("a"), s("KeyA"), None, 1));
    assert_eq!(down("Control+Shift+Tab"), (s("Tab"), s("Tab"), None, 2));
    assert_eq!(down("shift+a"), (s("A"), s("KeyA"), Some(s("A")), 1));
    assert_eq!(down("space"), (s(" "), s("Space"), Some(s(" ")), 0));
    assert_eq!(down("+"), (s("+"), s("Equal"), Some(s("+")), 0));
    assert_eq!(down("ctrl++"), (s("+"), s("Equal"), None, 1));
    assert_eq!(down("F5"), (s("F5"), s("F5"), None, 0));
    for wrong in ["", "ctrl+", "hyper+a", "Entre", "F13"] {
        assert!(Stroke::read(wrong).is_err(), "{wrong}");
    }
}

// 4rtofl/Gasho.Daemon#430, 9
#[test]
fn a_key_that_types_has_no_name_for_a_record() {
    let name = |keys: &str| Stroke::read(keys).unwrap().name();
    assert_eq!(name("ctrl+shift+k").as_deref(), Some("ctrl+shift+k"));
    assert_eq!(name("Enter").as_deref(), Some("Enter"));
    for typed in ["q", "shift+Q", "5", "space"] {
        assert_eq!(name(typed), None, "{typed}");
    }
}
