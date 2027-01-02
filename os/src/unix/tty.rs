// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::io::IsTerminal;

/// Whether this program runs in a terminal: its input and its output.
pub fn is_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// The size of this terminal: columns and rows.
pub fn size() -> Option<(u16, u16)> {
    let mut ws = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: TIOCGWINSZ writes a winsize into `ws`.
    let read = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0;
    (read && ws.ws_col > 0).then_some((ws.ws_col, ws.ws_row))
}

/// This terminal in raw mode until dropped.
pub struct Raw(libc::termios);

impl Raw {
    pub fn on() -> Option<Raw> {
        // SAFETY: a termios of zeros is a valid one.
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: tcgetattr fills `t` for standard input.
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut t) } != 0 {
            return None;
        }
        let saved = t;
        // SAFETY: cfmakeraw only changes the struct; tcsetattr applies it to standard input.
        unsafe {
            libc::cfmakeraw(&mut t);
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &t);
        }
        Some(Raw(saved))
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        // SAFETY: the settings read before.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0) };
    }
}

/// Tells when this terminal's size changed.
#[cfg(feature = "tokio")]
pub struct Resized(tokio::signal::unix::Signal);

#[cfg(feature = "tokio")]
impl Resized {
    pub fn new() -> std::io::Result<Resized> {
        use tokio::signal::unix::{SignalKind, signal};
        signal(SignalKind::window_change()).map(Resized)
    }

    pub async fn changed(&mut self) {
        self.0.recv().await;
    }
}
