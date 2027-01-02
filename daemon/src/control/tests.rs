// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// control.test.ts (4rtofl/Gasho.Legacy 91a86d8): the socket, and `gasho-daemon session` and `worktree` against a fake
// daemon. The requests through the socket to the daemon's own commands are tested with the daemon (ops tests).
use std::cell::RefCell;
use std::sync::Mutex;

use super::*;
use crate::accept::fake::Flaky;

const SID: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

struct Printed {
    out: RefCell<Vec<String>>,
    notes: RefCell<Vec<String>>,
}

fn printed() -> &'static Printed {
    Box::leak(Box::new(Printed {
        out: RefCell::new(Vec::new()),
        notes: RefCell::new(Vec::new()),
    }))
}

fn cli<'a>(request: impl Fn(Value) -> BoxFuture<'a, Result<Value, String>> + 'a, p: &'a Printed) -> SessionCliIo<'a> {
    SessionCliIo {
        request: Box::new(request),
        read_file: Box::new(|f| Ok(format!("file:{f}"))),
        read_stdin: Box::new(|_| Ok("from stdin".into())),
        out: Box::new(|s| p.out.borrow_mut().push(s.to_string())),
        note: Box::new(|s| p.notes.borrow_mut().push(s.to_string())),
        sleep: Box::new(|_| boxed(async {})),
        caller_session_id: None,
        rename_wait: Duration::from_secs(60),
        poll: Duration::ZERO,
    }
}

fn out_json(p: &Printed, i: usize) -> Value {
    serde_json::from_str(&p.out.borrow()[i]).unwrap()
}

#[test]
fn the_control_socket_answers_one_json_line_per_request_only_for_its_owner_and_checks_what_it_is_sent() {
    use std::os::unix::fs::PermissionsExt;
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let file = control_socket_of(dir.path());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let handler: Handler = Arc::new(move |req| {
            s.lock().unwrap().push(req);
            boxed(async { json!({ "ok": true, "sessionId": "s1" }) })
        });
        start_control_server(&file, handler).await.unwrap();
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        let req = json!({ "op": "session.launch", "cwd": "/x", "name": "n", "trust": true });
        assert_eq!(
            control_request(&file, &req, REQUEST_WAIT).await.unwrap(),
            json!({ "ok": true, "sessionId": "s1" })
        );
        assert_eq!(*seen.lock().unwrap(), [req]);
        let bad = control_request(&file, &json!({ "op": "session.input", "sessionId": "s" }), REQUEST_WAIT)
            .await
            .unwrap();
        assert_eq!(bad["ok"], json!(false));
        assert!(bad["error"].as_str().unwrap().contains("text must be a string"));
        let unknown = control_request(&file, &json!({ "op": "nope" }), REQUEST_WAIT)
            .await
            .unwrap();
        assert_eq!(unknown["ok"], json!(false));
        assert_eq!(seen.lock().unwrap().len(), 1);
        // Another daemon with the same state folder does not take the socket over.
        let other: Handler = Arc::new(|_| boxed(async { json!({ "ok": true }) }));
        assert!(
            start_control_server(&file, other)
                .await
                .unwrap_err()
                .contains("another gasho-daemon answers")
        );
    });
}

// 4rtofl/Gasho.Daemon#681
#[test]
fn the_control_socket_answers_after_connections_that_could_not_be_taken() {
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let file = control_socket_of(dir.path());
        let listener = LocalListener::bind(&file).unwrap();
        let handler: Handler = Arc::new(|_| boxed(async { json!({ "ok": true, "sessions": [] }) }));
        tokio::spawn(serve_control(
            Flaky::new(listener, 3, "no file descriptor is left"),
            handler,
        ));
        let req = json!({ "op": "session.list" });
        assert_eq!(
            control_request(&file, &req, Duration::from_secs(5)).await.unwrap(),
            json!({ "ok": true, "sessions": [] })
        );
    });
}

#[test]
fn a_socket_left_behind_by_a_daemon_that_ended_is_replaced() {
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let file = control_socket_of(dir.path());
        // A daemon killed while it listened leaves its socket file, which nobody answers on.
        // Made by a socket that nobody can connect to: a child that another test starts at that moment may get it, and
        // keep it open (macOS opens no socket that a child does not get).
        drop(std::os::unix::net::UnixDatagram::bind(&file).unwrap());
        assert!(file.exists());
        let handler: Handler = Arc::new(|_| boxed(async { json!({ "ok": true, "sessions": [] }) }));
        start_control_server(&file, handler).await.unwrap();
        assert_eq!(
            control_request(&file, &json!({ "op": "session.list" }), REQUEST_WAIT)
                .await
                .unwrap(),
            json!({ "ok": true, "sessions": [] })
        );
    });
}

#[test]
fn when_the_daemon_does_not_run_the_session_commands_say_so_and_what_to_do() {
    rt().block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let file = control_socket_of(dir.path());
        let e = control_request(&file, &json!({ "op": "session.list" }), REQUEST_WAIT)
            .await
            .unwrap_err();
        assert!(e.contains("gasho-daemon is not running"), "{e}");
        let p = printed();
        let f = file.clone();
        let io = cli(
            move |req| {
                let f = f.clone();
                boxed(async move { control_request(&f, &req, REQUEST_WAIT).await })
            },
            p,
        );
        let d = dir.path().to_string_lossy().into_owned();
        let re = regex::Regex::new(r"(?s)not running: nothing answers on .*control\.sock.*gasho-daemon run").unwrap();
        for a in [
            args(&["list"]),
            args(&["launch", "--cwd", &d]),
            args(&["send", "x", "--text", "hi"]),
            args(&["remove", "x"]),
        ] {
            let e = session_command(&a, &io).await.unwrap_err();
            assert!(re.is_match(&e), "{e}");
        }
        let wt = WorktreeCliIo {
            request: Box::new(move |req, ms| {
                let f = file.clone();
                boxed(async move { control_request(&f, &req, ms).await })
            }),
            out: Box::new(|_| {}),
            resolve: Box::new(|p| p.to_string()),
        };
        assert!(
            worktree_command(&args(&["remove", &d]), &wt)
                .await
                .unwrap_err()
                .contains("not running: nothing answers on")
        );
    });
}

#[test]
fn the_control_socket_neither_grants_screens_nor_sets_a_senjus_policy() {
    // Only the person's operations in Gasho, relayed by the Gasho server, grant a session a Senju's screens or change
    // what a Senju allows (4rtofl/Gasho.Epic#782): the control socket takes none of them.
    for op in [
        json!({ "op": "screen.grant", "sessionId": "s", "device": "d", "level": "operate" }),
        json!({ "op": "screen.revoke", "sessionId": "s", "device": "d" }),
        json!({ "op": "senju.policy.set", "device": "d", "policy": "operate" }),
        json!({ "op": "permission.answer", "sessionId": "s", "permissionId": "p", "decision": "always" }),
    ] {
        assert!(parse_request(&op).unwrap_err().contains("unknown op"), "{op}");
    }
}

// 4rtofl/Gasho.Epic#1842: a session that runs `gasho-daemon session` would widen its own permissions.
#[test]
fn the_control_socket_and_the_session_commands_have_no_way_to_change_the_permissions_of_a_session() {
    for op in [
        "session.setPermissions",
        "session.permissions",
        "session.set-permissions",
    ] {
        let req = json!({ "op": op, "sessionId": "s", "permission": "full-access" });
        assert!(parse_request(&req).unwrap_err().contains("unknown op"), "{op}");
    }
    // Nor do the ops there are pass it on.
    assert_eq!(
        parse_request(&json!({ "op": "session.input", "sessionId": "s", "text": "t", "permission": "full-access" })),
        Ok(json!({ "op": "session.input", "sessionId": "s", "text": "t" }))
    );
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "permission": "full-access" })),
        Ok(json!({ "op": "session.launch", "cwd": "/a" }))
    );
    rt().block_on(async {
        let asked = RefCell::new(Vec::new());
        let p = printed();
        let io = cli(
            |req| {
                asked.borrow_mut().push(req);
                boxed(async { Ok(json!({ "ok": true, "sessions": [] })) })
            },
            p,
        );
        for name in ["permissions", "permission", "set-permissions", "setPermissions"] {
            let e = session_command(&args(&[name, "s", "full-access"]), &io)
                .await
                .unwrap_err();
            assert!(e.starts_with("usage:"), "{name}: {e}");
        }
        assert!(asked.borrow().is_empty());
    });
    let commands: Vec<&str> = SESSION_USAGE.lines().filter(|l| l.starts_with("  session ")).collect();
    assert!(commands.len() > 1);
    assert!(!commands.iter().any(|l| l.to_lowercase().contains("permission")));
}

#[test]
fn parse_request_keeps_only_the_fields_of_each_op() {
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "trust": "yes", "extra": 1 })),
        Ok(json!({ "op": "session.launch", "cwd": "/a" }))
    );
    // Only an automation's run marks the session it starts (SessionInfo.reactionId): not one launched from outside.
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "reactionId": "a1" })),
        Ok(json!({ "op": "session.launch", "cwd": "/a" }))
    );
    // The interactive cards of a reply (4rtofl/Gasho.Daemon#410), only as true.
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "g2rusl": true })),
        Ok(json!({ "op": "session.launch", "cwd": "/a", "g2rusl": true }))
    );
    assert_ne!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "g2rusl": "yes" })),
        Ok(json!({ "op": "session.launch", "cwd": "/a", "g2rusl": true }))
    );
    // The tables of a reply (4rtofl/Gasho.Daemon#343), only as true.
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "tables": true })),
        Ok(json!({ "op": "session.launch", "cwd": "/a", "tables": true }))
    );
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "tables": "yes" })),
        Ok(json!({ "op": "session.launch", "cwd": "/a" }))
    );
    // The orchestration tools are given from the person's screen alone (4rtofl/Gasho.Daemon#500).
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "orchestration": true })),
        Ok(json!({ "op": "session.launch", "cwd": "/a" }))
    );
    assert_eq!(
        parse_request(&json!({ "op": "session.list", "x": 1 })),
        Ok(json!({ "op": "session.list" }))
    );
    // One that is to wait for a refresh (`fresh`), only as true.
    assert_eq!(
        parse_request(&json!({ "op": "session.list", "fresh": true, "x": 1 })),
        Ok(json!({ "op": "session.list", "fresh": true }))
    );
    assert_eq!(
        parse_request(&json!({ "op": "session.list", "fresh": "yes" })),
        Ok(json!({ "op": "session.list" }))
    );
    assert!(
        parse_request(&json!({ "op": "session.rename", "sessionId": "s" }))
            .unwrap_err()
            .contains("name must be a string")
    );
    assert_eq!(
        parse_request(&json!({ "op": "session.wait", "sessionId": "s", "for": "CI", "then": "直す", "x": 1 })),
        Ok(json!({ "op": "session.wait", "sessionId": "s", "for": "CI", "then": "直す" }))
    );
    assert!(
        parse_request(&json!({ "op": "session.wait", "sessionId": "s", "for": "CI" }))
            .unwrap_err()
            .contains("then must be a string")
    );
    // gasho-daemon session answer: read (no answers), or answered.
    assert_eq!(
        parse_request(&json!({ "op": "session.answer", "sessionId": "s", "decision": "always" })),
        Ok(json!({ "op": "session.answer", "sessionId": "s" }))
    );
    assert_eq!(
        parse_request(&json!({ "op": "session.answer", "sessionId": "s", "id": "q1", "answers": ["A 案", "明日"] })),
        Ok(json!({ "op": "session.answer", "sessionId": "s", "id": "q1", "answers": ["A 案", "明日"] }))
    );
    for wrong in [json!([]), json!("A 案"), json!([1])] {
        let r = parse_request(&json!({ "op": "session.answer", "sessionId": "s", "answers": wrong }));
        assert!(r.unwrap_err().contains("answers must be"), "{wrong}");
    }
    assert!(parse_request(&Value::Null).unwrap_err().contains("unknown op"));
    // gasho-daemon automation.
    assert_eq!(
        parse_request(&json!({ "op": "automation.update", "id": "a1", "automation": { "name": "t" }, "x": 1 })),
        Ok(json!({ "op": "automation.update", "id": "a1", "automation": { "name": "t" } }))
    );
    for wrong in [
        json!({ "op": "automation.add", "automation": "t" }),
        json!({ "op": "automation.update", "automation": {} }),
        json!({ "op": "automation.set", "id": "a1", "enabled": "no" }),
        json!({ "op": "automation.runs", "limit": -1 }),
    ] {
        assert!(parse_request(&wrong).is_err(), "{wrong}");
    }
    // gasho-daemon update.
    assert_eq!(
        parse_request(&json!({ "op": "daemon.status", "x": 1 })),
        Ok(json!({ "op": "daemon.status" }))
    );
    assert_eq!(
        parse_request(&json!({ "op": "daemon.update", "version": "1.0.2", "x": 1 })),
        Ok(json!({ "op": "daemon.update", "version": "1.0.2" }))
    );
    assert!(
        parse_request(&json!({ "op": "daemon.update" }))
            .unwrap_err()
            .contains("version must be a string")
    );
    assert_eq!(
        parse_request(&json!({ "op": "session.remove", "sessionId": "s", "force": true })),
        Ok(json!({ "op": "session.remove", "sessionId": "s" }))
    );
    assert!(
        parse_request(&json!({ "op": "session.remove" }))
            .unwrap_err()
            .contains("sessionId must be a string")
    );
    assert_eq!(
        parse_request(&json!({ "op": "worktree.remove", "path": "/w", "force": true, "branch": "b", "pushed": ["x"] })),
        Ok(json!({ "op": "worktree.remove", "path": "/w", "force": true }))
    );
    assert_eq!(
        parse_request(&json!({ "op": "worktree.remove", "path": "/w", "force": "yes" })),
        Ok(json!({ "op": "worktree.remove", "path": "/w" }))
    );
    assert!(
        parse_request(&json!({ "op": "worktree.remove", "path": 1 }))
            .unwrap_err()
            .contains("path must be a string")
    );
    // An agent it knows, and no other; chrome only as true.
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "agent": "codex" })),
        Ok(json!({ "op": "session.launch", "cwd": "/a", "agent": "codex" }))
    );
    assert!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "agent": "gemini" }))
            .unwrap_err()
            .contains("unknown agent")
    );
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "chrome": "yes" })),
        Ok(json!({ "op": "session.launch", "cwd": "/a" }))
    );
    // Claude Code's effort levels are known here; Codex's depend on its model, which the daemon checks against.
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "effort": "xhigh" })),
        Ok(json!({ "op": "session.launch", "cwd": "/a", "effort": "xhigh" }))
    );
    assert_eq!(
        parse_request(&json!({ "op": "session.launch", "cwd": "/a", "agent": "codex", "effort": "ultra" })),
        Ok(json!({ "op": "session.launch", "cwd": "/a", "agent": "codex", "effort": "ultra" }))
    );
    for (agent, effort, error) in [
        ("claude", json!("ultra"), "unknown effort level for Claude Code: ultra"),
        ("claude", json!("High"), "unknown effort level for Claude Code: High"),
        (
            "antigravity",
            json!("ultra"),
            "unknown effort level for Antigravity: ultra",
        ),
        ("codex", json!(""), "effort must not be empty"),
        ("codex", json!(3), "effort must be a string"),
    ] {
        let req = json!({ "op": "session.launch", "cwd": "/a", "agent": agent, "effort": effort });
        assert!(parse_request(&req).unwrap_err().contains(error), "{req}");
    }
    // A model is one of the agent's (4rtofl/Gasho.Daemon#499), which the launch checks.
    for (agent, model) in [
        ("claude", "claude-sonnet-5-5"),
        ("codex", "gpt-5.5"),
        ("antigravity", "gemini-4-neon"),
        ("qwen", "qwen3.5-plus(openai)"),
    ] {
        let req = json!({ "op": "session.launch", "cwd": "/a", "agent": agent, "model": model });
        assert_eq!(parse_request(&req), Ok(req));
    }
    for (agent, model, error) in [
        (json!(null), json!(""), "model must not be empty"),
        (json!(null), json!(3), "model must be a string"),
        (json!("codex"), json!(""), "model must not be empty"),
    ] {
        let mut req = json!({ "op": "session.launch", "cwd": "/a", "model": model });
        if !agent.is_null() {
            req["agent"] = agent;
        }
        assert!(parse_request(&req).unwrap_err().contains(error), "{req}");
    }
    assert_eq!(
        parse_request(&json!({ "op": "session.fork", "sessionId": "s", "chrome": true, "name": "n" })),
        Ok(json!({ "op": "session.fork", "sessionId": "s", "name": "n", "chrome": true }))
    );
    assert_eq!(
        parse_request(&json!({ "op": "worktree.name", "path": "/w", "name": "n", "force": true })),
        Ok(json!({ "op": "worktree.name", "path": "/w", "name": "n" }))
    );
    assert!(
        parse_request(&json!({ "op": "worktree.name", "path": "/w", "name": 1 }))
            .unwrap_err()
            .contains("name must be a string")
    );
}

/// A daemon as the control socket sees it: sessions with the names Claude Code lists, and a launch.
struct FakeDaemon {
    listed_as: &'static str,
    rename_shows: bool,
    calls: RefCell<Vec<Value>>,
    session: RefCell<Option<Value>>,
}

impl FakeDaemon {
    fn new(listed_as: &'static str, rename_shows: bool) -> &'static FakeDaemon {
        Box::leak(Box::new(FakeDaemon {
            listed_as,
            rename_shows,
            calls: RefCell::new(Vec::new()),
            session: RefCell::new(None),
        }))
    }

    fn answer(&self, req: Value) -> Value {
        self.calls.borrow_mut().push(req.clone());
        match req["op"].as_str().unwrap() {
            "session.launch" => {
                let mut s = json!({ "sessionId": SID, "name": self.listed_as, "cwd": req["cwd"], "terminal": "gasho-x-1234", "agent": "claude", "status": "idle" });
                if let Some(n) = req.get("name") {
                    s["gashoName"] = n.clone();
                }
                if let Some(l) = req.get("launchedBy") {
                    s["launchedBy"] = l.clone();
                }
                *self.session.borrow_mut() = Some(s);
                json!({ "ok": true, "sessionId": SID })
            }
            "session.rename" => {
                if self.rename_shows
                    && let Some(s) = self.session.borrow_mut().as_mut()
                {
                    s["name"] = req["name"].clone();
                    s.as_object_mut().unwrap().remove("gashoName");
                }
                json!({ "ok": true, "queued": false })
            }
            "session.input" if req["sessionId"] == SID => json!({ "ok": true, "queued": false }),
            "session.input" => json!({ "ok": false, "error": "no such session" }),
            "session.list" => {
                json!({ "ok": true, "sessions": self.session.borrow().iter().cloned().collect::<Vec<_>>() })
            }
            "daemon.status" => json!({ "ok": true, "version": "1.12.0", "launchOptions": ["effort"] }),
            "session.wait" if req["sessionId"] == SID => json!({ "ok": true }),
            "session.wait" => json!({ "ok": false, "error": "not a session that Gasho started" }),
            "session.answer" if req.get("answers").is_some() => json!({ "ok": true, "id": "q1" }),
            "session.answer" => json!({ "ok": true, "id": "q1", "questions": [{ "question": "どの案？" }] }),
            op => json!({ "ok": false, "error": format!("unexpected {op}") }),
        }
    }

    fn ops(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .map(|c| c["op"].as_str().unwrap().to_string())
            .collect()
    }
}

fn against(f: &'static FakeDaemon, p: &'static Printed) -> SessionCliIo<'static> {
    cli(move |req| boxed(std::future::ready(Ok(f.answer(req)))), p)
}

#[test]
fn launch_with_a_name_renames_the_session_first_waits_until_claude_code_lists_it_so_then_types_the_prompt() {
    rt().block_on(async {
        let f = FakeDaemon::new("worktree-ab", true);
        let p = printed();
        let mut io = against(f, p);
        io.caller_session_id = None;
        session_command(
            &args(&[
                "launch", "--cwd", "/repo/wt", "--name", "impl-79", "--trust", "--prompt", "do #79",
            ]),
            &io,
        )
        .await
        .unwrap();
        assert_eq!(
            f.ops(),
            [
                "session.launch",
                "session.list",
                "session.rename",
                "session.list",
                "session.input"
            ]
        );
        assert_eq!(
            f.calls.borrow()[0],
            json!({ "op": "session.launch", "cwd": "/repo/wt", "name": "impl-79", "trust": true })
        );
        assert_eq!(
            f.calls.borrow()[4],
            json!({ "op": "session.input", "sessionId": SID, "text": "do #79" })
        );
        assert_eq!(
            out_json(p, 0),
            json!({ "sessionId": SID, "name": "impl-79", "cwd": "/repo/wt", "terminal": "gasho-x-1234" })
        );
        assert_eq!(*p.notes.borrow(), ["renaming the session to \"impl-79\""]);
    });
}

#[test]
fn launch_without_a_name_gives_the_name_claude_code_lists_and_a_prompt_can_come_from_a_file_or_standard_input() {
    rt().block_on(async {
        for (flags, text) in [
            (["--prompt-file", "p.md"], "file:p.md"),
            (["--prompt", "-"], "from stdin"),
        ] {
            let f = FakeDaemon::new("wt-9f", true);
            let p = printed();
            let mut a = args(&["launch", "--cwd", "/repo/wt"]);
            a.extend(args(&flags));
            session_command(&a, &against(f, p)).await.unwrap();
            assert_eq!(f.ops(), ["session.launch", "session.list", "session.input"]);
            assert_eq!(
                f.calls.borrow()[2],
                json!({ "op": "session.input", "sessionId": SID, "text": text })
            );
            assert_eq!(out_json(p, 0)["name"], json!("wt-9f"));
        }
    });
}

#[test]
fn a_rename_claude_code_does_not_show_in_time_leaves_a_warning_and_the_name_it_still_lists() {
    rt().block_on(async {
        let f = FakeDaemon::new("wt-9f", false);
        let p = printed();
        let mut io = against(f, p);
        io.rename_wait = Duration::ZERO;
        session_command(&args(&["launch", "--cwd", "/repo/wt", "--name", "impl"]), &io)
            .await
            .unwrap();
        let r = out_json(p, 0);
        assert_eq!(r["name"], json!("wt-9f"));
        assert!(
            r["warning"]
                .as_str()
                .unwrap()
                .contains("does not list the session as \"impl\" yet")
        );
    });
}

#[test]
fn the_caller_is_claude_codes_session_or_else_the_thread_of_codex_that_runs_the_command() {
    let env = |vars: &'static [(&'static str, &'static str)]| {
        move |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    };
    assert_eq!(
        caller_session_id(env(&[("CODEX_THREAD_ID", "thread-1")])).as_deref(),
        Some("thread-1")
    );
    assert_eq!(
        caller_session_id(env(&[
            ("CLAUDE_CODE_SESSION_ID", "claude-1"),
            ("CODEX_THREAD_ID", "thread-1")
        ]))
        .as_deref(),
        Some("claude-1")
    );
    assert_eq!(
        caller_session_id(env(&[("CLAUDE_CODE_SESSION_ID", ""), ("CODEX_THREAD_ID", "thread-1")])).as_deref(),
        Some("thread-1")
    );
    assert_eq!(caller_session_id(env(&[])), None);
}

#[test]
fn answer_prints_a_sessions_question_or_sends_its_answers_in_order() {
    rt().block_on(async {
        let f = FakeDaemon::new("impl-79", true);
        *f.session.borrow_mut() = Some(json!({ "sessionId": SID, "name": "impl-79" }));
        let p = printed();
        let io = against(f, p);
        session_command(&args(&["answer", "impl-79"]), &io).await.unwrap();
        assert_eq!(
            out_json(p, 0),
            json!({ "sessionId": SID, "name": "impl-79", "id": "q1", "questions": [{ "question": "どの案？" }] })
        );
        session_command(
            &args(&[
                "answer",
                SID,
                "--id",
                "q1",
                "--answer",
                "A 案",
                "--answer",
                "自由に書いた文",
            ]),
            &io,
        )
        .await
        .unwrap();
        assert_eq!(
            *f.calls.borrow().last().unwrap(),
            json!({ "op": "session.answer", "sessionId": SID, "id": "q1", "answers": ["A 案", "自由に書いた文"] })
        );
        assert_eq!(
            out_json(p, 1),
            json!({ "sessionId": SID, "name": "impl-79", "id": "q1", "answered": true })
        );

        // An answer that is not said to be one is not left out in silence.
        let asked = f.calls.borrow().len();
        for (a, error) in [
            (vec!["answer"], "needs the session's name or id"),
            (vec!["answer", "impl-79", "A 案"], "does not take A 案"),
            (
                vec!["answer", "impl-79", "--answers", "A 案"],
                "does not take --answers",
            ),
            (vec!["answer", "impl-79", "--answer"], "--answer needs a value"),
            (
                vec!["answer", "impl-79", "--id", "--answer", "A 案"],
                "--id needs a value",
            ),
        ] {
            let e = session_command(&args(&a), &io).await.unwrap_err();
            assert!(e.contains(error), "{a:?}: {e}");
        }
        assert_eq!(f.calls.borrow().len(), asked);
    });
}

#[test]
fn wait_says_for_the_session_that_runs_it_what_it_waits_for_and_what_it_does_then() {
    rt().block_on(async {
        let f = FakeDaemon::new("wt-9f", true);
        let p = printed();
        let mut io = against(f, p);
        io.caller_session_id = Some(SID.into());
        session_command(&args(&["wait", "--for", "CI の結果", "--then", "落ちたら直す"]), &io)
            .await
            .unwrap();
        assert_eq!(
            *f.calls.borrow(),
            [json!({ "op": "session.wait", "sessionId": SID, "for": "CI の結果", "then": "落ちたら直す" })]
        );
        assert_eq!(
            out_json(p, 0),
            json!({ "sessionId": SID, "for": "CI の結果", "then": "落ちたら直す" })
        );

        // Both are needed, and a session to say it for; the daemon's refusal is the error.
        for (caller, a, error) in [
            (Some(SID), vec!["wait", "--for", "CI"], "session wait needs --then TEXT"),
            (Some(SID), vec!["wait", "--then", "x"], "session wait needs --for TEXT"),
            (
                None,
                vec!["wait", "--for", "CI", "--then", "x"],
                "neither CLAUDE_CODE_SESSION_ID nor CODEX_THREAD_ID",
            ),
            (
                Some("other"),
                vec!["wait", "--for", "CI", "--then", "x"],
                "not a session that Gasho started",
            ),
        ] {
            io.caller_session_id = caller.map(String::from);
            let e = session_command(&args(&a), &io).await.unwrap_err();
            assert!(e.contains(error), "{e}");
        }
    });
}

#[test]
fn launch_from_a_sessions_claude_code_passes_that_session_on_as_the_parent() {
    rt().block_on(async {
        let f = FakeDaemon::new("wt-9f", true);
        let p = printed();
        let mut io = against(f, p);
        io.caller_session_id = Some("parent-id".into());
        session_command(&args(&["launch", "--cwd", "/repo/wt", "--chrome"]), &io)
            .await
            .unwrap();
        assert_eq!(
            f.calls.borrow()[0],
            json!({ "op": "session.launch", "cwd": "/repo/wt", "chrome": true, "launchedBy": "parent-id" })
        );
        assert_eq!(out_json(p, 0)["launchedBy"], json!("parent-id"));
    });
}

#[test]
fn launch_with_an_effort_level_asks_first_whether_the_daemon_knows_it_and_passes_it_on() {
    rt().block_on(async {
        let f = FakeDaemon::new("wt-9f", true);
        let p = printed();
        let mut io = against(f, p);
        io.caller_session_id = None;
        session_command(
            &args(&["launch", "--cwd", "/repo/wt", "--agent", "codex", "--effort", "high"]),
            &io,
        )
        .await
        .unwrap();
        assert_eq!(f.ops(), ["daemon.status", "session.launch", "session.list"]);
        assert_eq!(
            f.calls.borrow()[1],
            json!({ "op": "session.launch", "cwd": "/repo/wt", "agent": "codex", "effort": "high" })
        );
        assert!(
            session_command(&args(&["launch", "--cwd", "/repo/wt", "--effort"]), &io)
                .await
                .unwrap_err()
                .contains("--effort needs a value")
        );
    });
}

#[test]
fn a_daemon_that_does_not_say_it_knows_effort_is_not_asked_to_launch() {
    rt().block_on(async {
        // As gasho-daemon 1.11.0 answers daemon.status, and as one without daemon.status answers.
        for (status, said) in [
            (
                json!({ "ok": true, "version": "1.11.0", "home": "/h", "update": { "canUpdate": true } }),
                "gasho-daemon 1.11.0 does not know --effort and would start the session without it, so nothing was started",
            ),
            (
                json!({ "ok": false, "error": "unknown op: daemon.status" }),
                "cannot tell whether gasho-daemon knows --effort, so nothing was started: unknown op: daemon.status",
            ),
        ] {
            let calls: &'static RefCell<Vec<String>> = Box::leak(Box::new(RefCell::new(Vec::new())));
            let status: &'static Value = Box::leak(Box::new(status));
            let p = printed();
            let io = cli(
                move |req| {
                    calls.borrow_mut().push(req["op"].as_str().unwrap().to_string());
                    boxed(std::future::ready(Ok(status.clone())))
                },
                p,
            );
            let e = session_command(&args(&["launch", "--cwd", "/x", "--effort", "low", "--prompt", "hi"]), &io)
                .await
                .unwrap_err();
            assert!(e.contains(said), "{e}");
            assert_eq!(*calls.borrow(), ["daemon.status"]);
        }
    });
}

#[test]
fn a_daemon_that_does_not_say_it_knows_antigravity_is_not_asked_to_launch_it_and_one_that_does_is() {
    rt().block_on(async {
        // gasho-daemon 1.22.0 knows --effort but not Antigravity: it would start Claude Code.
        for (options, said) in [
            (
                json!(["effort"]),
                Some(
                    "gasho-daemon 1.22.0 does not know --agent antigravity and would start the session without it, so nothing was started",
                ),
            ),
            (json!(["effort", "antigravity"]), None),
        ] {
            let calls: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
            let status: &'static Value =
                Box::leak(Box::new(json!({ "ok": true, "version": "1.22.0", "launchOptions": options })));
            let p = printed();
            let io = cli(
                move |req| {
                    calls.borrow_mut().push(req.clone());
                    let answer = match req["op"].as_str().unwrap() {
                        "daemon.status" => status.clone(),
                        "session.launch" => json!({ "ok": true, "sessionId": SID }),
                        _ => json!({ "ok": true, "sessions": [{ "sessionId": SID, "name": "w", "cwd": "/x", "agent": "antigravity" }] }),
                    };
                    boxed(std::future::ready(Ok(answer)))
                },
                p,
            );
            let r = session_command(&args(&["launch", "--cwd", "/x", "--agent", "antigravity"]), &io).await;
            match said {
                Some(said) => {
                    let e = r.unwrap_err();
                    assert!(e.contains(said), "{e}");
                    assert_eq!(calls.borrow().len(), 1);
                }
                None => {
                    r.unwrap();
                    assert_eq!(
                        calls.borrow()[1],
                        json!({ "op": "session.launch", "cwd": "/x", "agent": "antigravity" })
                    );
                }
            }
        }
    });
}

#[test]
fn a_launch_that_fails_says_why_and_nothing_is_typed() {
    rt().block_on(async {
        let calls: &'static RefCell<Vec<String>> = Box::leak(Box::new(RefCell::new(Vec::new())));
        let p = printed();
        let io = cli(
            |req| {
                calls.borrow_mut().push(req["op"].as_str().unwrap().to_string());
                boxed(std::future::ready(Ok(
                    json!({ "ok": false, "error": "このフォルダーは、まだ Claude Code に信頼されていません。", "needsTrust": true }),
                )))
            },
            p,
        );
        let e = session_command(&args(&["launch", "--cwd", "/x", "--prompt", "hi"]), &io)
            .await
            .unwrap_err();
        assert!(e.contains("信頼されていません"));
        assert_eq!(*calls.borrow(), ["session.launch"]);
        assert!(session_command(&args(&["launch"]), &io).await.unwrap_err().contains("needs --cwd"));
        assert!(
            session_command(&args(&["launch", "--cwd", "/x", "--prompt", "a", "--prompt-file", "b"]), &io)
                .await
                .unwrap_err()
                .contains("only once")
        );
        assert!(
            session_command(&args(&["launch", "--cwd", "/x", "--agent", "gemini"]), &io)
                .await
                .unwrap_err()
                .contains("unknown agent: gemini")
        );
    });
}

fn listing(
    sessions: Value,
    sent: &'static RefCell<Vec<Value>>,
    answer: fn(&Value) -> Value,
) -> impl Fn(Value) -> BoxFuture<'static, Result<Value, String>> {
    move |req| {
        let r = if req["op"] == "session.list" {
            json!({ "ok": true, "sessions": sessions.clone() })
        } else {
            sent.borrow_mut().push(req.clone());
            answer(&req)
        };
        boxed(std::future::ready(Ok(r)))
    }
}

#[test]
fn send_finds_the_session_by_the_name_claude_code_lists_its_gasho_name_or_its_id() {
    rt().block_on(async {
        let sessions = json!([
            { "sessionId": "id-1", "name": "impl-79", "cwd": "/a", "terminal": "t1", "agent": "claude", "status": "idle" },
            { "sessionId": "id-2", "name": "wt-ab", "gashoName": "review", "cwd": "/b", "terminal": "t2", "agent": "claude", "status": "busy" },
        ]);
        let sent: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
        let p = printed();
        let io = cli(
            listing(sessions.clone(), sent, |req| json!({ "ok": true, "queued": req["sessionId"] == "id-2" })),
            p,
        );
        session_command(&args(&["send", "impl-79", "--text", "hello"]), &io).await.unwrap();
        session_command(&args(&["send", "review", "--file", "msg.txt"]), &io).await.unwrap();
        session_command(&args(&["send", "id-2", "-"]), &io).await.unwrap();
        assert_eq!(
            *sent.borrow(),
            [
                json!({ "op": "session.input", "sessionId": "id-1", "text": "hello" }),
                json!({ "op": "session.input", "sessionId": "id-2", "text": "file:msg.txt" }),
                json!({ "op": "session.input", "sessionId": "id-2", "text": "from stdin" }),
            ]
        );
        assert_eq!(out_json(p, 1), json!({ "sessionId": "id-2", "name": "wt-ab", "queued": true }));
        assert!(
            session_command(&args(&["send", "nobody", "--text", "x"]), &io)
                .await
                .unwrap_err()
                .contains("no session started by Gasho is named \"nobody\"")
        );
        assert!(session_command(&args(&["send", "impl-79"]), &io).await.unwrap_err().contains("needs --text"));
        let list = sessions.as_array().unwrap();
        let mut twice = list.clone();
        let mut third = list[0].clone();
        third["sessionId"] = json!("id-3");
        twice.push(third);
        assert!(pick(&twice, "impl-79").unwrap_err().contains("2 sessions are named"));
        // After /clear, the id from before still finds it.
        let mut cleared = list[1].clone();
        cleared["sessionId"] = json!("id-3");
        cleared["previousSessionIds"] = json!(["id-2"]);
        let after = [list[0].clone(), cleared];
        assert_eq!(pick(&after, "id-2").unwrap()["sessionId"], json!("id-3"));
    });
}

#[test]
fn send_and_remove_read_the_list_again_after_a_refresh_only_when_it_may_not_tell_the_session_for_sure() {
    rt().block_on(async {
        let session = |id: &str, name: &str| {
            json!({ "sessionId": id, "name": name, "cwd": "/a", "terminal": "t", "agent": "claude", "status": "idle" })
        };
        // As the daemon has them now: Claude Code does not show the name "impl-79" was given yet, and "new" has just
        // started. A refresh (`fresh`) finds both.
        let mut renaming = session("id-1", "wt-ab");
        renaming["gashoName"] = json!("impl-79");
        let now = json!([renaming, session("id-2", "review")]);
        let fresh = json!([session("id-1", "impl-79"), session("id-2", "review"), session("id-3", "new")]);
        let calls: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
        let p = printed();
        let io = cli(
            move |req| {
                calls.borrow_mut().push(req.clone());
                let r = match (req["op"].as_str().unwrap(), req.get("fresh")) {
                    ("session.list", None) => json!({ "ok": true, "sessions": now.clone() }),
                    ("session.list", Some(_)) => json!({ "ok": true, "sessions": fresh.clone() }),
                    _ => json!({ "ok": true }),
                };
                boxed(std::future::ready(Ok(r)))
            },
            p,
        );
        // The lists asked for (whether each was `fresh`), and the session the command went to.
        let io = &io;
        let run = |a: Vec<String>| async move {
            calls.borrow_mut().clear();
            let r = session_command(&a, io).await;
            let c = calls.borrow();
            let lists: Vec<bool> = c
                .iter()
                .filter(|c| c["op"] == "session.list")
                .map(|c| c.get("fresh") == Some(&json!(true)))
                .collect();
            let to = c.iter().find(|c| c["op"] != "session.list").map(|c| c["sessionId"].clone());
            (r, lists, to)
        };
        let (r, lists, to) = run(args(&["send", "review", "--text", "hi"])).await;
        assert_eq!((r, lists, to), (Ok(()), vec![false], Some(json!("id-2"))));
        // By its id, also while it is to show another name.
        let (r, lists, to) = run(args(&["send", "id-1", "--text", "hi"])).await;
        assert_eq!((r, lists, to), (Ok(()), vec![false], Some(json!("id-1"))));
        // The name a row has as its gashoName, and one no session has yet, are looked for again, once.
        let (r, lists, to) = run(args(&["send", "impl-79", "--text", "hi"])).await;
        assert_eq!((r, lists, to), (Ok(()), vec![false, true], Some(json!("id-1"))));
        let (r, lists, to) = run(args(&["send", "new", "--text", "hi"])).await;
        assert_eq!((r, lists, to), (Ok(()), vec![false, true], Some(json!("id-3"))));
        let (r, lists, to) = run(args(&["send", "nobody", "--text", "hi"])).await;
        assert!(r.unwrap_err().contains("no session started by Gasho is named \"nobody\""));
        assert_eq!((lists, to), (vec![false, true], None));
        let (r, lists, to) = run(args(&["remove", "impl-79"])).await;
        assert_eq!((r, lists, to), (Ok(()), vec![false, true], Some(json!("id-1"))));
        // Two sessions with the name, in the list as it is: the one read again tells.
        let two = json!([session("id-1", "x"), session("id-2", "x")]);
        assert!(picked_for_sure(two.as_array().unwrap(), "x").is_none());
        assert!(picked_for_sure(two.as_array().unwrap(), "id-2").is_some());
    });
}

#[test]
fn list_prints_one_line_per_session_or_json() {
    rt().block_on(async {
        let sessions = json!([{ "sessionId": "id-1", "name": "impl-79", "cwd": "/a", "terminal": "t1", "agent": "claude", "status": "idle" }]);
        let sent: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
        let p = printed();
        let io = cli(listing(sessions.clone(), sent, |_| json!({ "ok": true })), p);
        session_command(&args(&["list"]), &io).await.unwrap();
        session_command(&args(&["list", "--json"]), &io).await.unwrap();
        assert_eq!(p.out.borrow()[0], "impl-79\tidle\t/a\tid-1\tclaude");
        assert_eq!(out_json(p, 1), sessions);
        let p = printed();
        session_command(&args(&["list"]), &cli(listing(json!([]), sent, |_| json!({ "ok": true })), p))
            .await
            .unwrap();
        assert!(p.out.borrow()[0].contains("no sessions"));
        // A session whose folder is gone says so.
        let mut gone = sessions.clone();
        gone[0]["cwdMissing"] = json!(true);
        let p = printed();
        let io = cli(listing(gone, sent, |_| json!({ "ok": true })), p);
        session_command(&args(&["list"]), &io).await.unwrap();
        session_command(&args(&["list", "--json"]), &io).await.unwrap();
        assert_eq!(p.out.borrow()[0], "impl-79\tidle\t/a\tid-1\tclaude\t(folder missing)");
        assert_eq!(out_json(p, 1)[0]["cwdMissing"], json!(true));
    });
}

// 4rtofl/Gasho.Epic#2066
#[test]
fn list_marks_a_session_that_waits_with_whether_it_asks_a_question_or_for_a_permission() {
    rt().block_on(async {
        let session = |id: &str, status: &str, asks: Value| {
            let mut s = json!({ "sessionId": id, "name": "n", "cwd": "/a", "agent": "codex", "status": status });
            if !asks.is_null() {
                s["asks"] = asks;
            }
            s
        };
        let question =
            json!({ "kind": "question", "summary": "どの案？", "questions": [{ "question": "どの案？", "options": [] }] });
        let permission = json!({ "kind": "permission", "summary": "rm a", "toolName": "Bash" });
        let plan = json!({ "kind": "plan", "summary": "版を上げる", "toolName": "ExitPlanMode" });
        let mut gone = session("id-5", "waiting", json!([question]));
        gone["cwdMissing"] = json!(true);
        let sessions = json!([
            session("id-1", "waiting", json!([question])),
            session("id-2", "waiting", json!([permission, permission])),
            session("id-3", "waiting", json!([plan])),
            session("id-4", "waiting", json!([permission, question, permission])),
            gone,
            session("id-6", "busy", Value::Null),
            session("id-7", "idle", Value::Null),
        ]);
        let sent: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
        let p = printed();
        let io = cli(listing(sessions.clone(), sent, |_| json!({ "ok": true })), p);
        session_command(&args(&["list"]), &io).await.unwrap();
        assert_eq!(
            *p.out.borrow(),
            [
                "n\twaiting\t/a\tid-1\tcodex\t(question)",
                "n\twaiting\t/a\tid-2\tcodex\t(permission)",
                "n\twaiting\t/a\tid-3\tcodex\t(plan)",
                "n\twaiting\t/a\tid-4\tcodex\t(permission, question)",
                "n\twaiting\t/a\tid-5\tcodex\t(folder missing)\t(question)",
                "n\tbusy\t/a\tid-6\tcodex",
                "n\tidle\t/a\tid-7\tcodex",
            ]
        );
        session_command(&args(&["list", "--json"]), &io).await.unwrap();
        assert_eq!(out_json(p, 7), sessions);
    });
}

#[test]
fn codex_has_no_terminal_and_the_list_says_which_agent_runs_each_session() {
    rt().block_on(async {
        let codex = json!({ "sessionId": "thread-1", "name": "調査", "cwd": "/a", "agent": "codex", "status": "idle" });
        let calls: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
        let p = printed();
        let io = cli(
            move |req| {
                calls.borrow_mut().push(req.clone());
                let r = if req["op"] == "session.launch" {
                    json!({ "ok": true, "sessionId": "thread-1" })
                } else {
                    json!({ "ok": true, "sessions": [codex.clone()] })
                };
                boxed(std::future::ready(Ok(r)))
            },
            p,
        );
        session_command(
            &args(&[
                "launch",
                "--cwd",
                "/a",
                "--name",
                "調査",
                "--agent",
                "codex",
                "--prompt",
                "はじめて",
            ]),
            &io,
        )
        .await
        .unwrap();
        assert_eq!(
            calls.borrow()[0],
            json!({ "op": "session.launch", "cwd": "/a", "name": "調査", "agent": "codex" })
        );
        assert_eq!(
            calls.borrow().last().unwrap(),
            &json!({ "op": "session.input", "sessionId": "thread-1", "text": "はじめて" })
        );
        assert_eq!(
            out_json(p, 0),
            json!({ "sessionId": "thread-1", "name": "調査", "cwd": "/a", "agent": "codex" })
        );
        session_command(&args(&["list"]), &io).await.unwrap();
        assert_eq!(p.out.borrow()[1], "調査\tidle\t/a\tthread-1\tcodex");
    });
}

#[test]
fn session_remove_finds_the_session_as_send_does_removes_it_by_its_id_and_says_why_when_the_daemon_refuses() {
    rt().block_on(async {
        let sessions = json!([
            { "sessionId": "id-1", "name": "impl-79", "cwd": "/gone", "terminal": "t1", "agent": "claude", "status": "idle", "cwdMissing": true },
            { "sessionId": "id-2", "name": "wt-ab", "gashoName": "review", "cwd": "/b", "terminal": "t2", "agent": "claude", "status": "busy" },
        ]);
        let sent: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
        let p = printed();
        let io = cli(
            listing(sessions, sent, |req| {
                if req["sessionId"] == "id-2" {
                    json!({ "ok": false, "error": "削除できません。" })
                } else {
                    json!({ "ok": true })
                }
            }),
            p,
        );
        session_command(&args(&["remove", "impl-79"]), &io).await.unwrap();
        assert_eq!(*sent.borrow(), [json!({ "op": "session.remove", "sessionId": "id-1" })]);
        assert_eq!(out_json(p, 0), json!({ "sessionId": "id-1", "name": "impl-79", "cwd": "/gone" }));
        assert!(session_command(&args(&["remove", "review"]), &io).await.unwrap_err().contains("削除できません。"));
        assert!(
            session_command(&args(&["remove", "nobody"]), &io)
                .await
                .unwrap_err()
                .contains("no session started by Gasho is named \"nobody\"")
        );
        assert!(
            session_command(&args(&["remove"]), &io)
                .await
                .unwrap_err()
                .contains("needs the session's name or id")
        );
        assert_eq!(sent.borrow().len(), 2);
    });
}

#[test]
fn fork_finds_the_session_as_send_does_forks_it_by_its_id_then_types_the_prompt_into_the_copy() {
    rt().block_on(async {
        let source = json!({ "sessionId": "id-1", "name": "impl-79", "cwd": "/a", "terminal": "t1", "agent": "claude", "status": "idle" });
        let copy = json!({ "sessionId": "id-9", "name": "impl-79 のフォーク", "cwd": "/a", "terminal": "t9", "agent": "claude", "status": "idle", "chrome": true });
        let calls: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
        let p = printed();
        let io = cli(
            move |req| {
                calls.borrow_mut().push(req.clone());
                let r = match req["op"].as_str().unwrap() {
                    "session.fork" => json!({ "ok": true, "sessionId": "id-9" }),
                    "session.list" => json!({ "ok": true, "sessions": [source.clone(), copy.clone()] }),
                    _ => json!({ "ok": true }),
                };
                boxed(std::future::ready(Ok(r)))
            },
            p,
        );
        session_command(&args(&["fork", "impl-79", "--chrome", "--prompt", "check it"]), &io)
            .await
            .unwrap();
        {
        let c = calls.borrow();
        assert_eq!(c[1], json!({ "op": "session.fork", "sessionId": "id-1", "chrome": true }));
        assert_eq!(c.last().unwrap(), &json!({ "op": "session.input", "sessionId": "id-9", "text": "check it" }));
        assert_eq!(
            out_json(p, 0),
            json!({ "sessionId": "id-9", "name": "impl-79 のフォーク", "cwd": "/a", "terminal": "t9", "chrome": true, "forkOf": "id-1" })
        );
        }
        assert!(session_command(&args(&["fork"]), &io).await.unwrap_err().contains("needs the session's name or id"));
    });
}

// control.test.ts:529
#[test]
fn fork_waits_until_claude_code_lists_the_copy_under_its_own_name_and_says_so_when_it_does_not_in_time() {
    const COPY: &str = "ffffffff-0000-1111-2222-444444444444";
    rt().block_on(async {
        for shows in [true, false] {
            let lists: &'static RefCell<usize> = Box::leak(Box::new(RefCell::new(0)));
            let p = printed();
            let mut io = cli(
                move |req| {
                    let r = if req["op"] == "session.fork" {
                        json!({ "ok": true, "sessionId": COPY })
                    } else {
                        *lists.borrow_mut() += 1;
                        // Until Claude Code shows the /rename, the copy is listed under the source's name.
                        let renamed = shows && *lists.borrow() >= 4;
                        let mut copy = json!({ "sessionId": COPY, "name": if renamed { "src-chrome" } else { "src" }, "cwd": "/w", "agent": "claude", "status": "idle" });
                        if !renamed {
                            copy["gashoName"] = json!("src-chrome");
                        }
                        json!({ "ok": true, "sessions": [
                            { "sessionId": SID, "name": "src", "cwd": "/w", "agent": "claude", "status": "idle" },
                            copy,
                        ] })
                    };
                    boxed(std::future::ready(Ok(r)))
                },
                p,
            );
            io.rename_wait = if shows {
                Duration::from_secs(60)
            } else {
                Duration::ZERO
            };
            session_command(&args(&["fork", SID, "--name", "src-chrome"]), &io)
                .await
                .unwrap();
            let r = out_json(p, 0);
            if shows {
                assert_eq!(r["name"], json!("src-chrome"));
                assert_eq!(r.get("warning"), None);
            } else {
                assert_eq!(r["name"], json!("src"));
                let warning = r["warning"].as_str().unwrap();
                assert!(
                    warning.contains("does not list the copy as \"src-chrome\" yet"),
                    "{warning}"
                );
            }
        }
    });
}

struct WorktreeFake {
    sent: RefCell<Vec<(Value, Duration)>>,
    answer: RefCell<Value>,
    out: RefCell<Vec<String>>,
}

fn worktree_cli(f: &'static WorktreeFake) -> WorktreeCliIo<'static> {
    WorktreeCliIo {
        request: Box::new(move |req, ms| {
            f.sent.borrow_mut().push((req, ms));
            boxed(std::future::ready(Ok(f.answer.borrow().clone())))
        }),
        out: Box::new(move |s| f.out.borrow_mut().push(s.to_string())),
        resolve: Box::new(|p| {
            crate::util::resolve(&Path::new("/here").join(p))
                .to_string_lossy()
                .into_owned()
        }),
    }
}

#[test]
fn worktree_remove_sends_the_folder_as_an_absolute_path_waits_long_enough_and_prints_what_it_removed_or_why_not() {
    rt().block_on(async {
        let f: &'static WorktreeFake = Box::leak(Box::new(WorktreeFake {
            sent: RefCell::new(Vec::new()),
            answer: RefCell::new(json!({
                "ok": true, "ended": ["id-1"], "path": "/repo-wt/79", "branch": "feat/79",
                "endedSessions": [{ "sessionId": "id-1", "name": "impl-79" }],
            })),
            out: RefCell::new(Vec::new()),
        }));
        let io = worktree_cli(f);
        worktree_command(&args(&["remove", "79"]), &io).await.unwrap();
        worktree_command(&args(&["remove", "--force", "/repo-wt/79"]), &io).await.unwrap();
        let sent: Vec<Value> = f.sent.borrow().iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(
            sent,
            [
                json!({ "op": "worktree.remove", "path": "/here/79" }),
                json!({ "op": "worktree.remove", "path": "/repo-wt/79", "force": true }),
            ]
        );
        assert!(f.sent.borrow()[0].1 >= Duration::from_secs(160));
        assert_eq!(
            serde_json::from_str::<Value>(&f.out.borrow()[0]).unwrap(),
            json!({ "path": "/repo-wt/79", "branch": "feat/79", "ended": [{ "sessionId": "id-1", "name": "impl-79" }] })
        );
        *f.answer.borrow_mut() = json!({ "ok": false, "error": "この worktree には未コミットの変更が 2 件あるため、削除していません。", "changes": { "uncommitted": 2, "unpushed": 0 } });
        assert!(worktree_command(&args(&["remove", "/repo-wt/79"]), &io).await.unwrap_err().contains("未コミットの変更が 2 件"));
        *f.answer.borrow_mut() = json!({ "ok": false, "error": "終了できないセッションがあるため、worktree は削除していません：id-2", "endedSessions": [{ "sessionId": "id-1", "name": "impl-79" }] });
        let e = worktree_command(&args(&["remove", "/repo-wt/79"]), &io).await.unwrap_err();
        assert!(regex::Regex::new(r"(?s)終了できないセッション.*ended meanwhile: impl-79").unwrap().is_match(&e), "{e}");
        let before = f.sent.borrow().len();
        assert!(worktree_command(&args(&["remove"]), &io).await.unwrap_err().contains("needs one folder"));
        assert!(worktree_command(&args(&["remove", "a", "b"]), &io).await.unwrap_err().contains("needs one folder"));
        assert!(worktree_command(&args(&["remove", "a", "--branch"]), &io).await.unwrap_err().contains("does not take --branch"));
        assert!(regex::Regex::new(r"(?s)usage:.*worktree remove").unwrap().is_match(&worktree_command(&args(&["list"]), &io).await.unwrap_err()));
        assert_eq!(f.sent.borrow().len(), before);
    });
}

#[test]
fn worktree_name_sends_the_folder_as_an_absolute_path_with_one_name_or_clear_and_prints_the_worktrees_folder() {
    rt().block_on(async {
        let f: &'static WorktreeFake = Box::leak(Box::new(WorktreeFake {
            sent: RefCell::new(Vec::new()),
            answer: RefCell::new(json!({ "ok": true, "path": "/repo-wt/255", "name": "#255 name" })),
            out: RefCell::new(Vec::new()),
        }));
        let io = worktree_cli(f);
        worktree_command(&args(&["name", "src", "#255 name"]), &io)
            .await
            .unwrap();
        *f.answer.borrow_mut() = json!({ "ok": true, "path": "/repo-wt/255" });
        worktree_command(&args(&["name", "--clear", "/repo-wt/255"]), &io)
            .await
            .unwrap();
        let sent: Vec<Value> = f.sent.borrow().iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(
            sent,
            [
                json!({ "op": "worktree.name", "path": "/here/src", "name": "#255 name" }),
                json!({ "op": "worktree.name", "path": "/repo-wt/255" }),
            ]
        );
        let printed: Vec<Value> = f
            .out
            .borrow()
            .iter()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        assert_eq!(
            printed,
            [
                json!({ "path": "/repo-wt/255", "name": "#255 name" }),
                json!({ "path": "/repo-wt/255" })
            ]
        );
        *f.answer.borrow_mut() = json!({ "ok": false, "error": "Gasho サーバーにつながっていません。" });
        assert!(
            worktree_command(&args(&["name", "/repo-wt/255", "x"]), &io)
                .await
                .unwrap_err()
                .contains("つながっていません")
        );
        let before = f.sent.borrow().len();
        // Unquoted, "#255 name" would reach it as two words (or none, after a shell's "#").
        for a in [
            args(&["name", "/repo-wt/255", "255", "name"]),
            args(&["name", "/repo-wt/255"]),
            args(&["name", "/repo-wt/255", "x", "--clear"]),
        ] {
            assert!(worktree_command(&a, &io).await.unwrap_err().contains("one name"));
        }
        assert!(
            worktree_command(&args(&["name", "/repo-wt/255", "--force"]), &io)
                .await
                .unwrap_err()
                .contains("does not take --force")
        );
        assert_eq!(f.sent.borrow().len(), before);
    });
}

#[test]
fn launch_with_an_account_asks_a_daemon_that_knows_it_and_sends_it() {
    rt().block_on(async {
        for (options, said) in [
            (
                json!(["effort", "antigravity"]),
                Some("does not know --account and would start the session without it, so nothing was started"),
            ),
            (json!(["effort", "antigravity", "account"]), None),
        ] {
            let calls: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
            let status: &'static Value =
                Box::leak(Box::new(json!({ "ok": true, "version": "1.52.0", "launchOptions": options })));
            let p = printed();
            let io = cli(
                move |req| {
                    calls.borrow_mut().push(req.clone());
                    let answer = match req["op"].as_str().unwrap() {
                        "daemon.status" => status.clone(),
                        "session.launch" => json!({ "ok": true, "sessionId": SID }),
                        _ => json!({ "ok": true, "sessions": [{ "sessionId": SID, "name": "w", "cwd": "/x", "agent": "claude" }] }),
                    };
                    boxed(std::future::ready(Ok(answer)))
                },
                p,
            );
            let r = session_command(&args(&["launch", "--cwd", "/x", "--account", "home"]), &io).await;
            match said {
                Some(said) => {
                    let e = r.unwrap_err();
                    assert!(e.contains(said), "{e}");
                    assert_eq!(calls.borrow().len(), 1);
                }
                None => {
                    r.unwrap();
                    assert_eq!(
                        calls.borrow()[1],
                        json!({ "op": "session.launch", "cwd": "/x", "account": "home" })
                    );
                }
            }
        }
        assert_eq!(
            parse_request(&json!({ "op": "session.launch", "cwd": "/a", "account": "home" })).unwrap(),
            json!({ "op": "session.launch", "cwd": "/a", "account": "home" })
        );
        assert!(parse_request(&json!({ "op": "session.launch", "cwd": "/a", "account": 1 })).is_err());
    });
}

// 4rtofl/Gasho.Epic#833
#[test]
fn launch_with_a_model_asks_a_daemon_that_knows_it_and_sends_it() {
    rt().block_on(async {
        // gasho-daemon 1.90.0 knows the others but not --model: it would start Claude Code with the default model.
        for (options, said) in [
            (
                json!(["effort", "antigravity", "account", "qwen"]),
                Some("gasho-daemon 1.90.0 does not know --model and would start the session without it, so nothing was started"),
            ),
            (json!(["effort", "antigravity", "account", "qwen", "model"]), None),
        ] {
            let calls: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
            let status: &'static Value =
                Box::leak(Box::new(json!({ "ok": true, "version": "1.90.0", "launchOptions": options })));
            let p = printed();
            let io = cli(
                move |req| {
                    calls.borrow_mut().push(req.clone());
                    let answer = match req["op"].as_str().unwrap() {
                        "daemon.status" => status.clone(),
                        "session.launch" => json!({ "ok": true, "sessionId": SID }),
                        _ => json!({ "ok": true, "sessions": [{ "sessionId": SID, "name": "w", "cwd": "/x", "agent": "claude" }] }),
                    };
                    boxed(std::future::ready(Ok(answer)))
                },
                p,
            );
            let r = session_command(&args(&["launch", "--cwd", "/x", "--model", "claude-sonnet-5-5"]), &io).await;
            match said {
                Some(said) => {
                    let e = r.unwrap_err();
                    assert!(e.contains(said), "{e}");
                    assert_eq!(calls.borrow().len(), 1);
                }
                None => {
                    r.unwrap();
                    assert_eq!(
                        calls.borrow()[1],
                        json!({ "op": "session.launch", "cwd": "/x", "model": "claude-sonnet-5-5" })
                    );
                    let before = calls.borrow().len();
                    let e = session_command(&args(&["launch", "--cwd", "/x", "--model", "--trust"]), &io)
                        .await
                        .unwrap_err();
                    assert!(e.contains("--model needs a value"), "{e}");
                    assert_eq!(calls.borrow().len(), before);
                }
            }
        }
    });
}

// 4rtofl/Gasho.Daemon#499: a gasho-daemon that knows --model for Claude Code only would refuse it, or start the session
// without it: one that does not say it takes it for the other agents is not asked.
#[test]
fn launch_of_another_agent_with_a_model_asks_a_daemon_that_takes_it_for_every_agent() {
    rt().block_on(async {
        for agent in ["codex", "antigravity", "qwen"] {
            for known in [false, true] {
                let mut options = json!(["effort", "antigravity", "account", "qwen", "model", "noScreen", "tables"]);
                if known {
                    options.as_array_mut().unwrap().push(json!("agentModel"));
                }
                let calls: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
                let status: &'static Value =
                    Box::leak(Box::new(json!({ "ok": true, "version": "1.120.0", "launchOptions": options })));
                let p = printed();
                let io = cli(
                    move |req| {
                        calls.borrow_mut().push(req.clone());
                        let answer = match req["op"].as_str().unwrap() {
                            "daemon.status" => status.clone(),
                            "session.launch" => json!({ "ok": true, "sessionId": SID }),
                            _ => json!({ "ok": true, "sessions": [{ "sessionId": SID, "name": "w", "cwd": "/x", "agent": agent }] }),
                        };
                        boxed(std::future::ready(Ok(answer)))
                    },
                    p,
                );
                let r = session_command(&args(&["launch", "--cwd", "/x", "--agent", agent, "--model", "m-1"]), &io).await;
                if known {
                    r.unwrap();
                    assert_eq!(
                        calls.borrow()[1],
                        json!({ "op": "session.launch", "cwd": "/x", "agent": agent, "model": "m-1" })
                    );
                } else {
                    let e = r.unwrap_err();
                    assert!(
                        e.contains(&format!("does not know --model with --agent {agent}")) && e.contains("nothing was started"),
                        "{e}"
                    );
                    assert_eq!(calls.borrow().len(), 1);
                }
            }
        }
    });
}

// 4rtofl/Gasho.Daemon#343: --tables asks for the tables of a reply; a daemon that does not know it is not asked.
#[test]
fn launch_with_tables_asks_a_daemon_that_knows_it_and_sends_it() {
    rt().block_on(async {
        for (options, said) in [
            (
                json!(["effort", "antigravity", "account", "qwen", "model", "noScreen"]),
                Some("does not know --tables and would start the session without it, so nothing was started"),
            ),
            (json!(["effort", "antigravity", "account", "qwen", "model", "noScreen", "tables"]), None),
        ] {
            let calls: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
            let status: &'static Value =
                Box::leak(Box::new(json!({ "ok": true, "version": "1.110.0", "launchOptions": options })));
            let p = printed();
            let io = cli(
                move |req| {
                    calls.borrow_mut().push(req.clone());
                    let answer = match req["op"].as_str().unwrap() {
                        "daemon.status" => status.clone(),
                        "session.launch" => json!({ "ok": true, "sessionId": SID }),
                        _ => json!({ "ok": true, "sessions": [{ "sessionId": SID, "name": "w", "cwd": "/x", "agent": "claude" }] }),
                    };
                    boxed(std::future::ready(Ok(answer)))
                },
                p,
            );
            let r = session_command(&args(&["launch", "--cwd", "/x", "--tables"]), &io).await;
            match said {
                Some(said) => {
                    let e = r.unwrap_err();
                    assert!(e.contains(said), "{e}");
                    assert_eq!(calls.borrow().len(), 1);
                }
                None => {
                    r.unwrap();
                    assert_eq!(
                        calls.borrow()[1],
                        json!({ "op": "session.launch", "cwd": "/x", "tables": true })
                    );
                }
            }
        }
    });
}

// 4rtofl/Gasho.Daemon#410: --g2rusl asks for the interactive cards of a reply, likewise.
#[test]
fn launch_with_g2rusl_asks_a_daemon_that_knows_it_and_sends_it() {
    rt().block_on(async {
        for (options, knows) in [(json!(["effort", "tables"]), false), (json!(["effort", "tables", "g2rusl"]), true)] {
            let calls: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
            let status: &'static Value =
                Box::leak(Box::new(json!({ "ok": true, "version": "1.110.0", "launchOptions": options })));
            let io = cli(
                move |req| {
                    calls.borrow_mut().push(req.clone());
                    let answer = match req["op"].as_str().unwrap() {
                        "daemon.status" => status.clone(),
                        "session.launch" => json!({ "ok": true, "sessionId": SID }),
                        _ => json!({ "ok": true, "sessions": [{ "sessionId": SID, "name": "w", "cwd": "/x", "agent": "claude" }] }),
                    };
                    boxed(std::future::ready(Ok(answer)))
                },
                printed(),
            );
            let r = session_command(&args(&["launch", "--cwd", "/x", "--g2rusl"]), &io).await;
            if knows {
                r.unwrap();
                assert_eq!(
                    calls.borrow()[1],
                    json!({ "op": "session.launch", "cwd": "/x", "g2rusl": true })
                );
            } else {
                let e = r.unwrap_err();
                assert!(e.contains("does not know --g2rusl"), "{e}");
                assert_eq!(calls.borrow().len(), 1);
            }
        }
    });
}

// 4rtofl/Gasho.Epic#849
#[test]
fn send_at_a_time_keeps_the_message_and_scheduled_lists_and_unschedule_takes_back_what_is_kept() {
    rt().block_on(async {
        let sessions = json!([
            { "sessionId": "id-1", "name": "impl-79", "cwd": "/a", "terminal": "t1", "agent": "claude", "status": "idle" },
        ]);
        let sent: &'static RefCell<Vec<Value>> = Box::leak(Box::new(RefCell::new(Vec::new())));
        let p = printed();
        let io = cli(
            listing(sessions, sent, |req| match req["op"].as_str() {
                Some("schedule.create") => json!({ "ok": true, "scheduledId": "m1" }),
                Some("schedule.list") => json!({ "ok": true, "messages": [
                    { "id": "m1", "sessionId": "id-1", "text": "続けて\nください", "sendAt": 1_797_552_000_000i64, "createdAt": 1, "state": "waiting" },
                    { "id": "m2", "sessionId": "id-9", "text": "x", "sendAt": 1_797_552_000_000i64, "createdAt": 2, "state": "failed", "error": "送る時刻に、送り先のセッションがありませんでした" },
                ] }),
                Some("schedule.cancel") if req["id"] == "m1" => json!({ "ok": true }),
                _ => json!({ "ok": false, "error": "この予約はありません。" }),
            }),
            p,
        );
        session_command(&args(&["send", "impl-79", "--text", "続けて", "--at", "2026-12-18T09:00+09:00"]), &io)
            .await
            .unwrap();
        assert_eq!(
            sent.borrow()[0],
            json!({ "op": "schedule.create", "sessionId": "id-1", "text": "続けて", "sendAt": 1_797_552_000_000i64 })
        );
        assert_eq!(
            out_json(p, 0),
            json!({ "sessionId": "id-1", "name": "impl-79", "scheduledId": "m1", "sendAt": "2026-12-18T00:00:00.000Z" })
        );
        assert!(
            session_command(&args(&["send", "impl-79", "--text", "x", "--at", "tomorrow"]), &io)
                .await
                .unwrap_err()
                .contains("is not a time")
        );

        session_command(&args(&["scheduled"]), &io).await.unwrap();
        let lines = p.out.borrow()[1..].to_vec();
        assert_eq!(
            lines,
            [
                "m1\twaiting\t2026-12-18T00:00:00.000Z\tid-1\t続けて ください",
                "m2\tfailed\t2026-12-18T00:00:00.000Z\tid-9\tx\t送る時刻に、送り先のセッションがありませんでした",
            ]
        );
        session_command(&args(&["scheduled", "--json"]), &io).await.unwrap();
        assert_eq!(out_json(p, 3)[1]["state"], "failed");

        session_command(&args(&["unschedule", "m1"]), &io).await.unwrap();
        assert_eq!(out_json(p, 4), json!({ "id": "m1" }));
        assert!(session_command(&args(&["unschedule", "m9"]), &io).await.unwrap_err().contains("この予約はありません"));
        assert!(session_command(&args(&["unschedule"]), &io).await.unwrap_err().contains("needs the id"));
    });
}

#[test]
fn parse_request_keeps_the_fields_of_the_scheduled_messages() {
    assert_eq!(
        parse_request(&json!({ "op": "schedule.create", "sessionId": "s", "text": "t", "sendAt": 5, "x": 1 })),
        Ok(json!({ "op": "schedule.create", "sessionId": "s", "text": "t", "sendAt": 5 }))
    );
    assert!(
        parse_request(&json!({ "op": "schedule.create", "sessionId": "s", "text": "t", "sendAt": "soon" }))
            .unwrap_err()
            .contains("sendAt")
    );
    assert_eq!(
        parse_request(&json!({ "op": "schedule.list", "x": 1 })),
        Ok(json!({ "op": "schedule.list" }))
    );
    assert_eq!(
        parse_request(&json!({ "op": "schedule.cancel", "id": "m1", "x": 1 })),
        Ok(json!({ "op": "schedule.cancel", "id": "m1" }))
    );
}
