// transcript.test.ts (4rtofl/Gasho 8720bef), for what the daemon does with a session's transcript.
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{HubToDaemon, Int};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::super::{Daemon, new_session_for_tests};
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
    let cfg = DaemonConfig {
        hub_url: "ws://127.0.0.1:1".into(),
        server: None,
        machine_id: "m".into(),
        token: "t".into(),
        hook_port: 0,
        hook_secret: None,
        claude_dir: dir.join("claude"),
        claude_bin: "/bin/false".into(),
        codex_bin: dir.join("no-codex").to_string_lossy().into_owned(),
        poll_interval_ms: 60_000,
        state_dir: dir.to_path_buf(),
        plugin_data_dir: dir.join("plugin-data"),
        plugin_cache_dir: dir.join("plugin-cache"),
        run_plugins: false,
        gh_bin: "gh".into(),
        attachments_dir: dir.join("attachments"),
        claude_tmp_dir: dir.join("claude-tmp"),
        hibernate_after_ms: None,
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
    // The first read has begun: it holds the conversation until it is done.
    let end = tokio::time::Instant::now() + Duration::from_secs(10);
    while d.reading.get("s1").is_none_or(|c| c.try_lock().is_ok()) {
        assert!(tokio::time::Instant::now() < end, "the read did not begin");
        tokio::task::yield_now().await;
    }
    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "r1".into(),
        session_id: "s1".into(),
        before: None,
        limit: Int(80),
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
    d.count_tokens().await;
    let all: Vec<(String, i64)> = d
        .token_days_for_tests()
        .all(crate::util::now_ms())
        .into_iter()
        .map(|t| (t.0.0, t.0.1.0))
        .collect();
    assert_eq!(all, [("2026-11-18".to_string(), 1100)]);
}
