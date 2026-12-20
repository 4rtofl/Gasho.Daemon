// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::path::Path;
use std::sync::Arc;

use gasho_protocol::{AgentStatus, SessionRunWire};

use super::*;
use crate::daemon::new_session_for_tests;
use crate::daemon::trial::tests::make;
use crate::managed::ManagedSession;

const KEY: &str = "sk-gasho-test-key-not-real";
const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

/// A gasho-daemon in `dir` with the Beta feature on and Claude Code's session s1, started from Gasho with `account`.
fn with_session(dir: &Path, account: Option<&str>) -> Arc<Daemon> {
    let (d, _sent) = make(dir);
    d.enable_beta(&[PLUGIN_SESSION_RUN]);
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s1".into(), new_session_for_tests("s1", "/w"));
    let mut m = ManagedSession::new("s1", "t", 1, "/w", "s1");
    m.account = account.map(String::from);
    d.managed().add(m);
    d
}

fn value<'a>(env: &'a [(String, String)], key: &str) -> Option<&'a str> {
    env.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

fn not_ok(reason: &str) -> Option<SessionRunWire> {
    Some(SessionRunWire {
        ok: false,
        reason: Some(reason.into()),
    })
}

#[tokio::test]
async fn nothing_runs_while_the_beta_feature_is_off_and_the_session_does_not_say_it() {
    let dir = tempfile::tempdir().unwrap();
    let d = with_session(dir.path(), None);
    d.enable_beta(&[]);
    assert_eq!(d.plugin_run_wire("s1"), None);
    assert_eq!(d.plugin_run("s1").err().as_deref(), Some(BETA_OFF));
    assert_eq!(d.plugin_session("s1").await.unwrap().run, None);
}

#[tokio::test]
async fn a_session_of_home_runs_claude_code_with_gasho_daemons_environment_cleaned() {
    let dir = tempfile::tempdir().unwrap();
    let d = with_session(dir.path(), None);
    let ok = Some(SessionRunWire { ok: true, reason: None });
    assert_eq!(d.plugin_session("s1").await.unwrap().run, ok);
    let spec = d.plugin_run("s1").unwrap();
    assert_eq!(spec.program, "claude");
    assert_eq!(value(&spec.env, "NO_COLOR"), Some("1"));
    // Home's: no folder of an account of its own, and no login gasho-daemon itself may have.
    for k in [
        "CLAUDE_CONFIG_DIR",
        "ANTHROPIC_API_KEY",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
    ] {
        assert_eq!(value(&spec.env, k), None, "{k}");
    }

    assert_eq!(d.plugin_run("gone").err().as_deref(), Some(NO_SESSION));
    assert_eq!(d.plugin_run_wire("gone"), not_ok(NO_SESSION));
}

#[tokio::test]
async fn a_session_of_an_api_connection_runs_with_its_url_and_key_only() {
    let dir = tempfile::tempdir().unwrap();
    let (d, _sent) = make(dir.path());
    let conn = crate::accounts::ApiConn::checked("Local", "https://api.example.com", "qwen", None).unwrap();
    let id = d.accounts.add_api(conn, KEY).await.unwrap();
    drop(d);
    let d = with_session(dir.path(), Some(&id));
    let spec = d.plugin_run("s1").unwrap();
    assert_eq!(value(&spec.env, "ANTHROPIC_BASE_URL"), Some("https://api.example.com"));
    assert_eq!(value(&spec.env, "ANTHROPIC_AUTH_TOKEN"), Some(KEY));
    let folder = value(&spec.env, "CLAUDE_CONFIG_DIR").unwrap();
    assert!(folder.ends_with(&id), "{folder}");
    // What the daemon part is told holds neither.
    let told = serde_json::to_string(&d.plugin_session("s1").await.unwrap()).unwrap();
    assert!(
        !told.contains(KEY) && !told.contains(folder) && !told.contains("example.com"),
        "{told}"
    );

    // Without its key, it does not run with another login.
    std::fs::remove_file(dir.path().join("accounts/api-keys").join(&id)).unwrap();
    let reason = d.plugin_run("s1").err().unwrap();
    assert!(reason.contains("API 接続のキー"), "{reason}");
    assert_eq!(d.plugin_run_wire("s1"), not_ok(&reason));
}

#[tokio::test]
async fn a_session_of_an_account_logged_out_says_why_it_does_not_run() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("accounts/claude").join(ID)).unwrap();
    std::fs::write(
        dir.path().join("accounts.json"),
        format!(r#"{{"claude":{{"default":"home","accounts":["{ID}"]}}}}"#),
    )
    .unwrap();
    let d = with_session(dir.path(), Some(ID));
    let spec = d.plugin_run("s1").unwrap();
    assert!(value(&spec.env, "CLAUDE_CONFIG_DIR").unwrap().ends_with(ID));

    d.accounts
        .set_status_for_tests(Agent::Claude, ID, AgentStatus::LoginRequired);
    let reason = d.plugin_run("s1").err().unwrap();
    assert!(reason.contains("Claude Code にログインしていません"), "{reason}");
    assert!(!reason.contains(ID), "{reason}");
    assert_eq!(d.plugin_session("s1").await.unwrap().run, not_ok(&reason));
}
