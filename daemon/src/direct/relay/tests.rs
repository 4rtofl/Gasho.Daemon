// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;

struct Fixture {
    relay: Relay,
    told: mpsc::UnboundedReceiver<HubEvent>,
    _dir: tempfile::TempDir,
}

struct Seen {
    id: u64,
    out: mpsc::UnboundedReceiver<Out>,
    waiting: Arc<AtomicUsize>,
}

impl Seen {
    /// What the screen was sent since, and has not read.
    fn told(&mut self) -> Vec<Value> {
        let mut all = Vec::new();
        while let Ok(Out::Text(text)) = self.out.try_recv() {
            all.push(serde_json::from_str(&text).unwrap());
        }
        all
    }
}

impl Fixture {
    /// A machine `m` with the session `s`, whose gasho-daemon opens terminals.
    fn new() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let (hub, _) = crate::hub_client::connected();
        let (events, told) = mpsc::unbounded_channel();
        let record = Record {
            machine_id: "m".into(),
            ..Record::default()
        };
        let mut relay = Relay::new(Weak::new(), hub, events, dir.path().into(), (record, None), "box");
        relay.on_daemon(json!({ "type": "capabilities", "canTerminal": true }));
        relay.on_daemon(json!({ "type": "sessions", "sessions": [{ "sessionId": "s", "cwd": "/w" }] }));
        Fixture { relay, told, _dir: dir }
    }

    fn screen(&mut self) -> Seen {
        let (tx, out) = mpsc::unbounded_channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let id = self.relay.join(tx, waiting.clone(), true);
        Seen { id, out, waiting }
    }

    /// What gasho-daemon was told since.
    fn told(&mut self) -> Vec<HubToDaemon> {
        let mut all = Vec::new();
        while let Ok(e) = self.told.try_recv() {
            if let HubEvent::Message(m, _) = e {
                all.push(*m);
            }
        }
        all
    }

    fn asks_terminal(&mut self, screen: &Seen) -> String {
        self.relay.on_screen(
            screen.id,
            json!({
                "type": "terminal.open", "requestId": "r", "plugin": "p", "machine": "m", "sessionId": "s", "cols": 80,
                "rows": 24,
            }),
        );
        match &self.told()[..] {
            [
                HubToDaemon::TerminalOpen {
                    terminal, session_id, ..
                },
            ] => {
                assert_eq!(session_id, "s");
                terminal.clone()
            }
            other => panic!("{other:?}"),
        }
    }

    fn opens_terminal(&mut self, screen: &Seen) -> String {
        let terminal = self.asks_terminal(screen);
        self.relay
            .on_daemon(json!({ "type": "terminal.opened", "terminal": terminal }));
        terminal
    }

    fn writes(&mut self, terminal: &str, data: &str, reset: bool) {
        let mut m = json!({ "type": "terminal.output", "terminal": terminal, "data": data });
        if reset {
            m["reset"] = true.into();
        }
        self.relay.on_daemon(m);
    }
}

fn outputs(told: &[Value]) -> usize {
    told.iter().filter(|m| m["type"] == "terminal.output").count()
}

// 4rtofl/Gasho.Daemon#642, 1
#[tokio::test]
async fn a_screen_that_reads_slowly_loses_output_and_is_drawn_its_terminal_again() {
    let mut f = Fixture::new();
    let mut slow = f.screen();
    let terminal = f.opens_terminal(&slow);
    f.writes(&terminal, "$ ", true);
    slow.told();

    let piece = "x".repeat(64 << 10);
    for _ in 0..1000 {
        f.writes(&terminal, &piece, false);
    }
    let waits = slow.waiting.load(Ordering::SeqCst);
    assert!(waits > 1 << 20 && waits < 16 << 20, "{waits}");
    // The rest goes on, and nothing is drawn again while it has as much to read.
    f.relay.on_screen(slow.id, json!({ "type": "ping" }));
    assert_eq!(slow.told().last().unwrap()["type"], "pong");
    f.relay.catch_up();
    assert!(f.told().is_empty());

    slow.waiting.store(0, Ordering::SeqCst);
    f.relay.catch_up();
    assert!(matches!(&f.told()[..], [HubToDaemon::TerminalRedraw { terminal: t }] if *t == terminal));
    f.relay.catch_up();
    assert!(f.told().is_empty());
    // What comes before the screen is of one it has not.
    f.writes(&terminal, "lost", false);
    assert_eq!(outputs(&slow.told()), 0);
    f.writes(&terminal, "the screen", true);
    f.writes(&terminal, "more", false);
    assert_eq!(outputs(&slow.told()), 2);
}

#[tokio::test]
async fn the_terminals_of_a_screen_that_is_gone_are_closed_and_their_shells_run_on() {
    let mut f = Fixture::new();
    let (mut gone, mut stays) = (f.screen(), f.screen());
    let of_gone = f.opens_terminal(&gone);
    let of_other = f.opens_terminal(&stays);
    assert!(gone.told().iter().any(|m| m["terminal"] == of_gone.as_str()));
    stays.told();
    f.relay.leave(gone.id);
    assert!(matches!(&f.told()[..], [HubToDaemon::TerminalClose { terminal }] if *terminal == of_gone));
    f.writes(&of_gone, "x", false);
    f.writes(&of_other, "x", false);
    assert_eq!(outputs(&stays.told()), 1);

    // So are all, when the direct way closes.
    f.relay.close(1001, "");
    assert!(matches!(&f.told()[..], [HubToDaemon::TerminalClose { terminal }] if *terminal == of_other));
}

#[tokio::test]
async fn a_screen_opens_so_many_terminals_and_a_gasho_daemon_without_them_opens_none() {
    let mut f = Fixture::new();
    let mut screen = f.screen();
    for _ in 0..8 {
        f.opens_terminal(&screen);
    }
    let open = json!({
        "type": "terminal.open", "requestId": "r9", "plugin": "p", "machine": "m", "sessionId": "s", "cols": 80, "rows": 24,
    });
    let mut refused = |f: &mut Fixture| {
        f.relay.on_screen(screen.id, open.clone());
        assert!(f.told().is_empty());
        let told = screen.told();
        let last = told.last().unwrap();
        assert_eq!(
            (&last["type"], &last["requestId"]),
            (&json!("terminal.opened"), &json!("r9"))
        );
        last["error"].as_str().unwrap().to_string()
    };
    assert!(refused(&mut f).contains("8 まで"));
    f.relay
        .on_daemon(json!({ "type": "capabilities", "canTerminal": false }));
    assert!(refused(&mut f).contains("ターミナルを開けません"));
}

#[tokio::test]
async fn a_terminal_that_could_not_be_opened_says_why_and_is_typed_into_by_nobody() {
    let mut f = Fixture::new();
    let mut screen = f.screen();
    let terminal = f.asks_terminal(&screen);
    let keys = json!({ "type": "terminal.input", "terminal": terminal, "data": "ls\r" });
    f.relay.on_screen(screen.id, keys.clone());
    assert!(f.told().is_empty());
    f.relay
        .on_daemon(json!({ "type": "terminal.opened", "terminal": terminal, "error": "だめ" }));
    let last = screen.told().pop().unwrap();
    assert_eq!(
        last,
        json!({ "type": "terminal.opened", "requestId": "r", "machine": "m", "error": "だめ" })
    );
    f.relay.on_screen(screen.id, keys);
    assert!(f.told().is_empty());
}

#[tokio::test]
async fn what_is_refused_names_the_server_as_the_screens_do() {
    let mut f = Fixture::new();
    let mut screen = f.screen();
    screen.told();
    for kind in ["plugin.request", "plugin.enable", "hub.update", "screen.grant"] {
        f.relay
            .on_screen(screen.id, json!({ "type": kind, "requestId": "r", "machine": "m" }));
        let said = screen.told().pop().unwrap().to_string();
        assert!(said.contains("中継サーバー") && !said.contains("gasho-hub"), "{said}");
    }
}
