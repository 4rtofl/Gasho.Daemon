// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! C ABI over the crates that the Rust gasho-daemon uses. No logic of Gasho's here.
//! What is handed out as bytes is freed with `gs_free`.

use std::os::raw::c_void;

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{self, Term};
use alacritty_terminal::vte::ansi::Processor;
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

/// Not thread-safe: its owner locks around it.
pub struct GsTerm {
    term: Term<Answers>,
    parser: Processor,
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

/// The visible lines, joined by "\n", without their trailing spaces (the host's own readings are to be added by the
/// terminal-host work, which needs cells' flags).
///
/// # Safety
/// `t` came from gs_term_new; `out_len` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gs_term_text(t: *const GsTerm, out_len: *mut usize) -> *mut u8 {
    // SAFETY: the caller's.
    let term = &unsafe { &*t }.term;
    let grid = term.grid();
    let mut out = String::new();
    for line in 0..grid.screen_lines() {
        let row = &grid[Line(line as i32)];
        let start = out.len();
        for column in 0..grid.columns() {
            let cell = &row[Column(column)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            out.push(cell.c);
            if let Some(z) = cell.zerowidth() {
                out.extend(z);
            }
        }
        out.truncate(start + out[start..].trim_end_matches(' ').len());
        out.push('\n');
    }
    out.pop();
    // SAFETY: the caller's.
    unsafe { give(out.into_bytes(), &mut *out_len) }
}

