// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Glue over alacritty_terminal: the screen is fed bytes and read cell by cell. What is read from it (the dump, the
//! redraw, the keys) is written in Blood (src/terminal_host/screen.blood).

use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::{self, Term};
use alacritty_terminal::vte::ansi::{Color, Processor, Timeout};

use crate::{bytes, set_result};

struct Answers(Sender<String>);

impl EventListener for Answers {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(text) = event {
            _ = self.0.send(text);
        }
    }
}

/// A synchronized update (DECSET 2026) is shown at once: nothing waits for its end to be read.
#[derive(Default)]
struct Unsynced;

impl Timeout for Unsynced {
    fn set_timeout(&mut self, _: Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool {
        false
    }
}

struct Size(usize, usize);

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.1
    }
    fn screen_lines(&self) -> usize {
        self.1
    }
    fn columns(&self) -> usize {
        self.0
    }
}

pub struct Screen {
    term: Term<Answers>,
    parser: Processor<Unsynced>,
    answers: Receiver<String>,
}

/// A terminal of `cols` by `rows` with `scrollback` lines above the screen.
#[unsafe(no_mangle)]
pub extern "C" fn gn_term_new(cols: u64, rows: u64, scrollback: u64) -> u64 {
    let config = term::Config {
        scrolling_history: scrollback as usize,
        kitty_keyboard: false,
        osc52: term::Osc52::Disabled,
        ..Default::default()
    };
    let (tx, rx) = mpsc::channel();
    let term = Term::new(config, &Size(cols as usize, rows as usize), Answers(tx));
    Box::into_raw(Box::new(Screen {
        term,
        parser: Processor::new(),
        answers: rx,
    })) as u64
}

/// # Safety
/// `h` is a live handle of gn_term_new and not used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_term_free(h: u64) {
    if h != 0 {
        drop(unsafe { Box::from_raw(h as *mut Screen) });
    }
}

/// # Safety
/// `h` is live; `p` readable for `n`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_term_feed(h: u64, p: *const u8, n: usize) {
    let s = unsafe { &mut *(h as *mut Screen) };
    s.parser.advance(&mut s.term, unsafe { bytes(p, n) });
}

/// # Safety
/// `h` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_term_resize(h: u64, cols: u64, rows: u64) {
    let s = unsafe { &mut *(h as *mut Screen) };
    s.term.resize(Size(cols as usize, rows as usize));
}

/// Six little-endian u64: the mode bits, columns, screen lines, lines above the screen, the cursor's line and column.
///
/// # Safety
/// `h` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_term_info(h: u64) -> u64 {
    let s = unsafe { &*(h as *const Screen) };
    let g = s.term.grid();
    let mut out = Vec::with_capacity(48);
    for v in [
        u64::from(s.term.mode().bits()),
        g.columns() as u64,
        g.screen_lines() as u64,
        g.history_size() as u64,
        g.cursor.point.line.0 as u64,
        g.cursor.point.column.0 as u64,
    ] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    set_result(out)
}

fn color(c: Color) -> u32 {
    match c {
        Color::Named(n) => n as u32,
        Color::Indexed(i) => (1 << 24) | u32::from(i),
        Color::Spec(c) => (2 << 24) | (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b),
    }
}

/// The cells of line `y` (negative: above the screen), each: char u32, flags u16, fg u32, bg u32, the number of zero
/// width characters u8 and those (u32 each). All little-endian.
///
/// # Safety
/// `h` is live; `y` is within the grid.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_term_row(h: u64, y: i64) -> u64 {
    let s = unsafe { &*(h as *const Screen) };
    let g = s.term.grid();
    let y = y as i32;
    if y < -(g.history_size() as i32) || y >= g.screen_lines() as i32 {
        return set_result(Vec::new());
    }
    let row = &g[Line(y)];
    let mut out = Vec::with_capacity(g.columns() * 15);
    for x in 0..g.columns() {
        let cell = &row[Column(x)];
        out.extend_from_slice(&u32::from(cell.c).to_le_bytes());
        out.extend_from_slice(&cell.flags.bits().to_le_bytes());
        out.extend_from_slice(&color(cell.fg).to_le_bytes());
        out.extend_from_slice(&color(cell.bg).to_le_bytes());
        let zw = cell.zerowidth().unwrap_or_default();
        out.push(zw.len().min(255) as u8);
        for c in zw.iter().take(255) {
            out.extend_from_slice(&u32::from(*c).to_le_bytes());
        }
    }
    set_result(out)
}

/// What the terminal answered the program since the last call, each preceded by its length (u32); 0 when nothing.
///
/// # Safety
/// `h` is live.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gn_term_answers(h: u64) -> u64 {
    let s = unsafe { &*(h as *const Screen) };
    let mut out = Vec::new();
    for a in s.answers.try_iter() {
        out.extend_from_slice(&(a.len() as u32).to_le_bytes());
        out.extend_from_slice(a.as_bytes());
    }
    set_result(out)
}
