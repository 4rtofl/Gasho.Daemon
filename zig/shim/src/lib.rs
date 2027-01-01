// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! C ABI over the crates that the Rust gasho-daemon uses. No logic of Gasho's here.
//! What is handed out as bytes is freed with `gs_free`.

// The C functions of the WebAssembly glue (wasm-shim/include/gasho_wasm.h) are part of this library.
extern crate gasho_wasm_shim;
mod url_shim;

use std::os::raw::c_void;
use std::time::Duration;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{self, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Timeout};
use unicode_normalization::UnicodeNormalization;

/// # Safety
/// `ptr` is null or points to `len` bytes.
unsafe fn bytes<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() {
        &[]
    } else {
        // SAFETY: the caller's.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
}

fn give(v: Vec<u8>, out_len: &mut usize) -> *mut u8 {
    let mut b = v.into_boxed_slice();
    *out_len = b.len();
    let p = b.as_mut_ptr();
    std::mem::forget(b);
    p
}

/// # Safety
/// `ptr` and `len` are what a function of this library gave.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_free(ptr: *mut u8, len: usize) {
    if !ptr.is_null() {
        // SAFETY: the caller's.
        drop(unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(ptr, len)) });
    }
}

// ---- regular expressions (crate regex) -------------------------------------------------------------------------

pub struct GsRegex(regex::Regex);

/// Null when the pattern is no regular expression; the reason is then in `err` (gs_free).
///
/// # Safety
/// `ptr`/`len` are a string; `err`/`err_len` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_regex_new(
    ptr: *const u8,
    len: usize,
    err: *mut *mut u8,
    err_len: *mut usize,
) -> *mut GsRegex {
    // SAFETY: the caller's.
    let pattern = String::from_utf8_lossy(unsafe { bytes(ptr, len) });
    match regex::Regex::new(&pattern) {
        Ok(r) => Box::into_raw(Box::new(GsRegex(r))),
        Err(e) => {
            // SAFETY: the caller's.
            unsafe { *err = give(e.to_string().into_bytes(), &mut *err_len) };
            std::ptr::null_mut()
        }
    }
}

/// # Safety
/// `re` came from gs_regex_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_regex_free(re: *mut GsRegex) {
    if !re.is_null() {
        // SAFETY: the caller's.
        drop(unsafe { Box::from_raw(re) });
    }
}

/// How many groups there are, the whole match included.
///
/// # Safety
/// `re` came from gs_regex_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_regex_groups(re: *const GsRegex) -> usize {
    // SAFETY: the caller's.
    unsafe { &*re }.0.captures_len()
}

/// The first match at or after `start` (a character boundary). `out` gets `2 * groups` offsets, -1 for a group that
/// did not take part. False when there is no match. `text` is valid UTF-8 (else no match).
///
/// # Safety
/// `re` came from gs_regex_new; `out` holds `out_len` values.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_regex_captures(
    re: *const GsRegex,
    ptr: *const u8,
    len: usize,
    start: usize,
    out: *mut isize,
    out_len: usize,
) -> bool {
    // SAFETY: the caller's.
    let (re, text) = unsafe { (&(*re).0, bytes(ptr, len)) };
    let Ok(text) = std::str::from_utf8(text) else {
        return false;
    };
    if start > text.len() || !text.is_char_boundary(start) {
        return false;
    }
    let Some(c) = re.captures_at(text, start) else {
        return false;
    };
    // SAFETY: the caller's.
    let out = unsafe { std::slice::from_raw_parts_mut(out, out_len) };
    for (i, pair) in out.chunks_exact_mut(2).enumerate() {
        match c.get(i) {
            Some(m) => pair.copy_from_slice(&[m.start() as isize, m.end() as isize]),
            None => pair.copy_from_slice(&[-1, -1]),
        }
    }
    true
}

// ---- encodings (crates chardetng and encoding_rs) ---------------------------------------------------------------

/// The Encoding Standard's name of what chardetng guesses, as files.rs asks it (ISO-2022-JP and UTF-8 denied,
/// TLD "jp"). The name is static; `out_len` gets its length.
///
/// # Safety
/// `ptr`/`len` are bytes; `out_len` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_encoding_guess(ptr: *const u8, len: usize, out_len: *mut usize) -> *const u8 {
    let mut detector = chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    // SAFETY: the caller's.
    detector.feed(unsafe { bytes(ptr, len) }, true);
    let name = detector.guess(Some(b"jp"), chardetng::Utf8Detection::Deny).name();
    // SAFETY: the caller's.
    unsafe { *out_len = name.len() };
    name.as_ptr()
}

/// The text of `ptr` in the encoding labelled `label`, without BOM handling, what is not in it as U+FFFD; `broken` says
/// whether something was. Null when the label names no encoding.
///
/// # Safety
/// The pointers are as their lengths say; `out_len` and `broken` are writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_encoding_decode(
    label: *const u8,
    label_len: usize,
    ptr: *const u8,
    len: usize,
    out_len: *mut usize,
    broken: *mut bool,
) -> *mut u8 {
    // SAFETY: the caller's.
    let Some(encoding) = encoding_rs::Encoding::for_label(unsafe { bytes(label, label_len) }) else {
        return std::ptr::null_mut();
    };
    // SAFETY: the caller's.
    let (text, had_errors) = encoding.decode_without_bom_handling(unsafe { bytes(ptr, len) });
    // SAFETY: the caller's.
    unsafe {
        *broken = had_errors;
        give(text.into_owned().into_bytes(), &mut *out_len)
    }
}

// ---- NFC (crate unicode-normalization) --------------------------------------------------------------------------

/// `ptr`, a string of UTF-8 (what is not is U+FFFD), in NFC.
///
/// # Safety
/// `ptr`/`len` are bytes; `out_len` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_nfc(ptr: *const u8, len: usize, out_len: *mut usize) -> *mut u8 {
    // SAFETY: the caller's.
    let text = String::from_utf8_lossy(unsafe { bytes(ptr, len) });
    let out: String = text.nfc().collect();
    // SAFETY: the caller's.
    unsafe { give(out.into_bytes(), &mut *out_len) }
}

// ---- zlib (crate flate2) -----------------------------------------------------------------------------------------

/// `ptr` as a zlib stream at flate2's default level, the same bytes as the Rust gasho-daemon's PNGs have.
///
/// # Safety
/// `ptr`/`len` are bytes; `out_len` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_zlib(ptr: *const u8, len: usize, out_len: *mut usize) -> *mut u8 {
    use std::io::Write;
    // SAFETY: the caller's.
    let raw = unsafe { bytes(ptr, len) };
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = z.write_all(raw);
    // SAFETY: the caller's.
    unsafe { give(z.finish().unwrap_or_default(), &mut *out_len) }
}

// ---- the terminal's screen (crate alacritty_terminal) ------------------------------------------------------------

/// Called with what the terminal answers the program (device status reports and the like).
pub type GsWrite = extern "C" fn(ctx: *mut c_void, ptr: *const u8, len: usize);

struct Answers {
    write: GsWrite,
    ctx: *mut c_void,
}

impl EventListener for Answers {
    fn send_event(&self, event: Event) {
        if let Event::PtyWrite(s) = event {
            (self.write)(self.ctx, s.as_ptr(), s.len());
        }
    }
}

struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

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

/// Not thread-safe: its owner locks around it.
pub struct GsTerm {
    term: Term<Answers>,
    parser: Processor<Unsynced>,
}

#[unsafe(no_mangle)]
pub extern "C" fn gs_term_new(
    cols: u16,
    rows: u16,
    scrollback: usize,
    write: GsWrite,
    ctx: *mut c_void,
) -> *mut GsTerm {
    let config = term::Config {
        scrolling_history: scrollback,
        kitty_keyboard: false,
        osc52: term::Osc52::Disabled,
        ..Default::default()
    };
    let size = Size {
        cols: cols.into(),
        rows: rows.into(),
    };
    Box::into_raw(Box::new(GsTerm {
        term: Term::new(config, &size, Answers { write, ctx }),
        parser: Processor::new(),
    }))
}

/// # Safety
/// `t` came from gs_term_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_term_free(t: *mut GsTerm) {
    if !t.is_null() {
        // SAFETY: the caller's.
        drop(unsafe { Box::from_raw(t) });
    }
}

/// # Safety
/// `t` came from gs_term_new; `ptr`/`len` are bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_term_process(t: *mut GsTerm, ptr: *const u8, len: usize) {
    // SAFETY: the caller's.
    let (t, data) = unsafe { (&mut *t, bytes(ptr, len)) };
    t.parser.advance(&mut t.term, data);
}

/// # Safety
/// `t` came from gs_term_new.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_term_resize(t: *mut GsTerm, cols: u16, rows: u16) {
    // SAFETY: the caller's.
    let t = unsafe { &mut *t };
    t.term.resize(Size {
        cols: cols.into(),
        rows: rows.into(),
    });
}

// What the screen is read from: the cells as they are. What is made of them is Zig's (terminal_host/screen.zig).

/// The flags of a cell are alacritty's bits, declared again in Zig: these keep the two the same.
const _: () = assert!(
    Flags::INVERSE.bits() == 1 << 0
        && Flags::BOLD.bits() == 1 << 1
        && Flags::ITALIC.bits() == 1 << 2
        && Flags::UNDERLINE.bits() == 1 << 3
        && Flags::WRAPLINE.bits() == 1 << 4
        && Flags::WIDE_CHAR_SPACER.bits() == 1 << 6
        && Flags::DIM.bits() == 1 << 7
        && Flags::HIDDEN.bits() == 1 << 8
        && Flags::STRIKEOUT.bits() == 1 << 9
        && Flags::LEADING_WIDE_CHAR_SPACER.bits() == 1 << 10
        && Flags::DOUBLE_UNDERLINE.bits() == 1 << 11
        && Flags::UNDERCURL.bits() == 1 << 12
        && Flags::DOTTED_UNDERLINE.bits() == 1 << 13
        && Flags::DASHED_UNDERLINE.bits() == 1 << 14
);
const _: () = assert!(
    NamedColor::White as usize == 7
        && NamedColor::BrightWhite as usize == 15
        && NamedColor::Foreground as usize == 256
        && NamedColor::Background as usize == 257
        && NamedColor::DimBlack as usize == 259
        && NamedColor::DimWhite as usize == 266
);

/// A color: the kind in the top byte (0 named, 1 indexed, 2 RGB), the value in the rest.
fn color(c: Color) -> u32 {
    match c {
        Color::Named(n) => n as u32,
        Color::Indexed(i) => 1 << 24 | u32::from(i),
        Color::Spec(rgb) => 2 << 24 | u32::from(rgb.r) << 16 | u32::from(rgb.g) << 8 | u32::from(rgb.b),
    }
}

#[repr(C)]
pub struct GsCell {
    c: u32,
    fg: u32,
    bg: u32,
    flags: u16,
    zerowidth: u16,
}

#[repr(C)]
pub struct GsInfo {
    cols: u32,
    rows: u32,
    history: u32,
    /// The modes, by the bits below.
    mode: u32,
    cursor_line: i32,
    cursor_column: u32,
}

/// # Safety
/// `t` came from gs_term_new; `out` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_term_info(t: *const GsTerm, out: *mut GsInfo) {
    // SAFETY: the caller's.
    let term = &unsafe { &*t }.term;
    let grid = term.grid();
    let mode = *term.mode();
    let bits = [
        TermMode::APP_CURSOR,
        TermMode::APP_KEYPAD,
        TermMode::INSERT,
        TermMode::ORIGIN,
        TermMode::MOUSE_REPORT_CLICK,
        TermMode::MOUSE_DRAG,
        TermMode::MOUSE_MOTION,
        TermMode::FOCUS_IN_OUT,
        TermMode::UTF8_MOUSE,
        TermMode::SGR_MOUSE,
        TermMode::BRACKETED_PASTE,
        TermMode::LINE_WRAP,
        TermMode::SHOW_CURSOR,
        TermMode::ALT_SCREEN,
    ];
    let mode = bits
        .iter()
        .enumerate()
        .filter(|(_, b)| mode.contains(**b))
        .fold(0u32, |m, (i, _)| m | 1 << i);
    let at = grid.cursor.point;
    // SAFETY: the caller's.
    unsafe {
        out.write(GsInfo {
            cols: grid.columns() as u32,
            rows: grid.screen_lines() as u32,
            history: grid.history_size() as u32,
            mode,
            cursor_line: at.line.0,
            cursor_column: at.column.0 as u32,
        })
    };
}

/// The cells of line `line` (0 is the first of the screen, those above it negative) into `out`, one for each column.
///
/// # Safety
/// `t` came from gs_term_new; `line` is one the terminal has; `out` holds `len` cells.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_term_line(t: *const GsTerm, line: i32, out: *mut GsCell, len: usize) {
    // SAFETY: the caller's.
    let grid = unsafe { &*t }.term.grid();
    let row = &grid[Line(line)];
    for column in 0..len.min(grid.columns()) {
        let cell = &row[Column(column)];
        // SAFETY: the caller's.
        unsafe {
            out.add(column).write(GsCell {
                c: cell.c as u32,
                fg: color(cell.fg),
                bg: color(cell.bg),
                // The bit that alacritty leaves free: the cell keeps more than its character and colors (zero-width
                // characters, an underline color or a link), as `zerowidth().is_some()` tells.
                flags: cell.flags.bits() | u16::from(cell.extra.is_some()) << 15,
                zerowidth: cell.zerowidth().map_or(0, |z| z.len().min(u16::MAX.into()) as u16),
            })
        };
    }
}

/// The zero-width characters of a cell into `out`, at most `len` of them.
///
/// # Safety
/// As gs_term_line, and `column` is one the terminal has.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_term_zerowidth(t: *const GsTerm, line: i32, column: usize, out: *mut u32, len: usize) {
    // SAFETY: the caller's.
    let grid = unsafe { &*t }.term.grid();
    let Some(z) = grid[Line(line)][Column(column)].zerowidth() else {
        return;
    };
    for (i, c) in z.iter().take(len).enumerate() {
        // SAFETY: the caller's.
        unsafe { out.add(i).write(*c as u32) };
    }
}

// ---- characters (std's Unicode tables, which Zig's standard library does not have) -------------------------------

/// The first character of `c`'s lower case.
#[unsafe(no_mangle)]
pub extern "C" fn gs_char_lower(c: u32) -> u32 {
    char::from_u32(c).map_or(c, |c| c.to_lowercase().next().unwrap_or(c) as u32)
}

/// Bit 0: alphabetic; bit 1: uppercase; bit 2: numeric.
#[unsafe(no_mangle)]
pub extern "C" fn gs_char_flags(c: u32) -> u8 {
    char::from_u32(c).map_or(0, |c| {
        u8::from(c.is_alphabetic()) | (u8::from(c.is_uppercase()) << 1) | (u8::from(c.is_numeric()) << 2)
    })
}
