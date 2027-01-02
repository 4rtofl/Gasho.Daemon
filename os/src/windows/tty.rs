// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::io::IsTerminal;

use windows_sys::Win32::System::Console::{
    CONSOLE_SCREEN_BUFFER_INFO, DISABLE_NEWLINE_AUTO_RETURN, ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_INPUT,
    ENABLE_VIRTUAL_TERMINAL_PROCESSING, GetConsoleMode, GetConsoleOutputCP, GetConsoleScreenBufferInfo, GetStdHandle,
    STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, SetConsoleMode, SetConsoleOutputCP,
};

/// Whether this program runs in a terminal: its input and its output.
pub fn is_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// The size of this terminal: columns and rows.
pub fn size() -> Option<(u16, u16)> {
    // SAFETY: a struct of numbers, filled for a console and left alone otherwise.
    let (read, i) = unsafe {
        let mut i: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        (GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE), &mut i), i)
    };
    let side = |from: i16, to: i16| u16::try_from(i32::from(to) - i32::from(from) + 1).ok();
    let w = &i.srWindow;
    let (cols, rows) = (side(w.Left, w.Right)?, side(w.Top, w.Bottom)?);
    (read != 0 && cols > 0).then_some((cols, rows))
}

const UTF_8: u32 = 65001;

/// This terminal in raw mode until dropped: keys come as a terminal of the other systems sends them, and what is
/// written may move the cursor.
pub struct Raw {
    input: u32,
    output: Option<u32>,
    code_page: u32,
}

impl Raw {
    pub fn on() -> Option<Raw> {
        let (mut input, mut output) = (0, 0);
        // SAFETY: calls about this process's console alone; one that has none fails.
        unsafe {
            let i = GetStdHandle(STD_INPUT_HANDLE);
            if GetConsoleMode(i, &mut input) == 0 || SetConsoleMode(i, ENABLE_VIRTUAL_TERMINAL_INPUT) == 0 {
                return None;
            }
            let o = GetStdHandle(STD_OUTPUT_HANDLE);
            let is_console = GetConsoleMode(o, &mut output) != 0;
            if is_console {
                SetConsoleMode(
                    o,
                    output | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN,
                );
            }
            let code_page = GetConsoleOutputCP();
            SetConsoleOutputCP(UTF_8);
            Some(Raw {
                input,
                output: is_console.then_some(output),
                code_page,
            })
        }
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        // SAFETY: the settings read before.
        unsafe {
            SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), self.input);
            if let Some(mode) = self.output {
                SetConsoleMode(GetStdHandle(STD_OUTPUT_HANDLE), mode);
            }
            SetConsoleOutputCP(self.code_page);
        }
    }
}

/// Tells when this terminal's size changed: Windows says it only among the keys, so it is looked at.
#[cfg(feature = "tokio")]
pub struct Resized {
    last: Option<(u16, u16)>,
    look: tokio::time::Interval,
}

#[cfg(feature = "tokio")]
impl Resized {
    pub fn new() -> std::io::Result<Resized> {
        Ok(Resized {
            last: size(),
            look: tokio::time::interval(std::time::Duration::from_millis(250)),
        })
    }

    pub async fn changed(&mut self) {
        loop {
            self.look.tick().await;
            let now = size();
            if now != self.last {
                self.last = now;
                return;
            }
        }
    }
}
