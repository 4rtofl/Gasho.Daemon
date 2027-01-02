// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

fn registration(dir: &Path) -> PathBuf {
    let file = dir.join("daemon.json");
    let c = Credentials {
        server: "http://hub.test".into(),
        machine_id: "m1".into(),
        token: "secret".into(),
        name: "box".into(),
    };
    config::save_credentials(&file, &c).unwrap();
    file
}

fn kept(enabled: bool) -> Record {
    Record {
        enabled,
        machine_id: "own".into(),
        ..Record::default()
    }
}

// 4rtofl/Gasho.Daemon#615, 1, 8 and 9
#[test]
fn it_starts_directly_until_it_is_registered_and_has_handed_over() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("daemon.json");
    assert!(matches!(start_of(&file), Ok(Start::Direct(id)) if !id.is_empty()));
    record::write(dir.path(), &kept(true)).unwrap();
    assert!(matches!(start_of(&file), Ok(Start::Direct(id)) if id == "own"));
    registration(dir.path());
    assert!(matches!(start_of(&file), Ok(Start::Direct(id)) if id == "own"));
    record::write(dir.path(), &kept(false)).unwrap();
    assert!(matches!(start_of(&file), Ok(Start::Registered(c)) if c.machine_id == "m1"));
    std::fs::write(&file, "{}").unwrap();
    assert!(start_of(&file).is_err());
}

#[test]
fn a_record_that_cannot_be_read_does_not_keep_a_registered_machine_from_its_gasho_server() {
    let dir = tempfile::tempdir().unwrap();
    let file = registration(dir.path());
    std::fs::write(record::file_of(dir.path()), "{").unwrap();
    assert!(matches!(start_of(&file), Ok(Start::Registered(_))));
}

#[tokio::test]
async fn the_command_writes_for_the_next_start_when_no_gasho_daemon_runs() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("daemon.json");
    let run = async |what: &str| command(&file, &[what.to_string()]).await;
    assert_eq!(run("status").await.unwrap().1, "disabled (gasho-daemon does not run)");
    assert!(run("enable").await.unwrap().0);
    assert!(enabled(dir.path()));
    assert!(run("disable").await.is_ok());
    assert!(!enabled(dir.path()));
    registration(dir.path());
    assert!(run("enable").await.unwrap_err().contains("登録済み"));
    assert!(run("other").await.is_err());
}

/// What is between the screens and gasho-daemon, with neither.
struct Between {
    relay: Relay,
    hub: crate::hub_client::Hub,
    told: mpsc::UnboundedReceiver<HubEvent>,
    _dir: tempfile::TempDir,
}

impl Between {
    /// The direct way, just opened.
    fn open() -> Between {
        let dir = tempfile::tempdir().unwrap();
        let (hub, _) = crate::hub_client::new();
        let (events, told) = mpsc::unbounded_channel();
        let of = (kept(true), None);
        let mut relay = Relay::new(Weak::new(), hub.clone(), events, dir.path().into(), of, "box");
        relay.welcome();
        Between {
            relay,
            hub,
            told,
            _dir: dir,
        }
    }

    /// As `open`, and gasho-daemon said that it can monitor.
    fn that_monitors() -> Between {
        let mut b = Between::open();
        b.says(json!({ "type": "capabilities", "canMonitor": true }));
        b
    }

    fn screen(&mut self) -> (u64, mpsc::UnboundedReceiver<Out>) {
        let (out, sent) = mpsc::unbounded_channel();
        (self.relay.join(out, Arc::default(), false), sent)
    }

    /// The screen shows the hardware monitor of `machine`.
    fn shows(&mut self, screen: u64, machine: Value) {
        self.relay
            .on_screen(screen, json!({ "type": "monitor.watch", "machine": machine }));
    }

    fn shows_none(&mut self, screen: u64) {
        self.relay.on_screen(screen, json!({ "type": "monitor.watch" }));
    }

    /// A message of gasho-daemon's.
    fn says(&mut self, m: Value) {
        self.relay.on_daemon(m);
    }

    /// The monitor.set that gasho-daemon was told since the last time.
    fn sets(&mut self) -> Vec<bool> {
        let mut sets = Vec::new();
        while let Ok(e) = self.told.try_recv() {
            if let HubEvent::Message(m, _) = e
                && let gasho_protocol::HubToDaemon::MonitorSet { on } = *m
            {
                sets.push(on);
            }
        }
        sets
    }
}

/// The samples that a screen was sent since the last time; Null for one that says that none follows, and the code of a
/// close.
fn sent(to: &mut mpsc::UnboundedReceiver<Out>) -> Vec<Value> {
    let mut all = Vec::new();
    while let Ok(out) = to.try_recv() {
        match out {
            Out::Text(text) => {
                let m: Value = serde_json::from_str(&text).unwrap();
                if m["type"] == "machine.monitor" {
                    assert_eq!(m["machine"], "own");
                    all.push(m["sample"].clone());
                }
            }
            Out::Close(code, _) => all.push(code.into()),
        }
    }
    all
}

// The hardware monitor, by the rules of the Gasho server (Gasho.Hub's docs/monitor.md, 4rtofl/Gasho.Daemon#639).
#[test]
fn the_monitor_is_read_while_a_screen_shows_it_and_is_sent_to_those_that_do() {
    let mut r = Between::that_monitors();
    let ((a, mut to_a), (b, mut to_b), (_, mut to_c)) = (r.screen(), r.screen(), r.screen());
    assert!(r.sets().is_empty());
    r.shows(a, "own".into());
    assert_eq!(r.sets(), [true]);
    r.shows(a, "own".into());
    r.shows(b, "own".into());
    assert!(r.sets().is_empty(), "it is read already");
    // As it came, with what this version does not know.
    let sample = json!({ "at": 1, "cpu": { "usage": 12.5 }, "later": "x" });
    r.says(json!({ "type": "monitor", "sample": sample }));
    for to in [&mut to_a, &mut to_b] {
        assert_eq!(sent(to), std::slice::from_ref(&sample));
    }
    assert_eq!(sent(&mut to_c), Vec::<Value>::new(), "it shows none");

    // One is gone, and the other still shows it.
    r.relay.leave(a);
    assert!(r.sets().is_empty());
    r.shows_none(b);
    assert_eq!(r.sets(), [false]);
    // One on its way then reaches no screen, and gasho-daemon is told again.
    r.says(json!({ "type": "monitor", "sample": sample }));
    assert_eq!(r.sets(), [false]);
    assert_eq!(sent(&mut to_b), Vec::<Value>::new());

    // That of another machine, which is not here, takes the place of this one.
    r.shows(b, "own".into());
    r.shows(b, "another".into());
    assert_eq!(r.sets(), [true, false]);
    // The last one gone without a word.
    r.shows(b, "own".into());
    r.relay.leave(b);
    assert_eq!(r.sets(), [true, false]);
}

#[test]
fn what_is_no_machine_leaves_the_monitor_as_it_was() {
    let mut r = Between::that_monitors();
    let (a, mut to_a) = r.screen();
    let wrong = || [Value::Null, json!(1), json!(""), json!(["own"])];
    for machine in wrong() {
        r.shows(a, machine);
    }
    assert!(r.sets().is_empty());
    r.shows(a, "own".into());
    for machine in wrong() {
        r.shows(a, machine);
    }
    assert_eq!(r.sets(), [true]);
    r.says(json!({ "type": "monitor", "sample": { "at": 1 } }));
    assert_eq!(sent(&mut to_a), [json!({ "at": 1 })]);
}

#[test]
fn a_sample_that_is_none_or_too_large_is_dropped() {
    let mut r = Between::that_monitors();
    let (a, mut to_a) = r.screen();
    r.shows(a, "own".into());
    let sized = |size: usize| {
        let empty = json!({ "at": 1, "x": "" }).to_string().len();
        json!({ "at": 1, "x": "x".repeat(size - empty) })
    };
    for dropped in [
        Value::Null,
        json!("x"),
        json!([1]),
        json!({ "cpu": { "usage": 1 } }),
        json!({ "at": "1" }),
        sized(16 * 1024 + 1),
    ] {
        r.says(json!({ "type": "monitor", "sample": dropped }));
    }
    r.says(json!({ "type": "monitor" }));
    assert_eq!(sent(&mut to_a), Vec::<Value>::new());
    r.says(json!({ "type": "monitor", "sample": sized(16 * 1024) }));
    assert_eq!(sent(&mut to_a).len(), 1);
    assert_eq!(r.sets(), [true], "it goes on");
}

#[test]
fn only_a_gasho_daemon_that_can_monitor_is_asked_to() {
    let mut r = Between::open();
    let (a, mut to_a) = r.screen();
    r.shows(a, "own".into());
    assert!(r.sets().is_empty(), "it has not said so yet");
    let said = |to: &mut mpsc::UnboundedReceiver<Out>| {
        let (mut can, mut ended) = (None, 0);
        while let Ok(Out::Text(text)) = to.try_recv() {
            let m: Value = serde_json::from_str(&text).unwrap();
            if m["type"] == "machine" {
                can = Some(m["machine"].get("canMonitor").cloned());
            }
            ended += usize::from(m["type"] == "machine.monitor" && m.get("sample").is_none());
        }
        (can, ended)
    };
    said(&mut to_a);
    r.says(json!({ "type": "capabilities", "canLaunch": true, "canMonitor": true }));
    assert_eq!(r.sets(), [true]);
    assert_eq!(
        said(&mut to_a),
        (Some(Some(json!(true))), 0),
        "the screens are told that it can"
    );
    r.says(json!({ "type": "capabilities", "canLaunch": false, "canMonitor": true }));
    assert!(r.sets().is_empty(), "said again on every change");
    // Only true says so.
    r.says(json!({ "type": "capabilities", "canLaunch": false, "canMonitor": "yes" }));
    assert_eq!(r.sets(), [false]);
    assert_eq!(said(&mut to_a).1, 1, "no sample follows");
    let (_, mut to_b) = r.screen();
    let Ok(Out::Text(snapshot)) = to_b.try_recv() else {
        panic!("no snapshot")
    };
    let snapshot: Value = serde_json::from_str(&snapshot).unwrap();
    assert_eq!(snapshot["machines"][0].get("canMonitor"), None);
}

#[test]
fn as_the_direct_way_closes_the_monitor_ends_and_the_screens_that_show_it_are_told() {
    let mut r = Between::that_monitors();
    let ((a, mut to_a), (_, mut to_b)) = (r.screen(), r.screen());
    assert!(r.hub.connected(), "else the loop that reads would end by itself");
    r.shows(a, "own".into());
    assert_eq!(r.sets(), [true]);
    r.relay.close(CLOSE_HANDED_OVER, "http://hub.test");
    assert_eq!(r.sets(), [false]);
    assert_eq!(sent(&mut to_a), [Value::Null, CLOSE_HANDED_OVER.into()]);
    assert_eq!(sent(&mut to_b), [Value::from(CLOSE_HANDED_OVER)]);

    // Opened again, it is read once a screen shows it again.
    r.relay.welcome();
    let (c, _to_c) = r.screen();
    assert!(r.sets().is_empty());
    r.shows(c, "own".into());
    assert_eq!(r.sets(), [true]);
}

/// What a screen was sent of the logs since the last time.
fn pages(to: &mut mpsc::UnboundedReceiver<Out>) -> Vec<Value> {
    let mut all = Vec::new();
    while let Ok(Out::Text(text)) = to.try_recv() {
        let m: Value = serde_json::from_str(&text).unwrap();
        if m["type"] == "log.page" {
            all.push(m);
        }
    }
    all
}

/// What gasho-daemon was told since the last time.
fn told(r: &mut Between) -> Vec<Value> {
    let mut all = Vec::new();
    while let Ok(e) = r.told.try_recv() {
        if let HubEvent::Message(m, _) = e {
            all.push(serde_json::to_value(&*m).unwrap());
        }
    }
    all
}

// Reading a log (4rtofl/Gasho.Daemon#638).
#[tokio::test]
async fn a_screen_reads_the_log_of_this_gasho_daemon() {
    let mut r = Between::open();
    r.says(json!({ "type": "capabilities", "canReadLogs": true }));
    let ((a, mut to_a), (_, mut to_b)) = (r.screen(), r.screen());
    told(&mut r);
    let mut ask = json!({
        "type": "log.get", "requestId": "s1", "target": "daemon", "machine": "own", "cursor": "20270102-003:1",
        "since": 1, "until": 2, "level": "warn", "text": "x", "limit": 7,
    });
    r.relay.on_screen(a, ask.clone());
    let passed = told(&mut r);
    assert_eq!(passed.len(), 1, "{passed:?}");
    let rid = passed[0]["requestId"].clone();
    assert_ne!(rid, "s1", "the ids of two screens may be the same");
    let parts = ask.as_object_mut().unwrap();
    parts.remove("target");
    parts.remove("machine");
    parts.insert("requestId".into(), rid.clone());
    assert_eq!(passed[0], ask);

    let mut page = json!({
        "type": "log.page", "requestId": rid, "lines": [{ "at": 1, "level": "warn", "source": "hub", "text": "x" }],
        "cursor": "20270102-002:0", "skipped": 1,
    });
    r.says(page.clone());
    r.says(page.clone());
    page["requestId"] = "s1".into();
    assert_eq!(pages(&mut to_a), [page], "once, and as it came");
    assert!(pages(&mut to_b).is_empty());
}

#[tokio::test]
async fn a_log_that_is_not_here_or_asked_for_in_no_way_there_is_is_refused_and_gasho_daemon_is_not_asked() {
    let mut r = Between::open();
    r.says(json!({ "type": "capabilities", "canReadLogs": true }));
    let (a, mut to_a) = r.screen();
    told(&mut r);
    for (ask, reason) in [
        (json!({ "target": "hub", "limit": 1 }), "unsupported"),
        (json!({ "target": "senju", "device": "d1", "limit": 1 }), "unsupported"),
        (
            json!({ "target": "daemon", "machine": "another", "limit": 1 }),
            "invalid",
        ),
        (json!({ "target": "daemon", "limit": 1 }), "invalid"),
        (json!({ "target": "machine", "machine": "own", "limit": 1 }), "invalid"),
        (json!({ "machine": "own", "limit": 1 }), "invalid"),
        (json!({ "target": "daemon", "machine": "own" }), "invalid"),
        (
            json!({ "target": "daemon", "machine": "own", "limit": 1, "path": "/etc" }),
            "invalid",
        ),
    ] {
        let mut m = ask.clone();
        m["type"] = "log.get".into();
        // What has no id has no answer.
        r.relay.on_screen(a, m.clone());
        assert!(pages(&mut to_a).is_empty());
        m["requestId"] = "s1".into();
        r.relay.on_screen(a, m);
        let mut said = pages(&mut to_a);
        assert_eq!(said.len(), 1, "{ask}");
        let error = said[0].as_object_mut().unwrap().remove("error").unwrap();
        assert_eq!(
            said[0],
            json!({ "type": "log.page", "requestId": "s1", "lines": [], "reason": reason }),
            "{ask}"
        );
        let hub = error.as_str().unwrap().contains("中継サーバーに登録すると使えます");
        assert_eq!(hub, reason == "unsupported", "{error}");
    }
    assert!(told(&mut r).is_empty());
}

#[test]
fn a_machine_says_that_its_log_can_be_read_and_the_server_that_is_not_there_does_not() {
    for (said, want) in [
        (json!(true), Some(json!(true))),
        (json!("yes"), None),
        (Value::Null, None),
    ] {
        let mut r = Between::open();
        r.says(json!({ "type": "capabilities", "canReadLogs": said }));
        let (_, mut to) = r.screen();
        let Ok(Out::Text(snapshot)) = to.try_recv() else {
            panic!("no snapshot")
        };
        let snapshot: Value = serde_json::from_str(&snapshot).unwrap();
        assert_eq!(snapshot["machines"][0].get("canReadLogs").cloned(), want);
        assert_eq!(snapshot["server"].get("canReadLogs"), None);
    }
}
