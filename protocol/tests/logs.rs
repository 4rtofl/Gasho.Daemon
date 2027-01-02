// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reading a log from a screen (4rtofl/Gasho.Epic#2233): the Gasho server asks a gasho-daemon or a gasho-senju for a page
// (log.get), which answers with its newest lines and where to go on, or with why there are none (log.page).
use gasho_protocol::{DaemonToHub, HubToDaemon, HubToSenju, Int, LogLevel, LogLine, LogRefusal, SenjuInfo, SenjuToHub};
use serde_json::{Value, json};

fn both_ways<T: serde::de::DeserializeOwned + serde::Serialize>(v: &Value) -> T {
    let m: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v} does not read: {e}"));
    assert_eq!(serde_json::to_value(&m).unwrap(), *v);
    m
}

#[test]
fn a_page_is_asked_for_with_every_part_or_with_its_size_only() {
    let whole = json!({ "type": "log.get", "requestId": "r1", "cursor": "20270102-003:48211", "since": 1000,
        "until": 2000, "level": "warn", "text": "cannot", "limit": 200 });
    let m: HubToDaemon = both_ways(&whole);
    let HubToDaemon::LogGet {
        cursor, level, since, ..
    } = &m
    else {
        panic!("read as {m:?}")
    };
    assert_eq!(cursor.as_deref(), Some("20270102-003:48211"));
    assert_eq!((*level, *since), (Some(LogLevel::Warn), Some(Int(1000))));
    let m: HubToSenju = both_ways(&whole);
    assert!(matches!(m, HubToSenju::LogGet { limit: Int(200), .. }));

    let least = json!({ "type": "log.get", "requestId": "r1", "limit": 1 });
    let m: HubToDaemon = both_ways(&least);
    assert!(matches!(
        m,
        HubToDaemon::LogGet {
            cursor: None,
            since: None,
            until: None,
            level: None,
            text: None,
            ..
        }
    ));
    both_ways::<HubToSenju>(&least);
}

#[test]
fn a_page_has_lines_and_where_to_go_on_or_why_there_are_none() {
    let page = json!({ "type": "log.page", "requestId": "r1", "lines": [
        { "at": 1767000000000_i64, "level": "error", "source": "panic", "text": "a\nb" },
        { "at": 1766000000000_i64, "level": "debug", "text": "" }
    ], "cursor": "20270102-003:48211", "skipped": 2 });
    let DaemonToHub::LogPage { lines, .. } = both_ways(&page) else {
        panic!("not log.page")
    };
    assert_eq!(
        lines[0],
        LogLine {
            at: Int(1767000000000),
            level: LogLevel::Error,
            source: Some("panic".into()),
            text: "a\nb".into(),
        }
    );
    both_ways::<SenjuToHub>(&page);

    for (said, of) in [
        ("offline", LogRefusal::Offline),
        ("unsupported", LogRefusal::Unsupported),
        ("invalid", LogRefusal::Invalid),
        ("off", LogRefusal::Off),
        ("unreadable", LogRefusal::Unreadable),
        ("timeout", LogRefusal::Timeout),
    ] {
        let refused = json!({ "type": "log.page", "requestId": "r1", "lines": [], "error": "e", "reason": said });
        let m: DaemonToHub = both_ways(&refused);
        assert!(matches!(m, DaemonToHub::LogPage { reason: Some(r), .. } if r == of));
        both_ways::<SenjuToHub>(&refused);
    }
}

#[test]
fn a_gasho_senju_says_that_it_sends_its_log_and_one_that_does_not_reads_as_before() {
    let status = json!({ "type": "status", "stopped": false, "screens": [], "canReadLogs": true });
    let m: SenjuToHub = both_ways(&status);
    assert!(matches!(
        m,
        SenjuToHub::Status {
            can_read_logs: Some(true),
            ..
        }
    ));
    let m: SenjuToHub = both_ways(&json!({ "type": "status", "stopped": false, "screens": [] }));
    assert!(matches!(
        m,
        SenjuToHub::Status {
            can_read_logs: None,
            ..
        }
    ));
    let info: SenjuInfo =
        both_ways(&json!({ "id": "d1", "name": "mac", "connected": true, "screens": [], "policy": "ask" }));
    assert_eq!(info.can_read_logs, None);
}
