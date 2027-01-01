// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The terminals of the screens connected directly (4rtofl/Gasho.Epic#2244), as the Gasho server relays them (Gasho.Hub's
// docs/terminal.md and go/internal/relay/terminal.go), in the same messages: a screen opens one on the folder of a
// session, gasho-daemon attaches it to the folder's shell (shells.rs), and its keys, sizes and output go between the two
// alone. Each opening is a terminal of its own, with an id made here; the shell outlives it, and gasho-daemon. There is no
// plugin here to ask for the permission of: the one a screen names is not looked at.
//
// Output a screen does not take in time is dropped, and its terminal drawn again once it has read what waits. What is
// typed is written nowhere.
use std::sync::atomic::Ordering;

use super::*;

/// The terminals a screen may have open.
const MAX_TERMINALS: usize = 8;
/// The most keys of one terminal.input (a paste), in bytes.
const MAX_KEYS: usize = 64 << 10;
/// The output of a terminal is dropped while its screen has this much still to read, in bytes: more than a screen of
/// many colors, with the lines above it, takes.
const MAX_OUTPUT_WAITING: usize = 8 << 20;
/// What waits must be down to this before a terminal whose output was dropped is drawn again.
const LOW_WATER: usize = 256 << 10;
const CATCH_UP_EVERY: Duration = Duration::from_millis(100);

/// A terminal a screen opened.
pub(super) struct Terminal {
    screen: u64,
    request_id: Value,
    session_id: Value,
    opened: bool,
    behind: Behind,
}

/// Whether a terminal lost output.
#[derive(Clone, Copy, PartialEq)]
enum Behind {
    No,
    Lost,
    /// gasho-daemon was asked to draw it again: what comes before that is dropped.
    Redrawing,
}

/// The columns and rows a screen gave, when they are right.
fn size(m: &Value) -> Option<(i64, i64)> {
    let (cols, rows) = (m["cols"].as_i64()?, m["rows"].as_i64()?);
    ((2..=500).contains(&cols) && (1..=200).contains(&rows)).then_some((cols, rows))
}

impl Relay {
    /// A screen's message about a terminal (terminal.*).
    pub(super) fn on_terminal(&mut self, screen: u64, kind: &str, m: &Value) {
        if kind == "terminal.open" {
            return self.open_terminal(screen, m);
        }
        let id = text(m, "terminal");
        let Some(t) = self.terminals.get(id).filter(|t| t.screen == screen) else {
            return;
        };
        match kind {
            "terminal.input" => {
                let keys = text(m, "data");
                if t.opened && !keys.is_empty() && keys.len() <= MAX_KEYS {
                    self.tell(json!({ "type": kind, "terminal": id, "data": keys }));
                }
            }
            "terminal.resize" => {
                if let Some((cols, rows)) = size(m).filter(|_| t.opened) {
                    self.tell(json!({ "type": kind, "terminal": id, "cols": cols, "rows": rows }));
                }
            }
            "terminal.close" | "terminal.end" => {
                let (session, opened) = (t.session_id.clone(), t.opened);
                self.audit_view(kind, &session, "");
                self.tell(json!({ "type": kind, "terminal": id }));
                // Of one ended, gasho-daemon tells the end (terminal.exit).
                if kind == "terminal.close" || !opened {
                    self.terminals.remove(id);
                }
            }
            _ => {}
        }
    }

    fn open_terminal(&mut self, screen: u64, m: &Value) {
        let Some(rid) = request_id(m) else { return };
        let machine = m["machine"].clone();
        let not_opened =
            |error: &str| json!({ "type": "terminal.opened", "requestId": rid, "machine": machine, "error": error });
        let session = m["sessionId"].clone();
        let sized = size(m);
        let wrong = if !session.as_str().is_some_and(|s| !s.is_empty() && js_len(s) <= 100) {
            "セッションの指定が正しくありません。".to_string()
        } else if sized.is_none() {
            "端末の大きさは、幅 2〜500、高さ 1〜200 にしてください。".into()
        } else if !self.is_this(m) {
            "この working server はオフラインです。".into()
        } else if self.machine["canTerminal"] != true {
            "この working server では、ターミナルを開けません。".into()
        } else if self.terminals.values().filter(|t| t.screen == screen).count() >= MAX_TERMINALS {
            format!("1 つの画面で開けるターミナルは {MAX_TERMINALS} までです。")
        } else {
            String::new()
        };
        let Some((cols, rows)) = sized.filter(|_| wrong.is_empty()) else {
            return self.send(screen, &not_opened(&wrong));
        };
        let id = crate::managed::random_uuid();
        let late = not_opened(NO_ANSWER);
        self.terminals.insert(
            id.clone(),
            Terminal {
                screen,
                request_id: rid,
                session_id: session.clone(),
                opened: false,
                behind: Behind::No,
            },
        );
        self.audit_view("terminal.open", &session, "");
        self.tell(json!({
            "type": "terminal.open", "terminal": id, "sessionId": session, "cols": cols, "rows": rows,
        }));
        self.after(READ_WITHIN, move |r| {
            if r.terminals.get(&id).is_some_and(|t| !t.opened) {
                r.terminals.remove(&id);
                r.send(screen, &late);
                r.tell(json!({ "type": "terminal.close", "terminal": id }));
            }
        });
    }

    /// What gasho-daemon tells of a terminal (terminal.*), to the screen that opened it. Of one closed meanwhile, it is
    /// passed by.
    pub(super) fn on_terminal_event(&mut self, kind: &str, mut m: Value) {
        let id = text(&m, "terminal").to_string();
        let Some(t) = self.terminals.get_mut(&id) else { return };
        if kind == "terminal.output" {
            return self.terminal_output(&id, &m);
        }
        let screen = t.screen;
        if t.opened {
            if kind == "terminal.exit" {
                self.terminals.remove(&id);
                self.send(screen, &m);
            }
            return;
        }
        let failed = m.get("error").is_some() || kind == "terminal.exit";
        m["type"] = "terminal.opened".into();
        m["requestId"] = t.request_id.clone();
        m["machine"] = self.machine["id"].clone();
        t.opened = !failed;
        if failed {
            self.terminals.remove(&id);
            let o = m.as_object_mut().expect("a message is an object");
            o.remove("terminal");
            o.remove("code");
            o.entry("error")
                .or_insert_with(|| "ターミナルを開けませんでした。".into());
        }
        self.send(screen, &m);
    }

    fn terminal_output(&mut self, id: &str, m: &Value) {
        let Some(t) = self.terminals.get_mut(id).filter(|t| t.opened) else {
            return;
        };
        let Some(s) = self.screens.get(&t.screen) else { return };
        if t.behind != Behind::No && m["reset"] != true {
            return;
        }
        let output: Arc<str> = m.to_string().into();
        if s.waiting.load(Ordering::SeqCst) + output.len() > MAX_OUTPUT_WAITING {
            t.behind = Behind::Lost;
            return self.catch_up_soon();
        }
        t.behind = Behind::No;
        self.write(s, &output);
    }

    fn catch_up_soon(&mut self) {
        if !self.catching_up {
            self.catching_up = true;
            self.after(CATCH_UP_EVERY, Relay::catch_up);
        }
    }

    /// Has the terminals that lost output drawn again, whose screens have read what waited; looks again later for the
    /// others.
    pub(super) fn catch_up(&mut self) {
        self.catching_up = false;
        let mut redraw = Vec::new();
        let mut left = false;
        for (id, t) in self.terminals.iter_mut().filter(|(_, t)| t.behind == Behind::Lost) {
            let waiting = |s: &Screen| s.waiting.load(Ordering::SeqCst);
            if self.screens.get(&t.screen).is_some_and(|s| waiting(s) > LOW_WATER) {
                left = true;
            } else {
                t.behind = Behind::Redrawing;
                redraw.push(id.clone());
            }
        }
        for id in redraw {
            self.tell(json!({ "type": "terminal.redraw", "terminal": id }));
        }
        if left {
            self.catch_up_soon();
        }
    }

    /// Closes the terminals of a screen that is gone, or of all (None). Their shells run on.
    pub(super) fn close_terminals(&mut self, screen: Option<u64>) {
        let of = |t: &Terminal| screen.is_none_or(|s| t.screen == s);
        let gone: Vec<String> = self.terminals.extract_if(|_, t| of(t)).map(|(id, _)| id).collect();
        for id in gone {
            self.tell(json!({ "type": "terminal.close", "terminal": id }));
        }
    }
}
