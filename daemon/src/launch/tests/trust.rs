// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A subtask of Claude Code in a folder that the person has not trusted (4rtofl/Gasho.Daemon#611, the numbers are of its
// 完了の条件): it waits until they have answered in an app, and nothing but that answer trusts the folder.
use std::collections::BTreeSet;

use super::*;
use crate::terminal::HostHello;
use crate::worktrees::tests::Repo;

const GIVER: &str = "giver";
const WARNING: &str = " ⚠ This folder pre-approves 1 tool permission in\n .claude/settings.json:\n   Bash(ls:*)\n These will apply without asking. Only proceed if\n you trust this configuration.";
const WARNED: &str = "⚠ This folder pre-approves 1 tool permission in .claude/settings.json: Bash(ls:*) These will apply without asking. Only proceed if you trust this configuration.";
const MORE: &str =
    " ⚠ This folder pre-approves 2 tool permissions in\n .claude/settings.json:\n   Bash(ls:*), Bash(curl:*)";
const MORE_WARNED: &str =
    "⚠ This folder pre-approves 2 tool permissions in .claude/settings.json: Bash(ls:*), Bash(curl:*)";

/// A Claude Code in its terminal.
struct Run {
    start: TerminalStart,
    pid: i64,
    process: Arc<Mutex<Child>>,
    id: String,
    shown: Shown,
    on_yes: bool,
    pasted: String,
    /// What was pasted is in its prompt box, until Enter.
    in_box: bool,
}

impl Run {
    fn row(&self) -> Value {
        json!({ "pid": self.pid, "sessionId": self.id, "cwd": self.start.cwd, "status": "idle" })
    }
}

/// Claude Code as far as the daemon sees and drives it, in a terminal for each session: in a folder that is not among
/// `trusted` it asks whether to trust it, and goes on only once it is told to.
struct Claudes {
    agents: PathBuf,
    sessions: PathBuf,
    folder: String,
    trusted: Mutex<BTreeSet<String>>,
    /// What it points out as it asks.
    says: Mutex<Vec<&'static str>>,
    /// Its "Yes, …" as Claude Code 2.1.358 asks; none for the question as it was before.
    yes: Mutex<Option<&'static str>>,
    /// It asks as the mock of Claude Code does (mock_agents/claude.rs).
    mock: AtomicBool,
    /// The keys pressed at the question.
    keys: Mutex<Vec<String>>,
    runs: Mutex<Vec<Run>>,
    /// The session that gives the work: its process, its id now, and its permission mode as its screen says it.
    giver: i64,
    giver_id: Mutex<String>,
    mode: Mutex<&'static str>,
}

impl Claudes {
    fn new(f: &Fixture, giver: i64) -> Claudes {
        Claudes {
            agents: f.agents.clone(),
            sessions: f.claude_dir.join("sessions"),
            folder: folder_of(f),
            trusted: Mutex::new([folder_of(f)].into()),
            says: Mutex::new(vec![WARNING]),
            yes: Mutex::new(None),
            mock: AtomicBool::new(false),
            keys: Mutex::default(),
            runs: Mutex::default(),
            giver,
            giver_id: Mutex::new(GIVER.into()),
            mode: Mutex::new("auto mode on"),
        }
    }

    fn run<T>(&self, name: &str, how: impl FnOnce(&mut Run) -> T) -> Option<T> {
        let mut runs = self.runs.lock().unwrap();
        runs.iter_mut().rev().find(|r| r.start.name == name).map(how)
    }

    /// `claude agents` lists those that run now.
    fn list(&self) {
        let mut rows = Vec::new();
        if is_alive(self.giver) {
            let id = self.giver_id.lock().unwrap().clone();
            rows.push(json!({ "pid": self.giver, "sessionId": id, "cwd": self.folder, "status": "idle" }));
        }
        let runs = self.runs.lock().unwrap();
        rows.extend(runs.iter().filter(|r| r.shown == Shown::Repl).map(Run::row));
        let tmp = self.agents.with_extension("tmp");
        std::fs::write(&tmp, json!(rows).to_string()).unwrap();
        std::fs::rename(&tmp, &self.agents).unwrap();
    }

    /// Its prompt is up.
    fn go_on(&self, name: &str) {
        self.run(name, |r| {
            r.shown = Shown::Repl;
            std::fs::write(self.sessions.join(format!("{}.json", r.pid)), r.row().to_string()).unwrap();
        });
        self.list();
    }

    fn starts(&self) -> Vec<TerminalStart> {
        self.runs.lock().unwrap().iter().map(|r| r.start.clone()).collect()
    }

    /// Nothing was pressed at the question, and the only folder trusted is that of the session that gives the work.
    fn check_nothing_trusted(&self) {
        assert!(self.keys.lock().unwrap().is_empty());
        assert_eq!(*self.trusted.lock().unwrap(), BTreeSet::from([self.folder.clone()]));
    }
}

impl SessionTerminal for Claudes {
    fn start(&self, o: TerminalStart) -> BoxFuture<'_, Result<i64, String>> {
        let (pid, process) = child(false);
        let trusted = self.trusted.lock().unwrap().contains(&o.cwd);
        let name = o.name.clone();
        {
            let mut runs = self.runs.lock().unwrap();
            let id = format!("00000000-0000-4000-8000-{:012}", runs.len());
            runs.push(Run {
                start: o,
                pid,
                process,
                id,
                shown: Shown::Trust,
                on_yes: false,
                pasted: String::new(),
                in_box: false,
            });
        }
        if trusted {
            self.go_on(&name);
        }
        Box::pin(async move { Ok(pid) })
    }

    fn screen<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Result<Screen, String>> {
        let text = match self.run(name, |r| (r.shown, r.on_yes)) {
            None => repl_screen(&[]).replace("auto mode on", *self.mode.lock().unwrap()),
            Some((Shown::Trust, on_yes)) if self.mock.load(Ordering::SeqCst) => {
                let cwd = self.run(name, |r| r.start.cwd.clone()).unwrap();
                crate::mock_agents::claude::trust_question(&cwd, on_yes).join("\n")
            }
            Some((Shown::Trust, on_yes)) => match *self.yes.lock().unwrap() {
                Some(yes) => trust_screen_2_1_358(on_yes, yes),
                None => trust_screen_in(on_yes, &self.says.lock().unwrap(), &[]),
            },
            Some((Shown::Repl, _)) if self.run(name, |r| r.in_box) == Some(true) => {
                repl_screen(&[]).replace("❯ ", "❯ [Pasted text #1 +2 lines]")
            }
            Some((Shown::Repl, _)) => repl_screen(&[]),
            Some(_) => String::new(),
        };
        Box::pin(async move { Ok(read_screen(&text)) })
    }

    fn keys<'a>(&'a self, name: &'a str, keys: &'a [&'a str]) -> BoxFuture<'a, Result<(), String>> {
        for k in keys {
            let Some((Shown::Trust, on_yes)) = self.run(name, |r| (r.shown, r.on_yes)) else {
                if *k == "Enter" {
                    self.run(name, |r| r.in_box = false);
                }
                continue;
            };
            self.keys.lock().unwrap().push(k.to_string());
            match *k {
                "Down" => {
                    self.run(name, |r| r.on_yes = true);
                }
                "Enter" if on_yes => {
                    let cwd = self.run(name, |r| r.start.cwd.clone()).unwrap();
                    self.trusted.lock().unwrap().insert(cwd);
                    self.go_on(name);
                }
                _ => {
                    self.run(name, |r| r.shown = Shown::Exited);
                }
            }
        }
        Box::pin(async { Ok(()) })
    }

    fn paste<'a>(&'a self, name: &'a str, text: &'a str) -> BoxFuture<'a, Result<(), String>> {
        self.run(name, |r| {
            r.pasted.push_str(text);
            r.in_box = true;
        });
        Box::pin(async { Ok(()) })
    }

    fn kill<'a>(&'a self, name: &'a str) -> BoxFuture<'a, ()> {
        self.run(name, |r| {
            r.shown = Shown::Exited;
            kill_child(&r.process);
            let _ = std::fs::remove_file(self.sessions.join(format!("{}.json", r.pid)));
        });
        self.list();
        Box::pin(async {})
    }

    fn live(&self) -> BoxFuture<'_, indexmap::IndexMap<String, HostHello>> {
        let hello = HostHello {
            name: "t-g".into(),
            pid: self.giver,
            cwd: self.folder.clone(),
            started_at: 0.0,
            exited: None,
            viewers: None,
        };
        Box::pin(async move { [(hello.name.clone(), hello)].into_iter().collect() })
    }

    fn zellij_sessions(&self) -> BoxFuture<'_, HashSet<String>> {
        Box::pin(async { HashSet::new() })
    }

    fn use_zellij(&self, _: &str) {}
}

/// A session with the orchestration tools that works outside of its folder without asking the person, and another
/// repository, which they have not trusted.
struct Work {
    f: Fixture,
    other: Repo,
    claude: Arc<Claudes>,
    d: Arc<Daemon>,
    sent: tokio::sync::mpsc::UnboundedReceiver<String>,
    giver: Arc<Mutex<Child>>,
}

impl Drop for Work {
    fn drop(&mut self) {
        kill_child(&self.giver);
        for r in self.claude.runs.lock().unwrap().iter() {
            kill_child(&r.process);
        }
    }
}

fn daemon_of(f: &Fixture, claude: &Arc<Claudes>) -> (Arc<Daemon>, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let (d, sent) = f.daemon_with_mcp(claude.clone());
    let catalog = crate::model_catalog::tests::catalog_2_1_353();
    d.accounts.set_catalog_for_tests(crate::accounts::HOME, Some(catalog));
    d.state.lock().unwrap().claude = Some(crate::machine::ClaudeInfo {
        status: gasho_protocol::AgentStatus::Available,
        subscription_type: None,
        version: None,
    });
    (d, sent)
}

impl Work {
    async fn new() -> Work {
        let f = fixture();
        let (pid, giver) = child(false);
        let claude = Arc::new(Claudes::new(&f, pid));
        claude.list();
        let (d, sent) = daemon_of(&f, &claude);
        let mut m = ManagedSession::new(GIVER, "t-g", pid, &folder_of(&f), "司令塔");
        m.orchestration = true;
        d.managed().add(m);
        d.save_managed().await;
        d.bind_screen_key("k", GIVER);
        d.refresh_wait().await;
        Work {
            f,
            other: crate::worktrees::tests::setup(),
            claude,
            d,
            sent,
            giver,
        }
    }

    /// With an app that shows the cards.
    async fn with_app() -> Work {
        let w = Work::new().await;
        w.apps_take(json!(["session.trustFolder"]));
        w
    }

    fn apps_take(&self, features: Value) {
        let m = json!({ "type": "app.features", "features": features });
        self.d.on_hub_message(serde_json::from_value(m).unwrap());
    }

    fn repo(&self) -> String {
        self.other.repo.to_string_lossy().into_owned()
    }

    /// A subtask in the other repository.
    fn task(&self, isolation: &str) -> Value {
        json!({ "name": "other-work", "prompt": "進める", "isolation": isolation, "folder": self.repo(),
                "agent": "claude", "model": "opus", "effort": "high" })
    }

    async fn call(&self, tool: &str, arguments: Value) -> (bool, String) {
        let call = json!({ "op": "orchestration.call", "key": "k", "tool": tool, "arguments": arguments });
        let r = self.d.on_control(call).await["result"].clone();
        let text = r["content"][0]["text"].as_str().unwrap().to_string();
        (r["isError"] != true, text)
    }

    async fn delegate(&self, tasks: Value) -> Vec<Value> {
        let (ok, text) = self.call("orchestration_delegate", json!({ "tasks": tasks })).await;
        assert!(ok, "{text}");
        let told: Value = serde_json::from_str(&text).unwrap();
        told["tasks"].as_array().unwrap().clone()
    }

    async fn collect(&self, wait: u64) -> Value {
        let (ok, text) = self.call("orchestration_collect", json!({ "waitSeconds": wait })).await;
        assert!(ok, "{text}");
        serde_json::from_str(&text).unwrap()
    }

    /// What the apps are told to ask the person, of all the sessions.
    fn cards(&self) -> Vec<Value> {
        let sessions = self.d.plugin_sessions().into_iter();
        let of = |i: SessionInfo| serde_json::to_value(i).unwrap()["trustRequests"].as_array().cloned();
        sessions.filter_map(of).flatten().collect()
    }

    /// The person answers the card in an app. Gives the request.
    fn press(&self, card: &Value, trust: bool) -> String {
        let id = random_uuid();
        let giver = self.claude.giver_id.lock().unwrap().clone();
        let m = json!({ "type": "session.trustFolder", "requestId": id, "sessionId": giver,
                        "trustRequest": card["id"], "trust": trust });
        self.d.on_hub_message(serde_json::from_value(m).unwrap());
        id
    }

    /// The results of these requests, in their order.
    async fn results(&mut self, ids: &[String]) -> Vec<Value> {
        let mut got = vec![Value::Null; ids.len()];
        let all = async {
            while got.iter().any(Value::is_null) {
                let v: Value = serde_json::from_str(&self.sent.recv().await.unwrap()).unwrap();
                if v["type"] == "command.result"
                    && let Some(at) = ids.iter().position(|id| v["requestId"] == id.as_str())
                {
                    got[at] = v["result"].clone();
                }
            }
        };
        let in_time = tokio::time::timeout(Duration::from_secs(60), all).await;
        in_time.expect("the answer of the person is answered");
        got
    }

    async fn answer(&mut self, card: &Value, trust: bool) -> Value {
        let id = self.press(card, trust);
        self.results(&[id]).await.remove(0)
    }

    /// The branches and the worktrees of the other repository.
    fn worktrees(&self) -> (Vec<String>, String) {
        let list = self.other.run(&self.other.repo, &["worktree", "list"]);
        (self.other.branches(), list)
    }
}

// 1, and the first half of 10
#[test]
fn a_subtask_in_a_folder_not_trusted_waits_for_the_person_and_the_session_that_gave_it_is_told() {
    rt().block_on(async {
        for isolation in ["read", "worktree"] {
            let mut w = Work::with_app().await;
            let before = w.worktrees();
            let t = w.delegate(json!([w.task(isolation)])).await.remove(0);
            assert_eq!(
                (&t["name"], &t["status"], &t["folder"]),
                (&json!("other-work"), &json!("waiting"), &json!(w.repo())),
                "{t}"
            );
            assert!(t["reason"].as_str().unwrap().contains("信頼"), "{t}");

            // The apps are sent what the card shows.
            let lists = sessions_sent(&mut w.sent);
            let giver = lists.last().unwrap().iter().find(|s| s["sessionId"] == GIVER).unwrap();
            assert_eq!(giver["trustRequests"], json!(w.cards()));
            let cards = w.cards();
            assert_eq!(cards.len(), 1);
            let card = &cards[0];
            assert!(
                !card["id"].as_str().unwrap().is_empty() && card["at"].is_i64(),
                "{card}"
            );
            assert_eq!(
                (&card["name"], &card["folder"], &card["warnings"]),
                (&json!("other-work"), &json!(w.repo()), &json!([WARNED]))
            );

            // Told at once, as of one that waits for the person's permission.
            let told = w.collect(60).await;
            let row = &told["subtasks"][0];
            assert_eq!(
                (&row["name"], &row["status"]),
                (&json!("other-work"), &json!("waiting"))
            );
            assert!(told["note"].as_str().unwrap().contains("利用者"), "{told}");

            // Nothing of it runs or is left meanwhile.
            w.claude.check_nothing_trusted();
            assert!(w.claude.runs.lock().unwrap().iter().all(|r| r.shown == Shown::Exited));
            assert_eq!(w.worktrees(), before);
        }
    });
}

// 4rtofl/Gasho.Daemon#686: the trust the daemon gives a subtask by itself is not the person's yes to a fork worktree.
#[test]
fn a_subtask_does_not_start_by_itself_in_a_fork_worktree() {
    rt().block_on(async {
        let w = Work::with_app().await;
        let git = |args: &[&str]| w.other.run(&w.f.folder, args);
        git(&["init", "-q", "-b", "main"]);
        git(&[
            "-c",
            "user.name=Ama",
            "-c",
            "user.email=a@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "first",
        ]);
        git(&["update-ref", "refs/worktree/gasho/fork", "HEAD"]);
        let own =
            json!({ "name": "own-work", "prompt": "調べる", "isolation": "read", "agent": "claude", "model": "opus" });
        let (_, text) = w.call("orchestration_delegate", json!({ "tasks": [own] })).await;
        assert!(text.contains("fork の PR"), "{text}");
        assert!(w.claude.starts().is_empty());
    });
}

// 4rtofl/Gasho.Daemon#686
#[test]
fn one_yes_of_the_person_starts_a_subtask_in_a_fork_worktree() {
    rt().block_on(async {
        let mut w = Work::with_app().await;
        w.other
            .run(&w.other.repo, &["update-ref", "refs/worktree/gasho/fork", "HEAD"]);
        w.delegate(json!([w.task("read")])).await;
        let card = w.cards().remove(0);
        assert!(card["warnings"].to_string().contains("fork の PR"), "{card}");
        assert!(w.claude.starts().is_empty());
        let r = w.answer(&card, true).await;
        assert_eq!(r["ok"], true, "{r}");
        assert!(w.cards().is_empty());
        assert_eq!(w.claude.starts().len(), 1);
    });
}

// 2
#[test]
fn a_subtask_that_needs_no_trust_starts_without_waiting_for_the_answer_about_another() {
    rt().block_on(async {
        let w = Work::with_app().await;
        let own =
            json!({ "name": "own-work", "prompt": "調べる", "isolation": "read", "agent": "claude", "model": "opus" });
        let told = w.delegate(json!([w.task("read"), own])).await;
        assert_eq!(
            (&told[0]["status"], &told[1]["status"]),
            (&json!("waiting"), &json!("started")),
            "{told:?}"
        );
        assert!(told[1]["session"].is_string());
        assert_eq!(w.cards().len(), 1);
        w.claude.check_nothing_trusted();
    });
}

// 3
#[test]
fn told_to_trust_the_folder_the_subtask_starts_as_it_was_given_and_its_result_is_collected() {
    rt().block_on(async {
        for isolation in ["read", "worktree"] {
            let mut w = Work::with_app().await;
            std::fs::write(w.other.repo.join("uncommitted.txt"), "まだコミットしていない").unwrap();
            let mut task = w.task(isolation);
            if isolation == "worktree" {
                task["includeUncommitted"] = json!(true);
            }
            w.delegate(json!([task])).await;
            let card = w.cards().remove(0);
            let r = w.answer(&card, true).await;
            assert_eq!(r["ok"], true, "{r}");
            assert!(w.cards().is_empty());
            // The files of the log do not keep the subtask's name (4rtofl/Gasho.Daemon#637).
            let logged = |name: &str| format!("the person trusts {}, for the subtask {name} of {GIVER}", w.repo());
            crate::util::assert_logged(&logged("other-work"), &logged("…"));

            // In the same folder, with the same model, effort level and permissions.
            let starts = w.claude.starts();
            let [asked, started] = &starts[..] else {
                panic!("it starts once more: {starts:?}");
            };
            assert_eq!((&started.cwd, &started.args), (&asked.cwd, &asked.args));
            for arg in ["opus", "high", "--restricted"] {
                assert!(started.args.iter().any(|a| a == arg), "{arg}: {:?}", started.args);
            }
            assert!(w.claude.trusted.lock().unwrap().contains(&started.cwd));
            assert_eq!(*w.claude.keys.lock().unwrap(), ["Down", "Enter"]);
            let (id, cwd) = {
                let runs = w.claude.runs.lock().unwrap();
                (runs[1].id.clone(), runs[1].start.cwd.clone())
            };
            assert_eq!(r["sessionId"], id.as_str());
            assert_eq!(cwd == w.repo(), isolation == "read");
            // The worktree has what was not committed when the work was given.
            assert!(Path::new(&cwd).join("uncommitted.txt").exists());
            until("its instructions", || {
                w.claude.runs.lock().unwrap()[1].pasted.ends_with("進める")
            })
            .await;

            let project = w.f.claude_dir.join("projects").join(crate::history::project_dir_name(&cwd));
            std::fs::create_dir_all(&project).unwrap();
            let line = |role: &str, text: &str| json!({ "type": role, "message": { "role": role, "content": [{ "type": "text", "text": text }] } });
            let said = format!("{}\n{}\n", line("user", "進める"), line("assistant", "進めました。"));
            std::fs::write(project.join(format!("{id}.jsonl")), said).unwrap();
            w.d.refresh_wait().await;
            let told = w.collect(60).await;
            assert_eq!(told["subtasks"].as_array().unwrap().len(), 1, "{told}");
            let row = &told["subtasks"][0];
            assert_eq!(
                (&row["session"], &row["status"], &row["reply"]),
                (&json!(id), &json!("done"), &json!("進めました。")),
                "{told}"
            );
        }
    });
}

// 4
#[test]
fn told_not_to_trust_the_folder_the_subtask_does_not_start_and_the_session_that_gave_it_is_told_once() {
    rt().block_on(async {
        let mut w = Work::with_app().await;
        let before = w.worktrees();
        w.delegate(json!([w.task("worktree")])).await;
        let card = w.cards().remove(0);
        let r = w.answer(&card, false).await;
        assert_eq!(r["ok"], true, "{r}");
        assert!(w.cards().is_empty());

        let told = w.collect(0).await;
        let row = &told["subtasks"][0];
        assert_eq!(
            (&row["name"], &row["status"]),
            (&json!("other-work"), &json!("failed")),
            "{told}"
        );
        assert!(row["error"].as_str().unwrap().contains("信頼しない"), "{told}");
        assert_eq!(w.collect(0).await["subtasks"], json!([]));

        // It was answered: another answer does nothing.
        let again = w.answer(&card, true).await;
        assert_eq!(again["ok"], false, "{again}");
        assert_eq!(w.claude.starts().len(), 1);
        assert_eq!(w.worktrees(), before);
        w.claude.check_nothing_trusted();
    });
}

// 5
#[test]
fn nothing_that_the_session_that_gives_the_work_calls_trusts_the_folder() {
    rt().block_on(async {
        let w = Work::with_app().await;
        w.delegate(json!([w.task("read")])).await;
        for more in [
            json!({ "trust": true }),
            json!({ "trustFolder": true }),
            json!({ "needsTrust": false }),
        ] {
            let mut task = w.task("read");
            task.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            let (ok, text) = w.call("orchestration_delegate", json!({ "tasks": [task] })).await;
            assert!(!ok, "{text}");
        }
        assert_eq!(w.claude.starts().len(), 1);

        // Given again: the person is asked again, of each.
        let t = w.delegate(json!([w.task("read")])).await.remove(0);
        assert_eq!(t["status"], "waiting", "{t}");
        let cards = w.cards();
        assert_eq!(cards.len(), 2);
        assert_ne!(cards[0]["id"], cards[1]["id"]);

        // Nor does the control socket, which the session's agent can call, take the answer.
        let own =
            json!({ "op": "session.trustFolder", "sessionId": GIVER, "trustRequest": cards[0]["id"], "trust": true });
        let r = w.d.on_control(own).await;
        assert_ne!(r["ok"], true, "{r}");
        assert_eq!(w.cards(), cards);
        w.claude.check_nothing_trusted();
    });
}

// 6
#[test]
fn when_the_session_that_gave_the_subtask_ends_the_person_is_no_longer_asked_and_it_does_not_start() {
    rt().block_on(async {
        for removed in [true, false] {
            let mut w = Work::with_app().await;
            w.delegate(json!([w.task("worktree")])).await;
            let card = w.cards().remove(0);
            if removed {
                assert!(w.d.remove(GIVER).await.ok);
            } else {
                kill_child(&w.giver);
                until("it to end", || !is_alive(w.claude.giver)).await;
                w.claude.list();
                w.d.refresh_wait().await;
                let d = w.d.clone();
                until("it to be forgotten", || !d.managed().has(GIVER)).await;
            }
            assert!(w.cards().is_empty());
            let r = w.answer(&card, true).await;
            assert_eq!(r["ok"], false, "{r}");
            assert_eq!(w.claude.starts().len(), 1);
            w.claude.check_nothing_trusted();
        }
    });
}

// 7
#[test]
fn asked_to_trust_the_home_folder_too_nothing_is_answered_and_the_reason_is_told() {
    rt().block_on(async {
        // As the work is given, and as it starts once the person has answered for the folder alone.
        for later in [false, true] {
            let mut w = Work::with_app().await;
            if later {
                w.delegate(json!([w.task("read")])).await;
            }
            *w.claude.yes.lock().unwrap() = Some(YES_AND_HOME);
            let why = if later {
                let card = w.cards().remove(0);
                let r = w.answer(&card, true).await;
                assert_eq!(r["ok"], false, "{r}");
                let told = w.collect(0).await;
                assert_eq!(told["subtasks"][0]["status"], "failed", "{told}");
                assert_eq!(told["subtasks"][0]["error"], r["error"], "{told}");
                r["error"].as_str().unwrap().to_string()
            } else {
                let t = w.delegate(json!([w.task("read")])).await.remove(0);
                assert_eq!(t["status"], "failed", "{t}");
                t["error"].as_str().unwrap().to_string()
            };
            assert!(why.contains("ホームのフォルダー"), "{why}");
            assert!(w.cards().is_empty());
            w.claude.check_nothing_trusted();
        }
    });
}

// 8
#[test]
fn in_a_trusted_folder_and_in_its_own_a_subtask_starts_as_before() {
    rt().block_on(async {
        let w = Work::with_app().await;
        w.claude.trusted.lock().unwrap().insert(w.repo());
        let own =
            json!({ "name": "own-work", "prompt": "調べる", "isolation": "read", "agent": "claude", "model": "opus" });
        let told = w.delegate(json!([w.task("read"), own])).await;
        for t in &told {
            assert_eq!(t["status"], "started", "{t}");
        }
        assert_eq!(told[0]["folder"], w.repo());
        assert!(w.cards().is_empty() && w.claude.keys.lock().unwrap().is_empty());
    });
}

// 9
#[test]
fn without_an_app_that_shows_the_card_a_subtask_in_a_folder_not_trusted_fails_as_before() {
    rt().block_on(async {
        for before in ["nothing said", "none takes it", "the Gasho server connected again"] {
            let w = match before {
                "nothing said" => Work::new().await,
                "none takes it" => {
                    let w = Work::with_app().await;
                    w.apps_take(json!(["machine.sessions", "something.newer"]));
                    w
                }
                _ => {
                    let w = Work::with_app().await;
                    w.d.launch_on_ready();
                    w
                }
            };
            let t = w.delegate(json!([w.task("read")])).await.remove(0);
            assert_eq!(t["status"], "failed", "{before}: {t}");
            let why = t["error"].as_str().unwrap();
            assert!(why.contains("まだ Claude Code に信頼されていません"), "{before}: {why}");
            assert!(
                why.contains("Claude Code を一度起動し、信頼すると、任せられます"),
                "{before}: {why}"
            );
            assert!(w.cards().is_empty());
            w.claude.check_nothing_trusted();
        }
    });
}

// 10: the scenario, as the mock of Claude Code runs it, with this daemon behind its calls.
#[test]
fn the_scenario_of_the_mock_agents_has_the_apps_show_its_cards() {
    use crate::mock_agents::orchestration::{Giving, UNTRUSTED_DIR};
    use crate::mock_agents::scenario::{self, Step};
    use crate::mock_agents::screen::Called;
    rt().block_on(async {
        let mut w = Work::with_app().await;
        w.claude.mock.store(true, Ordering::SeqCst);
        let home = w.f.dir.join("mock-agents");
        let mut turn = Giving::in_home(Some(home.clone()));
        let mut told = String::new();
        for step in &scenario::all().get("orchestrate-trust").unwrap().steps {
            match step {
                Step::Call { tool, input, .. } => {
                    let (ok, text) = w.call(tool, turn.input(tool, input.clone())).await;
                    assert!(ok, "{text}");
                    let answer = crate::senju::tools::text_answer(text, false);
                    turn.heard(tool, &Called { answer });
                }
                Step::Text(t) => told = turn.told(t),
                _ => {}
            }
        }
        // It says so of two of its subtasks, and the third has started.
        assert_eq!(
            (told.matches("確認待ち（").count(), told.matches("起動しました").count()),
            (2, 1),
            "{told}"
        );
        let cards = w.cards();
        assert_eq!(cards.len(), 2);
        for card in &cards {
            let folder = Path::new(card["folder"].as_str().unwrap());
            assert!(folder.starts_with(home.join(UNTRUSTED_DIR)), "{card}");
            assert!(card["warnings"][0].as_str().unwrap().contains("pre-approves"), "{card}");
        }
        assert_ne!(cards[0]["folder"], cards[1]["folder"]);
        let r = w.answer(&cards[0], true).await;
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(w.cards(), cards[1..]);
    });
}

#[test]
fn what_claude_code_points_out_of_the_folder_since_is_asked_again_and_not_trusted_by_the_answer_before() {
    rt().block_on(async {
        let mut w = Work::with_app().await;
        w.delegate(json!([w.task("read")])).await;
        let card = w.cards().remove(0);
        *w.claude.says.lock().unwrap() = vec![MORE];
        let r = w.answer(&card, true).await;
        assert_eq!(r["ok"], false, "{r}");
        w.claude.check_nothing_trusted();
        let next = w.cards().remove(0);
        assert_ne!(next["id"], card["id"]);
        assert_eq!(next["warnings"], json!([MORE_WARNED]));
        assert_eq!(w.collect(0).await["subtasks"][0]["status"], "waiting");
        // The answer to the first is not taken for the second.
        assert_eq!(w.answer(&card, true).await["ok"], false);
        let r = w.answer(&next, true).await;
        assert_eq!(r["ok"], true, "{r}");
    });
}

#[test]
fn a_subtask_that_waited_goes_no_further_than_the_session_that_gave_it_may_go_by_then() {
    rt().block_on(async {
        let mut w = Work::with_app().await;
        w.delegate(json!([w.task("read")])).await;
        let card = w.cards().remove(0);
        // It asks the person about what is outside of its folder now.
        *w.claude.mode.lock().unwrap() = "manual mode on";
        let r = w.answer(&card, true).await;
        assert_eq!(r["ok"], false, "{r}");
        assert!(r["error"].as_str().unwrap().contains("フォルダーの外"), "{r}");
        assert_eq!(w.claude.starts().len(), 1);
        w.claude.check_nothing_trusted();
    });
}

#[test]
fn each_card_is_answered_once_by_its_own_id() {
    rt().block_on(async {
        let mut w = Work::with_app().await;
        let mut second = w.task("read");
        second["folder"] = json!(w.other.done);
        second["name"] = json!("second-work");
        w.delegate(json!([w.task("read"), second])).await;
        let cards = w.cards();
        assert_eq!(cards.len(), 2);
        let of = |name: &str| cards.iter().find(|c| c["name"] == name).unwrap().clone();
        // From two screens at the same time.
        let ids = [w.press(&of("second-work"), true), w.press(&of("second-work"), true)];
        let r = w.results(&ids).await;
        assert_eq!((&r[0]["ok"], &r[1]["ok"]), (&json!(true), &json!(false)), "{r:?}");
        assert_eq!(w.cards(), [of("other-work")]);
        assert_eq!(w.claude.starts().len(), 3);
        let trusted = w.claude.trusted.lock().unwrap().clone();
        assert!(trusted.contains(&*w.other.done.to_string_lossy()) && !trusted.contains(&w.repo()));
    });
}

#[test]
fn a_card_stays_after_gasho_daemon_restarts_and_goes_on_with_its_session_after_clear() {
    rt().block_on(async {
        let mut w = Work::with_app().await;
        w.delegate(json!([w.task("worktree")])).await;
        let cards = w.cards();
        assert_eq!(cards.len(), 1);

        (w.d, w.sent) = daemon_of(&w.f, &w.claude);
        w.d.load_managed().await;
        w.d.refresh_wait().await;
        assert_eq!(w.cards(), cards);

        *w.claude.giver_id.lock().unwrap() = "cleared".into();
        w.claude.list();
        w.d.refresh_wait().await;
        let d = w.d.clone();
        until("its new id", || d.managed().has("cleared")).await;
        d.refresh_wait().await;
        assert_eq!(w.cards(), cards);
        let r = w.answer(&cards[0], true).await;
        assert_eq!(r["ok"], true, "{r}");
        let starts = w.claude.starts();
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0].cwd, starts[1].cwd);
    });
}
