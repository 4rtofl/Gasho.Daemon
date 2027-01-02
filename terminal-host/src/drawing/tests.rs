// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use alacritty_terminal::event::Event;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term;
use alacritty_terminal::vte::ansi::Handler;
use serde_json::json;

use super::*;
use crate::screen::{dump_screen, serialize};
use crate::{ATTACH_SCROLLBACK, Size};

const COLS: usize = 80;
const ROWS: usize = 24;

/// What the terminal tells.
#[derive(Clone, Default)]
struct Told(Arc<Mutex<Vec<String>>>);

impl EventListener for Told {
    fn send_event(&self, event: Event) {
        self.0.lock().unwrap().push(format!("{event:?}"));
    }
}

impl Told {
    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

fn terminal() -> (Term<Told>, Told) {
    let told = Told::default();
    let size = Size { cols: COLS, rows: ROWS };
    (Term::new(term::Config::default(), &size, told.clone()), told)
}

/// As read_program draws it: one read at a time.
fn feed(drawing: &mut Drawing, term: &mut Term<Told>, bytes: &[u8]) {
    for read in bytes.chunks(64 * 1024) {
        drawing.draw(term, read);
    }
}

/// What the screen shows, without the blanks at the ends.
fn shown(term: &Term<Told>) -> String {
    let lines: Vec<String> = dump_screen(term).lines().map(|l| l.trim_end().to_string()).collect();
    lines.join("\n").trim().to_string()
}

fn zerowidth_at(term: &Term<Told>, column: usize) -> usize {
    term.grid()[Line(0)][Column(column)]
        .zerowidth()
        .map_or(0, <[char]>::len)
}

/// The same bytes, drawn through `Drawing` and into a `Term` as it is, look the same and are answered the same.
fn drawn_as_before(text: &str) {
    let (mut wrapped, told) = terminal();
    feed(&mut Drawing::default(), &mut wrapped, text.as_bytes());
    let (mut plain, said) = terminal();
    let mut parser: Processor<Unsynced> = Processor::new();
    parser.advance(&mut plain, text.as_bytes());
    assert_eq!(dump_screen(&wrapped), dump_screen(&plain));
    assert_eq!(
        serialize(&wrapped, ATTACH_SCROLLBACK),
        serialize(&plain, ATTACH_SCROLLBACK)
    );
    assert_eq!(told.all(), said.all());
}

#[test]
fn a_cell_keeps_characters_of_width_0_up_to_the_limit() {
    let marks = "\u{301}".repeat(10_000);
    // After a narrow character, after a wide one (the cursor is past its spacer), and in the last column, where the
    // cursor waits to wrap.
    let last = "x".repeat(COLS - 1) + "a";
    for (before, column) in [("a", 0), ("漢", 0), (last.as_str(), COLS - 1)] {
        let (mut term, _) = terminal();
        let mut drawing = Drawing::default();
        feed(&mut drawing, &mut term, format!("{before}{marks}").as_bytes());
        assert_eq!(zerowidth_at(&term, column), MAX_ZEROWIDTH, "{before}");
        feed(&mut drawing, &mut term, b"\r\nnext");
        assert!(shown(&term).ends_with("next"));
    }
}

#[test]
fn the_screen_for_attach_is_no_larger_than_its_cells_allow() {
    let (mut term, _) = terminal();
    let cell = format!("a{}", "\u{301}".repeat(100));
    feed(&mut Drawing::default(), &mut term, cell.repeat(COLS * ROWS).as_bytes());
    let line = crate::line(&json!({ "out": serialize(&term, ATTACH_SCROLLBACK) }));
    assert!(
        line.len() < COLS * ROWS * (1 + MAX_ZEROWIDTH * 4),
        "{} bytes",
        line.len()
    );
}

#[test]
fn accents_and_joined_emoji_are_drawn_as_before() {
    let most = format!("z{}", "\u{301}".repeat(16));
    drawn_as_before(&format!(
        "か\u{3099}ハ\u{309a} e\u{301}\r\n👨\u{200d}👩\u{200d}👧\u{200d}👦\r\n\
         🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f} 1\u{fe0f}\u{20e3}\r\n{most}"
    ));
}

#[test]
fn titles_are_not_taken_from_the_program() {
    let (mut term, told) = terminal();
    let long = "t".repeat(100_000);
    let titles = format!(
        "\x1b]0;{long}\x07\x1b]2;x\x1b\\{}{}\x1bcok",
        "\x1b[22t".repeat(1000),
        "\x1b[23t".repeat(1000)
    );
    feed(&mut Drawing::default(), &mut term, titles.as_bytes());
    // `reset` (ESC c) tells of the title it resets, whatever was set.
    let set: Vec<String> = told.all().into_iter().filter(|e| e.starts_with("Title")).collect();
    assert!(set.is_empty(), "{} titles were set", set.len());
    assert_eq!(shown(&term), "ok");
}

#[test]
fn output_after_a_control_sequence_that_never_ends_is_drawn() {
    // A title, the clipboard, and a string for the device: none of them ended.
    for start in ["\x1b]0;", "\x1b]52;c;", "\x1bP"] {
        let (mut term, _) = terminal();
        let mut drawing = Drawing::default();
        let endless = format!("{start}{}", "a".repeat(3 * 1024 * 1024));
        feed(&mut drawing, &mut term, endless.as_bytes());
        feed(&mut drawing, &mut term, b"\r\nafter the flood");
        assert!(shown(&term).ends_with("\nafter the flood"), "{start:?}");
    }
}

#[test]
fn a_long_sequence_that_ends_and_much_output_are_drawn_as_before() {
    let (mut term, _) = terminal();
    let mut drawing = Drawing::default();
    let long = format!("\x1b]0;{}\x07", "a".repeat(900 * 1024));
    feed(&mut drawing, &mut term, long.as_bytes());
    feed(&mut drawing, &mut term, long.as_bytes());
    feed(&mut drawing, &mut term, b"done");
    assert_eq!(shown(&term), "done");

    feed(&mut drawing, &mut term, "plain\r\n".repeat(300_000).as_bytes());
    // A sequence cut between two reads.
    feed(&mut drawing, &mut term, b"\x1b[");
    feed(&mut drawing, &mut term, b"2J\x1b[Hsplit");
    assert_eq!(shown(&term), "split");
}

#[test]
fn what_the_terminal_takes_is_drawn_and_answered_as_before() {
    drawn_as_before(concat!(
        "one\r\ntwo\tthree\x08\x08X\r\n",
        "\x1b[5;10Hat\x1b[2Aup\x1b[3Bdown\x1b[4Cright\x1b[6Dleft\x1b[Enext\x1b[Fprev\x1b[7Gcol\x1b[9dline",
        "\x1b[1;1H\x1b[2@\x1b[P\x1b[2X\x1b[L\x1b[M\x1b[S\x1b[T\x1b[2b",
        "\x1b[1;38;5;100;48;2;1;2;3mcolor\x1b[0m\x1b[10;20r\x1b[?6h\x1b[Horigin\x1b[?6l\x1b[r",
        "\x1b[15;1H\x1b7saved\x1b8\x1bD\x1bE\x1bM\x1b[s\x1b[u",
        "\x1b(0qqq\x1b(B\x1b)0\x0eqqq\x0f\x1bH\x1b[I\x1b[Z\x1b[3g\x1b[?5W",
        "\x1b[4h\x1b[20h\x1b[?1h\x1b=\x1b[?1000h\x1b[?1006h\x1b[?2004h\x1b[5 q",
        "\x1b[c\x1b[>c\x1b[5n\x1b[6n\x1b[18t\x1b[4$p\x1b[?2004$p\x07",
        "\x1b[18;1Habc\x1b[1K\x1b[19;1Hdef\x1b[K\x1b[1J",
    ));
    drawn_as_before("main\x1b[?1049halternate\x1a\x1b[?25l");
    drawn_as_before("gone\x1bcafter\x1b#8\x1b[2;2H\x1b[J\x1b[3J");
}

/// ansi.rs of the version of vte that Cargo.lock names, where cargo keeps it.
fn vte_source() -> String {
    let mut lock = include_str!("../../../Cargo.lock").lines();
    lock.find(|l| *l == "name = \"vte\"").expect("vte in Cargo.lock");
    let version = lock.next().and_then(|l| l.split('"').nth(1)).expect("its version");
    let cargo = std::env::var_os("CARGO_HOME").map(PathBuf::from).unwrap_or_else(|| {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
        PathBuf::from(home.expect("a home folder")).join(".cargo")
    });
    std::fs::read_dir(cargo.join("registry/src"))
        .expect("cargo's sources")
        .filter_map(|e| std::fs::read_to_string(e.ok()?.path().join(format!("vte-{version}/src/ansi.rs"))).ok())
        .next()
        .expect("the source of vte")
}

/// The names of the functions among `lines`, up to the one that is `end`.
fn functions<'a>(lines: &mut impl Iterator<Item = &'a str>, end: &str) -> Vec<&'a str> {
    lines
        .take_while(|l| *l != end)
        .filter_map(|l| l.trim_start().strip_prefix("fn ")?.split('(').next())
        .collect()
}

#[test]
fn every_function_of_handler_is_passed_on_or_dropped_by_choice() {
    // So that `Handler` above is the trait the source is read for.
    fn _takes<H: Handler>() {}
    let source = vte_source();
    let mut lines = source.lines();
    lines.find(|l| *l == "pub trait Handler {").expect("the trait");
    let all = functions(&mut lines, "}");

    let mut lines = include_str!("../drawing.rs").lines();
    lines
        .find(|l| l.starts_with("impl") && l.contains(" Handler for "))
        .expect("the wrapper");
    let body: Vec<&str> = lines.take_while(|l| *l != "}").collect();
    let from = body.iter().position(|l| l.trim() == "forward! {").expect("forward!");
    let to = from + body[from..].iter().position(|l| *l == "    }").expect("its end");
    let passed = functions(&mut body[from + 1..to].iter().copied(), "    }");
    let own: BTreeSet<&str> = functions(&mut body[..from].iter().copied(), "}")
        .into_iter()
        .chain(functions(&mut body[to + 1..].iter().copied(), "}"))
        .collect();

    // `input` is passed on but for what is over the limit; the others are dropped.
    let chosen = ["input", "pop_title", "push_title", "set_hyperlink", "set_title"];
    assert_eq!(own, BTreeSet::from(chosen));
    let wrapped: Vec<&str> = passed.iter().copied().chain(own).collect();
    let unique: BTreeSet<&str> = wrapped.iter().copied().collect();
    assert_eq!(wrapped.len(), unique.len(), "one is there twice");
    assert_eq!(unique, all.into_iter().collect::<BTreeSet<_>>());
}
