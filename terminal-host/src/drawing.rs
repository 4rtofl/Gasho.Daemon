// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How the program's output is drawn into the host's screen.
use std::time::Duration;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::{Processor, Timeout};

/// The most characters of width 0 (combining marks, …) one cell keeps.
pub const MAX_ZEROWIDTH: usize = 16;

/// A synchronized update (DECSET 2026) is shown at once, as xterm.js shows it: nothing waits for its end to be read.
#[derive(Default)]
struct Unsynced;

impl Timeout for Unsynced {
    fn set_timeout(&mut self, _: Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool {
        false
    }
}

#[derive(Default)]
pub struct Drawing {
    parser: Processor<Unsynced>,
}

impl Drawing {
    pub fn draw<T: EventListener>(&mut self, term: &mut Term<T>, bytes: &[u8]) {
        self.parser.advance(term, bytes);
    }
}

#[cfg(test)]
mod tests;
