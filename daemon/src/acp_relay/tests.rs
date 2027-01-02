// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The relay (4rtofl/Gasho.Daemon#350), run in this process (serve) over the stand-in for `agy acp`
// (acp_rpc/tests.rs), and reached over its real socket: never the real agy. A gasho-daemon that goes away is a
// connection that detaches (or ends), and the one that starts again is a new connection.
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};

use super::{
    AgentCommand, AttachError, Launch, RelayConfig, Relays, Speaks, listen, relay_command, remove_files, serve,
};
#[cfg(unix)]
use super::{Scope, process_launch};
use crate::acp_rpc::tests::{FakeAgy, FakeIn, FakeOut, until};
use crate::acp_rpc::{AcpRpc, Handler, Incoming, RELAY_CLOSE};

/// A relay's launch that runs the relay in this process, over a new process of the stand-in, speaking as `speaks`.
pub(crate) fn fake_launch(agy: FakeAgy, speaks: Arc<Mutex<Speaks>>) -> Launch {
    fake_launch_of(
        Arc::new(move |cfg: &RelayConfig| agy.process_in(&cfg.cwd, &cfg.args)),
        speaks,
    )
}

/// A process of a stand-in an agent, as a relay starts it from its config: its output and its input.
pub(crate) type FakeProcess = Arc<dyn Fn(&RelayConfig) -> (FakeOut, FakeIn) + Send + Sync>;

/// The same, over the processes `process` starts.
pub(crate) fn fake_launch_of(process: FakeProcess, speaks: Arc<Mutex<Speaks>>) -> Launch {
    Arc::new(move |cfg: RelayConfig| {
        let (process, speaks) = (process.clone(), speaks.lock().unwrap().clone());
        Box::pin(async move {
            let listener = listen(&cfg.socket).map_err(|e| e.to_string())?;
            let (out, input) = process(&cfg);
            tokio::spawn(async move {
                serve(out, input, listener, &cfg, &speaks, 4242).await;
                remove_files(&cfg);
            });
            Ok(None)
        })
    })
}

/// Relays in `dir` run in this process over `agy`, speaking as this version does.
pub(crate) fn fake_relays(dir: &Path, agy: &FakeAgy) -> Relays {
    Relays::new(
        dir.to_path_buf(),
        fake_launch(agy.clone(), Arc::new(Mutex::new(Speaks::this()))),
    )
}

fn command(cwd: &Path) -> AgentCommand {
    AgentCommand {
        bin: "agy".into(),
        args: vec!["acp".into()],
        cwd: cwd.to_string_lossy().into_owned(),
        env: vec![("HOME".into(), "/home/me".into())],
    }
}

fn hearing() -> (Handler, Arc<Mutex<Vec<Incoming>>>) {
    let heard: Arc<Mutex<Vec<Incoming>>> = Arc::default();
    let h = heard.clone();
    (
        Arc::new(move |_: &Arc<AcpRpc>, m: Incoming| h.lock().unwrap().push(m)),
        heard,
    )
}

/// The text the agent wrote in what was heard.
fn written(heard: &Mutex<Vec<Incoming>>) -> String {
    heard
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Incoming::Notification { params, .. } => {
                let update = params.get("update")?;
                if update.get("sessionUpdate") != Some(&json!("agent_message_chunk")) {
                    return None;
                }
                update
                    .pointer("/content/text")
                    .and_then(Value::as_str)
                    .map(String::from)
            }
            _ => None,
        })
        .collect()
}

fn requests(heard: &Mutex<Vec<Incoming>>) -> Vec<(Value, String)> {
    heard
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Incoming::Request { id, method, .. } => Some((id.clone(), method.clone())),
            _ => None,
        })
        .collect()
}

struct Relay {
    dir: tempfile::TempDir,
    agy: FakeAgy,
    relays: Relays,
    name: String,
    rpc: Arc<AcpRpc>,
    heard: Arc<Mutex<Vec<Incoming>>>,
    session: String,
}

impl Relay {
    /// A relay started as gasho-daemon starts one, with a conversation of agy's opened in it.
    async fn new(keep: Option<u64>) -> Relay {
        let dir = tempfile::Builder::new()
            .prefix("gr")
            .tempdir_in(gasho_os::fs::short_temp())
            .unwrap();
        let agy = FakeAgy::new();
        let mut relays = fake_relays(&dir.path().join("relays"), &agy);
        if let Some(k) = keep {
            relays = relays.keeping(k);
        }
        let (handler, heard) = hearing();
        let (name, rpc) = relays.start("Antigravity", command(dir.path()), handler).await.unwrap();
        rpc.request(
            "initialize",
            json!({ "protocolVersion": 1, "clientCapabilities": { "elicitation": { "form": {} } } }),
            None,
        )
        .await
        .unwrap();
        let made = rpc
            .request("session/new", json!({ "cwd": dir.path(), "mcpServers": [] }), None)
            .await
            .unwrap();
        let session = made["sessionId"].as_str().unwrap().to_string();
        Relay {
            dir,
            agy,
            relays,
            name,
            rpc,
            heard,
            session,
        }
    }

    /// Sends a prompt, not waiting for its answer.
    fn prompt(&self, text: &str) {
        let rpc = self.rpc.clone();
        let params = json!({ "sessionId": self.session, "prompt": [{ "type": "text", "text": text }] });
        tokio::spawn(async move { rpc.request("session/prompt", params, None).await });
    }

    /// Waits until the agent has received the prompt `text`.
    async fn received_prompt(&self, text: &str) {
        until(|| {
            self.agy
                .conversation(&self.session)
                .is_some_and(|c| c.said.iter().any(|(r, t)| *r == "user" && t == text))
        })
        .await;
    }

    /// Waits until the agent has ended its answer to the prompts so far.
    async fn answered(&self, n: usize) {
        until(|| {
            self.agy
                .conversation(&self.session)
                .is_some_and(|c| c.said.iter().filter(|(r, _)| *r == "agent").count() >= n)
        })
        .await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn the_relays_socket_and_what_it_keeps_are_its_users_only() {
    let r = Relay::new(None).await;
    let dir = r.dir.path().join("relays");
    let mode = |p: &Path| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    };
    assert_eq!(r.relays.names(), std::slice::from_ref(&r.name));
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join(format!("{}.sock", r.name))), 0o600);
    assert_eq!(mode(&dir.join(format!("{}.json", r.name))), 0o600);
    // What it keeps while nobody is attached goes to a file of its own.
    r.prompt("区切り");
    r.received_prompt("区切り").await;
    r.rpc.detach().await;
    r.agy.say(&r.session, "離れていたあいだ");
    let kept = dir.join(format!("{}.kept", r.name));
    until(|| kept.exists()).await;
    assert_eq!(mode(&kept), 0o600);
}

#[tokio::test]
async fn a_new_connection_goes_on_with_the_turn_without_initialize_and_takes_over_the_prompt_with_its_number() {
    let r = Relay::new(None).await;
    r.prompt("区切り");
    r.received_prompt("区切り").await;
    until(|| written(&r.heard).contains("書きはじめ。")).await;
    // gasho-daemon goes away mid-turn: the agent goes on, and ends its turn meanwhile.
    r.rpc.detach().await;
    assert!(!r.rpc.open());
    r.agy.release();
    r.answered(1).await;

    let (handler, heard) = hearing();
    let a = r.relays.attach("Antigravity", &r.name, handler).await.ok().unwrap();
    // The answer to initialize is the relay's: not asked again.
    assert_eq!(
        a.hello.initialize.as_ref().unwrap()["agentInfo"]["name"],
        json!("Antigravity ACP Server")
    );
    assert_eq!(r.agy.received("initialize").len(), 1);
    assert_eq!(a.hello.pid, 4242);
    // The prompt the gasho-daemon before sent is taken over by its number, and its answer reaches the new one.
    let prompts: Vec<&Value> = a
        .hello
        .inflight
        .iter()
        .filter(|m| m["method"] == json!("session/prompt"))
        .collect();
    assert_eq!(prompts.len(), 1);
    let number = prompts[0]["id"].as_u64().unwrap();
    let (rpc, mut adopted, hello) = (a.rpc.clone(), a.adopted, a.hello);
    let answer = adopted.remove(&number).unwrap();
    a.reading.go();
    let answer = tokio::time::timeout(Duration::from_secs(5), answer)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(answer["stopReason"], json!("end_turn"));
    // What it said while nobody was attached, in order.
    until(|| written(&heard).contains("応答")).await;
    assert_eq!(written(&heard), "書きおわり。応答：区切り（text）");
    // Its own requests are numbered after every number the one before used: the agent answers them.
    assert!(hello.next_id > number);
    let set = rpc
        .request(
            "session/set_config_option",
            json!({ "sessionId": r.session, "configId": "thought_level", "value": "low" }),
            Some(Duration::from_secs(5)),
        )
        .await
        .unwrap();
    assert!(set["configOptions"].is_array());
    let ids: Vec<u64> = r
        .agy
        .world
        .lock()
        .unwrap()
        .received
        .iter()
        .filter(|m| m.get("method").is_some())
        .filter_map(|m| m["id"].as_u64())
        .collect();
    let mut unique = ids.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(ids.len(), unique.len(), "{ids:?}");
}

#[tokio::test]
async fn a_permission_asked_while_nobody_was_attached_is_asked_of_the_new_connection_and_its_answer_reaches_the_agent()
{
    let r = Relay::new(None).await;
    r.prompt("区切り権限");
    r.received_prompt("区切り権限").await;
    r.rpc.detach().await;
    r.agy.release();
    until(|| r.agy.world.lock().unwrap().asked == 1).await;

    let (handler, heard) = hearing();
    let a = r.relays.attach("Antigravity", &r.name, handler).await.ok().unwrap();
    let rpc = a.rpc.clone();
    a.reading.go();
    until(|| !requests(&heard).is_empty()).await;
    let (id, method) = requests(&heard)[0].clone();
    assert_eq!(method, "session/request_permission");
    rpc.respond(
        &id,
        json!({ "outcome": { "outcome": "selected", "optionId": "allow" } }),
    );
    r.answered(1).await;
    assert_eq!(
        r.agy.conversation(&r.session).unwrap().said.last().unwrap().1,
        "許可を受けました"
    );
    // Asked once: a connection after this one is not asked again.
    let (handler, heard) = hearing();
    rpc.detach().await;
    let a = r.relays.attach("Antigravity", &r.name, handler).await.ok().unwrap();
    a.reading.go();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(requests(&heard).is_empty());
}

#[tokio::test]
async fn past_what_it_keeps_only_updates_are_left_out_and_the_next_connection_is_told() {
    let r = Relay::new(Some(300)).await;
    r.prompt("区切り権限");
    r.received_prompt("区切り権限").await;
    until(|| written(&r.heard).contains("書きはじめ。")).await;
    r.rpc.detach().await;
    for i in 0..50 {
        r.agy.say(&r.session, &format!("出力{i:02}。"));
    }
    r.agy.release();
    until(|| r.agy.world.lock().unwrap().asked == 1).await;

    let (handler, heard) = hearing();
    let a = r.relays.attach("Antigravity", &r.name, handler).await.ok().unwrap();
    assert!(a.hello.lost);
    let number = a
        .hello
        .inflight
        .iter()
        .find(|m| m["method"] == json!("session/prompt"))
        .unwrap()["id"]
        .as_u64()
        .unwrap();
    let (rpc, mut adopted) = (a.rpc.clone(), a.adopted);
    let answer = adopted.remove(&number).unwrap();
    a.reading.go();
    // The permission is kept, and so is the answer to the prompt: the turn ends.
    until(|| !requests(&heard).is_empty()).await;
    let (id, _) = requests(&heard)[0].clone();
    rpc.respond(
        &id,
        json!({ "outcome": { "outcome": "selected", "optionId": "allow" } }),
    );
    let answer = tokio::time::timeout(Duration::from_secs(5), answer)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(answer["stopReason"], json!("end_turn"));
    let said = written(&heard);
    assert!(said.contains("出力00。"), "{said}");
    assert!(!said.contains("出力49。"), "{said}");
    // Told once.
    rpc.detach().await;
    let (handler, _) = hearing();
    let a = r.relays.attach("Antigravity", &r.name, handler).await.ok().unwrap();
    assert!(!a.hello.lost);
}

#[tokio::test]
async fn a_close_ends_the_agent_and_the_relay_and_an_agent_that_ends_ends_its_relay() {
    let r = Relay::new(None).await;
    let socket = r.dir.path().join("relays").join(format!("{}.sock", r.name));
    r.rpc.close();
    until(|| r.agy.world.lock().unwrap().running == 0 && !socket.exists()).await;
    assert!(r.relays.names().is_empty());

    let r = Relay::new(None).await;
    let socket = r.dir.path().join("relays").join(format!("{}.sock", r.name));
    r.agy.end();
    until(|| r.heard.lock().unwrap().iter().any(|m| matches!(m, Incoming::Closed))).await;
    until(|| !socket.exists()).await;
    assert!(r.relays.names().is_empty());
    assert!(matches!(
        r.relays.attach("Antigravity", &r.name, hearing().0).await,
        Err(AttachError::Gone)
    ));
}

/// The files in a folder.
fn files(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

// 4rtofl/Gasho.Daemon#445: gasho-daemon runs the agent as its own child then, and must not leave another running.
#[tokio::test(start_paused = true)]
async fn a_relay_that_does_not_answer_is_told_to_close_which_ends_its_agent_and_its_files_are_removed() {
    let dir = tempfile::Builder::new()
        .prefix("gr")
        .tempdir_in(gasho_os::fs::short_temp())
        .unwrap();
    let agy = FakeAgy::new();
    let launch: Launch = {
        let agy = agy.clone();
        Arc::new(move |cfg: RelayConfig| {
            let agent = agy.process();
            Box::pin(async move {
                let listener = listen(&cfg.socket).map_err(|e| e.to_string())?;
                tokio::spawn(async move {
                    // Its input closes with the relay, which ends it.
                    let _agent = agent;
                    while let Ok((c, _)) = listener.accept().await {
                        let mut lines = BufReader::new(c).lines();
                        while let Ok(Some(line)) = lines.next_line().await {
                            if line == RELAY_CLOSE.trim_end() {
                                return;
                            }
                        }
                    }
                });
                Ok(None)
            })
        })
    };
    let relays = Relays::new(dir.path().join("relays"), launch);
    let e = relays
        .start("Antigravity", command(dir.path()), hearing().0)
        .await
        .err()
        .unwrap();
    assert_eq!(e, "中継が答えませんでした。");
    until(|| agy.world.lock().unwrap().running == 0).await;
    assert_eq!(files(&dir.path().join("relays")), Vec::<String>::new());
}

// 4rtofl/Gasho.Daemon#637: the log of a relay may have what its agent was given, as the rules of a session.
#[tokio::test(start_paused = true)]
async fn what_the_log_of_a_relay_that_does_not_start_says_is_on_stdout_and_not_in_the_files_of_the_log() {
    let dir = tempfile::Builder::new()
        .prefix("gr")
        .tempdir_in(gasho_os::fs::short_temp())
        .unwrap();
    let launch: Launch = Arc::new(|cfg: RelayConfig| {
        Box::pin(async move {
            std::fs::write(cfg.log(), "agy acp: no such option\n--rules-of-Alpine\n").unwrap();
            Ok(None)
        })
    });
    let relays = Relays::new(dir.path().join("relays"), launch);
    let started = relays.start("Antigravity", command(dir.path()), hearing().0).await;
    let e = started.err().unwrap();
    assert_eq!(
        crate::util::shown(&e),
        "中継が起動しませんでした：\nagy acp: no such option\n--rules-of-Alpine"
    );
    assert_eq!(crate::util::kept(&e), "中継が起動しませんでした：\n…");
}

/// Waits (by the machine's clock, not tokio's) until `f`, or for 5 s: whether it came.
#[cfg(unix)]
fn came(f: impl Fn() -> bool) -> bool {
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !f() {
        if std::time::Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

#[cfg(unix)]
#[tokio::test(start_paused = true)]
async fn a_relay_that_does_not_even_read_that_it_is_to_close_is_killed_with_its_agent() {
    let dir = tempfile::Builder::new()
        .prefix("gr")
        .tempdir_in(gasho_os::fs::short_temp())
        .unwrap();
    let pids = dir.path().join("pids");
    // In place of the relay, a process that runs another (the agent) and never reads the socket, which this test opens.
    let script = format!("sleep 600 & echo $$ $! . > '{}'; wait", pids.display());
    let scope: Scope = Arc::new(move |_: String, _: Vec<String>| {
        let words = vec!["/bin/sh".to_string(), "-c".into(), script.clone()];
        Box::pin(async move { words })
    });
    let env = [("PATH".to_string(), "/usr/bin:/bin".to_string())]
        .into_iter()
        .collect();
    let run = process_launch("gasho-daemon".into(), env, scope);
    let sockets: Arc<Mutex<Vec<tokio::net::UnixListener>>> = Arc::default();
    let started = pids.clone();
    let launch: Launch = Arc::new(move |cfg: RelayConfig| {
        let (run, sockets, started) = (run.clone(), sockets.clone(), started.clone());
        Box::pin(async move {
            sockets
                .lock()
                .unwrap()
                .push(listen(&cfg.socket).map_err(|e| e.to_string())?);
            let launched = run(cfg).await;
            assert!(came(
                || std::fs::read_to_string(&started).is_ok_and(|t| t.trim_end().ends_with('.'))
            ));
            launched
        })
    });
    let relays = Relays::new(dir.path().join("relays"), launch);
    let e = relays
        .start("Antigravity", command(dir.path()), hearing().0)
        .await
        .err()
        .unwrap();
    assert_eq!(e, "中継が答えませんでした。");
    let pids: Vec<i64> = std::fs::read_to_string(&pids)
        .unwrap()
        .split_whitespace()
        .filter_map(|w| w.parse().ok())
        .collect();
    assert_eq!(pids.len(), 2);
    let left: Vec<i64> = pids
        .into_iter()
        .filter(|pid| !came(|| !crate::managed::is_alive(*pid)))
        .collect();
    // Before anything that may fail: none is left by this test.
    for pid in &left {
        crate::managed::signal(*pid, libc::SIGKILL);
    }
    assert_eq!(left, Vec::<i64>::new());
    assert_eq!(files(&dir.path().join("relays")), Vec::<String>::new());
}

#[tokio::test]
async fn a_relay_says_its_version_and_one_that_speaks_another_protocol_is_told_apart_and_can_still_be_stopped() {
    let dir = tempfile::Builder::new()
        .prefix("gr")
        .tempdir_in(gasho_os::fs::short_temp())
        .unwrap();
    let agy = FakeAgy::new();
    // A relay of an older version that speaks the same protocol: attached to.
    let older = Arc::new(Mutex::new(Speaks {
        protocol: super::PROTOCOL,
        version: "1.0.0".into(),
    }));
    let relays = Relays::new(dir.path().join("relays"), fake_launch(agy.clone(), older.clone()));
    let (name, rpc) = relays
        .start("Antigravity", command(dir.path()), hearing().0)
        .await
        .unwrap();
    rpc.detach().await;
    let a = relays.attach("Antigravity", &name, hearing().0).await.ok().unwrap();
    assert_eq!(a.hello.version, "1.0.0");
    a.rpc.detach().await;

    // One of a protocol this version does not speak: told apart, and stopped by the close every version takes.
    *older.lock().unwrap() = Speaks {
        protocol: super::PROTOCOL + 98,
        version: "9.0.0".into(),
    };
    let (other, rpc) = match relays.start("Antigravity", command(dir.path()), hearing().0).await {
        Ok(started) => started,
        Err(e) => panic!("{e}"),
    };
    let _ = rpc;
    match relays.attach("Antigravity", &other, hearing().0).await {
        Err(AttachError::Unsupported(hello)) => assert_eq!(hello.version, "9.0.0"),
        _ => panic!("a relay of another protocol was attached to"),
    }
    relays.stop(&other).await;
    until(|| relays.names() == std::slice::from_ref(&name)).await;
}

#[test]
fn a_relay_runs_from_the_folder_of_the_version_that_started_it_which_an_update_keeps() {
    let layout = crate::install::layout_in(Path::new("/home/me/.local/share/gasho/daemon"));
    let program = crate::install::version_dir(&layout, "1.4.0").join("gasho-daemon");
    let config = Path::new("/home/me/.config/gasho/acp-relays/antigravity/r1.json");
    let words = relay_command(&program, config);
    assert_eq!(words[0], program.to_string_lossy());
    assert_eq!(
        words[1..],
        ["acp-relay".to_string(), config.to_string_lossy().into_owned()]
    );
    let used = crate::self_update::versions_in(&layout, &words.join(" "));
    assert!(used.contains("1.4.0"), "{used:?}");
}
