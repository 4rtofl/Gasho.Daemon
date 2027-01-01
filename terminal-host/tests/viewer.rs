// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// terminal.test.ts (4rtofl/Gasho.Legacy 8720bef): a viewer (`gasho-daemon attach`) of a real host process, with a shell
// in place of Claude Code. The host is started as gasho-daemon starts it (`gasho-terminal-host <config.json>`, the size
// of TERMINAL_COLS and TERMINAL_ROWS in daemon/src/terminal.rs), and its screen is drawn again in a terminal of the
// test's own, as the viewer's terminal draws it.
#![cfg(unix)]

#[allow(dead_code)]
#[path = "../src/screen.rs"]
mod screen;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use alacritty_terminal::event::VoidListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{self, Term, TermMode};
use alacritty_terminal::vte::ansi::Processor;
use serde_json::{Value, json};

const COLS: u16 = 50;
const ROWS: u16 = 50;

fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        if let Some(v) = f() {
            return v;
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

/// A host running `script` in /bin/sh, killed when the test ends.
struct Host {
    socket: PathBuf,
    child: Child,
    dir: PathBuf,
}

impl Host {
    fn start(name: &str, script: &str) -> Host {
        Host::start_logging_to(name, script, Stdio::null())
    }

    fn start_logging_to(name: &str, script: &str, stdout: Stdio) -> Host {
        // In /tmp, not TMPDIR: a Unix socket's path is at most 103 bytes on macOS, and a runner's TMPDIR
        // (/var/folders/…/T/, 49 bytes) leaves too little for the rest once the PID has five digits.
        let dir = PathBuf::from("/tmp").join(format!("gasho-viewer-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let socket = dir.join(format!("{name}.sock"));
        let config = dir.join(format!("{name}.json"));
        let config_text = json!({
            "name": name,
            "cwd": std::env::temp_dir(),
            "file": "/bin/sh",
            "args": ["-c", script],
            "env": { "PATH": "/usr/bin:/bin", "TERM": "xterm-256color", "LANG": "C.UTF-8" },
            "socket": socket,
            "cols": COLS,
            "rows": ROWS,
        });
        std::fs::write(&config, config_text.to_string()).unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_gasho-terminal-host"))
            .arg(&config)
            .stdin(Stdio::null())
            .stdout(stdout)
            .spawn()
            .unwrap();
        let host = Host { socket, child, dir };
        until("the host to listen", || host.request(&json!({ "op": "hello" })).ok());
        host
    }

    /// One request, and its answer.
    fn request(&self, req: &Value) -> std::io::Result<Value> {
        let mut c = UnixStream::connect(&self.socket)?;
        c.write_all(format!("{req}\n").as_bytes())?;
        let mut line = String::new();
        BufReader::new(c).read_line(&mut line)?;
        serde_json::from_str(&line).map_err(std::io::Error::other)
    }

    fn hello(&self) -> Value {
        self.request(&json!({ "op": "hello" })).unwrap()
    }

    /// The screen as gasho-daemon reads it: its lines, with dim and reverse video marked.
    fn screen(&self) -> String {
        let a = self.request(&json!({ "op": "screen" })).unwrap();
        a["ansi"].as_str().unwrap().to_string()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.request(&json!({ "op": "kill" }));
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A connection that attaches to a terminal as `gasho-daemon attach` does: its messages one by one, and all it got
/// out.
struct Viewer {
    c: UnixStream,
    got: Receiver<Option<Value>>,
    out: Arc<Mutex<String>>,
}

impl Viewer {
    fn attach(socket: &Path, cols: u16, rows: u16) -> Viewer {
        let c = UnixStream::connect(socket).unwrap();
        let (tx, got) = mpsc::channel();
        let out = Arc::new(Mutex::new(String::new()));
        let (read, all) = (c.try_clone().unwrap(), out.clone());
        thread::spawn(move || {
            for line in BufReader::new(read).lines() {
                let Ok(line) = line else { break };
                let m: Value = serde_json::from_str(&line).unwrap();
                if let Some(o) = m["out"].as_str() {
                    all.lock().unwrap().push_str(o);
                }
                let _ = tx.send(Some(m));
            }
            // The host closed the connection.
            let _ = tx.send(None);
        });
        let mut v = Viewer { c, got, out };
        v.send(&json!({ "op": "attach", "cols": cols, "rows": rows }));
        v
    }

    fn send(&mut self, m: &Value) {
        self.c.write_all(format!("{m}\n").as_bytes()).unwrap();
    }

    fn next(&self) -> Option<Value> {
        self.got.recv_timeout(Duration::from_secs(5)).expect("a message")
    }

    fn out(&self) -> String {
        self.out.lock().unwrap().clone()
    }

    /// Leaves: the connection is closed.
    fn close(self) {
        self.c.shutdown(std::net::Shutdown::Both).unwrap();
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

/// The viewer's terminal: `cols` by `rows`, with 1000 lines above the screen, having drawn `out`.
fn replica(cols: usize, rows: usize, out: &str) -> Term<VoidListener> {
    let config = term::Config {
        scrolling_history: 1000,
        ..Default::default()
    };
    let mut t = Term::new(config, &Size(cols, rows), VoidListener);
    let mut parser: Processor = Processor::new();
    parser.advance(&mut t, out.as_bytes());
    t
}

/// Every line of a terminal, those above the screen too, as text.
fn all_lines(t: &Term<VoidListener>) -> Vec<String> {
    let grid = t.grid();
    let first = -(grid.history_size() as i32);
    (first..grid.screen_lines() as i32)
        .map(|y| {
            let row = &grid[Line(y)];
            let s: String = (0..grid.columns())
                .map(|x| &row[Column(x)])
                .filter(|c| !c.flags.contains(Flags::WIDE_CHAR_SPACER))
                .map(|c| c.c)
                .collect();
            s.trim_end().to_string()
        })
        .collect()
}

fn lines_of(screen: &str) -> usize {
    screen.split('\n').count()
}

// terminal.test.ts:194
#[test]
fn rust_a_viewer_gets_the_screen_as_it_is_and_what_follows_types_into_it_and_the_terminal_takes_its_size_while_it_is_there()
 {
    let lines: Vec<String> = (0..60).map(|i| format!("line{i}")).collect();
    let script = format!(
        "printf '\\033[2mdim\\033[22m \\033[1;31mred\\033[0m 日本語\\n{}\\n\\033[?2004h\\033[?1h'; exec cat",
        lines.join("\\n")
    );
    let host = Host::start("gasho-view-0009", &script);
    until("the last line", || host.screen().contains("line59").then_some(()));

    let v = Viewer::attach(&host.socket, 60, 20);
    assert_eq!(v.next(), Some(json!({ "ok": true })));
    let first = v.next().unwrap();
    // The viewer's terminal draws the same screen, with the lines above it and the modes the program set.
    let r = replica(60, 20, first["out"].as_str().unwrap());
    assert_eq!(screen::dump_screen(&r), host.screen());
    let all = all_lines(&r);
    assert!(all.iter().any(|l| l == "dim red 日本語"), "{}", all.join("\n"));
    assert!(r.mode().contains(TermMode::BRACKETED_PASTE));
    assert!(r.mode().contains(TermMode::APP_CURSOR));
    assert_eq!(host.hello()["viewers"], 1);
    assert_eq!(lines_of(&host.screen()), 20);

    let mut v = v;
    v.send(&json!({ "in": "typed\r" }));
    until("what was typed", || v.out().contains("typed\r\ntyped").then_some(()));
    v.send(&json!({ "resize": [70, 30] }));
    until("the new size", || (lines_of(&host.screen()) == 30).then_some(()));
    // When it leaves, the terminal goes back to its own size.
    v.close();
    until("its own size", || (host.hello()["viewers"] == 0).then_some(()));
    assert_eq!(lines_of(&host.screen()), usize::from(ROWS));

    let mut w = Viewer::attach(&host.socket, 40, 15);
    w.next();
    w.next();
    // Ctrl+D: cat reads the end of its input and exits.
    w.send(&json!({ "in": "\u{4}" }));
    let mut m = w.next().unwrap();
    while m.get("out").is_some() {
        m = w.next().unwrap();
    }
    assert_eq!(m, json!({ "exit": { "code": 0 } }));
    // Then the host closes the connection.
    assert_eq!(w.next(), None);
}

#[test]
fn a_viewer_that_asks_to_redraw_gets_the_screen_again_marked_reset_and_keeps_its_place_among_the_viewers() {
    let host = Host::start("gasho-view-redraw", "printf 'first\\nsecond\\n'; exec cat");
    until("the output", || host.screen().contains("second").then_some(()));

    // The one that opened last sets the size; the one that redraws is the one before it, and does not take its place.
    let mut slow = Viewer::attach(&host.socket, 60, 20);
    slow.next();
    slow.next();
    let fast = Viewer::attach(&host.socket, 3, 1);
    fast.next();
    fast.next();
    until("the size of the last one", || {
        (lines_of(&host.screen()) == 1).then_some(())
    });

    slow.send(&json!({ "redraw": true }));
    let m = slow.next().unwrap();
    assert_eq!(m["reset"], true);
    let r = replica(3, 1, m["out"].as_str().unwrap());
    assert_eq!(screen::dump_screen(&r), host.screen());
    // Only the one that asked gets it, and the size stays the last one's.
    assert_eq!(lines_of(&host.screen()), 1);
    assert!(fast.got.recv_timeout(Duration::from_millis(300)).is_err());
    fast.close();
    until("the size of the one before", || {
        (lines_of(&host.screen()) == 20).then_some(())
    });
}

// 4rtofl/Gasho.Epic#1626: a line of its log that the host could not write (a full disk) ended it, and the program in its
// terminal with it.
#[test]
fn the_program_goes_on_to_its_end_when_the_log_of_its_host_cannot_be_written() {
    let (read, write) = std::io::pipe().unwrap();
    drop(read);
    let host = Host::start_logging_to("gasho-view-unread", "echo ready; exec cat", write.into());
    until("the program", || host.screen().contains("ready").then_some(()));
    let mut v = Viewer::attach(&host.socket, COLS, ROWS);
    v.send(&json!({ "in": "typed\r" }));
    until("what was typed", || v.out().contains("typed\r\ntyped").then_some(()));
    // Ctrl+D ends cat; the host logs its end before it tells the viewers, and goes on to keep the last screen.
    v.send(&json!({ "in": "\u{4}" }));
    let mut m = v.next().unwrap();
    while m.get("exit").is_none() {
        m = v.next().unwrap();
    }
    assert_eq!(m, json!({ "exit": { "code": 0 } }));
    assert_eq!(host.hello()["exited"], json!({ "code": 0 }));
}
