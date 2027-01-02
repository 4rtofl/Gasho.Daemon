// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A view: one app's panel on a session's browser, by the ID the Gasho server gave it. It shows one tab, and is sent the
// newest picture of it while fewer than UNACKED of those before are on their way. What changed meanwhile is not kept:
// the picture of that moment goes when one is acknowledged, so the last one always arrives.
use std::collections::{HashMap, VecDeque};

use gasho_protocol::BrowserMark;

/// The most pictures that are on their way.
pub const UNACKED: usize = 3;

/// The viewport a view asks for, and how fine its picture is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Size {
    pub width: i64,
    pub height: i64,
    pub scale: f64,
}

impl Size {
    pub fn new(width: i64, height: i64, scale: f64) -> Size {
        Size {
            width: width.clamp(100, 4096),
            height: height.clamp(100, 4096),
            // Not a number: 1.
            scale: if scale >= 1.0 { scale.min(4.0) } else { 1.0 },
        }
    }
}

/// A picture of a tab, as Chromium gave it: a JPEG in base64.
pub struct Frame {
    /// A number of its own among all of the browser's pictures, later ones larger.
    pub n: u64,
    pub data: String,
    pub width: i64,
    pub height: i64,
    pub css_width: f64,
    pub css_height: f64,
    pub scroll: (f64, f64),
}

impl Frame {
    /// Whether it shows the same as `other`, of the same place.
    pub fn is_as(&self, other: &Frame) -> bool {
        let place = |f: &Frame| (f.width, f.height, f.css_width, f.css_height, f.scroll);
        place(self) == place(other) && self.data == other.data
    }
}

pub struct View {
    pub tab: Option<String>,
    pub shown: bool,
    pub size: Size,
    /// The tab that the last browser.state named: a picture of another would be dropped by the app.
    pub told_tab: Option<String>,
    /// The marks of each tab.
    pub marks: HashMap<String, Vec<BrowserMark>>,
    /// The marks of a picture are being measured: the next waits.
    pub measuring: bool,
    seq: i64,
    unacked: VecDeque<i64>,
    sent: u64,
    again: bool,
}

impl View {
    pub fn new(size: Size) -> View {
        View {
            tab: None,
            shown: true,
            size,
            told_tab: None,
            marks: HashMap::new(),
            measuring: false,
            seq: 0,
            unacked: VecDeque::new(),
            sent: 0,
            again: true,
        }
    }

    /// The tab's picture is sent though it did not change.
    pub fn again(&mut self) {
        self.again = true;
    }

    /// Whether the picture `n` is to be sent now.
    pub fn wants(&self, n: u64) -> bool {
        self.shown && !self.measuring && self.unacked.len() < UNACKED && (self.again || self.sent != n)
    }

    /// The picture `n` is about to be sent.
    pub fn takes(&mut self, n: u64) {
        self.sent = n;
        self.again = false;
    }

    /// The number the picture goes with.
    pub fn next(&mut self) -> i64 {
        self.seq += 1;
        self.unacked.push_back(self.seq);
        self.seq
    }

    /// Every picture up to `seq` has arrived.
    pub fn acked(&mut self, seq: i64) {
        self.unacked.retain(|s| *s > seq);
    }
}

/// The size of a JPEG in pixels, from the head of its base64.
pub fn jpeg_size(data: &str) -> Option<(i64, i64)> {
    use base64::Engine;
    let head = data.get(..data.len().min(16 * 1024) / 4 * 4)?;
    let b = base64::engine::general_purpose::STANDARD.decode(head).ok()?;
    let u16_at = |at: usize| Some(i64::from(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?])));
    let mut at = 2;
    loop {
        if *b.get(at)? != 0xff {
            return None;
        }
        // The start of a frame, in any of its codings (C4, C8 and CC are other segments).
        if matches!(b.get(at + 1)?, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            return Some((u16_at(at + 7)?, u16_at(at + 5)?));
        }
        at += 2 + usize::try_from(u16_at(at + 2)?).ok()?;
    }
}

#[cfg(test)]
mod tests;
