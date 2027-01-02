// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// transcript.test.ts (4rtofl/Gasho.Legacy 8720bef), for what the daemon does with a session's transcript.
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{HubToDaemon, Int};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::super::{Daemon, FIRST_REFRESH_WAIT, new_session_for_tests};
use crate::acp_rpc::tests::until;
use crate::config::DaemonConfig;
use crate::launch::Launched;
use crate::screen::Screen;
use crate::terminal::{BoxFuture, HostHello, SessionTerminal, TerminalStart};
use crate::transcript::ClaudeState;

/// No terminal: the sessions here are not started from Gasho.
struct NoTerminals;

impl SessionTerminal for NoTerminals {
    fn start(&self, _: TerminalStart) -> BoxFuture<'_, Result<i64, String>> {
        Box::pin(async { Err("no terminal".into()) })
    }
    fn screen<'a>(&'a self, _: &'a str) -> BoxFuture<'a, Result<Screen, String>> {
        Box::pin(async { Err("no terminal".into()) })
    }
    fn keys<'a>(&'a self, _: &'a str, _: &'a [&'a str]) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("no terminal".into()) })
    }
    fn paste<'a>(&'a self, _: &'a str, _: &'a str) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async { Err("no terminal".into()) })
    }
    fn kill<'a>(&'a self, _: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
    fn live(&self) -> BoxFuture<'_, IndexMap<String, HostHello>> {
        Box::pin(async { IndexMap::new() })
    }
    fn zellij_sessions(&self) -> BoxFuture<'_, HashSet<String>> {
        Box::pin(async { HashSet::new() })
    }
    fn use_zellij(&self, _: &str) {}
}

/// A daemon whose Claude Code folder is `dir/claude`, and what it sends to the Gasho server.
fn daemon(dir: &Path) -> (Arc<Daemon>, UnboundedReceiver<String>) {
    daemon_listing(dir, "/bin/false")
}

/// A daemon as `daemon`, that lists the sessions with `claude_bin agents --json`.
fn daemon_listing(dir: &Path, claude_bin: &str) -> (Arc<Daemon>, UnboundedReceiver<String>) {
    daemon_of(dir, claude_bin, None)
}

/// A daemon as `daemon_listing`, with the mock agents on when `mock_home` (their folder) is given.
fn daemon_of(dir: &Path, claude_bin: &str, mock_home: Option<PathBuf>) -> (Arc<Daemon>, UnboundedReceiver<String>) {
    let cfg = DaemonConfig {
        hub_url: "ws://127.0.0.1:1".into(),
        server: None,
        machine_id: "m".into(),
        token: "t".into(),
        direct: false,
        hook_port: 0,
        hook_secret: None,
        claude_dir: dir.join("claude"),
        claude_bin: claude_bin.into(),
        codex_bin: dir.join("no-codex").to_string_lossy().into_owned(),
        agy_bin: "/nonexistent/gasho-test-agy".into(),
        qwen_bin: "/nonexistent/gasho-test-qwen".into(),
        codex_acp_bin: "/nonexistent/gasho-test-codex-acp".into(),
        agy_hooks_file: dir.join("agy-hooks.json"),
        agy_home: dir.join("agy-home"),
        codex_home: None,
        accounts_dir: None,
        automations_dir: None,
        reactions_dir: dir.join("reactions"),
        poll_interval_ms: 60_000,
        state_dir: dir.to_path_buf(),
        plugin_data_dir: dir.join("plugin-data"),
        plugin_cache_dir: dir.join("plugin-cache"),
        run_plugins: false,
        gh_bin: "gh".into(),
        attachments_dir: dir.join("attachments"),
        claude_tmp_dir: dir.join("claude-tmp"),
        hibernate_after_ms: None,
        mock_home,
    };
    let launched = Launched::new(
        Arc::new(NoTerminals),
        dir.join("managed.json"),
        "/x/gasho-terminal-host".into(),
        None,
    );
    let (hub, sent) = crate::hub_client::connected();
    (Daemon::new(cfg, launched, hub), sent)
}

/// `n` messages of about 3 KB, each followed by a line without an entry: 1,000 of them cross the 1 MB pieces read.
fn write_messages(file: &Path, n: usize) {
    let mut lines = String::new();
    for i in 0..n {
        let text = format!("{i} {}", "あ".repeat(1000 + (i % 13) * 7));
        lines.push_str(&json!({"type": "user", "uuid": format!("u{i}"), "message": {"content": text}}).to_string());
        lines.push('\n');
        lines.push_str(&json!({"type": "ai-title", "aiTitle": format!("t{i}")}).to_string());
        lines.push('\n');
    }
    std::fs::write(file, lines).unwrap();
}

/// Returns once the first read of the session's transcript has begun.
async fn first_read_begun(d: &Daemon, id: &str) {
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    while !d.reading.first_reading(id) {
        assert!(tokio::time::Instant::now() < end, "the read did not begin");
        tokio::task::yield_now().await;
    }
}

// transcript.test.ts:207
#[tokio::test]
async fn a_page_asked_for_while_the_daemon_first_reads_the_transcript_waits_for_the_read() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    write_messages(&projects.join("s1.jsonl"), 1000);
    let (d, mut sent) = daemon(dir);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", &dir.to_string_lossy()));

    let following = tokio::spawn({
        let d = d.clone();
        async move { d.follow("s1", ClaudeState::default()).await }
    });
    // The first read has begun: the page waits until it is done.
    first_read_begun(&d, "s1").await;
    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "r1".into(),
        session_id: "s1".into(),
        before: None,
        limit: Int(80),
        turns: None,
    });
    let page = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "transcript.page" {
                return m;
            }
        }
    })
    .await
    .expect("a page");
    assert_eq!(
        (page["start"].clone(), page["total"].clone()),
        (json!(920), json!(1000))
    );
    following.await.unwrap();
}

/// The first message of each type in `kinds` sent to the Gasho server, by type.
async fn first_of(sent: &mut UnboundedReceiver<String>, kinds: &[&str]) -> HashMap<String, Value> {
    let mut found = HashMap::new();
    while found.len() < kinds.len() {
        let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
        let kind = m["type"].as_str().unwrap_or_default().to_string();
        if kinds.contains(&kind.as_str()) {
            found.entry(kind).or_insert(m);
        }
    }
    found
}

// gasho-daemon connects to the Gasho server before it first reads its sessions, and the browsers read the open
// sessions again as soon as it connects (4rtofl/Gasho.Daemon#68).
#[tokio::test]
async fn what_is_read_of_a_session_before_the_first_refresh_is_answered_after_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    write_messages(&projects.join("s1.jsonl"), 10);
    let agents = dir.join("agents.json");
    std::fs::write(&agents, json!([{"sessionId": "s1", "cwd": dir}]).to_string()).unwrap();
    // `claude agents` takes a while, as on a busy machine.
    let claude = dir.join("claude-bin");
    crate::util::write_program(&claude, &format!("#!/bin/sh\nsleep 0.5\ncat '{}'\n", agents.display()));
    let (d, mut sent) = daemon_listing(dir, &claude.to_string_lossy());
    d.start_refreshing();
    d.refresh_now.notify_one();

    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "r1".into(),
        session_id: "s1".into(),
        before: None,
        limit: Int(80),
        turns: None,
    });
    d.on_hub_message(HubToDaemon::DirGet {
        request_id: "r2".into(),
        session_id: "s1".into(),
        path: String::new(),
    });
    d.on_hub_message(HubToDaemon::MediaGet {
        request_id: "r3".into(),
        session_id: "s1".into(),
        path: agents.to_string_lossy().into_owned(),
        offset: Int(0),
        length: Int(1),
    });
    let answers = tokio::time::timeout(
        Duration::from_secs(10),
        first_of(&mut sent, &["transcript.page", "dir", "media"]),
    )
    .await
    .expect("the answers");
    let page = &answers["transcript.page"];
    assert_eq!((page["error"].clone(), page["total"].clone()), (Value::Null, json!(10)));
    assert_eq!(answers["dir"]["error"], Value::Null);
    assert_eq!(answers["media"]["error"], Value::Null, "a file in the session's folder");
}

#[tokio::test(start_paused = true)]
async fn a_session_not_known_is_told_not_found_before_the_gasho_server_gives_up_on_a_first_refresh_that_does_not_end() {
    let tmp = tempfile::tempdir().unwrap();
    // No refresh runs.
    let (d, mut sent) = daemon(tmp.path());
    let at = tokio::time::Instant::now();
    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "r1".into(),
        session_id: "s1".into(),
        before: None,
        limit: Int(80),
        turns: None,
    });
    let page = first_of(&mut sent, &["transcript.page"])
        .await
        .remove("transcript.page")
        .unwrap();
    assert_eq!(page["error"], "session not found");
    // The Gasho server waits 15 s for an answer.
    assert!((FIRST_REFRESH_WAIT..Duration::from_secs(15)).contains(&at.elapsed()));
}

#[tokio::test(start_paused = true)]
async fn after_the_first_refresh_a_session_not_known_is_told_not_found_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(tmp.path());
    d.state.lock().unwrap().refreshed = true;
    let at = tokio::time::Instant::now();
    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "r1".into(),
        session_id: "s1".into(),
        before: None,
        limit: Int(80),
        turns: None,
    });
    let page = first_of(&mut sent, &["transcript.page"])
        .await
        .remove("transcript.page")
        .unwrap();
    assert_eq!(page["error"], "session not found");
    assert_eq!(at.elapsed(), Duration::ZERO);
}

/// The uuids of the entries sent in transcript.append since the last look.
fn appended(sent: &mut UnboundedReceiver<String>) -> Vec<String> {
    let mut uuids = Vec::new();
    while let Ok(m) = sent.try_recv() {
        let m: Value = serde_json::from_str(&m).unwrap();
        if m["type"] == "transcript.append" {
            for e in m["entries"].as_array().unwrap() {
                uuids.push(e["uuid"].as_str().unwrap().to_string());
            }
        }
    }
    uuids
}

/// A daemon following s1, whose transcript has one entry already sent, and a way to append an entry to it.
async fn following_s1(dir: &Path) -> (Arc<Daemon>, UnboundedReceiver<String>, impl Fn(&str)) {
    following_s1_with(dir, "/bin/false").await
}

/// As `following_s1`, with this Claude Code.
async fn following_s1_with(dir: &Path, claude_bin: &str) -> (Arc<Daemon>, UnboundedReceiver<String>, impl Fn(&str)) {
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    let file = projects.join("s1.jsonl");
    write_messages(&file, 1);
    let (d, mut sent) = daemon_listing(dir, claude_bin);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", &dir.to_string_lossy()));
    d.follow("s1", ClaudeState::default()).await;
    appended(&mut sent);
    let write = move |uuid: &str| {
        use std::io::Write;
        let line = json!({"type": "user", "uuid": uuid, "message": {"content": uuid}});
        let mut f = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        writeln!(f, "{line}").unwrap();
    };
    (d, sent, write)
}

// 4rtofl/Gasho.Epic#49
#[tokio::test(start_paused = true)]
async fn the_hooks_before_a_write_have_the_transcript_read_200_ms_after_the_first_and_after_the_last() {
    let tmp = tempfile::tempdir().unwrap();
    let (d, mut sent, write) = following_s1(tmp.path()).await;
    let hook = |event: &str| d.on_hook(&json!({"hook_event_name": event, "session_id": "s1", "cwd": "/w"}));

    // No poll every second here: only the hooks have the transcript read.
    hook("Notification");
    write("a");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(appended(&mut sent), Vec::<String>::new());

    hook("UserPromptSubmit");
    tokio::time::sleep(Duration::from_millis(100)).await;
    hook("PostToolUse");
    hook("Stop");
    tokio::time::sleep(Duration::from_millis(99)).await;
    assert_eq!(appended(&mut sent), Vec::<String>::new());
    tokio::time::sleep(Duration::from_millis(2)).await;
    assert_eq!(appended(&mut sent), ["a"]);
    // The hooks that came meanwhile have one more read, 200 ms after the last of them.
    write("b");
    tokio::time::sleep(Duration::from_millis(98)).await;
    assert_eq!(appended(&mut sent), Vec::<String>::new());
    tokio::time::sleep(Duration::from_millis(2)).await;
    assert_eq!(appended(&mut sent), ["b"]);
    // And no more than that.
    write("c");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(appended(&mut sent), Vec::<String>::new());
    hook("PostToolUseFailure");
    tokio::time::sleep(Duration::from_millis(201)).await;
    assert_eq!(appended(&mut sent), ["c"]);
}

// 4rtofl/Gasho.Epic#49
#[tokio::test(start_paused = true)]
async fn the_answer_written_after_the_read_for_an_earlier_hook_is_sent_200_ms_after_its_stop() {
    let tmp = tempfile::tempdir().unwrap();
    let (d, mut sent, write) = following_s1(tmp.path()).await;
    let hook = |event: &str| d.on_hook(&json!({"hook_event_name": event, "session_id": "s1", "cwd": "/w"}));

    hook("PostToolUse");
    tokio::time::sleep(Duration::from_millis(150)).await;
    hook("Stop");
    tokio::time::sleep(Duration::from_millis(51)).await;
    assert_eq!(appended(&mut sent), Vec::<String>::new());
    // The answer is written at 230 ms, after the read for the PostToolUse.
    tokio::time::sleep(Duration::from_millis(29)).await;
    write("answer");
    tokio::time::sleep(Duration::from_millis(119)).await;
    assert_eq!(appended(&mut sent), Vec::<String>::new());
    tokio::time::sleep(Duration::from_millis(2)).await;
    assert_eq!(appended(&mut sent), ["answer"]);
}

// tokens.test.ts:217
#[tokio::test]
async fn a_fork_removed_and_opened_again_from_the_history_still_leaves_out_the_conversation_it_was_forked_from() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    let reply = |id: &str, at: &str| {
        json!({ "type": "assistant", "timestamp": at, "message": { "id": id, "model": "claude-opus-5-5", "usage": { "input_tokens": 1100 }, "content": [{ "type": "text", "text": "はい" }] } })
            .to_string()
    };
    std::fs::write(
        projects.join("fork.jsonl"),
        format!(
            "{}\n{}\n",
            reply("m1", "2026-11-18T01:00:00Z"),
            reply("m2", "2026-11-18T02:30:00Z")
        ),
    )
    .unwrap();
    let forked_at = crate::js::date_parse("2026-11-18T02:00:00Z").unwrap();
    let mut earlier = crate::token_days::TokenDays::new(dir.join("token-days.json"));
    earlier.remember_fork("fork", forked_at);
    earlier.save(crate::util::now_ms());

    let (d, _sent) = daemon(dir);
    // As resume records it: nothing in the session's own record says that it is a fork.
    d.managed().add(crate::managed::ManagedSession::new(
        "fork",
        "t",
        1,
        &dir.to_string_lossy(),
        "fork",
    ));
    let mut info = new_session_for_tests("fork", &dir.to_string_lossy());
    info.status = gasho_protocol::SessionStatus::Busy;
    d.state.lock().unwrap().tracked.insert("fork".into(), info);
    d.follow("fork", ClaudeState::default()).await;
    d.count_tokens(None).await;
    let all: Vec<(String, i64)> = d
        .token_days_for_tests()
        .all(crate::util::now_ms())
        .into_iter()
        .map(|t| (t.0.0, t.0.1.0))
        .collect();
    assert_eq!(all, [("2026-11-18".to_string(), 1100)]);
}

/// The `media` reply to a media.get of `path` from `offset`, as the Gasho server asks for it.
async fn media_of(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, path: &str, offset: i64) -> Value {
    d.on_hub_message(HubToDaemon::MediaGet {
        request_id: format!("r{offset}"),
        session_id: "s1".into(),
        path: path.into(),
        offset: Int(offset),
        length: Int(crate::media::MAX_MEDIA_PART),
    });
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == "media" {
                return m;
            }
        }
    })
    .await
    .expect("a media reply")
}

/// The whole of a file, part by part as the Gasho server reads it, and the type it was told.
async fn whole_of(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, path: &str) -> (String, Vec<u8>) {
    use base64::Engine;
    let mut bytes = Vec::new();
    loop {
        let m = media_of(d, sent, path, bytes.len() as i64).await;
        let media = &m["media"];
        assert!(media.is_object(), "{path}: {m}");
        let part = base64::engine::general_purpose::STANDARD
            .decode(media["data"].as_str().unwrap())
            .unwrap();
        bytes.extend_from_slice(&part);
        if part.is_empty() || bytes.len() as i64 >= media["size"].as_i64().unwrap() {
            return (media["mime"].as_str().unwrap().to_string(), bytes);
        }
    }
}

#[tokio::test]
async fn any_file_claude_sent_is_read_whole_and_no_other() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    // A zip of more than one part, and a few smaller files.
    let zip: Vec<u8> = (0..(crate::media::MAX_MEDIA_PART as usize * 2 + 123))
        .map(|i| (i * 7 % 251) as u8)
        .collect();
    let files: [(&str, Vec<u8>); 4] = [
        ("a.zip", zip),
        ("b.pdf", b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n".to_vec()),
        ("c.csv", "名前,数\nあ,1\n".as_bytes().to_vec()),
        ("shot.png", b"\x89PNG\r\n\x1a\n".to_vec()),
    ];
    for (name, bytes) in &files {
        std::fs::write(work.join(name), bytes).unwrap();
    }
    // Claude sends files from anywhere: its scratchpad is out of the session's folder.
    let scratchpad = dir.join("scratchpad");
    std::fs::create_dir_all(&scratchpad).unwrap();
    std::fs::write(scratchpad.join("sent.zip"), b"PK").unwrap();
    std::fs::write(scratchpad.join("secret.txt"), b"x").unwrap();
    std::os::unix::fs::symlink(scratchpad.join("sent.zip"), work.join("latest.zip")).unwrap();
    let scratchpad_s = scratchpad.to_string_lossy().into_owned();
    let work_s = work.to_string_lossy().into_owned();
    let call = json!({ "type": "assistant", "cwd": work_s, "message": { "content": [{
        "type": "tool_use", "id": "f1", "name": "SendUserFile",
        "input": { "files": [
            "a.zip", "b.pdf", format!("{work_s}/c.csv"), "shot.png", format!("{scratchpad_s}/sent.zip"), "latest.zip"
        ] }
    }] } });
    std::fs::write(projects.join("s1.jsonl"), format!("{call}\n")).unwrap();

    let (d, mut sent) = daemon(dir);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", &work_s));
    d.follow("s1", ClaudeState::default()).await;

    for (name, bytes) in &files {
        let path = format!("{work_s}/{name}");
        let (mime, got) = whole_of(&d, &mut sent, &path).await;
        let want = if *name == "shot.png" {
            "image/png"
        } else {
            "application/octet-stream"
        };
        assert_eq!(mime, want, "{name}");
        assert!(got == *bytes, "{name}: the bytes differ");
    }
    // Out of the session's folder, and by a link there that points out of it.
    for path in [format!("{scratchpad_s}/sent.zip"), format!("{work_s}/latest.zip")] {
        let (_, got) = whole_of(&d, &mut sent, &path).await;
        assert_eq!(got, b"PK", "{path}");
    }
    // A file the conversation did not send is not read, though it is next to one it sent.
    let m = media_of(&d, &mut sent, &format!("{scratchpad_s}/secret.txt"), 0).await;
    assert_eq!(
        (m["media"].clone(), m["error"].clone()),
        (Value::Null, json!(NOT_SHOWN))
    );
}

/// Why media.get reads no file that is neither sent, attached nor in the session's folder.
const NOT_SHOWN: &str = "この会話で Claude が送ったファイルでも、添付したファイルでも、セッションのフォルダーの中のファイルでもありません。";

// 4rtofl/Gasho.Epic#1260
#[tokio::test]
async fn a_file_in_the_sessions_folder_is_read_part_by_part() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let work = dir.join("work");
    std::fs::create_dir_all(work.join("out")).unwrap();
    // More than one part.
    let zip: Vec<u8> = (0..(crate::media::MAX_MEDIA_PART as usize + 123))
        .map(|i| (i * 7 % 251) as u8)
        .collect();
    std::fs::write(work.join("out/資料 1.zip"), &zip).unwrap();
    std::os::unix::fs::symlink("out", work.join("latest")).unwrap();
    // An image kept by another name, as some tools keep the files of a folder.
    std::fs::write(work.join("out/3f2a"), b"\x89PNG\r\n\x1a\n").unwrap();
    std::os::unix::fs::symlink("3f2a", work.join("out/logo.png")).unwrap();
    // A session started in a folder by a link to it, as one in /tmp is on macOS.
    std::os::unix::fs::symlink(&work, dir.join("linked")).unwrap();
    // A name written on another OS, which is no UTF-8 (macOS takes none).
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::OsStr::from_bytes(b"\x8e\x91\x97\xbf.zip");
        std::fs::write(work.join(name), b"PK").unwrap();
        std::os::unix::fs::symlink(name, work.join("old.zip")).unwrap();
    }
    for (cwd, other) in [("work", "linked"), ("linked", "work")] {
        let [cwd, other] = [cwd, other].map(|folder| dir.join(folder).to_string_lossy().into_owned());
        let (d, mut sent) = daemon(dir);
        follow_s1(&d, &cwd).await;
        // By its own path, by a link that stays in the folder, and by the folder's other path.
        for path in [
            format!("{cwd}/out/資料 1.zip"),
            format!("{cwd}/latest/資料 1.zip"),
            format!("{other}/out/資料 1.zip"),
        ] {
            let (mime, got) = whole_of(&d, &mut sent, &path).await;
            assert_eq!(mime, "application/octet-stream", "{path}");
            assert!(got == zip, "{path}: the bytes differ");
            let m = media_of(&d, &mut sent, &path, crate::media::MAX_MEDIA_PART).await;
            assert_eq!(m["media"]["size"], json!(zip.len()), "{path}");
            assert_eq!(m["media"]["offset"], json!(crate::media::MAX_MEDIA_PART), "{path}");
            assert!(m["media"]["mtime"].as_i64().unwrap() > 0, "{path}");
        }
        let (mime, _) = whole_of(&d, &mut sent, &format!("{cwd}/out/logo.png")).await;
        assert_eq!(mime, "image/png", "by the name asked for");
        #[cfg(target_os = "linux")]
        assert_eq!(whole_of(&d, &mut sent, &format!("{cwd}/old.zip")).await.1, b"PK");
    }
}

// 4rtofl/Gasho.Epic#1260
#[tokio::test(start_paused = true)]
async fn a_file_is_read_or_refused_before_the_gasho_server_gives_up_on_a_first_refresh_that_does_not_end() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (work, attachments) = (dir.join("work"), dir.join("attachments").join("s1"));
    for folder in [&work, &attachments] {
        std::fs::create_dir_all(folder).unwrap();
        std::fs::write(folder.join("a.zip"), b"PK").unwrap();
    }
    let work_s = work.to_string_lossy().into_owned();
    // No refresh runs.
    let (d, mut sent) = daemon(dir);
    // It had the id s0 before /clear, by which the Gasho server goes on asking for the rest of a file.
    let mut s1 = crate::managed::ManagedSession::new("s1", "t1", 0, &work_s, "s1");
    s1.previous_ids = Some(vec!["s0".into()]);
    d.managed().add(s1);
    d.codex.wait_for_tests("thread-1", &work_s, "一つ目");
    let ask = |session: &str, path: &Path| {
        d.on_hub_message(HubToDaemon::MediaGet {
            request_id: "r".into(),
            session_id: session.into(),
            path: path.to_string_lossy().into_owned(),
            offset: Int(0),
            length: Int(2),
        });
        tokio::time::Instant::now()
    };
    // What the user attached, and a file in the folder of a session started from Gasho or of one of Codex, which are
    // known without a refresh.
    for (session, folder) in [("s1", &attachments), ("s1", &work), ("s0", &work), ("thread-1", &work)] {
        let at = ask(session, &folder.join("a.zip"));
        let m = first_of(&mut sent, &["media"]).await.remove("media").unwrap();
        assert_eq!(m["media"]["size"], json!(2), "{session}: {m}");
        assert!(at.elapsed() < FIRST_REFRESH_WAIT, "{session}");
    }
    // The Gasho server waits 15 s for an answer.
    const GIVEN_UP: Duration = Duration::from_secs(15);
    let at = ask("s2", &work.join("a.zip"));
    let m = first_of(&mut sent, &["media"]).await.remove("media").unwrap();
    assert_eq!(m["notFound"], json!(true), "{m}");
    assert!((FIRST_REFRESH_WAIT..GIVEN_UP).contains(&at.elapsed()));

    // One the refresh comes to meanwhile, whose long transcript it reads for longer: its folder is known.
    ask("s3", &work.join("a.zip"));
    tokio::time::sleep(Duration::from_secs(1)).await;
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s3".into(), new_session_for_tests("s3", &work_s));
    d.conversation("s3");
    let (_reading, ended) = tokio::sync::watch::channel(());
    d.reading.first_reads.lock().unwrap().insert("s3".into(), ended);
    let answer = tokio::time::timeout(GIVEN_UP - Duration::from_secs(1), first_of(&mut sent, &["media"])).await;
    let m = answer
        .expect("not waited for till its transcript is read")
        .remove("media")
        .unwrap();
    assert_eq!(m["media"]["size"], json!(2), "{m}");
}

// 4rtofl/Gasho.Epic#1260
#[tokio::test]
async fn nothing_out_of_the_sessions_folder_is_read() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let work = dir.join("work");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    // The name of the second begins with the name of the session's folder.
    for folder in ["outside", "work-old"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
        std::fs::write(dir.join(folder).join("a.zip"), b"PK").unwrap();
    }
    symlink(dir.join("outside/a.zip"), work.join("file-link.zip")).unwrap();
    symlink(dir.join("outside"), work.join("folder-link")).unwrap();
    let (at, work_s) = (dir.to_string_lossy().into_owned(), work.to_string_lossy().into_owned());
    let (d, mut sent) = daemon(dir);
    follow_s1(&d, &work_s).await;
    for path in [
        format!("{at}/outside/a.zip"),
        format!("{at}/work-old/a.zip"),
        format!("{work_s}/../outside/a.zip"),
        format!("{work_s}/sub/../../outside/a.zip"),
        format!("{work_s}/file-link.zip"),
        format!("{work_s}/folder-link/a.zip"),
        // Whether a file is there is not told of one out of the folder.
        format!("{at}/outside/gone.zip"),
    ] {
        let m = media_of(&d, &mut sent, &path, 0).await;
        assert_eq!(
            (m["media"].clone(), m["error"].clone(), m["notFound"].clone()),
            (Value::Null, json!(NOT_SHOWN), Value::Null),
            "{path}"
        );
    }
}

// 4rtofl/Gasho.Epic#1260
#[tokio::test]
async fn a_file_gone_from_the_sessions_folder_is_not_found_and_a_folder_or_a_fifo_in_it_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let work = dir.join("work");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    let fifo = std::ffi::CString::new(work.join("pipe.zip").to_str().unwrap()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let work_s = work.to_string_lossy().into_owned();
    let (d, mut sent) = daemon(dir);
    follow_s1(&d, &work_s).await;
    let m = media_of(&d, &mut sent, &format!("{work_s}/gone.zip"), 0).await;
    assert_eq!(
        (m["error"].clone(), m["notFound"].clone()),
        (json!("ファイルがありません（消されたか、移された）。"), json!(true))
    );
    // media_of gives up when no answer comes.
    for name in ["sub", "pipe.zip"] {
        let m = media_of(&d, &mut sent, &format!("{work_s}/{name}"), 0).await;
        assert_eq!(
            (m["media"].clone(), m["error"].clone()),
            (Value::Null, json!("ふつうのファイルではありません。")),
            "{name}"
        );
    }
    let m = media_of(&d, &mut sent, &work_s, 0).await;
    assert_eq!(m["media"], Value::Null, "the session's folder itself");
}

// The mock of Claude Code (mock_agents/claude.rs) sends its sample files as Claude Code does: the files it put in
// its folder are read whole by media.get, and no other file of that folder (4rtofl/Gasho.Daemon#216).
#[tokio::test]
async fn the_files_the_mock_of_claude_code_sends_are_read_whole_and_no_other() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let work_s = work.to_string_lossy().into_owned();
    let files = dir.join("mock-agents").join("files");
    crate::mock_agents::claude::run_for_tests(&projects.join("s1.jsonl"), "s1", &work_s, &files, "/mock:files");
    std::fs::write(files.join("other.txt"), b"x").unwrap();

    let (d, mut sent) = daemon(dir);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", &work_s));
    d.follow("s1", ClaudeState::default()).await;
    let samples = crate::mock_agents::scenario::SAMPLES;
    assert_eq!(samples.len(), 4);
    for (name, bytes) in samples {
        let path = files.join(name).to_string_lossy().into_owned();
        let (mime, got) = whole_of(&d, &mut sent, &path).await;
        let want = match crate::media::extname(name) {
            ".png" => "image/png",
            ".mp4" => "video/mp4",
            _ => "application/octet-stream",
        };
        assert_eq!(mime, want, "{name}");
        assert!(got == *bytes, "{name}: the bytes differ");
    }
    let m = media_of(&d, &mut sent, &files.join("other.txt").to_string_lossy(), 0).await;
    assert_eq!(m["media"], Value::Null);
}

/// Has `d` follow s1, a session in `cwd`.
async fn follow_s1(d: &Arc<Daemon>, cwd: &str) {
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", cwd));
    d.follow("s1", ClaudeState::default()).await;
}

/// A page of s1's conversation, as the screen reads it: the latest (`before` None), or the one before `before`.
async fn page_of(d: &Arc<Daemon>, sent: &mut UnboundedReceiver<String>, before: Option<i64>) -> Value {
    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "r".into(),
        session_id: "s1".into(),
        before: before.map(Int),
        limit: Int(80),
        turns: Some(true),
    });
    first_of(sent, &["transcript.page"])
        .await
        .remove("transcript.page")
        .unwrap()
}

// /mock:older-page-error (4rtofl/Gasho.Epic#1004): with the mocks on, the read of an older page that the mock of
// Claude Code made fail fails once; the latest page and the read after it go through. With the real agents, the daemon
// does not look for the mark.
#[tokio::test]
async fn the_older_page_the_mock_made_fail_fails_once_with_the_mocks_on_and_not_without_them() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let work_s = work.to_string_lossy().into_owned();
    let home = dir.join("mock-agents");
    // The scenario's turn, then another: the second page.
    for prompt in ["/mock:older-page-error", "/mock:plain"] {
        crate::mock_agents::claude::run_for_tests(
            &projects.join("s1.jsonl"),
            "s1",
            &work_s,
            &home.join("files"),
            prompt,
        );
    }

    let (d, mut sent) = daemon_of(dir, "/bin/false", Some(home.clone()));
    follow_s1(&d, &work_s).await;
    let latest = page_of(&d, &mut sent, None).await;
    assert_eq!(latest["error"], Value::Null);
    // The first turn begins before the latest page, the second in it: the screen reads back to the first.
    let start = latest["start"].as_i64().unwrap();
    assert_eq!(latest["turns"][0]["index"], 0);
    assert!(start > 0, "{start}");
    assert!(latest["turns"][1]["index"].as_i64().unwrap() >= start);
    let failed = page_of(&d, &mut sent, Some(start)).await;
    let error = failed["error"].as_str().unwrap();
    assert!(
        error.contains("古いページの読み込みを一度だけ失敗させました"),
        "{error}"
    );
    let again = page_of(&d, &mut sent, Some(start)).await;
    assert_eq!(
        (again["error"].clone(), again["start"].clone()),
        (Value::Null, json!(0))
    );

    crate::mock_agents::fail_older_page(&home, "s1", "x").unwrap();
    let (real, mut real_sent) = daemon(dir);
    follow_s1(&real, &work_s).await;
    let page = page_of(&real, &mut real_sent, Some(start)).await;
    assert_eq!((page["error"].clone(), page["start"].clone()), (Value::Null, json!(0)));
    assert_eq!(
        crate::mock_agents::take_older_page_error(&home, "s1").as_deref(),
        Some("x")
    );
}

// 4rtofl/Gasho.Daemon#133
#[tokio::test]
async fn a_file_attached_in_the_conversation_is_read_from_the_sessions_attachment_folders_only() {
    use std::os::unix::fs::symlink;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let attachments = dir.join("attachments");
    // s1 had the id s0 before /clear; s2 is another session.
    for id in ["s0", "s1", "s2"] {
        std::fs::create_dir_all(attachments.join(id)).unwrap();
    }
    let png = b"\x89PNG\r\n\x1a\n".to_vec();
    let at = |id: &str, name: &str| attachments.join(id).join(name).to_string_lossy().into_owned();
    std::fs::write(at("s1", "20261208T090000-1-shot.png"), &png).unwrap();
    std::fs::write(at("s0", "20261207T090000-1-old.png"), &png).unwrap();
    std::fs::write(at("s2", "20261208T090000-1-other.png"), &png).unwrap();
    let secret = dir.join("secret.png").to_string_lossy().into_owned();
    std::fs::write(&secret, &png).unwrap();
    symlink(&secret, at("s1", "link.png")).unwrap();
    symlink(attachments.join("s2"), at("s1", "sub")).unwrap();
    let work_s = work.to_string_lossy().into_owned();
    let message = json!({ "type": "user", "cwd": work_s, "message": {
        "content": format!("見て\n\n@{} ", at("s1", "20261208T090000-1-shot.png"))
    } });
    std::fs::write(projects.join("s1.jsonl"), format!("{message}\n")).unwrap();

    let (d, mut sent) = daemon(dir);
    let mut m = crate::managed::ManagedSession::new("s1", "t1", 0, &work_s, "s1");
    m.previous_ids = Some(vec!["s0".into()]);
    d.managed().add(m);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", &work_s));
    d.follow("s1", ClaudeState::default()).await;

    for path in [
        at("s1", "20261208T090000-1-shot.png"),
        at("s0", "20261207T090000-1-old.png"),
    ] {
        let (mime, got) = whole_of(&d, &mut sent, &path).await;
        assert_eq!((mime.as_str(), got), ("image/png", png.clone()), "{path}");
    }
    // Another session's, one out of the folders, and those a ".." or a link takes out of them.
    for path in [
        at("s2", "20261208T090000-1-other.png"),
        secret,
        format!("{}/../s2/20261208T090000-1-other.png", at("s1", "")),
        at("s1", "link.png"),
        format!("{}/20261208T090000-1-other.png", at("s1", "sub")),
    ] {
        let m = media_of(&d, &mut sent, &path, 0).await;
        assert_eq!(
            (m["media"].clone(), m["error"].clone()),
            (Value::Null, json!(NOT_SHOWN)),
            "{path}"
        );
    }
    let m = media_of(&d, &mut sent, &at("s1", "gone.png"), 0).await;
    assert_eq!(
        (m["error"].clone(), m["notFound"].clone()),
        (json!("ファイルがありません（消されたか、移された）。"), json!(true))
    );
}

#[tokio::test]
async fn a_fifo_claude_sent_is_not_waited_for() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    // FIFOs with the name of an image and with none: opening one would wait for a writer.
    for name in ["x.png", "noext"] {
        let c = std::ffi::CString::new(work.join(name).to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "{name}");
    }
    std::fs::write(work.join("shot.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    let work_s = work.to_string_lossy().into_owned();
    let call = json!({ "type": "assistant", "cwd": work_s, "message": { "content": [{
        "type": "tool_use", "id": "f1", "name": "SendUserFile",
        "input": { "files": ["x.png", "noext", "shot.png"] }
    }] } });
    std::fs::write(projects.join("s1.jsonl"), format!("{call}\n")).unwrap();

    let (d, mut sent) = daemon(dir);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", &work_s));
    d.follow("s1", ClaudeState::default()).await;

    for name in ["x.png", "noext"] {
        // media_of gives up when no answer comes.
        let m = media_of(&d, &mut sent, &format!("{work_s}/{name}"), 0).await;
        assert_eq!(
            (m["media"].clone(), m["error"].clone()),
            (Value::Null, json!("ふつうのファイルではありません。")),
            "{name}"
        );
    }
    // A plain file is read as before.
    let (mime, got) = whole_of(&d, &mut sent, &format!("{work_s}/shot.png")).await;
    assert_eq!(
        (mime.as_str(), got.as_slice()),
        ("image/png", &b"\x89PNG\r\n\x1a\n"[..])
    );
}

// 4rtofl/Gasho.Epic#36
#[tokio::test]
async fn the_states_read_again_without_the_list_follow_a_transcript_written_since_and_let_ended_background_work_go() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    // Where Claude Code writes it: in the folder it makes of the session's folder.
    let projects = dir
        .join("claude")
        .join("projects")
        .join(crate::history::project_dir_name(&dir.to_string_lossy()));
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::create_dir_all(dir.join("claude").join("sessions")).unwrap();
    let (d, _sent) = daemon(dir);
    let pid = i64::from(std::process::id());
    let mut info = new_session_for_tests("s1", &dir.to_string_lossy());
    info.pid = Some(Int(pid));
    d.state.lock().unwrap().tracked.insert("s1".into(), info);
    let state = |status: &str, at: i64| {
        let reg = json!({ "pid": pid, "sessionId": "s1", "status": status, "statusUpdatedAt": at });
        std::fs::write(
            dir.join("claude").join("sessions").join(format!("{pid}.json")),
            reg.to_string(),
        )
        .unwrap();
    };
    let background = || {
        let s = d.state.lock().unwrap();
        s.tracked["s1"].background.as_ref().map_or(0, Vec::len)
    };
    // 2026-11-14T16:13:41Z: Claude starts a shell in the background on the first message.
    let called = 1_794_672_821_000;
    state("idle", called - 60_000);
    d.read_statuses(None).await;
    let lines = [
        json!({ "type": "assistant", "uuid": "a-t1", "timestamp": "2026-11-14T16:13:41.000Z", "message": { "content": [{
            "type": "tool_use", "id": "t1", "name": "Bash",
            "input": { "command": "sleep 300", "description": "sleep", "run_in_background": true }
        }] } }),
        json!({ "type": "user", "uuid": "u-t1", "timestamp": "2026-11-14T16:13:42.000Z", "message": { "role": "user", "content": [{
            "type": "tool_result", "tool_use_id": "t1", "content": "Command running in background with ID: b1."
        }] }, "toolUseResult": { "backgroundTaskId": "b1" } }),
    ];
    std::fs::write(projects.join("s1.jsonl"), lines.map(|l| format!("{l}\n")).concat()).unwrap();
    state("busy", called + 1_000);
    d.read_statuses(None).await;
    d.poll_tails().await;
    assert_eq!(background(), 1);
    // Claude Code says nothing runs any more; the transcript has no notice of the end.
    state("idle", called + 60_000);
    d.read_statuses(None).await;
    assert_eq!(background(), 0);
    state("busy", called + 120_000);
    d.read_statuses(None).await;
    d.poll_tails().await;
    assert_eq!(background(), 0);
}

#[tokio::test]
async fn a_list_in_which_only_the_tokens_changed_waits_and_a_state_goes_at_once_with_them() {
    use gasho_protocol::{SessionStatus, TokenUsage};
    let tmp = tempfile::tempdir().unwrap();
    let (d, mut sent) = daemon(tmp.path());
    let tokens = |n: i64| TokenUsage {
        cache_read: Int(0),
        cache_write: Int(0),
        input: Int(n),
        output: Int(0),
    };
    let emit = |status: SessionStatus, n: i64| {
        {
            let mut s = d.state.lock().unwrap();
            s.refreshed = true;
            let mut info = new_session_for_tests("s1", "/x");
            info.status = status;
            info.tokens = Some(tokens(n));
            info.token_hours = Some(vec![(Int(0), tokens(n))]);
            s.tracked.insert("s1".into(), info);
        }
        d.emit_sessions();
    };
    let mut sent_now = || {
        let mut lists = Vec::new();
        while let Ok(m) = sent.try_recv() {
            let m: Value = serde_json::from_str(&m).unwrap();
            if m["type"] == "sessions" {
                let s = &m["sessions"][0];
                lists.push((
                    s["status"].clone(),
                    s["tokens"]["input"].clone(),
                    s["tokenHours"][0][1]["input"].clone(),
                ));
            }
        }
        lists
    };

    emit(SessionStatus::Busy, 1);
    assert_eq!(sent_now(), [(json!("busy"), json!(1), json!(1))]);
    emit(SessionStatus::Busy, 2);
    assert_eq!(sent_now(), []);
    // Once TOKENS_EVERY has passed since the last list sent, the next refresh sends the tokens.
    d.state.lock().unwrap().sent.at = std::time::Instant::now().checked_sub(super::super::TOKENS_EVERY);
    emit(SessionStatus::Busy, 3);
    assert_eq!(sent_now(), [(json!("busy"), json!(3), json!(3))]);
    // The end of the work goes at once, with the tokens held back.
    emit(SessionStatus::Busy, 4);
    assert_eq!(sent_now(), []);
    emit(SessionStatus::Idle, 5);
    assert_eq!(sent_now(), [(json!("idle"), json!(5), json!(5))]);
}

/// The messages of these types sent since the last look.
fn sent_of(sent: &mut UnboundedReceiver<String>, kinds: &[&str]) -> Vec<Value> {
    let mut found = Vec::new();
    while let Ok(m) = sent.try_recv() {
        let m: Value = serde_json::from_str(&m).unwrap();
        if kinds.contains(&m["type"].as_str().unwrap_or_default()) {
            found.push(m);
        }
    }
    found
}

// 4rtofl/Gasho.Epic#312
#[tokio::test(start_paused = true)]
async fn a_page_has_the_turns_of_the_whole_conversation_and_each_is_told_as_it_begins_and_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let (d, mut sent, write) = following_s1(tmp.path()).await;
    let get = |d: &Arc<Daemon>| {
        d.on_hub_message(HubToDaemon::TranscriptGet {
            request_id: "r".into(),
            session_id: "s1".into(),
            before: None,
            limit: Int(1),
            turns: Some(true),
        })
    };
    let page = async |sent: &mut UnboundedReceiver<String>| {
        first_of(sent, &["transcript.page"]).await["transcript.page"].clone()
    };

    // Also before the Gasho server tells any Beta feature (Stable): the turn that begins is told.
    write("a");
    d.on_hook(&json!({"hook_event_name": "UserPromptSubmit", "session_id": "s1", "cwd": "/w"}));
    tokio::time::sleep(Duration::from_millis(201)).await;
    let told = sent_of(&mut sent, &["transcript.turn"]);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["turn"]["uuid"], "a");

    // A page of one entry has them all.
    get(&d);
    let turns = page(&mut sent).await["turns"].clone();
    assert_eq!(
        turns
            .as_array()
            .unwrap()
            .iter()
            .map(|t| (t["index"].clone(), t["uuid"].clone()))
            .collect::<Vec<_>>(),
        [(json!(0), json!("u0")), (json!(1), json!("a"))]
    );

    // A turn that begins is told after the entry it begins with.
    write("b");
    d.on_hook(&json!({"hook_event_name": "UserPromptSubmit", "session_id": "s1", "cwd": "/w"}));
    tokio::time::sleep(Duration::from_millis(201)).await;
    let told: Vec<(Value, Value)> = sent_of(&mut sent, &["transcript.append", "transcript.turn"])
        .into_iter()
        .map(|m| (m["type"].clone(), m["turn"]["uuid"].clone()))
        .collect();
    assert_eq!(
        told,
        [
            (json!("transcript.append"), Value::Null),
            (json!("transcript.turn"), json!("b"))
        ]
    );

    // It ends with a reply that titles itself (a session started from Gasho): the title is told, and kept for the
    // pages.
    d.managed()
        .add(crate::managed::ManagedSession::new("s1", "t", 1, "/w", "s1"));
    d.on_hook(&json!({
        "hook_event_name": "Stop", "session_id": "s1", "cwd": "/w",
        "last_assistant_message": "✅ 完了: b をした\n\n本文",
    }));
    tokio::time::sleep(Duration::from_millis(201)).await;
    let told = sent_of(&mut sent, &["transcript.turn"]);
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0]["turn"]["uuid"], "b");
    assert_eq!(
        told[0]["turn"]["title"],
        json!({"text": "b をした", "state": "done", "by": "mark"})
    );
    get(&d);
    let turns = page(&mut sent).await["turns"].clone();
    assert_eq!(turns[2]["title"]["text"], "b をした");
    assert_eq!(turns[1]["title"], Value::Null);
}

/// A daemon following s1, whose Haiku titles every turn "a" once `dir/hold` is gone, and the turn of s1. Haiku makes
/// `dir/asked` as it starts.
async fn titled_by_haiku(dir: &Path) -> (Arc<Daemon>, UnboundedReceiver<String>, gasho_protocol::TranscriptTurn) {
    let claude = dir.join("claude-bin");
    let answer = json!({"type": "result", "is_error": false, "result": r#"{"title": "a", "state": "done"}"#});
    std::fs::write(dir.join("answer"), format!("{answer}\n")).unwrap();
    crate::util::write_program(
        &claude,
        &format!(
            "#!/bin/sh\ncat > '{0}/asked'\nwhile [ -e '{0}/hold' ]; do sleep 0.02; done\ncat '{0}/answer'\n",
            dir.display()
        ),
    );
    let (d, sent, _) = following_s1_with(dir, &claude.to_string_lossy()).await;
    let turn = d.turns_now("s1").await.unwrap().last().cloned().unwrap();
    (d, sent, turn)
}

/// The text of the title kept of a turn of s1.
fn title_kept(d: &Daemon, uuid: &str) -> Option<String> {
    d.reading.turn_titles.of("s1").get(uuid).map(|t| t.text.clone())
}

/// The titles told of the turns since the last look.
fn titles_told(sent: &mut UnboundedReceiver<String>) -> Vec<Value> {
    sent_of(sent, &["transcript.turn"])
        .into_iter()
        .map(|m| m["turn"]["title"]["text"].clone())
        .collect()
}

// 4rtofl/Gasho.Epic#1586: a Stop hook made Claude go on, and its last reply begins with a mark.
#[tokio::test]
async fn a_title_that_haiku_makes_of_an_earlier_reply_does_not_replace_the_one_of_the_last_replys_mark() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    std::fs::write(dir.join("hold"), "").unwrap();
    let (d, mut sent, turn) = titled_by_haiku(dir).await;
    tokio::join!(d.make_title("s1", turn.clone(), "直しました。", &[]), async {
        until(|| dir.join("asked").exists()).await;
        d.make_title("s1", turn.clone(), "✅ 完了: b", &[]).await;
        // Haiku answers after that.
        std::fs::remove_file(dir.join("hold")).unwrap();
    });
    assert_eq!(title_kept(&d, &turn.uuid).as_deref(), Some("b"));
    assert_eq!(titles_told(&mut sent), ["b"]);
}

// 4rtofl/Gasho.Epic#1586
#[tokio::test]
async fn a_title_replaced_before_it_is_told_is_not_told() {
    let tmp = tempfile::tempdir().unwrap();
    let (d, mut sent, turn) = titled_by_haiku(tmp.path()).await;
    // The conversation is being read: a title made meanwhile is kept, and told once the read ends.
    let shared = d.reading.get("s1").unwrap();
    let read = shared.lock().await;
    tokio::join!(
        d.make_title("s1", turn.clone(), "直しました。", &[]),
        async {
            until(|| title_kept(&d, &turn.uuid).as_deref() == Some("a")).await;
            d.make_title("s1", turn.clone(), "✅ 完了: b", &[]).await;
        },
        async {
            until(|| title_kept(&d, &turn.uuid).as_deref() == Some("b")).await;
            drop(read);
        }
    );
    assert_eq!(titles_told(&mut sent), ["b", "b"]);
}

// 4rtofl/Gasho.Epic#312
#[tokio::test]
async fn a_page_of_a_conversation_without_a_transcript_yet_has_no_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let (d, mut sent) = daemon(dir);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", &dir.to_string_lossy()));
    d.follow("s1", ClaudeState::default()).await;
    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "r".into(),
        session_id: "s1".into(),
        before: None,
        limit: Int(80),
        turns: Some(true),
    });
    let page = first_of(&mut sent, &["transcript.page"])
        .await
        .remove("transcript.page")
        .unwrap();
    // A list, empty: the screen pages the conversation, and its first turn, told once written, joins the list.
    assert_eq!(page["turns"], json!([]));
}

// 4rtofl/Gasho.Epic#639
#[tokio::test]
async fn ultracode_shown_on_the_screen_stays_until_the_transcript_records_a_switch_and_a_list_that_did_not_change_is_not_sent()
 {
    use gasho_protocol::EffortLevel;
    let tmp = tempfile::tempdir().unwrap();
    let (d, mut sent, _) = following_s1(tmp.path()).await;
    let file = tmp.path().join("claude").join("projects").join("p").join("s1.jsonl");
    let printed = |uuid: &str, text: &str| {
        use std::io::Write;
        let line = json!({"type": "system", "uuid": uuid, "content": format!("<local-command-stdout>{text}</local-command-stdout>")});
        let mut f = std::fs::OpenOptions::new().append(true).open(&file).unwrap();
        writeln!(f, "{line}").unwrap();
    };
    d.state.lock().unwrap().refreshed = true;
    let ultracode = |d: &Arc<Daemon>| d.state.lock().unwrap().tracked["s1"].ultracode;
    let lists = |sent: &mut UnboundedReceiver<String>| -> Vec<Value> {
        sent_of(sent, &["sessions"])
            .into_iter()
            .map(|m| m["sessions"][0]["ultracode"].clone())
            .collect()
    };
    // The states and the screen read again and again, as they are while the session waits.
    let read_again = |d: Arc<Daemon>, status: Option<(EffortLevel, bool)>, rule: Option<bool>| async move {
        for _ in 0..5 {
            d.screen_shows("s1", status, rule, false, None).await;
            d.emit_sessions();
            d.follow("s1", ClaudeState::default()).await;
            d.emit_sessions();
        }
    };

    // The prompt box shows without ultracode, and the transcript records no /effort ultracode: off, sent once.
    read_again(d.clone(), None, Some(false)).await;
    assert_eq!(ultracode(&d), Some(false));
    assert_eq!(lists(&mut sent), [json!(false)]);

    // /effort ultracode on: the transcript says so, and the screen too (on the line above the prompt box, then in the
    // rule above it).
    printed(
        "on",
        "Ultracode on (this session only): dynamic workflows on every task. Effort stays high.",
    );
    d.poll_tails().await;
    assert_eq!(ultracode(&d), Some(true));
    read_again(d.clone(), Some((EffortLevel::High, true)), Some(true)).await;
    read_again(d.clone(), None, Some(true)).await;
    assert_eq!(ultracode(&d), Some(true));
    assert_eq!(lists(&mut sent), [json!(true)]);

    // Switched off where the transcript records nothing: what the screen shows stays, and the transcript's on does not
    // come back.
    read_again(d.clone(), None, Some(false)).await;
    assert_eq!(ultracode(&d), Some(false));
    assert_eq!(lists(&mut sent), [json!(false)]);

    // /effort ultracode on again: a new record counts, though the one before said on too.
    printed(
        "on-again",
        "Ultracode on (this session only): dynamic workflows on every task. Effort stays high.",
    );
    d.poll_tails().await;
    assert_eq!(ultracode(&d), Some(true));
    // And /effort ultracode off, with the screen showing it off.
    printed("off", "Ultracode off. Effort stays high.");
    d.poll_tails().await;
    assert_eq!(ultracode(&d), Some(false));
    read_again(d.clone(), None, Some(false)).await;
    assert_eq!(lists(&mut sent), [json!(true), json!(false)]);
}

// 4rtofl/Gasho.Epic#913
#[tokio::test]
async fn a_hibernated_sessions_tokens_counted_once_it_slept_stay_as_they_were_and_are_not_read_again_until_it_is_back()
{
    use gasho_protocol::SessionStatus;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let cwd = dir.to_string_lossy().into_owned();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    let reply = |id: &str, ago_ms: i64, n: i64| {
        let at = crate::util::iso_time(crate::util::now_ms() - ago_ms);
        json!({ "type": "assistant", "timestamp": at, "message": { "id": id, "model": "claude-opus-5-5", "usage": { "input_tokens": n }, "content": [{ "type": "text", "text": "はい" }] } })
            .to_string()
    };
    let file = projects.join("s1.jsonl");
    std::fs::write(&file, format!("{}\n", reply("m1", 20 * 60_000, 1100))).unwrap();
    let (d, _sent) = daemon(dir);
    d.managed()
        .add(crate::managed::ManagedSession::new("s1", "t", 1, &cwd, "s1"));
    let mut info = new_session_for_tests("s1", &cwd);
    info.status = SessionStatus::Busy;
    d.state.lock().unwrap().tracked.insert("s1".into(), info);
    d.follow("s1", ClaudeState::default()).await;
    d.count_tokens(None).await;
    // It sleeps: its Claude Code has ended, and what it wrote last is counted once it stopped working.
    d.managed().get_mut("s1").unwrap().hibernated = Some(crate::managed::Hibernated::default());
    {
        let mut s = d.state.lock().unwrap();
        let info = s.tracked.get_mut("s1").unwrap();
        info.status = SessionStatus::Idle;
        info.pid = None;
    }
    append_line(&file, &reply("m2", 10 * 60_000, 2200));
    d.count_tokens(None).await;
    let counted = |d: &Arc<Daemon>| {
        let days: Vec<(String, i64)> = d
            .token_days_for_tests()
            .all(crate::util::now_ms())
            .into_iter()
            .map(|t| (t.0.0, t.0.1.0))
            .collect();
        let s = d.state.lock().unwrap();
        let info = &s.tracked["s1"];
        (
            days,
            serde_json::to_value(&info.tokens).unwrap(),
            serde_json::to_value(&info.token_hours).unwrap(),
        )
    };
    let slept = counted(&d);
    assert_eq!(slept.1["input"], 3300);
    assert_ne!(slept.2, Value::Null);
    // Nothing writes it while it sleeps; read again, this would be counted.
    append_line(&file, &reply("m3", 5 * 60_000, 4400));
    for _ in 0..3 {
        {
            let shared = d.reading.get("s1").unwrap();
            let mut c = shared.lock().await;
            c.tokens_at = None;
            c.tokens_due = true;
        }
        d.count_tokens(None).await;
        assert_eq!(counted(&d), slept);
    }
    // Back, it is counted again.
    d.managed().get_mut("s1").unwrap().hibernated = None;
    d.state.lock().unwrap().tracked.get_mut("s1").unwrap().status = SessionStatus::Busy;
    d.count_tokens(None).await;
    assert_eq!(counted(&d).1["input"], 7700);
}

fn append_line(file: &Path, line: &str) {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).open(file).unwrap();
    writeln!(f, "{line}").unwrap();
}

// 4rtofl/Gasho.Epic#913
#[tokio::test]
async fn a_session_without_a_transcript_has_the_usual_folder_looked_in_at_every_read_and_all_of_them_at_most_every_30_s()
 {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let cwd = dir.join("work").to_string_lossy().into_owned();
    let projects = dir.join("claude").join("projects");
    std::fs::create_dir_all(projects.join("p")).unwrap();
    let (d, _sent) = daemon(dir);
    for id in ["s1", "s2"] {
        d.state
            .lock()
            .unwrap()
            .tracked
            .insert(id.into(), new_session_for_tests(id, &cwd));
    }
    let followed = |d: Arc<Daemon>, id: &'static str| async move {
        d.follow(id, ClaudeState::default()).await;
        d.reading.get(id).unwrap().lock().await.transcript.clone()
    };
    assert_eq!(followed(d.clone(), "s1").await, None);
    assert_eq!(followed(d.clone(), "s2").await, None);
    // Written where Claude Code writes it, in the folder it makes of the session's folder: followed at the next read.
    let usual = projects.join(crate::history::project_dir_name(&cwd));
    std::fs::create_dir_all(&usual).unwrap();
    write_messages(&usual.join("s1.jsonl"), 1);
    assert_eq!(followed(d.clone(), "s1").await, Some(usual.join("s1.jsonl")));
    // In another folder: found once every folder is looked in again, at most every 30 s.
    write_messages(&projects.join("p").join("s2.jsonl"), 1);
    assert_eq!(followed(d.clone(), "s2").await, None);
    {
        let shared = d.reading.get("s2").unwrap();
        let mut c = shared.lock().await;
        let at = c.searched_at.unwrap();
        assert!(at.elapsed() < Duration::from_secs(30));
        c.searched_at = std::time::Instant::now().checked_sub(Duration::from_secs(31));
    }
    assert_eq!(
        followed(d.clone(), "s2").await,
        Some(projects.join("p").join("s2.jsonl"))
    );
}

// 4rtofl/Gasho.Epic#913
#[tokio::test]
async fn the_transcript_a_hook_names_is_followed_at_once_in_any_folder_of_claude_codes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let cwd = dir.join("work").to_string_lossy().into_owned();
    let projects = dir.join("claude").join("projects");
    std::fs::create_dir_all(projects.join("p")).unwrap();
    std::fs::create_dir_all(dir.join("elsewhere")).unwrap();
    let (d, _sent) = daemon(dir);
    for id in ["s1", "s2", "s3"] {
        d.state
            .lock()
            .unwrap()
            .tracked
            .insert(id.into(), new_session_for_tests(id, &cwd));
    }
    let followed = |d: Arc<Daemon>, id: &'static str| async move {
        d.follow(id, ClaudeState::default()).await;
        d.reading.get(id).unwrap().lock().await.transcript.clone()
    };
    let hook = |event: &str, id: &str, path: &Path| json!({ "hook_event_name": event, "session_id": id, "cwd": cwd, "transcript_path": path });
    for id in ["s1", "s2", "s3"] {
        assert_eq!(followed(d.clone(), id).await, None);
    }
    // SessionStart names it before it is written; UserPromptSubmit too.
    let first = projects.join("p").join("s1.jsonl");
    d.on_hook(&hook("SessionStart", "s1", &first));
    write_messages(&first, 1);
    assert_eq!(followed(d.clone(), "s1").await, Some(first));
    let second = projects.join("p").join("s2.jsonl");
    write_messages(&second, 1);
    d.on_hook(&hook("UserPromptSubmit", "s2", &second));
    assert_eq!(followed(d.clone(), "s2").await, Some(second));
    // Not one outside Claude Code's folders, nor one named after another session.
    let outside = dir.join("elsewhere").join("s3.jsonl");
    write_messages(&outside, 1);
    d.on_hook(&hook("UserPromptSubmit", "s3", &outside));
    let other = projects.join("p").join("s9.jsonl");
    write_messages(&other, 1);
    d.on_hook(&hook("UserPromptSubmit", "s3", &other));
    assert_eq!(followed(d.clone(), "s3").await, None);
}

/// The sessions in each sessions message sent since the last look, by id.
fn sessions_sent(sent: &mut UnboundedReceiver<String>) -> Vec<HashMap<String, Value>> {
    sent_of(sent, &["sessions"])
        .into_iter()
        .map(|m| {
            m["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| (i["sessionId"].as_str().unwrap().to_string(), i.clone()))
                .collect()
        })
        .collect()
}

// 4rtofl/Gasho.Daemon#281
#[tokio::test]
async fn the_other_sessions_states_are_sent_while_a_long_conversation_is_first_read_and_it_is_sent_once_read_with_its_title()
 {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    std::fs::create_dir_all(dir.join("claude").join("sessions")).unwrap();
    // About 25 MB: a piece of 1 MB is read at a time.
    let long = projects.join("a.jsonl");
    write_messages(&long, 8000);
    append_line(
        &long,
        &json!({"type": "user", "uuid": "ub", "gitBranch": "feat/a", "message": {"content": "x"}}).to_string(),
    );
    append_line(
        &long,
        &json!({"type": "assistant", "uuid": "aa", "message": {"model": "claude-opus-5-5", "content": [{"type": "text", "text": "はい"}]}})
            .to_string(),
    );
    write_messages(&projects.join("b.jsonl"), 1);
    let (d, mut sent) = daemon(dir);
    let state = |pid: i64, id: &str, status: &str| {
        let reg = json!({ "pid": pid, "sessionId": id, "status": status, "statusUpdatedAt": 1_794_672_821_000_i64 });
        std::fs::write(
            dir.join("claude").join("sessions").join(format!("{pid}.json")),
            reg.to_string(),
        )
        .unwrap();
    };
    let track = |id: &str, pid: i64| {
        let mut info = new_session_for_tests(id, &dir.to_string_lossy());
        info.pid = Some(Int(pid));
        d.state.lock().unwrap().tracked.insert(id.into(), info);
    };
    d.state.lock().unwrap().refreshed = true;
    track("b", 1002);
    state(1002, "b", "busy");
    d.follow("b", ClaudeState::default()).await;
    d.read_states(None).await;
    sessions_sent(&mut sent);

    // A is seen for the first time, and followed as a refresh does; its conversation is long.
    track("a", 1001);
    state(1001, "a", "busy");
    let following = tokio::spawn({
        let d = d.clone();
        async move { d.follow("a", ClaudeState::default()).await }
    });
    first_read_begun(&d, "a").await;
    state(1002, "b", "idle");
    d.read_states(None).await;
    assert!(
        d.reading.first_reading("a"),
        "the read of A ended before B's state was sent"
    );
    let lists = sessions_sent(&mut sent);
    let last = lists.last().expect("B's state");
    assert_eq!(last["b"]["status"], "idle");
    // A has none of what its conversation says yet: it is not sent until it is read.
    assert!(lists.iter().all(|l| !l.contains_key("a")));

    following.await.unwrap();
    d.emit_sessions();
    let lists = sessions_sent(&mut sent);
    let a = &lists.first().expect("A, once read")["a"];
    assert_eq!(
        (a["title"].clone(), a["gitBranch"].clone(), a["model"].is_string()),
        (json!("t7999"), json!("feat/a"), true)
    );
}

// 4rtofl/Gasho.Daemon#281
#[tokio::test]
async fn a_follow_that_comes_while_the_transcript_is_first_read_does_not_read_it_again() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let projects = dir.join("claude").join("projects").join("p");
    std::fs::create_dir_all(&projects).unwrap();
    write_messages(&projects.join("s1.jsonl"), 1000);
    let (d, _sent) = daemon(dir);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", &dir.to_string_lossy()));
    let title = || d.state.lock().unwrap().tracked["s1"].title.clone();

    let following = tokio::spawn({
        let d = d.clone();
        async move { d.follow("s1", ClaudeState::default()).await }
    });
    first_read_begun(&d, "s1").await;
    // One that does not wait (the states read again) gives the read its state and returns at once.
    let busy = ClaudeState {
        status: Some("busy".into()),
        at: None,
    };
    d.follow_with("s1", busy, false).await;
    assert!(d.reading.first_reading("s1"));
    assert_eq!(title(), None);
    // One that waits (a refresh) returns once it is read, with what it says.
    d.follow("s1", ClaudeState::default()).await;
    assert!(!d.reading.first_reading("s1"));
    assert_eq!(title().as_deref(), Some("t999"));
    following.await.unwrap();
    assert_eq!(d.transcript_opened_for_tests("s1").await, 1);
}

// ---- the cards of a reply (4rtofl/Gasho.Daemon#410) ----

/// The records Claude Code writes of a call of g2_check with `source`, its answer, and a reply that places it.
fn card_records(n: usize, source: &str) -> [String; 3] {
    let (id, said) = (format!("toolu_{n}"), crate::g2::check::answer(source).0);
    [
        json!({"type": "assistant", "uuid": format!("c{n}"), "message": {"model": "claude-opus-5-5", "content": [
            {"type": "tool_use", "id": id, "name": "mcp__gasho__g2_check", "input": {"source": source}}]}}),
        json!({"type": "user", "uuid": format!("d{n}"), "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": id, "content": [{"type": "text", "text": said}]}]}}),
        json!({"type": "assistant", "uuid": format!("e{n}"), "message": {"model": "claude-opus-5-5", "content": [
            {"type": "text", "text": crate::g2::tests::reply(source)}]}}),
    ]
    .map(|r| r.to_string())
}

/// The cards of the entry `uuid` among `entries`, as they are sent: (their texts, whether each has its words).
fn cards_sent(entries: &Value, uuid: &str) -> Vec<(String, bool)> {
    let e = entries.as_array().unwrap().iter().find(|e| e["uuid"] == uuid).unwrap();
    let block = &e["blocks"][0];
    block["cards"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            assert!(
                block["text"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("[g2:{}]", c["ticket"].as_str().unwrap()))
            );
            (
                c["source"].as_str().unwrap().to_string(),
                !c["words"].as_str().unwrap().is_empty(),
            )
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_reply_with_a_ticket_its_session_passed_is_sent_with_the_whole_text_also_opened_again_and_in_a_fork() {
    use crate::g2::tests::{BIKE, CHOOSE};
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("claude/projects/p/s1.jsonl");
    let (d, mut sent, _) = following_s1(tmp.path()).await;
    // Appended as it is written: a text longer than what is shown of a tool's input is whole.
    assert!(BIKE.chars().count() > 2000);
    for line in card_records(1, BIKE) {
        append_line(&file, &line);
    }
    // A ticket of another session's text, and one of none.
    let other = json!({"type": "assistant", "uuid": "o1", "message": {"model": "claude-opus-5-5", "content": [
        {"type": "text", "text": format!("{}\n\n[g2:zzzzzz]", crate::g2::tests::reply(CHOOSE))}]}});
    append_line(&file, &other.to_string());
    d.on_hook(&json!({"hook_event_name": "Stop", "session_id": "s1", "cwd": "/w"}));
    tokio::time::sleep(Duration::from_millis(201)).await;
    let told: Vec<Value> = sent_of(&mut sent, &["transcript.append"])
        .into_iter()
        .flat_map(|m| m["entries"].as_array().unwrap().clone())
        .collect();
    let told = json!(told);
    let whole = vec![(BIKE.to_string(), true)];
    assert_eq!(cards_sent(&told, "e1"), whole);
    assert_eq!(cards_sent(&told, "o1"), []);
    let placed = told.as_array().unwrap().iter().find(|e| e["uuid"] == "o1").unwrap()["blocks"][0].clone();
    assert!(placed.get("cards").is_none());
    assert!(placed["text"].as_str().unwrap().contains("[g2:zzzzzz]"));

    let page = page_of(&d, &mut sent, None).await["entries"].clone();
    assert_eq!(cards_sent(&page, "e1"), whole);
    assert_eq!(cards_sent(&page, "o1"), []);

    // gasho-daemon started again reads them from the record; so does a fork, whose transcript has the records copied.
    let again = tempfile::tempdir().unwrap();
    let copied = again.path().join("claude/projects/p");
    std::fs::create_dir_all(&copied).unwrap();
    std::fs::copy(&file, copied.join("s1.jsonl")).unwrap();
    let (d, mut sent) = daemon(again.path());
    follow_s1(&d, &again.path().to_string_lossy()).await;
    let page = page_of(&d, &mut sent, None).await["entries"].clone();
    assert_eq!(cards_sent(&page, "e1"), whole);
    assert_eq!(cards_sent(&page, "o1"), []);
}

// 4rtofl/Gasho.Epic#1273: gasho-daemon says it takes file.get's `encoding`, and reads the file in it.
#[tokio::test]
async fn a_file_of_the_sessions_folder_is_read_in_the_encoding_that_file_get_asks_for() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let work = dir.join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(work.join("sjis.txt"), b"\x93\xfa\x96\x7b\x8c\xea").unwrap();
    let (d, mut sent) = daemon(dir);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", &work.to_string_lossy()));
    let mut next = async |kind: &str| {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
                if m["type"] == kind {
                    return m;
                }
            }
        })
        .await
        .expect("a message of the kind")
    };
    d.emit_capabilities();
    assert_eq!(next("capabilities").await["canReadFileEncodings"], true);

    let ask = |encoding: Value| {
        let mut m = json!({ "type": "file.get", "requestId": "r", "sessionId": "s1", "path": "sjis.txt" });
        if !encoding.is_null() {
            m["encoding"] = encoding;
        }
        d.on_hub_message(serde_json::from_value(m).unwrap());
    };
    ask(json!("auto"));
    let file = next("file").await["file"].clone();
    assert_eq!(
        (&file["text"], &file["encoding"]),
        (&json!("日本語"), &json!("Shift_JIS"))
    );
    ask(Value::Null);
    let file = next("file").await["file"].clone();
    assert_eq!((&file["binary"], &file["encoding"]), (&json!(true), &Value::Null));
    ask(json!("latin1"));
    let refused = next("file").await;
    assert_eq!(
        (&refused["file"], &refused["error"]),
        (&Value::Null, &json!("この文字コードでは読めません：latin1"))
    );
}
