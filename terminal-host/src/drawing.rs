// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How the program's output is drawn into the host's screen.
//
// The programs write what they like, so nothing they write may keep growing here (4rtofl/Gasho.Epic#1343): a cell takes
// only so many characters of width 0, the title and hyperlinks (neither is read by the host, nor drawn again for
// `attach`) are not kept, and a control sequence that does not end is given up.
use std::time::Duration;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::index::Column;
use alacritty_terminal::term::Term;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::vte::ansi::{
    Attr, CharsetIndex, ClearMode, CursorShape, CursorStyle, Handler, Hyperlink, KeyboardModes,
    KeyboardModesApplyBehavior, LineClearMode, Mode, ModifyOtherKeys, PrivateMode, Processor, Rgb, ScpCharPath,
    ScpUpdateMode, StandardCharset, TabulationClearMode, Timeout, cursor_icon::CursorIcon,
};
use unicode_width::UnicodeWidthChar;

/// The most characters of width 0 (combining marks, …) one cell keeps.
pub const MAX_ZEROWIDTH: usize = 16;
/// The most bytes that may be read without anything for the terminal to do. Only a control sequence that does not end
/// (or hardly any does) is so long; the parser keeps all of one.
const MAX_UNHANDLED: usize = 1024 * 1024;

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
    /// The bytes read since the terminal last had something to do.
    unhandled: usize,
}

impl Drawing {
    pub fn draw<T: EventListener>(&mut self, term: &mut Term<T>, bytes: &[u8]) {
        let mut limited = Limited { term, called: false };
        self.parser.advance(&mut limited, bytes);
        if limited.called {
            self.unhandled = 0;
            return;
        }
        self.unhandled += bytes.len();
        if self.unhandled >= MAX_UNHANDLED {
            // What the old one kept goes with it.
            *self = Drawing::default();
        }
    }
}

/// `term`, as the parser draws into it, but for what would keep growing.
struct Limited<'a, T> {
    term: &'a mut Term<T>,
    /// Whether the parser called for anything.
    called: bool,
}

impl<T> Limited<'_, T> {
    /// Whether the cell that a character of width 0 would go to has all it takes: the one before the cursor, or the
    /// cursor's own while it waits to wrap (as `Term::input` finds it).
    fn cell_is_full(&self) -> bool {
        let grid = self.term.grid();
        let line = grid.cursor.point.line;
        let mut column = grid.cursor.point.column;
        if !grid.cursor.input_needs_wrap {
            column = Column(column.0.saturating_sub(1));
        }
        if grid[line][column].flags.contains(Flags::WIDE_CHAR_SPACER) {
            column = Column(column.0.saturating_sub(1));
        }
        grid[line][column].zerowidth().is_some_and(|z| z.len() >= MAX_ZEROWIDTH)
    }
}

/// Each function of `Handler` passed on to the terminal. Every one of `Handler` does nothing unless it is written here,
/// so one left out is a feature gone without a word: a test compares them with the trait's.
macro_rules! forward {
    ($(fn $name:ident($($arg:ident: $type:ty),*);)*) => {$(
        fn $name(&mut self, $($arg: $type),*) {
            self.called = true;
            Handler::$name(&mut *self.term, $($arg),*);
        }
    )*};
}

impl<T: EventListener> Handler for Limited<'_, T> {
    forward! {
        fn set_cursor_style(style: Option<CursorStyle>);
        fn set_cursor_shape(shape: CursorShape);
        fn goto(line: i32, col: usize);
        fn goto_line(line: i32);
        fn goto_col(col: usize);
        fn insert_blank(count: usize);
        fn move_up(rows: usize);
        fn move_down(rows: usize);
        fn identify_terminal(intermediate: Option<char>);
        fn device_status(arg: usize);
        fn move_forward(cols: usize);
        fn move_backward(cols: usize);
        fn move_down_and_cr(rows: usize);
        fn move_up_and_cr(rows: usize);
        fn put_tab(count: u16);
        fn backspace();
        fn carriage_return();
        fn linefeed();
        fn bell();
        fn substitute();
        fn newline();
        fn set_horizontal_tabstop();
        fn scroll_up(rows: usize);
        fn scroll_down(rows: usize);
        fn insert_blank_lines(count: usize);
        fn delete_lines(count: usize);
        fn erase_chars(count: usize);
        fn delete_chars(count: usize);
        fn move_backward_tabs(count: u16);
        fn move_forward_tabs(count: u16);
        fn save_cursor_position();
        fn restore_cursor_position();
        fn clear_line(mode: LineClearMode);
        fn clear_screen(mode: ClearMode);
        fn clear_tabs(mode: TabulationClearMode);
        fn set_tabs(interval: u16);
        fn reset_state();
        fn reverse_index();
        fn terminal_attribute(attr: Attr);
        fn set_mode(mode: Mode);
        fn unset_mode(mode: Mode);
        fn report_mode(mode: Mode);
        fn set_private_mode(mode: PrivateMode);
        fn unset_private_mode(mode: PrivateMode);
        fn report_private_mode(mode: PrivateMode);
        fn set_scrolling_region(top: usize, bottom: Option<usize>);
        fn set_keypad_application_mode();
        fn unset_keypad_application_mode();
        fn set_active_charset(index: CharsetIndex);
        fn configure_charset(index: CharsetIndex, charset: StandardCharset);
        fn set_color(index: usize, color: Rgb);
        fn dynamic_color_sequence(prefix: String, index: usize, terminator: &str);
        fn reset_color(index: usize);
        fn clipboard_store(clipboard: u8, base64: &[u8]);
        fn clipboard_load(clipboard: u8, terminator: &str);
        fn decaln();
        fn text_area_size_pixels();
        fn text_area_size_chars();
        fn set_mouse_cursor_icon(icon: CursorIcon);
        fn report_keyboard_mode();
        fn push_keyboard_mode(mode: KeyboardModes);
        fn pop_keyboard_modes(to_pop: u16);
        fn set_keyboard_mode(mode: KeyboardModes, behavior: KeyboardModesApplyBehavior);
        fn set_modify_other_keys(mode: ModifyOtherKeys);
        fn report_modify_other_keys();
        fn set_scp(char_path: ScpCharPath, update_mode: ScpUpdateMode);
    }

    fn input(&mut self, c: char) {
        self.called = true;
        if c.width() == Some(0) && self.cell_is_full() {
            return;
        }
        Handler::input(&mut *self.term, c);
    }

    // The host reads no title and no hyperlink.
    fn set_title(&mut self, _: Option<String>) {
        self.called = true;
    }

    fn push_title(&mut self) {
        self.called = true;
    }

    fn pop_title(&mut self) {
        self.called = true;
    }

    fn set_hyperlink(&mut self, _: Option<Hyperlink>) {
        self.called = true;
    }
}

#[cfg(test)]
mod tests;
