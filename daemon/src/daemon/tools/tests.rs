// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The conditions of 4rtofl/Gasho.Daemon#614, in their order. The installers are scripts of a server on 127.0.0.1, which
// install shell scripts into a home folder that is thrown away: nothing of the makers is fetched or run, and neither the
// Git settings nor the logins of the machine the tests run on are touched.
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{AgentKind, HubToDaemon, SetupToolId};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::daemon::Daemon;
use crate::daemon::trial::tests::make_with;
use crate::release::fake::{Answer, Server, sha256};
use crate::tools::Sources;
use crate::util::{LOGGED, write_program};

const ALL: [(SetupToolId, &str, &str); 5] = [
    (SetupToolId::Claude, "claude", "2.1.400"),
    (SetupToolId::Codex, "codex", "0.180.0"),
    (SetupToolId::Antigravity, "antigravity", "1.6.0"),
    (SetupToolId::Qwen, "qwen", "0.36.0"),
    (SetupToolId::Gh, "gh", "2.108.0"),
];

const CLAUDE: &str = r#"case "$1" in --version) echo "2.1.400 (Claude Code)";; auth) echo '{"loggedIn": false}'; exit 1;; *) exit 1;; esac"#;
const CODEX: &str =
    r#"case "$1" in --version) echo "codex-cli 0.180.0";; login) echo "Not logged in" >&2; exit 1;; *) exit 1;; esac"#;
const AGY: &str = r#"case "$1" in --version) echo "1.6.0";; *) exit 1;; esac"#;
const QWEN: &str = r#"case "$1" in --version) echo "0.36.0";; *) exit 1;; esac"#;
/// The GitHub CLI: its login shows the code $HOME/code holds, and waits for $HOME/approved (or $HOME/refused).
const GH: &str = r#"
case "$1 $2" in
"--version ") echo "gh version 2.108.0 (2026-12-20)"; echo "https://github.com/cli/cli/releases/tag/v2.108.0";;
"auth status")
  if [ -f "$HOME/logged-in" ]; then echo '{"hosts":{"github.com":[{"state":"success","active":true,"login":"someone"}]}}'
  else echo '{"hosts":{}}'; fi;;
"auth login")
  [ -t 0 ] && exit 9
  echo >&2
  echo "! First copy your one-time code: $(cat "$HOME/code")" >&2
  echo "Open this URL to continue in your web browser: https://github.com/login/device" >&2
  while :; do
    if [ -f "$HOME/approved" ]; then touch "$HOME/logged-in"; echo "✓ Authentication complete." >&2; exit 0; fi
    if [ -f "$HOME/refused" ]; then echo "failed to authenticate via web browser: $(cat "$HOME/code") $(cat "$HOME/refused")" >&2; exit 1; fi
    sleep 0.05
  done;;
*) exit 1;;
esac"#;

/// A daemon whose tools are to be found in a home folder of its own, and the server their installers come from.
struct Setup {
    _dir: tempfile::TempDir,
    home: PathBuf,
    state: PathBuf,
    d: Arc<Daemon>,
    sent: UnboundedReceiver<String>,
    server: Server,
}

/// An installer that puts the program `name`, a shell script of `body`, where the real ones do, and counts its runs.
fn installer(name: &str, body: &str) -> Answer {
    Answer::Body(
        format!(
            "set -e\necho {name} >> \"$HOME/runs\"\nmkdir -p \"$HOME/.local/bin\"\ncat > \"$HOME/.local/bin/{name}\" <<'PROGRAM'\n#!/bin/sh\n{body}\nPROGRAM\nchmod 755 \"$HOME/.local/bin/{name}\"\necho \"installed {name}\"\n"
        )
        .into_bytes(),
    )
}

/// The GitHub CLI's release 2.108.0 as GitHub serves it, for Linux on this processor.
fn release_gh(server: &Server, body: &str) {
    let arch = crate::tools::gh_arch().unwrap();
    let name = format!("gh_2.108.0_linux_{arch}");
    let program = format!("#!/bin/sh\n{body}\n");
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size(program.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(&mut header, format!("{name}/bin/gh"), program.as_bytes())
        .unwrap();
    let tarball = tar.into_inner().unwrap().finish().unwrap();
    server.answer("/gh/latest", Answer::Redirect("/gh/tag/v2.108.0".into()));
    server.answer(
        "/gh/download/v2.108.0/gh_2.108.0_checksums.txt",
        Answer::Body(
            format!(
                "{}  gh_2.108.0_windows_amd64.zip\n{}  {name}.tar.gz\n",
                "0".repeat(64),
                sha256(&tarball)
            )
            .into_bytes(),
        ),
    );
    server.answer(
        &format!("/gh/download/v2.108.0/{name}.tar.gz"),
        Answer::Redirect("/gh/asset".into()),
    );
    server.answer("/gh/asset", Answer::Body(tarball));
}

impl Setup {
    fn new() -> Setup {
        Setup::with(|_| {})
    }

    fn with(change: impl FnOnce(&mut Sources)) -> Setup {
        let dir = tempfile::tempdir().unwrap();
        let (home, state) = (dir.path().join("home"), dir.path().join("state"));
        let bin = home.join(".local").join("bin");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let at = |name: &str| bin.join(name).to_string_lossy().into_owned();
        let (d, sent) = make_with(&state, |cfg| {
            cfg.claude_bin = at("claude");
            cfg.codex_bin = at("codex");
            cfg.agy_bin = at("agy");
            cfg.qwen_bin = at("qwen");
            cfg.gh_bin = at("gh");
        });
        let server = Server::start();
        server.answer("/claude.sh", installer("claude", CLAUDE));
        server.answer("/codex.sh", installer("codex", CODEX));
        server.answer("/agy.sh", installer("agy", AGY));
        server.answer("/qwen.sh", installer("qwen", QWEN));
        release_gh(&server, GH);
        let url = |path: &str| format!("{}{path}", server.base);
        let mut sources = Sources {
            home: home.clone(),
            path: std::env::var("PATH").unwrap(),
            os: "linux",
            root: false,
            claude: url("/claude.sh"),
            codex: url("/codex.sh"),
            antigravity: url("/agy.sh"),
            qwen: url("/qwen.sh"),
            gh: url("/gh"),
            git: url("/git"),
        };
        change(&mut sources);
        assert!(d.tools.sources.set(sources).is_ok());
        Setup {
            _dir: dir,
            home,
            state,
            d,
            sent,
            server,
        }
    }

    /// The next message that `wanted` takes.
    async fn next(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let until = async {
            loop {
                let v: Value = serde_json::from_str(&self.sent.recv().await.unwrap()).unwrap();
                if wanted(&v) {
                    return v;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(60), until)
            .await
            .unwrap_or_else(|_| panic!("no {what}"))
    }

    async fn result(&mut self, request_id: &str) -> Value {
        let r = self
            .next(request_id, |v| {
                v["type"] == "command.result" && v["requestId"] == request_id
            })
            .await;
        r["result"].clone()
    }

    async fn ask(&mut self, m: Value) -> Value {
        let id = m["requestId"].as_str().unwrap().to_string();
        self.d.on_hub_message(serde_json::from_value(m).unwrap());
        self.result(&id).await
    }

    /// Asks for `tool`, the terms agreed to.
    async fn install(&mut self, tool: &str) -> Value {
        self.ask(json!({"type": "setup.install", "requestId": format!("install-{tool}"), "tool": tool, "termsAccepted": true}))
            .await
    }

    /// The next told of `tool` whose installation is over: installed, or failed.
    async fn settled(&mut self, tool: &str) -> Value {
        let told = self
            .next(tool, |v| {
                let t = &v["tool"];
                v["type"] == "setup.tool"
                    && t["id"] == tool
                    && (t["install"].is_null() || t["install"]["state"] == "failed")
            })
            .await;
        told["tool"].clone()
    }

    async fn tools(&mut self) -> Vec<Value> {
        let r = self.ask(json!({"type": "setup.get", "requestId": "get"})).await;
        assert_eq!(r["ok"], json!(true), "{r}");
        r["setupTools"].as_array().unwrap().clone()
    }

    async fn tool(&mut self, id: &str) -> Value {
        self.tools().await.into_iter().find(|t| t["id"] == id).unwrap()
    }

    fn put(&self, name: &str, body: &str) {
        let bin = self.home.join(".local").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        write_program(&bin.join(name), &format!("#!/bin/sh\n{body}\n"));
    }

    /// The installers run so far, by name.
    fn runs(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.home.join("runs")).unwrap_or_default();
        text.lines().map(String::from).collect()
    }
}

/// A folder with these programs only, for a PATH.
fn programs(dir: &Path, names: &[&str]) -> String {
    std::fs::create_dir_all(dir).unwrap();
    for name in names {
        write_program(&dir.join(name), "#!/bin/sh\nexit 1\n");
    }
    dir.to_string_lossy().into_owned()
}

/// Whether a line logged so far, or a file under `state`, has `text`.
fn kept(state: &Path, text: &str) -> Option<String> {
    if let Some(line) = LOGGED.lock().unwrap().iter().find(|l| l.contains(text)) {
        return Some(line.clone());
    }
    let mut folders = vec![state.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for e in std::fs::read_dir(folder).unwrap().flatten() {
            let kind = e.file_type().unwrap();
            if kind.is_dir() {
                folders.push(e.path());
            } else if kind.is_file() && String::from_utf8_lossy(&std::fs::read(e.path()).unwrap()).contains(text) {
                return Some(e.path().display().to_string());
            }
        }
    }
    None
}

// 1: on a machine without them, each is installed when asked for, and its version comes back.
#[tokio::test]
async fn each_tool_asked_for_is_installed_and_its_version_told() {
    let mut s = Setup::new();
    for t in s.tools().await.iter().filter(|t| t["id"] != "git") {
        assert_eq!(t["installed"], json!(false), "{t}");
        assert!(t.get("version").is_none() && t.get("login").is_none(), "{t}");
    }
    for (_, id, version) in ALL {
        let begun = s.install(id).await;
        assert_eq!(begun["ok"], json!(true), "{begun}");
        assert_eq!(begun["setupTools"][0]["id"], id, "{begun}");
        assert!(begun["setupTools"][0]["install"]["startedAt"].is_i64(), "{begun}");
        for state in ["waiting", "downloading", "installing", "checking"] {
            let told = s.next(state, |v| v["type"] == "setup.tool").await;
            let install = &told["tool"]["install"];
            assert_eq!((&told["tool"]["id"], &install["state"]), (&json!(id), &json!(state)));
            assert_eq!(install["startedAt"], begun["setupTools"][0]["install"]["startedAt"]);
        }
        let t = s.settled(id).await;
        assert_eq!((&t["installed"], &t["version"]), (&json!(true), &json!(version)), "{t}");
        assert!(t.get("install").is_none(), "{t}");
    }
    assert_eq!(s.runs(), ["claude", "codex", "agy", "qwen"]);
    // What a screen shows of the agents follows, without waiting for the next look at them. (Told again here: what was
    // told while the others were waited for is gone.)
    let mut agents = false;
    for _ in 0..600 {
        s.d.emit_capabilities();
        let told = s.next("the capabilities", |v| v["type"] == "capabilities").await;
        assert_eq!(told["canSetUpTools"], json!(true));
        agents = ["claude", "codex", "antigravity", "qwen"]
            .iter()
            .all(|a| told["agents"][a]["version"].is_string());
        if agents {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(agents, "the agents are not told");
    let gh = std::fs::metadata(s.home.join(".local/bin/gh")).unwrap();
    assert_eq!(gh.permissions().mode() & 0o777, 0o755);
    // Nothing of the downloads is left.
    let left: Vec<_> = std::fs::read_dir(s.state.join("tools"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .filter(|n| n != "bin")
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

// 1: a GitHub CLI that is not the one its release lists is not installed.
#[tokio::test]
async fn a_github_cli_whose_sha256_differs_is_not_installed() {
    let mut s = Setup::new();
    s.server.answer("/gh/asset", Answer::Body(b"something else".to_vec()));
    assert_eq!(s.install("gh").await["ok"], json!(true));
    let t = s.settled("gh").await;
    assert_eq!(t["installed"], json!(false), "{t}");
    assert!(t["install"]["error"].as_str().unwrap().contains("SHA-256"), "{t}");
    assert!(!s.home.join(".local/bin/gh").exists());
}

// 2: what is installed is told with its version and its login, and is not installed again.
#[tokio::test]
async fn what_is_installed_is_told_and_not_installed_again() {
    let mut s = Setup::new();
    s.put("claude", &CLAUDE.replace("false}'; exit 1", "true}'"));
    s.put("codex", CODEX);
    s.put("agy", AGY);
    s.put("qwen", QWEN);
    s.put("gh", GH);
    std::fs::write(s.home.join("logged-in"), "").unwrap();
    let tools = s.tools().await;
    let ids: Vec<&str> = tools.iter().map(|t| t["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["claude", "codex", "antigravity", "qwen", "git", "gh"]);
    let logins = [
        ("claude", "available", true),
        ("codex", "loginRequired", true),
        ("antigravity", "loginRequired", true),
        ("qwen", "loginRequired", false),
        ("gh", "available", true),
    ];
    for ((_, id, version), (_, login, can)) in ALL.into_iter().zip(logins) {
        let t = tools.iter().find(|t| t["id"] == id).unwrap();
        assert_eq!(
            (&t["installed"], &t["version"], &t["login"]),
            (&json!(true), &json!(version), &json!(login)),
            "{t}"
        );
        assert_eq!(t["canLogin"] == json!(true), can, "{t}");
        let again = s.install(id).await;
        assert_eq!(again["ok"], json!(true), "{again}");
        assert_eq!(again["setupTools"][0]["version"], version, "{again}");
        assert!(again["setupTools"][0].get("install").is_none(), "{again}");
    }
    assert!(
        s.runs().is_empty() && s.server.asked().is_empty(),
        "{:?}",
        s.server.asked()
    );

    // Qwen Code tells no login: a way to sign in chosen in its settings stands for it.
    std::fs::create_dir_all(s.home.join(".qwen")).unwrap();
    for (settings, login) in [
        (r#"{"security":{"auth":{"selectedType":"openai"}}}"#, "available"),
        (r#"{"security":{}}"#, "loginRequired"),
        ("// a comment\n{}", "unknown"),
    ] {
        std::fs::write(s.home.join(".qwen/settings.json"), settings).unwrap();
        assert_eq!(s.tool("qwen").await["login"], login, "{settings}");
    }
}

// 3: without the person's agreement to the terms, nothing is installed, and the answer says why.
#[tokio::test]
async fn nothing_is_installed_without_the_agreement_to_the_terms() {
    let mut s = Setup::new();
    for (_, id, _) in ALL {
        for terms in [None, Some(false)] {
            let mut m = json!({"type": "setup.install", "requestId": "r", "tool": id});
            if let Some(terms) = terms {
                m["termsAccepted"] = json!(terms);
            }
            let r = s.ask(m).await;
            assert_eq!(r["ok"], json!(false), "{r}");
            assert!(r["error"].as_str().unwrap().contains("規約"), "{r}");
        }
    }
    assert!(
        s.runs().is_empty() && s.server.asked().is_empty(),
        "{:?}",
        s.server.asked()
    );
    assert!(!s.home.join(".local").exists());
}

// 4: what needs the administrator is not begun: the command the person runs comes back.
#[tokio::test]
async fn what_needs_the_administrator_comes_back_as_a_command() {
    for (manager, root, git, curl) in [
        (
            "apt-get",
            false,
            "sudo apt-get update && sudo apt-get install -y git",
            "sudo apt-get update && sudo apt-get install -y curl",
        ),
        (
            "apt-get",
            true,
            "apt-get update && apt-get install -y git",
            "apt-get update && apt-get install -y curl",
        ),
        ("dnf", false, "sudo dnf install -y git", "sudo dnf install -y curl"),
    ] {
        let path = tempfile::tempdir().unwrap();
        let only = programs(path.path(), &[manager, "sh", "bash", "tar"]);
        let mut s = Setup::with(|o| (o.path, o.root) = (only, root));
        for (id, command) in [("git", git), ("claude", curl), ("codex", curl), ("qwen", curl)] {
            let r = s.install(id).await;
            assert_eq!(r["ok"], json!(false), "{r}");
            assert!(!r["error"].as_str().unwrap().is_empty(), "{r}");
            assert_eq!(r["setupTools"][0]["manualCommand"], command, "{r}");
            assert!(r["setupTools"][0].get("install").is_none(), "{r}");
            assert_eq!(s.tool(id).await["manualCommand"], command);
        }
        assert!(s.server.asked().is_empty(), "{:?}", s.server.asked());
    }
}

// 4: an installer that asks something (sudo's password, a yes) gets no answer and ends: it has no terminal.
#[tokio::test]
async fn an_installer_that_asks_something_ends_instead_of_waiting() {
    let mut s = Setup::new();
    let asks = "if ( : < /dev/tty ) 2>/dev/null; then read answer < /dev/tty; fi\nif read answer; then exit 0; fi\necho 'sudo: a terminal is required to read the password' >&2\nexit 1\n";
    s.server.answer("/claude.sh", Answer::Body(asks.into()));
    assert_eq!(s.install("claude").await["ok"], json!(true));
    let t = s.settled("claude").await;
    assert_eq!(t["install"]["state"], "failed", "{t}");
    assert!(
        t["install"]["error"]
            .as_str()
            .unwrap()
            .contains("a terminal is required"),
        "{t}"
    );
}

// 5: one installation that fails leaves the other alone, and can be asked for again.
#[tokio::test]
async fn an_installation_that_fails_leaves_the_others_and_can_be_asked_for_again() {
    let mut s = Setup::new();
    s.server.answer(
        "/claude.sh",
        Answer::Body("echo claude >> \"$HOME/runs\"\necho 'no space left' >&2\nexit 3\n".into()),
    );
    // Both asked for before either has begun.
    for id in ["claude", "codex"] {
        s.d.on_hub_message(HubToDaemon::SetupInstall {
            request_id: id.into(),
            tool: id.parse().unwrap(),
            terms_accepted: Some(true),
        });
    }
    // Which one goes first is the one whose look at the machine ended first.
    let (mut failed, mut done) = (Value::Null, Value::Null);
    while failed.is_null() || done.is_null() {
        let v = s
            .next("how both went", |v| {
                v["type"] == "setup.tool"
                    && (v["tool"]["install"].is_null() || v["tool"]["install"]["state"] == "failed")
            })
            .await;
        match v["tool"]["id"].as_str() {
            Some("claude") => failed = v["tool"].clone(),
            _ => done = v["tool"].clone(),
        }
    }
    assert_eq!(
        (&failed["installed"], &failed["install"]["state"]),
        (&json!(false), &json!("failed")),
        "{failed}"
    );
    assert!(
        failed["install"]["error"].as_str().unwrap().contains("no space left"),
        "{failed}"
    );
    assert_eq!(
        (&done["installed"], &done["version"]),
        (&json!(true), &json!("0.180.0")),
        "{done}"
    );
    // A screen that opens now sees both.
    assert_eq!(s.tool("claude").await["install"]["state"], "failed");
    assert!(s.tool("codex").await.get("install").is_none());

    s.server.answer("/claude.sh", installer("claude", CLAUDE));
    assert_eq!(s.install("claude").await["ok"], json!(true));
    let again = s.settled("claude").await;
    assert_eq!(
        (&again["installed"], &again["version"]),
        (&json!(true), &json!("2.1.400")),
        "{again}"
    );
    let mut runs = s.runs();
    runs.sort();
    assert_eq!(runs, ["claude", "claude", "codex"]);
}

// 5: a tool asked for twice is installed once.
#[tokio::test]
async fn a_tool_asked_for_twice_is_installed_once() {
    let mut s = Setup::new();
    for request_id in ["a", "b"] {
        s.d.on_hub_message(HubToDaemon::SetupInstall {
            request_id: request_id.into(),
            tool: SetupToolId::Codex,
            terms_accepted: Some(true),
        });
    }
    let (mut answered, mut over) = (0, false);
    while answered < 2 || !over {
        let v = s.next("the answers", |_| true).await;
        if v["type"] == "command.result" {
            assert_eq!(v["result"]["ok"], json!(true), "{v}");
            answered += 1;
        }
        over |= v["type"] == "setup.tool" && v["tool"]["installed"] == json!(true);
    }
    assert_eq!(s.runs(), ["codex"]);
}

// 6: the name and the email address are in Git's global configuration of the machine (here, of the home folder).
#[tokio::test]
async fn the_name_and_the_email_are_set_in_gits_global_configuration() {
    let mut s = Setup::new();
    let t = s.tool("git").await;
    assert_eq!(t["installed"], json!(true), "the tests need git: {t}");
    assert!(t["version"].is_string() && t["identity"] == json!({}), "{t}");
    let r = s
        .ask(json!({"type": "setup.git", "requestId": "g", "name": " 試験 太郎 ", "email": "git-set@example.invalid"}))
        .await;
    assert_eq!(r["ok"], json!(true), "{r}");
    let identity = json!({"name": "試験 太郎", "email": "git-set@example.invalid"});
    assert_eq!(r["setupTools"][0]["identity"], identity, "{r}");
    assert_eq!(s.tool("git").await["identity"], identity);
    let read = |key: &str| {
        let out = std::process::Command::new("git")
            .args(["config", "--file"])
            .arg(s.home.join(".gitconfig"))
            .args(["--get-all", key])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(read("user.name"), "試験 太郎\n");
    assert_eq!(read("user.email"), "git-set@example.invalid\n");

    for (name, email) in [
        ("", "a@example.invalid"),
        ("a\nb", "a@example.invalid"),
        ("a", "no-at"),
        ("a", "a b@example.invalid"),
        ("a", ""),
    ] {
        let r = s
            .ask(json!({"type": "setup.git", "requestId": "g", "name": name, "email": email}))
            .await;
        assert_eq!(r["ok"], json!(false), "{name:?} {email:?}: {r}");
    }
    assert_eq!(s.tool("git").await["identity"], identity);
}

// 7: the login of the GitHub CLI gives the code and the page, and is told once it is over.
#[tokio::test]
async fn the_login_of_the_github_cli_gives_its_code_and_is_told_once_over() {
    let mut s = Setup::new();
    let none = s.ask(json!({"type": "setup.github.login", "requestId": "l"})).await;
    assert_eq!(none["ok"], json!(false), "{none}");

    s.put("gh", GH);
    std::fs::write(s.home.join("code"), "WDJB-2345").unwrap();
    let r = s.ask(json!({"type": "setup.github.login", "requestId": "l"})).await;
    let login = &r["login"];
    assert_eq!(
        (&r["ok"], &login["userCode"], &login["url"], &login["needsCode"]),
        (
            &json!(true),
            &json!("WDJB-2345"),
            &json!("https://github.com/login/device"),
            &json!(false)
        ),
        "{r}"
    );
    // A screen that opens now sees the login too.
    let t = s.tool("gh").await;
    assert_eq!(
        (&t["login"], &t["githubLogin"]),
        (&json!("loginRequired"), login),
        "{t}"
    );

    std::fs::write(s.home.join("approved"), "").unwrap();
    let told = s
        .next("the login", |v| {
            v["type"] == "setup.tool" && v["tool"]["id"] == "gh" && v["tool"].get("githubLogin").is_none()
        })
        .await;
    assert_eq!(told["tool"]["login"], "available", "{told}");
}

// 7: a login that fails says why, without its code; one given up is gone; another one gives the one under way up.
#[tokio::test]
async fn a_login_of_the_github_cli_that_fails_or_is_given_up_is_told() {
    let mut s = Setup::new();
    s.put("gh", GH);
    std::fs::write(s.home.join("code"), "WDJB-3456").unwrap();
    let first = s.ask(json!({"type": "setup.github.login", "requestId": "a"})).await;
    let second = s.ask(json!({"type": "setup.github.login", "requestId": "b"})).await;
    assert_eq!((&first["ok"], &second["ok"]), (&json!(true), &json!(true)));
    let id = second["login"]["loginId"].clone();
    assert_ne!(first["login"]["loginId"], id);
    assert_eq!(s.tool("gh").await["githubLogin"]["loginId"], id);

    std::fs::write(s.home.join("refused"), "access_denied").unwrap();
    let told = s
        .next("the failure", |v| v["tool"]["githubLogin"]["error"].is_string())
        .await;
    let login = &told["tool"]["githubLogin"];
    let error = login["error"].as_str().unwrap();
    assert_eq!(login["loginId"], id, "{told}");
    assert!(error.contains("access_denied") && !error.contains("WDJB"), "{error}");
    assert_eq!(told["tool"]["login"], "loginRequired");

    let cancel = json!({"type": "setup.github.login.cancel", "requestId": "c", "loginId": id});
    assert_eq!(s.ask(cancel.clone()).await["ok"], json!(true));
    assert!(s.tool("gh").await.get("githubLogin").is_none());
    assert_eq!(s.ask(cancel).await["ok"], json!(false));
}

// 8: neither gasho-daemon's log nor its files have the login's code, a token, or Git's email address, whether it went
// well or not.
#[tokio::test]
async fn neither_the_log_nor_the_files_keep_a_code_a_token_or_the_email() {
    const TOKEN: &str = "gho_Zk3v9TqLw8RsXy2Bn5Mc7Pd1Gh4Jf6";
    let mut s = Setup::new();
    s.server.answer(
        "/claude.sh",
        Answer::Body(format!("echo 'token {TOKEN} setup-log@example.invalid' >&2\nexit 1\n").into_bytes()),
    );
    s.install("claude").await;
    assert_eq!(s.settled("claude").await["install"]["state"], "failed");
    for id in ["codex", "gh"] {
        assert_eq!(s.install(id).await["ok"], json!(true));
        assert_eq!(s.settled(id).await["installed"], json!(true));
    }
    for (name, email, ok) in [
        ("a", "setup-log@example.invalid", true),
        ("a\nb", "setup-log@example.invalid", false),
    ] {
        let r = s
            .ask(json!({"type": "setup.git", "requestId": "g", "name": name, "email": email}))
            .await;
        assert_eq!(r["ok"], json!(ok), "{r}");
    }
    // Git that cannot write its configuration says the whole command.
    std::fs::remove_file(s.home.join(".gitconfig")).unwrap();
    std::fs::create_dir(s.home.join(".gitconfig")).unwrap();
    let r = s
        .ask(json!({"type": "setup.git", "requestId": "g", "name": "a", "email": "setup-log@example.invalid"}))
        .await;
    assert_eq!(r["ok"], json!(false), "{r}");
    assert!(!r["error"].as_str().unwrap().contains("setup-log@"), "{r}");

    std::fs::write(s.home.join("code"), "LQZT-4567").unwrap();
    std::fs::write(s.home.join("refused"), TOKEN).unwrap();
    s.d.on_hub_message(HubToDaemon::SetupGithubLogin { request_id: "l".into() });
    let told = s
        .next("the failure", |v| v["tool"]["githubLogin"]["error"].is_string())
        .await;
    assert!(
        !told["tool"]["githubLogin"]["error"].as_str().unwrap().contains(TOKEN),
        "{told}"
    );
    std::fs::remove_file(s.home.join("refused")).unwrap();
    std::fs::write(s.home.join("approved"), "").unwrap();
    assert_eq!(
        s.ask(json!({"type": "setup.github.login", "requestId": "l"})).await["ok"],
        json!(true)
    );
    s.next("the login", |v| v["tool"]["login"] == "available").await;

    assert!(LOGGED.lock().unwrap().iter().any(|l| l.contains("GitHub CLI")));
    for secret in ["LQZT-4567", TOKEN, "setup-log@example.invalid"] {
        assert_eq!(kept(&s.state, secret), None, "{secret}");
    }
}

// The logins of the agents are those of their accounts, as before.
#[tokio::test]
async fn an_agent_that_gasho_logs_in_is_one_whose_accounts_it_manages() {
    let mut s = Setup::new();
    for (id, kind) in [
        ("claude", AgentKind::Claude),
        ("codex", AgentKind::Codex),
        ("antigravity", AgentKind::Antigravity),
        ("qwen", AgentKind::Qwen),
    ] {
        let can = crate::accounts::Agent::of(kind).is_some();
        assert_eq!(s.tool(id).await["canLogin"] == json!(true), can, "{id}");
    }
}
