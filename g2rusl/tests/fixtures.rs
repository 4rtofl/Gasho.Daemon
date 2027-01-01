// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The texts of `fixtures/` (its README.md), which Gasho.GPUI is tested with too.
mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::differs;
use g2rusl::{Level, Now, Program, Tree, check, describe};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
struct Case {
    state: Value,
    now: Now,
    text: Vec<String>,
    tree: Value,
}

#[derive(Deserialize)]
struct Bad {
    name: String,
    source: String,
    expect: Vec<Place>,
}

#[derive(Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct Place {
    code: String,
    line: u32,
    column: u32,
}

fn folder(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name)
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The texts (.g2) of a folder.
fn texts(name: &str) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(folder(name))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension() == Some("g2".as_ref()))
        .collect();
    out.sort();
    assert!(!out.is_empty());
    out
}

/// Each part holds only nodes before it, each held once; all but the last are held.
fn assert_flat(tree: &Tree, name: &str) {
    let mut held = vec![false; tree.nodes.len()];
    let mut keys = Vec::new();
    for (i, node) in tree.nodes.iter().enumerate() {
        for child in node.part.children() {
            let child = *child as usize;
            assert!(child < i && !held[child], "{name}: node {i} holds {child}");
            held[child] = true;
        }
        if let Some(key) = &node.key {
            assert!(!keys.contains(key), "{name}: two nodes have the key {key}");
            keys.push(key.clone());
        }
    }
    let root = held.pop();
    assert_eq!(root, Some(false), "{name}");
    assert!(held.iter().all(|h| *h), "{name}: a node is in no other");
}

fn good(path: &Path) -> (Program, Vec<Case>) {
    let checked = check(&read(path));
    let program = checked.program.clone();
    let program = program.unwrap_or_else(|| panic!("{}\n{}", path.display(), checked.report()));
    assert!(
        checked.diagnostics.is_empty(),
        "{}\n{}",
        path.display(),
        checked.report()
    );
    let cases = serde_json::from_str(&read(&path.with_extension("json"))).unwrap();
    (program, cases)
}

#[test]
fn good_texts_become_the_expected_trees_and_words() {
    let mut wrong = Vec::new();
    for path in texts("good") {
        let (program, cases) = good(&path);
        for (i, case) in cases.iter().enumerate() {
            let name = format!("{} #{i}", path.file_stem().unwrap().display());
            let tree = program.run(&mut program.restore(&case.state), &case.now).unwrap();
            assert_flat(&tree, &name);
            let got = serde_json::to_value(&tree).unwrap();
            wrong.extend(differs(&case.tree, &got, "").map(|d| format!("{name}{d}")));
            let expected = case.text.join("\n");
            let words = describe(&tree);
            if words != expected {
                wrong.push(format!("{name}: expected\n{expected}\ngot\n{words}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn texts_that_agents_wrote_are_read_and_said() {
    let mut wrong = Vec::new();
    for path in texts("agents") {
        let checked = check(&read(&path));
        let Some(program) = &checked.program else {
            wrong.push(format!("{}\n{}", path.display(), checked.report()));
            continue;
        };
        let tree = program.run(&mut program.start(), &Now::default()).unwrap();
        assert_flat(&tree, &path.display().to_string());
        let (expected, got) = (read(&path.with_extension("txt")), describe(&tree));
        if got != expected.trim_end() {
            wrong.push(format!("{}: expected\n{expected}\ngot\n{got}", path.display()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn bad_texts_are_told_where_and_how_to_mend() {
    let bad: Vec<Bad> = serde_json::from_str(&read(&folder("bad.json"))).unwrap();
    let mut wrong = Vec::new();
    for Bad {
        name,
        source,
        mut expect,
    } in bad
    {
        let checked = check(&source);
        let mut got: Vec<Place> = checked
            .diagnostics
            .iter()
            .map(|d| Place {
                code: d.code.to_owned(),
                line: d.line,
                column: d.column,
            })
            .collect();
        got.sort();
        expect.sort();
        if got != expect {
            wrong.push(format!(
                "{name}: expected {expect:?}, got {got:?}\n{}",
                checked.report()
            ));
        }
        for d in &checked.diagnostics {
            assert!(!d.message.is_empty() && !d.hint.is_empty(), "{name}: {d:?}");
            let line = source.split('\n').nth(d.line as usize - 1).unwrap();
            assert_eq!(d.excerpt, line, "{name}");
        }
        let errors = checked.diagnostics.iter().any(|d| d.level == Level::Error);
        assert_eq!(checked.program.is_none(), errors, "{name}");
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

#[test]
fn a_text_cut_anywhere_is_an_error() {
    for path in texts("good") {
        let source = read(&path);
        let whole = source.trim_end().len();
        // Every place of two of them, which have every part between them, and some of the others'.
        let name = path.file_stem().unwrap().to_str().unwrap();
        let every = if matches!(name, "parts" | "shapes") { 1 } else { 7 };
        for (at, _) in source.char_indices().step_by(every).filter(|(at, _)| *at < whole) {
            let checked = check(&source[..at]);
            assert!(checked.program.is_none(), "{name} cut at {at}");
            assert!(
                checked.diagnostics.iter().any(|d| d.level == Level::Error),
                "{name} cut at {at}"
            );
        }
    }
}

/// Whatever a text is, checking it and running it end without a panic.
#[test]
fn broken_texts_do_not_panic() {
    let mut random: u64 = 409;
    let mut next = |below: usize| {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (random >> 33) as usize % below.max(1)
    };
    const PUT: &[&str] = &[
        "{",
        "}",
        "<",
        ">",
        "/>",
        "</",
        "\"",
        "`",
        "${",
        "(",
        ")",
        "[",
        "]",
        "=>",
        "=",
        ",",
        ".",
        "?",
        ":",
        "-",
        "!",
        "/*",
        "//",
        "1e308",
        "0",
        "null",
        "\n",
        "　",
        "é",
        "👨‍👩‍👧",
        "\0",
        "state ",
        "data ",
        "live ",
        "<Each of={",
        "bind={",
    ];
    for path in texts("good") {
        let source: Vec<char> = read(&path).chars().collect();
        for _ in 0..60 {
            let mut broken = source.clone();
            for _ in 0..=next(3) {
                let at = next(broken.len());
                let until = (at + next(12)).min(broken.len());
                match next(3) {
                    0 => drop(broken.drain(at..until)),
                    1 => drop(broken.splice(at..at, PUT[next(PUT.len())].chars())),
                    _ => {
                        let copy = broken[at..until].to_vec();
                        let to = next(broken.len());
                        drop(broken.splice(to..to, copy));
                    }
                }
            }
            let broken: String = broken.into_iter().collect();
            let checked = check(&broken);
            checked.report();
            if let Some(program) = checked.program {
                let tree = program.run(&mut program.start(), &Now::default()).unwrap();
                assert_flat(&tree, &broken);
                describe(&tree);
            }
        }
    }
}
