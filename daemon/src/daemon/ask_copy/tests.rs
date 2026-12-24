// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The scenes of kaimami's tests (kaimami/test/peek.test.ts in 4rtofl/Gasho.Plugins), with stand-ins for claude, codex
// and agy: shell scripts that write down what they were run with. The agents' own CLIs never run.
use gasho_wasm_host::bindings::import::types::PluginError;
use gasho_wasm_host::core::AskOptions;
use serde_json::json;

use super::*;
use crate::accounts::ApiConn;
use crate::daemon::new_session_for_tests;
use crate::daemon::trial::tests::make_with;
use crate::daemon::wasm_parts::DaemonParts;
use crate::managed::ManagedSession;
use crate::util::write_program;
use crate::wasm_plugins::PartHost as _;

const ACCOUNT: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const LEFT_BEFORE: [&str; 5] = [
    "11111111-1111-4111-8111-111111111111",
    "22222222-2222-4222-8222-222222222222",
    "33333333-3333-4333-8333-333333333333",
    "44444444-4444-4444-8444-444444444444",
    "55555555-5555-4555-8555-555555555555",
];

const TRANSCRIPT: &str = r#"{"type":"user","message":{"role":"user","content":"ベンチを作って"}}
{"type":"assistant","message":{"model":"claude-opus-5-5","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"sleep 25"}}]}}
{"type":"assistant","message":{"model":"<synthetic>","content":[{"type":"text","text":"…"}]}}
"#;

/// Claude Code's answer (--output-format json), after what tells how it was run.
const ANSWERS: &str = r#"cat > "$n/stdin"
printf '%s' '{"type":"result","subtype":"success","is_error":false,"result":" いま: `sleep 25` を実行中\n"}'"#;
/// Runs on, with a process of its own, until it is stopped.
const HANGS: &str = r#"sleep 120 & echo $! > "$n/child"; touch "$n/hangs"; wait"#;

/// One run of a stand-in.
struct Ran {
    dir: PathBuf,
    args: Vec<String>,
    cwd: PathBuf,
}

impl Ran {
    fn file(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.join(name)).unwrap_or_default()
    }

    fn env(&self, key: &str) -> Option<String> {
        let start = format!("{key}=");
        let env = self.file("env");
        env.lines().find_map(|l| l.strip_prefix(&start)).map(String::from)
    }

    /// The messages written to its stdin.
    fn sent(&self) -> Vec<serde_json::Value> {
        self.file("stdin")
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    /// Its real path.
    dir: PathBuf,
}

impl Fixture {
    /// Without any agent, and with the transcript of Claude Code's session s1 of /work/app.
    fn new() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(dir.join("ran")).unwrap();
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let f = Fixture { _tmp: tmp, dir };
        std::fs::create_dir_all(f.projects().join("-work-app")).unwrap();
        std::fs::write(f.transcript(), TRANSCRIPT).unwrap();
        f
    }

    fn projects(&self) -> PathBuf {
        self.dir.join("claude-dir/projects")
    }

    fn transcript(&self) -> PathBuf {
        self.projects().join("-work-app/s1.jsonl")
    }

    fn copies(&self) -> PathBuf {
        self.dir.join("plugin-data").join(FOLDER)
    }

    fn brain(&self) -> PathBuf {
        self.dir.join("agy-home/.gemini/antigravity-cli/brain")
    }

    /// Makes the stand-in for `agent`: it writes down how it is run in $n, then does `body`.
    fn agent(&self, agent: &str, body: &str) {
        let ran = self.dir.join("ran");
        let text = format!(
            r#"#!/bin/sh
n="{}/${{0##*/}}-$1-$$"
mkdir "$n"
for a in "$@"; do printf '%s\0' "$a"; done > "$n/args"
pwd > "$n/cwd"
env > "$n/env"
echo $$ > "$n/pid"
touch "$n/ready"
{body}
"#,
            ran.display()
        );
        write_program(&self.dir.join("bin").join(agent), &text);
    }

    /// A `codex` with the MCP servers `servers` (what `codex mcp list --json` says), that does `body` when it is asked.
    fn codex(&self, servers: &str, body: &str) {
        self.agent(
            "codex",
            &format!("if [ \"$1\" = mcp ]; then printf '%s' '{servers}'; exit 0; fi\n{body}"),
        );
    }

    /// An `agy` that forks a conversation into f1 (with its brain/f1/ in `brain`), and does `prompted` when it is asked.
    fn agy(&self, brain: &str, forking: &str, prompted: &str) {
        let body = format!(
            r#"[ "$1" = acp ] || exit 0
while IFS= read -r line; do
  printf '%s\n' "$line" >> "$n/stdin"
  id=${{line#*'"id":'}}; id=${{id%%,*}}
  case "$line" in
  *'"method":"initialize"'*) echo '{{"jsonrpc":"2.0","id":'$id',"result":{{"protocolVersion":1}}}}';;
  *'"method":"session/fork"'*)
    {forking}
    mkdir -p "{brain}/f1"
    echo '{{"jsonrpc":"2.0","id":'$id',"result":{{"sessionId":"f1","configOptions":[{{"id":"model","category":"model","currentValue":"gemini-a","options":[{{"value":"gemini-a"}},{{"value":"gemini-b"}}]}}]}}}}';;
  *'"method":"session/set_config_option"'*) echo '{{"jsonrpc":"2.0","id":'$id',"result":{{}}}}';;
  *'"method":"session/prompt"'*)
    {prompted}
    ;;
  esac
done"#
        );
        self.agent("agy", &body);
    }

    /// A gasho-daemon whose agents are the stand-ins, with Claude Code's session s1 in /work/app.
    fn daemon(&self) -> Arc<Daemon> {
        let bin = |name: &str| self.dir.join("bin").join(name).to_string_lossy().into_owned();
        let (d, _sent) = make_with(&self.dir, |c| {
            c.claude_bin = bin("claude");
            c.codex_bin = bin("codex");
            c.agy_bin = bin("agy");
        });
        d.state
            .lock()
            .unwrap()
            .tracked
            .insert("s1".into(), new_session_for_tests("s1", "/work/app"));
        d
    }

    /// `daemon`, with Codex's session c1 and Antigravity's a1 (on gemini-b, of `account`), kept from before.
    async fn daemon_with_others(&self, account: Option<&str>) -> Arc<Daemon> {
        let codex = json!([{ "threadId": "c1", "cwd": "/work/app", "launchedAt": 1, "hibernated": { "at": 1 } }]);
        std::fs::write(self.dir.join("codex-threads.json"), codex.to_string()).unwrap();
        let mut agy = json!({ "sessionId": "a1", "cwd": "/work/app", "launchedAt": 1, "model": "gemini-b" });
        if let Some(account) = account {
            agy["account"] = json!(account);
        }
        std::fs::write(self.dir.join("antigravity-sessions.json"), json!([agy]).to_string()).unwrap();
        let d = self.daemon();
        d.codex.load().await;
        d.antigravity.load().await;
        d
    }

    /// The runs so far of the stand-in for `agent` whose first argument is `first`.
    fn ran(&self, agent: &str, first: &str) -> Vec<Ran> {
        let start = format!("{agent}-{first}-");
        let mut all: Vec<Ran> = Vec::new();
        for e in std::fs::read_dir(self.dir.join("ran")).unwrap().flatten() {
            let dir = e.path();
            if !e.file_name().to_string_lossy().starts_with(&start) || !dir.join("ready").exists() {
                continue;
            }
            let args = std::fs::read_to_string(dir.join("args")).unwrap();
            let mut args: Vec<String> = args.split('\0').map(String::from).collect();
            args.pop();
            let cwd = std::fs::read_to_string(dir.join("cwd")).unwrap();
            all.push(Ran {
                dir,
                args,
                cwd: cwd.trim_end().into(),
            });
        }
        all
    }

    /// The one run of it.
    fn only(&self, agent: &str, first: &str) -> Ran {
        let mut all = self.ran(agent, first);
        assert_eq!(all.len(), 1, "{agent} {first}");
        all.remove(0)
    }

    /// Nothing of the copies is left: no folder, link or conversation, and no process (each stand-in runs within its
    /// own group). The session's own transcript is as it was.
    async fn assert_nothing_left(&self) {
        assert_eq!(listed(&self.copies()), [""; 0]);
        assert_eq!(listed(&self.projects()), ["-work-app"]);
        assert_eq!(listed(&self.projects().join("-work-app")), ["s1.jsonl"]);
        assert_eq!(std::fs::read_to_string(self.transcript()).unwrap(), TRANSCRIPT);
        assert_eq!(listed(&self.brain()), [""; 0]);
        for e in std::fs::read_dir(self.dir.join("ran")).unwrap().flatten() {
            for pid in ["pid", "child"] {
                if let Ok(pid) = std::fs::read_to_string(e.path().join(pid)) {
                    let pid: i32 = pid.trim().parse().unwrap();
                    until("the process to be gone", || !alive(pid)).await;
                }
            }
        }
    }
}

/// Whether the process `pid` is there.
fn alive(pid: i32) -> bool {
    // SAFETY: kill(2) with no signal only asks whether the process is there.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// What is in a folder, in order; nothing when it is not there.
fn listed(dir: &Path) -> Vec<String> {
    let Ok(all) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut all: Vec<String> = all
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    all.sort();
    all
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while !ok() {
        assert!(std::time::Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn say(text: &str) -> Result<String, AskCopyError> {
    Err(AskCopyError::Say(text.into()))
}

/// Asks a copy of the session `id`, and never stops it.
async fn ask_with(d: &Daemon, id: &str, prompt: &str, options: AskCopyOptions) -> Result<String, AskCopyError> {
    let (_stop, stopped) = watch::channel(false);
    d.ask_copy(id, prompt.into(), options, stopped).await
}

async fn ask(d: &Daemon, id: &str) -> Result<String, AskCopyError> {
    ask_with(d, id, "いまの様子は？", AskCopyOptions::default()).await
}

/// Asks a copy beside the test, which stops it with what is given.
fn asking(
    d: &Arc<Daemon>,
    id: &str,
) -> (
    watch::Sender<bool>,
    tokio::task::JoinHandle<Result<String, AskCopyError>>,
) {
    let (stop, stopped) = watch::channel(false);
    let (d, id) = (d.clone(), id.to_string());
    let asked = tokio::spawn(async move {
        d.ask_copy(&id, "いまの様子は？".into(), AskCopyOptions::default(), stopped)
            .await
    });
    (stop, asked)
}

// ---- what the agents are run with (1) ----

#[tokio::test]
async fn claude_code_forks_the_session_from_a_link_to_its_transcript_without_tools_or_a_saved_session() {
    let f = Fixture::new();
    let look = format!(
        r#"p="{}/$(pwd | sed 's/[^a-zA-Z0-9]/-/g')"
readlink "$p/s1.jsonl" > "$n/link"
cp copy.json "$n/left"
{ANSWERS}"#,
        f.projects().display()
    );
    f.agent("claude", &look);
    let d = f.daemon();
    assert_eq!(ask(&d, "s1").await.unwrap(), "いま: `sleep 25` を実行中");

    let ran = f.only("claude", "-p");
    // The model of the transcript's last reply (not Claude Code's own message).
    let args = [
        "-p",
        "いまの様子は？",
        "--resume",
        "s1",
        "--fork-session",
        "--no-session-persistence",
        "--tools",
        "",
        "--model",
        "claude-opus-5-5",
        "--effort",
        "low",
        "--output-format",
        "json",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--settings",
        r#"{"disableAllHooks":true}"#,
    ];
    assert_eq!(ran.args, args);
    assert_eq!(ran.file("stdin"), "");
    assert_eq!(ran.cwd.parent(), Some(f.copies().as_path()));
    assert_eq!(ran.file("link").trim_end(), f.transcript().to_string_lossy());
    let project = f.projects().join(project_dir_name(&ran.cwd.to_string_lossy()));
    let left: serde_json::Value = serde_json::from_str(&ran.file("left")).unwrap();
    assert_eq!(left, json!({ "claudeProject": project }));
    f.assert_nothing_left().await;
}

#[tokio::test]
async fn claude_code_answers_with_the_model_and_the_effort_asked_for_and_a_question_is_never_an_option() {
    let f = Fixture::new();
    f.agent("claude", ANSWERS);
    let d = f.daemon();
    let options = AskCopyOptions {
        model: Some("haiku".into()),
        effort: Some("high".into()),
        ..AskCopyOptions::default()
    };
    ask_with(&d, "s1", "--dangerously-skip-permissions", options.clone())
        .await
        .unwrap();
    let ran = f.only("claude", "-p");
    assert_eq!(ran.args[1], "\n--dangerously-skip-permissions");
    assert_eq!(ran.args[8..12], ["--model", "haiku", "--effort", "high"]);

    let bad = |model: &str, effort: &str| AskCopyOptions {
        model: Some(model.into()),
        effort: Some(effort.into()),
        ..AskCopyOptions::default()
    };
    assert_eq!(ask_with(&d, "s1", "x", bad("a b", "low")).await, say(BAD_MODEL));
    assert_eq!(ask_with(&d, "s1", "x", bad("--x", "low")).await, say(BAD_MODEL));
    assert_eq!(ask_with(&d, "s1", "x", bad("haiku", "--x")).await, say(BAD_EFFORT));
    assert_eq!(f.ran("claude", "-p").len(), 1);
}

#[tokio::test]
async fn codex_forks_the_session_by_its_id_ephemeral_in_a_read_only_sandbox_and_without_tools() {
    let f = Fixture::new();
    f.codex("[]", "cat > \"$n/stdin\"; echo 'いま: テストを実行中'");
    let d = f.daemon_with_others(None).await;
    assert_eq!(ask(&d, "c1").await.unwrap(), "いま: テストを実行中");
    let ran = f.only("codex", "exec");
    let off = [
        "features.shell_tool=false",
        "features.unified_exec=false",
        "features.view_image=false",
        "features.apps=false",
        "features.browser_use=false",
        "features.browser_use_external=false",
        "features.computer_use=false",
        "features.in_app_browser=false",
        "features.image_generation=false",
        "features.multi_agent=false",
        "features.multi_agent_v2=false",
        "features.plugins=false",
        "features.remote_plugin=false",
        "features.tool_suggest=false",
        "features.skill_search=false",
        "features.goals=false",
        "features.sleep_tool=false",
        "features.code_mode_host=false",
        "features.hooks=false",
        "agents.enabled=false",
        "tools.experimental_request_user_input.enabled=false",
        r#"web_search="disabled""#,
    ]
    .into_iter()
    .flat_map(|c| ["-c", c]);
    let mut args = vec![
        "exec",
        "fork",
        "c1",
        "いまの様子は？",
        "--ephemeral",
        "--skip-git-repo-check",
        "-c",
        r#"sandbox_mode="read-only""#,
        "-c",
        r#"approval_policy="never""#,
    ];
    args.extend(off.clone());
    assert_eq!(ran.args, args);
    assert_eq!(ran.file("stdin"), "");
    assert_eq!(ran.cwd.parent(), Some(f.copies().as_path()));
    f.assert_nothing_left().await;

    // On the session's model, once gasho-daemon knows it.
    args.extend(["-c", r#"model="gpt-6.2""#]);
    assert_eq!(codex::args("いまの様子は？", "c1", Some("gpt-6.2"), &[]), args);

    // The person's MCP servers are asked for in the same folder and with the same config.
    let list = f.only("codex", "mcp");
    let mut args = vec!["mcp", "list", "--json"];
    args.extend(off);
    assert_eq!(list.args, args);
    assert_eq!(list.cwd, ran.cwd);
}

#[tokio::test]
async fn codex_runs_without_the_persons_mcp_servers_or_not_at_all() {
    let f = Fixture::new();
    let d = f.daemon_with_others(None).await;
    f.codex(r#"[{"name":"docs","enabled":true},{"name":"a.b"}]"#, "echo ok");
    assert_eq!(ask(&d, "c1").await.unwrap(), "ok");
    let off = r#"mcp_servers={"docs"={enabled=false},"a.b"={enabled=false}}"#;
    assert_eq!(f.only("codex", "exec").args[54..], ["-c", off]);

    // Which they are is not known.
    f.codex("not JSON", "echo ok");
    assert!(matches!(ask(&d, "c1").await, Err(AskCopyError::Log(_))));
    assert_eq!(f.ran("codex", "exec").len(), 1);
    f.assert_nothing_left().await;
}

const CHUNKS: &str = r#"echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"a1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"親の続き"}}}}'
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"f1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"いま: "}}}}'
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"f1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"sleep 25 の完了待ち"}}}}'
echo '{"jsonrpc":"2.0","id":'$id',"result":{"stopReason":"end_turn"}}'"#;

// (1) and (6)
#[tokio::test]
async fn antigravity_forks_the_session_over_acp_refuses_every_permission_and_goes_on() {
    let f = Fixture::new();
    let asks = format!(
        r#"echo '{{"jsonrpc":"2.0","id":99,"method":"session/request_permission","params":{{"sessionId":"f1","options":[{{"optionId":"allow","kind":"allow_once"}},{{"optionId":"no","kind":"reject_once"}}]}}}}'
IFS= read -r reply; printf '%s\n' "$reply" >> "$n/replies"
echo '{{"jsonrpc":"2.0","id":100,"method":"session/request_permission","params":{{"sessionId":"f1","options":[{{"optionId":"allow","kind":"allow_once"}}]}}}}'
IFS= read -r reply; printf '%s\n' "$reply" >> "$n/replies"
{CHUNKS}"#
    );
    f.agy(&f.brain().to_string_lossy(), "", &asks);
    let d = f.daemon_with_others(None).await;
    assert_eq!(ask(&d, "a1").await.unwrap(), "いま: sleep 25 の完了待ち");

    let acp = f.only("agy", "acp");
    assert_eq!(acp.args, ["acp"]);
    assert_eq!(acp.cwd.parent(), Some(f.copies().as_path()));
    let sent = acp.sent();
    let methods: Vec<&str> = sent.iter().filter_map(|m| m["method"].as_str()).collect();
    assert_eq!(
        methods,
        [
            "initialize",
            "session/fork",
            "session/set_config_option",
            "session/prompt"
        ]
    );
    assert_eq!(
        sent[0]["params"]["clientCapabilities"],
        json!({ "fs": { "readTextFile": false, "writeTextFile": false }, "terminal": false })
    );
    assert_eq!(
        sent[1]["params"],
        json!({ "sessionId": "a1", "cwd": acp.cwd, "mcpServers": [] })
    );
    // The session's model.
    assert_eq!(
        sent[2]["params"],
        json!({ "sessionId": "f1", "configId": "model", "value": "gemini-b" })
    );
    assert_eq!(
        sent[3]["params"],
        json!({ "sessionId": "f1", "prompt": [{ "type": "text", "text": "いまの様子は？" }] })
    );
    let replies: Vec<serde_json::Value> = acp
        .file("replies")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        replies,
        [
            json!({ "jsonrpc": "2.0", "id": 99, "result": { "outcome": { "outcome": "selected", "optionId": "no" } } }),
            json!({ "jsonrpc": "2.0", "id": 100, "result": { "outcome": { "outcome": "cancelled" } } }),
        ]
    );
    assert_eq!(
        f.only("agy", "conversations").args,
        ["conversations", "clean", "--yes", "f1"]
    );
    f.assert_nothing_left().await;
}

// ---- the session's account (2) ----

#[tokio::test]
async fn a_copy_runs_with_the_api_connection_of_its_session() {
    const KEY: &str = "sk-gasho-test-key-not-real";
    let f = Fixture::new();
    f.agent("claude", ANSWERS);
    let conn = ApiConn::checked("Local", "https://api.example.com", "qwen", None).unwrap();
    let id = f.daemon().accounts.add_api(conn, KEY).await.unwrap();
    let d = f.daemon();
    let mut m = ManagedSession::new("s1", "t", 1, "/work/app", "s1");
    m.account = Some(id.clone());
    d.managed().add(m);
    ask(&d, "s1").await.unwrap();
    let ran = f.only("claude", "-p");
    assert_eq!(
        ran.env("ANTHROPIC_BASE_URL").as_deref(),
        Some("https://api.example.com")
    );
    assert_eq!(ran.env("ANTHROPIC_AUTH_TOKEN").as_deref(), Some(KEY));
    assert!(ran.env("CLAUDE_CONFIG_DIR").unwrap().ends_with(&id));
    f.assert_nothing_left().await;

    // Without its key: why, as ctx.session.run says it, and nothing runs.
    std::fs::remove_file(f.dir.join("accounts/api-keys").join(&id)).unwrap();
    let why = d.plugin_run("s1").err().unwrap();
    assert_eq!(d.can_ask_copy("s1"), Err(why.clone()));
    assert_eq!(ask(&d, "s1").await, say(&why));
    assert!(d.can_ask_copy("gone").is_err());
    assert_eq!(f.ran("claude", "-p").len(), 1);
}

#[tokio::test]
async fn a_copy_runs_with_the_account_of_its_session_and_its_conversation_is_removed_with_it() {
    let f = Fixture::new();
    std::fs::write(
        f.dir.join("accounts.json"),
        json!({ "antigravity": { "default": "home", "accounts": [ACCOUNT] } }).to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(f.dir.join("accounts/antigravity").join(ACCOUNT)).unwrap();
    f.agy("$HOME/.gemini/antigravity-cli/brain", "", CHUNKS);
    let d = f.daemon_with_others(Some(ACCOUNT)).await;
    assert_eq!(d.can_ask_copy("a1"), Ok(()));
    assert_eq!(ask(&d, "a1").await.unwrap(), "いま: sleep 25 の完了待ち");
    let home = f.only("agy", "acp").env("HOME").unwrap();
    assert!(home.ends_with(ACCOUNT), "{home}");
    assert_eq!(f.only("agy", "conversations").env("HOME"), Some(home.clone()));
    let brain = Path::new(&home).join(".gemini/antigravity-cli/brain");
    assert!(brain.is_dir());
    assert_eq!(listed(&brain), [""; 0]);
    f.assert_nothing_left().await;
}

// ---- nothing is left (3) ----

#[tokio::test]
async fn nothing_is_left_when_the_time_is_up() {
    let f = Fixture::new();
    f.agent("claude", HANGS);
    f.agy(&f.brain().to_string_lossy(), "", HANGS);
    let d = f.daemon_with_others(None).await;
    // 10 "seconds" of 300 ms each: less than 10 was asked for.
    d.ask_copies.second_ms.store(300, Ordering::SeqCst);
    let short = AskCopyOptions {
        timeout: Duration::from_secs(1),
        ..AskCopyOptions::default()
    };
    for id in ["s1", "a1"] {
        assert_eq!(
            ask_with(&d, id, "x", short.clone()).await,
            say("10 秒のうちに答えが返らなかったので、止めました。")
        );
        f.assert_nothing_left().await;
    }
}

#[tokio::test]
async fn nothing_is_left_when_it_is_stopped_or_no_longer_waited_for() {
    let f = Fixture::new();
    f.agent("claude", HANGS);
    f.agy(&f.brain().to_string_lossy(), "", HANGS);
    let d = f.daemon_with_others(None).await;
    let hang = |agent: &str, first: &str, count: usize| {
        let ran = f.ran(agent, first);
        ran.iter().filter(|r| r.dir.join("hangs").exists()).count() == count
    };
    for (id, agent, first) in [("s1", "claude", "-p"), ("a1", "agy", "acp")] {
        let (stop, asked) = asking(&d, id);
        until("the copy", || hang(agent, first, 1)).await;
        stop.send_replace(true);
        assert_eq!(asked.await.unwrap(), say("覗くのを止めました。"));
        f.assert_nothing_left().await;

        // The one that stops it is gone.
        let (stop, asked) = asking(&d, id);
        until("the copy", || hang(agent, first, 2)).await;
        drop(stop);
        assert_eq!(asked.await.unwrap(), say("覗くのを止めました。"));
        f.assert_nothing_left().await;

        // Nobody waits for the answer.
        let (_stop, asked) = asking(&d, id);
        until("the copy", || hang(agent, first, 3)).await;
        asked.abort();
        until("the clean-up", || listed(&f.copies()).is_empty()).await;
        f.assert_nothing_left().await;
    }
    assert_eq!(f.ran("agy", "conversations").len(), 3);

    // gasho-daemon ends.
    let (_stop, asked) = asking(&d, "s1");
    until("the copy", || hang("claude", "-p", 4)).await;
    d.ask_copies.stop_all().await;
    f.assert_nothing_left().await;
    assert_eq!(asked.await.unwrap(), say("覗くのを止めました。"));
    assert_eq!(ask(&d, "s1").await, say("覗くのを止めました。"));
    assert_eq!(f.ran("claude", "-p").len(), 4);
}

// 4rtofl/Gasho.Daemon#462, 8: what a plugin's component asks (sessions.ask-copy) is asked of a copy, with its options;
// once it lets go of what it asked (`stop` is gone), the copy stops and leaves nothing.
#[tokio::test]
async fn a_plugins_component_asks_a_copy_and_letting_go_of_it_stops_the_copy() {
    let f = Fixture::new();
    f.agent("claude", ANSWERS);
    let d = f.daemon();
    let parts = DaemonParts {
        me: Arc::new(OnceLock::from(Arc::downgrade(&d))),
        hub: d.hub.clone(),
        machine: "m".into(),
    };
    assert_eq!(parts.can_ask_copy("s1"), Ok(()));
    assert!(parts.can_ask_copy("gone").is_err());
    let options = AskOptions {
        model: Some("haiku".into()),
        effort: Some("high".into()),
        timeout_ms: Some(20_000),
    };
    let (_stop, stopped) = watch::channel(false);
    let answer = parts.ask_copy("s1", "いまの様子は？".into(), options.clone(), stopped);
    assert_eq!(answer.await.unwrap(), "いま: `sleep 25` を実行中");
    assert_eq!(
        f.only("claude", "-p").args[8..12],
        ["--model", "haiku", "--effort", "high"]
    );

    f.agent("claude", HANGS);
    let (stop, stopped) = watch::channel(false);
    let asked = tokio::spawn(parts.ask_copy("s1", "いまの様子は？".into(), options, stopped));
    until("the copy", || {
        f.ran("claude", "-p").iter().any(|r| r.dir.join("hangs").exists())
    })
    .await;
    drop(stop);
    match asked.await.unwrap() {
        Err(PluginError::User(e)) => assert_eq!(e, "覗くのを止めました。"),
        other => panic!("{other:?}"),
    }
    f.assert_nothing_left().await;
}

#[tokio::test]
async fn a_fork_antigravity_makes_while_it_is_being_stopped_is_removed_too() {
    let f = Fixture::new();
    f.agy(&f.brain().to_string_lossy(), r#"touch "$n/forking"; sleep 1"#, CHUNKS);
    let d = f.daemon_with_others(None).await;
    let (stop, asked) = asking(&d, "a1");
    until("the fork", || {
        f.ran("agy", "acp").iter().any(|r| r.dir.join("forking").exists())
    })
    .await;
    stop.send_replace(true);
    assert_eq!(asked.await.unwrap(), say("覗くのを止めました。"));
    assert_eq!(
        f.only("agy", "conversations").args,
        ["conversations", "clean", "--yes", "f1"]
    );
    f.assert_nothing_left().await;
}

#[tokio::test]
async fn eight_copies_run_at_once_and_the_others_wait_for_their_turn_within_their_time() {
    let f = Fixture::new();
    let go = f.dir.join("go");
    f.agent(
        "claude",
        &format!("while [ ! -e '{}' ]; do sleep 0.05; done\n{ANSWERS}", go.display()),
    );
    let d = f.daemon();
    let asked: Vec<_> = (0..9).map(|_| asking(&d, "s1")).collect();
    until("eight copies", || f.ran("claude", "-p").len() == 8).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(f.ran("claude", "-p").len(), 8);
    std::fs::write(&go, "").unwrap();
    for (_stop, asked) in asked {
        assert_eq!(asked.await.unwrap().unwrap(), "いま: `sleep 25` を実行中");
    }
    assert_eq!(f.ran("claude", "-p").len(), 9);
    f.assert_nothing_left().await;

    let _held = d.ask_copies.slots.acquire_many(8).await.unwrap();
    d.ask_copies.second_ms.store(1, Ordering::SeqCst);
    assert_eq!(
        ask(&d, "s1").await,
        say("90 秒のうちに答えが返らなかったので、止めました。")
    );
    assert_eq!(f.ran("claude", "-p").len(), 9);
}

// ---- after a gasho-daemon that ended in the middle (4) ----

#[test]
fn what_a_gasho_daemon_that_ended_in_the_middle_left_is_removed_by_the_next() {
    let rt = || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    let f = Fixture::new();
    f.agent("claude", HANGS);
    f.agy(&f.brain().to_string_lossy(), "", HANGS);
    let first = rt();
    first.block_on(async {
        let d = f.daemon_with_others(None).await;
        let asked = [asking(&d, "s1"), asking(&d, "a1")];
        until("both copies", || {
            [("claude", "-p"), ("agy", "acp")]
                .iter()
                .all(|(a, first)| f.ran(a, first).iter().any(|r| r.dir.join("hangs").exists()))
        })
        .await;
        // Its gasho-daemon still runs: another one leaves them.
        f.daemon_with_others(None).await.sweep_copies().await;
        assert_eq!(listed(&f.copies()).len(), 2);
        std::mem::forget(asked);
    });
    // What ran in it ends where it is, as with a process that is killed; its agents are killed as systemd does.
    drop(first);
    for ran in [f.only("claude", "-p"), f.only("agy", "acp")] {
        let pid: i32 = ran.file("pid").trim().parse().unwrap();
        // SAFETY: kill(2) of the process group of a stand-in this test started; it only sends a signal.
        unsafe { libc::kill(-pid, libc::SIGKILL) };
    }
    assert_eq!(listed(&f.copies()).len(), 2);
    assert_eq!(listed(&f.projects()).len(), 2);
    assert_eq!(listed(&f.brain()), ["f1"]);

    rt().block_on(async {
        f.daemon_with_others(None).await.sweep_copies().await;
        assert_eq!(
            f.only("agy", "conversations").args,
            ["conversations", "clean", "--yes", "f1"]
        );
        assert_eq!(listed(&f.copies()), [""; 0]);
        assert_eq!(listed(&f.projects()), ["-work-app"]);
        assert_eq!(listed(&f.brain()), [""; 0]);
        assert_eq!(std::fs::read_to_string(f.transcript()).unwrap(), TRANSCRIPT);
    });
}

#[tokio::test]
async fn the_clean_up_at_the_start_removes_only_what_has_the_shape_of_a_copys() {
    let f = Fixture::new();
    f.agent("agy", "");
    let [project_of_its_own, project_of_a_session, session, empty, no_copy] =
        LEFT_BEFORE.map(|name| f.copies().join(name));
    let leave = |dir: &Path, left: serde_json::Value| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(LOCK), "").unwrap();
        std::fs::write(dir.join(LEFT), left.to_string()).unwrap();
    };
    let project = f
        .projects()
        .join(project_dir_name(&project_of_its_own.to_string_lossy()));
    std::fs::create_dir_all(project.join("memory")).unwrap();
    std::os::unix::fs::symlink(f.transcript(), project.join("s1.jsonl")).unwrap();
    std::fs::create_dir_all(f.brain().join("f9")).unwrap();
    std::fs::create_dir_all(f.brain().join("a1")).unwrap();
    leave(
        &project_of_its_own,
        json!({ "claudeProject": project, "agyConversation": "f9" }),
    );
    // Neither the folder of a session, nor a session's conversation, nor a path.
    leave(
        &project_of_a_session,
        json!({ "claudeProject": f.projects().join("-work-app"), "agyConversation": "../a1" }),
    );
    leave(&session, json!({ "agyConversation": "a1" }));
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(&no_copy).unwrap();
    std::fs::write(no_copy.join("notes.txt"), "").unwrap();
    std::fs::create_dir_all(f.copies().join("notes")).unwrap();

    f.daemon_with_others(None).await.sweep_copies().await;
    assert_eq!(listed(&f.copies()), [LEFT_BEFORE[4], "notes"]);
    assert_eq!(listed(&f.projects()), ["-work-app"]);
    assert_eq!(std::fs::read_to_string(f.transcript()).unwrap(), TRANSCRIPT);
    assert_eq!(listed(&f.brain()), ["a1"]);
    assert_eq!(
        f.only("agy", "conversations").args,
        ["conversations", "clean", "--yes", "f9"]
    );
}

// ---- no session of Gasho's (5) ----

#[tokio::test]
async fn a_copy_is_no_session_and_the_session_keeps_its_own_transcript() {
    let f = Fixture::new();
    let rows = f.dir.join("rows.json");
    f.agent(
        "claude",
        &format!(
            "if [ \"$1\" = agents ]; then cat '{}'; exit 0; fi\n{HANGS}",
            rows.display()
        ),
    );
    let d = f.daemon();
    let (stop, asked) = asking(&d, "s1");
    until("the copy", || {
        f.ran("claude", "-p").iter().any(|r| r.dir.join("hangs").exists())
    })
    .await;
    let copy = f.only("claude", "-p").cwd.to_string_lossy().into_owned();
    let listed_by_claude = json!([
        { "sessionId": "s1", "cwd": "/work/app" },
        { "sessionId": "the-copy", "cwd": copy },
    ]);
    std::fs::write(&rows, listed_by_claude.to_string()).unwrap();
    d.refresh().await;
    let sessions: Vec<String> = d.plugin_sessions().into_iter().map(|s| s.session_id).collect();
    assert_eq!(sessions, ["s1"]);
    // Nor when it is named as a session Gasho started, whose id it forks.
    d.managed().add(ManagedSession::new("s1", "t", 1, "/work/app", "s1"));
    assert!(d.runs_for_plugin(&copy, "s1"));
    assert!(!d.runs_for_plugin("/work/app", "s1"));

    // The link in the copy's folder is never taken for the session's transcript, which would go with it.
    assert_eq!(listed(&f.projects()).len(), 2);
    assert_eq!(
        crate::transcript::find_transcript(&d.cfg.claude_dir, "s1").await,
        Some(f.transcript())
    );
    stop.send_replace(true);
    assert!(asked.await.unwrap().is_err());
    f.assert_nothing_left().await;
}

// ---- what the person is told (7) ----

#[tokio::test]
async fn claude_code_says_why_it_gave_no_answer_and_leaves_nothing() {
    let f = Fixture::new();
    let d = f.daemon();
    // No Claude Code.
    assert_eq!(
        ask(&d, "s1").await,
        say("Claude Code が見つかりません（gasho-daemon の GASHO_CLAUDE_BIN）。")
    );
    for (body, told) in [
        (
            r#"echo '{"type":"result","is_error":true,"result":"Not logged in · Please run /login"}'; exit 1"#,
            "このマシンの Claude Code にログインしてから、もう一度覗いてください（claude を開いて /login）。",
        ),
        (
            "echo 'No conversation found with session ID: s1' >&2; exit 1",
            "覗けませんでした（No conversation found with session ID: s1）。",
        ),
        (
            r#"echo '{"type":"result","is_error":true,"result":"5-hour limit reached"}'; exit 1"#,
            "覗けませんでした（5-hour limit reached）。",
        ),
        ("exit 1", "覗けませんでした。"),
        (
            r#"echo '{"type":"result","is_error":false,"result":""}'"#,
            "Claude Code が何も答えませんでした。",
        ),
    ] {
        f.agent("claude", body);
        assert_eq!(ask(&d, "s1").await, say(told));
        f.assert_nothing_left().await;
    }
    // No transcript: nothing runs.
    d.state
        .lock()
        .unwrap()
        .tracked
        .insert("s9".into(), new_session_for_tests("s9", "/work/app"));
    let before = f.ran("claude", "-p").len();
    assert_eq!(ask(&d, "s9").await, say("このセッションの会話の記録が見つかりません。"));
    assert_eq!(f.ran("claude", "-p").len(), before);
    f.assert_nothing_left().await;
}

#[tokio::test]
async fn codex_says_why_it_gave_no_answer() {
    let f = Fixture::new();
    let d = f.daemon_with_others(None).await;
    assert_eq!(
        ask(&d, "c1").await,
        say("Codex が見つかりません（gasho-daemon の GASHO_CODEX_BIN）。")
    );
    for (body, told) in [
        (
            "printf 'Reading prompt\\nERROR: unexpected status 401 Unauthorized\\nbye\\n' >&2; exit 1",
            "このマシンの Codex にログインしてから、もう一度覗いてください（codex login）。",
        ),
        (
            "printf 'error: no such thread\\nbye\\n' >&2; exit 1",
            "覗けませんでした（error: no such thread）。",
        ),
        ("exit 1", "覗けませんでした。"),
        ("exit 0", "Codex が何も答えませんでした。"),
    ] {
        f.codex("[]", body);
        assert_eq!(ask(&d, "c1").await, say(told));
        f.assert_nothing_left().await;
    }
}

#[tokio::test]
async fn antigravity_says_why_it_gave_no_answer_and_leaves_nothing() {
    let f = Fixture::new();
    let d = f.daemon_with_others(None).await;
    assert_eq!(
        ask(&d, "a1").await,
        say("Antigravity (agy) が見つかりません（gasho-daemon の GASHO_AGY_BIN）。")
    );
    let brain = f.brain().to_string_lossy().into_owned();
    let answer = |what: &str| format!(r#"echo '{{"jsonrpc":"2.0","id":'$id',{what}}}'"#);
    let login = answer(r#""error":{"code":-32000,"message":"Authentication required"}"#);
    let broken = answer(r#""error":{"code":-32603,"message":"boom"}"#);
    let cancelled = answer(r#""result":{"stopReason":"cancelled"}"#);
    let silent = answer(r#""result":{"stopReason":"end_turn"}"#);
    for (body, told) in [
        (
            login.as_str(),
            "このマシンの Antigravity にログインしてから、もう一度覗いてください（agy login）。",
        ),
        (broken.as_str(), "覗けませんでした（boom）。"),
        (cancelled.as_str(), "Antigravity が答えるのを止めました。"),
        (silent.as_str(), "Antigravity が何も答えませんでした。"),
        (
            "echo 'panic: x' >&2; exit 2",
            "Antigravity が答える前に終わりました（panic: x）。",
        ),
        ("exit 2", "Antigravity が答える前に終わりました（終了コード 2）。"),
    ] {
        f.agy(&brain, "", body);
        assert_eq!(ask(&d, "a1").await, say(told));
        f.assert_nothing_left().await;
    }
}

// 4rtofl/Gasho.Daemon#469: a CLI, and a child of it that holds none of its output, which both ignore SIGTERM.
#[tokio::test]
async fn an_agent_that_ignores_sigterm_does_not_outlive_gasho_daemon() {
    let f = Fixture::new();
    let stubborn = "i=0; while [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done";
    f.agent(
        "claude",
        &format!(
            r#"trap '' TERM
({stubborn}) </dev/null >/dev/null 2>&1 & echo $! > "$n/child"
touch "$n/hangs"
{stubborn}"#
        ),
    );
    let d = f.daemon();
    let (_stop, asked) = asking(&d, "s1");
    until("the copy", || {
        f.ran("claude", "-p").iter().any(|r| r.dir.join("hangs").exists())
    })
    .await;
    let ran = f.only("claude", "-p");
    let started = std::time::Instant::now();
    d.exit().await;
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    // SIGKILL has been sent: they are there until they have been reaped.
    for pid in ["pid", "child"] {
        let pid: i32 = ran.file(pid).trim().parse().unwrap();
        let mut left = 20;
        while alive(pid) {
            assert!(left > 0, "{pid} is still there");
            left -= 1;
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    assert_eq!(asked.await.unwrap(), say("覗くのを止めました。"));
    f.assert_nothing_left().await;
}

// 4rtofl/Gasho.Daemon#489, 6: an agent a component runs with `process` runs in the plugin's data folder (imports.rs), and
// is no session of Gasho's. One that Gasho started there is.
#[tokio::test]
async fn a_claude_code_that_a_plugin_runs_in_its_folder_is_no_session() {
    let f = Fixture::new();
    let rows = f.dir.join("rows.json");
    f.agent("claude", &format!("cat '{}'", rows.display()));
    let d = f.daemon();
    let folder = f.dir.join("plugin-data/github-review");
    std::fs::create_dir_all(folder.join("work")).unwrap();
    let at = |p: &Path| p.to_string_lossy().into_owned();
    let listed_by_claude = json!([
        { "sessionId": "s1", "cwd": "/work/app" },
        { "sessionId": "plugins", "cwd": at(&folder) },
        { "sessionId": "plugins-below", "cwd": at(&folder.join("work")) },
        { "sessionId": "started-by-gasho", "cwd": at(&folder) },
    ]);
    std::fs::write(&rows, listed_by_claude.to_string()).unwrap();
    d.managed().add(ManagedSession::new(
        "started-by-gasho",
        "t",
        1,
        &at(&folder),
        "started-by-gasho",
    ));
    d.refresh().await;
    let sessions: Vec<String> = d.plugin_sessions().into_iter().map(|s| s.session_id).collect();
    assert_eq!(sessions, ["s1", "started-by-gasho"]);
}
