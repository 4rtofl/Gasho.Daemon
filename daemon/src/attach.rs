// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon attach` (attach and listTerminals of terminal.ts): shows a session's terminal in this one and passes
// its keys on, until Ctrl+] or the end of the session. Meanwhile the session's terminal takes the size of this one;
// then it goes back to its own. Without a name, the terminals that answer are listed.
use std::io::{Read, Write};
use std::path::Path;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use crate::terminal::{HostHello, Terminals, terminals_dir};

/// What the terminal is reset to when `attach` leaves it: the modes Claude Code may have turned on, cursor shown.
const LEAVE: &str =
    "\x1b[0m\x1b[?25h\x1b[?2004l\x1b[?1004l\x1b[?1l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[>4m";
/// Ctrl+], which leaves `attach` (as in telnet).
const DETACH: u8 = 0x1d;

/// The terminals that answer, oldest first.
pub async fn list_terminals(state_dir: &Path) -> Vec<HostHello> {
    let t = Terminals::new(state_dir, Default::default(), Default::default(), false);
    let mut list: Vec<HostHello> = t.live().await.into_values().collect();
    list.sort_by(|a, b| a.started_at.total_cmp(&b.started_at));
    list
}

/// The size of this terminal: columns and rows.
fn window_size() -> (u16, u16) {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: TIOCGWINSZ writes a winsize into `ws`.
    if unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0 {
        (ws.ws_col, ws.ws_row)
    } else {
        (80, 24)
    }
}

/// This terminal in raw mode until dropped.
struct RawMode(libc::termios);

impl RawMode {
    fn on() -> Option<RawMode> {
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: tcgetattr fills `t` for standard input, a terminal (checked by the caller).
        if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut t) } != 0 {
            return None;
        }
        let saved = t;
        // SAFETY: cfmakeraw only changes the struct; tcsetattr applies it to standard input.
        unsafe {
            libc::cfmakeraw(&mut t);
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &t);
        }
        Some(RawMode(saved))
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        // SAFETY: the settings read before.
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0) };
    }
}

/// The text of what was read so far: the valid UTF-8 at its start (a character cut by the read waits for the rest).
fn take_text(buf: &mut Vec<u8>) -> String {
    let valid = match std::str::from_utf8(buf) {
        Ok(_) => buf.len(),
        Err(e) if e.error_len().is_none() => e.valid_up_to(),
        // Not UTF-8 at all: passed on as it can be.
        Err(_) => buf.len(),
    };
    let text = String::from_utf8_lossy(&buf[..valid]).into_owned();
    buf.drain(..valid);
    text
}

/// Shows a session's terminal in this one and passes its keys on (`gasho-daemon attach <name>`), until Ctrl+] or the
/// end of the session.
pub async fn attach(state_dir: &Path, name: &str) -> Result<(), String> {
    // SAFETY: isatty only looks at the descriptors.
    if unsafe { libc::isatty(libc::STDIN_FILENO) == 0 || libc::isatty(libc::STDOUT_FILENO) == 0 } {
        return Err("attach needs a terminal".into());
    }
    let socket = terminals_dir(state_dir).join(format!("{name}.sock"));
    let c = UnixStream::connect(&socket)
        .await
        .map_err(|e| format!("{}: {e}", socket.display()))?;
    let (read, mut write) = c.into_split();
    let send_line = |m: Value| format!("{m}\n");
    let (cols, rows) = window_size();
    write
        .write_all(send_line(json!({ "op": "attach", "cols": cols, "rows": rows })).as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let raw = RawMode::on();

    // Standard input on a thread of its own: a read that blocks would keep the runtime from ending.
    let (keys_tx, mut keys) = mpsc::unbounded_channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut chunk = [0u8; 4096];
        while let Ok(n) = stdin.read(&mut chunk) {
            if n == 0 || keys_tx.send(chunk[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut resized =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change()).map_err(|e| e.to_string())?;
    let mut lines = BufReader::new(read).lines();
    let mut ended = String::new();
    let mut pending: Vec<u8> = Vec::new();
    let mut out = std::io::stdout();
    let mut detached = false;
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { break };
                let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(o) = m.get("out").and_then(Value::as_str) {
                    let _ = out.write_all(o.as_bytes());
                    let _ = out.flush();
                }
                if m.get("ok") == Some(&Value::Bool(false)) {
                    ended = m.get("error").and_then(Value::as_str).unwrap_or("refused").to_string();
                }
                if let Some(exit) = m.get("exit") {
                    ended = match exit.get("signal").and_then(Value::as_i64).filter(|s| *s != 0) {
                        Some(sig) => format!("the session ended (signal {sig})"),
                        None => format!("the session ended (code {})", exit.get("code").and_then(Value::as_i64).unwrap_or(0)),
                    };
                }
            }
            chunk = keys.recv(), if !detached => {
                let Some(chunk) = chunk else { break };
                pending.extend_from_slice(&chunk);
                if let Some(at) = pending.iter().position(|b| *b == DETACH) {
                    let mut before = pending[..at].to_vec();
                    let text = take_text(&mut before);
                    if !text.is_empty() {
                        let _ = write.write_all(send_line(json!({ "in": text })).as_bytes()).await;
                    }
                    let _ = write.shutdown().await;
                    detached = true;
                    continue;
                }
                let text = take_text(&mut pending);
                if !text.is_empty() {
                    let _ = write.write_all(send_line(json!({ "in": text })).as_bytes()).await;
                }
            }
            _ = resized.recv() => {
                let (cols, rows) = window_size();
                let _ = write.write_all(send_line(json!({ "resize": [cols, rows] })).as_bytes()).await;
            }
        }
    }
    drop(raw);
    let what = if ended.is_empty() {
        format!("left {name}")
    } else {
        ended
    };
    let _ = out.write_all(format!("{LEAVE}\r\n[gasho] {what}\r\n").as_bytes());
    let _ = out.flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_character_cut_by_a_read_waits_for_the_rest() {
        let mut buf = "日本".as_bytes().to_vec();
        buf.extend_from_slice(&"語".as_bytes()[..1]);
        assert_eq!(take_text(&mut buf), "日本");
        assert_eq!(buf.len(), 1);
        buf.extend_from_slice(&"語".as_bytes()[1..]);
        assert_eq!(take_text(&mut buf), "語");
        assert!(buf.is_empty());
    }
}
