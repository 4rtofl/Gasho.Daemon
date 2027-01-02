// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What the tests share: running a text, and comparing a tree with one that is written down.
#![allow(dead_code)]
use g2rusl::tree::{Part, Shown};
use g2rusl::{Checked, Level, Now, Program, State, Tree, check, describe};
use serde_json::Value;

/// The program of a text without errors.
pub fn program(source: &str) -> Program {
    let checked = check(source);
    checked
        .program
        .clone()
        .unwrap_or_else(|| panic!("{}\n{source}", checked.report()))
}

pub fn run(program: &Program, state: &mut State) -> Tree {
    program
        .run(state, &Now::default())
        .unwrap_or_else(|stopped| panic!("{}", stopped.diagnostic.report()))
}

/// The tree a text starts with.
pub fn first(source: &str) -> Tree {
    let program = program(source);
    run(&program, &mut program.start())
}

pub fn words(tree: &Tree) -> String {
    describe(tree)
}

/// The codes of a text's diagnostics of `level`, in order.
pub fn codes(checked: &Checked, level: Level) -> Vec<&'static str> {
    checked
        .diagnostics
        .iter()
        .filter(|d| d.level == level)
        .map(|d| d.code)
        .collect()
}

pub fn errors(source: &str) -> Vec<&'static str> {
    codes(&check(source), Level::Error)
}

pub fn warnings(source: &str) -> Vec<&'static str> {
    codes(&check(source), Level::Warning)
}

/// The Value of this label.
pub fn shown<'t>(tree: &'t Tree, label: &str) -> &'t Shown {
    let found = tree.nodes.iter().find_map(|n| match &n.part {
        Part::Value(p) if &*p.label == label => Some(p),
        _ => None,
    });
    found.unwrap_or_else(|| panic!("no Value of {label}"))
}

/// A card of `body` after `declarations`.
pub fn card(declarations: &str, body: &str) -> String {
    format!("{declarations}\n<Card title=\"t\">{body}</Card>")
}

/// The text of `{expression}` in a card.
pub fn text_of(declarations: &str, expression: &str) -> String {
    let tree = first(&card(
        declarations,
        &format!("<Value label=\"v\" value={{{expression}}} />"),
    ));
    shown(&tree, "v").text.to_string()
}

/// Where two JSON values part, if they do. Numbers may differ by a millionth: the fixtures' were calculated apart.
pub fn differs(expected: &Value, got: &Value, path: &str) -> Option<String> {
    let differ = || Some(format!("{path}: expected {expected}, got {got}"));
    match (expected, got) {
        (Value::Number(a), Value::Number(b)) => {
            let (a, b) = (a.as_f64().unwrap_or(f64::NAN), b.as_f64().unwrap_or(f64::NAN));
            if (a - b).abs() <= 1e-6 * a.abs().max(1.0) {
                None
            } else {
                differ()
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            let part = a
                .iter()
                .zip(b)
                .enumerate()
                .find_map(|(i, (a, b))| differs(a, b, &format!("{path}[{i}]")));
            part.or_else(|| (a.len() != b.len()).then(|| format!("{path}: {} items, got {}", a.len(), b.len())))
        }
        (Value::Object(a), Value::Object(b)) => {
            let part = a
                .iter()
                .find_map(|(name, a)| differs(a, b.get(name)?, &format!("{path}.{name}")));
            part.or_else(|| {
                let missing = a
                    .keys()
                    .find(|name| !b.contains_key(*name))
                    .map(|n| format!("{path}.{n} is missing"));
                missing.or_else(|| {
                    b.keys()
                        .find(|name| !a.contains_key(*name))
                        .map(|n| format!("{path}.{n} is not expected"))
                })
            })
        }
        _ => {
            if expected == got {
                None
            } else {
                differ()
            }
        }
    }
}
