// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The conditions of 4rtofl/Gasho.Daemon#648, in their order. As in tests.rs, what is installed comes from a server on
// 127.0.0.1 and goes into a home folder that is thrown away. The makers' own installers are run by
// scripts/check-windows-tools.ts, as a user without the rights of an administrator.
//
// Each test changes the environment of its process, as gasho-daemon's own start does: they go one at a time.
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use crate::daemon::Daemon;
use crate::daemon::trial::tests::make_with;
use crate::release::fake::{Answer, Server, sha256};
use crate::tools::{Sources, own_bin_on_path};

static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The agents: the tool, its program, the folder its maker's installer puts it in, and its version.
const AGENTS: [(&str, &str, &str, &str); 4] = [
    ("claude", "claude", r"$env:USERPROFILE\.local\bin", "2.1.400"),
    (
        "codex",
        "codex",
        r"$env:LOCALAPPDATA\Programs\OpenAI\Codex\bin",
        "0.180.0",
    ),
    ("antigravity", "agy", r"$env:LOCALAPPDATA\agy\bin", "1.6.0"),
    ("qwen", "qwen", r"$env:LOCALAPPDATA\qwen-code\bin", "0.36.0"),
];

/// A program that is Git for Windows' self-extracting archive, the git in it and the GitHub CLI, by its name.
const PROGRAM: &str = r#"
using System; using System.IO;
static class P {
  static int Main(string[] a) {
    string me = System.Reflection.Assembly.GetExecutingAssembly().Location;
    string first = a.Length > 0 ? a[0] : "";
    switch (Path.GetFileNameWithoutExtension(me).ToLowerInvariant()) {
      case "portablegit":
        string to = Array.Find(a, s => s.StartsWith("-o"));
        if (Array.IndexOf(a, "-y") < 0 || to == null) return 7;
        foreach (string f in new[] { "cmd\\git.exe", "bin\\bash.exe" }) {
          string file = Path.Combine(to.Substring(2), f);
          Directory.CreateDirectory(Path.GetDirectoryName(file));
          File.Copy(me, file);
        }
        return 0;
      case "git":
        if (first != "--version") return 1;
        Console.WriteLine("git version 2.56.1.windows.2");
        return 0;
      case "gh":
        if (first == "auth") Console.WriteLine("{\"hosts\":{}}");
        else Console.WriteLine("gh version 2.108.0 (2026-12-20)");
        return 0;
    }
    return 1;
  }
}"#;

/// Windows PowerShell, which every Windows has.
fn powershell(line: &str, file: &Path) -> String {
    let root = std::env::var("SystemRoot").unwrap();
    let out = Command::new(format!(r"{root}\System32\WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", line])
        .env_remove("PSModulePath")
        .env("FILE", file)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// An installer that puts `program` into `folder`, and notes its run and the execution policy it ran with.
fn installer(program: &str, folder: &str, version: &str) -> Answer {
    let said = match program {
        "claude" => format!("{version} ^(Claude Code^)"),
        "codex" => format!("codex-cli {version}"),
        _ => version.to_string(),
    };
    Answer::Body(
        format!(
            r#"param([string]$Target)
$ErrorActionPreference = 'Stop'
# 日本語の注記 — “これ” で読み違えないこと
Add-Content "$env:USERPROFILE\runs" "{program} $(Get-ExecutionPolicy -Scope Process)"
New-Item -ItemType Directory -Force "{folder}" | Out-Null
Set-Content "{folder}\{program}.cmd" '@if "%~1"=="--version" (echo {said}) else (exit /b 1)'
Write-Output 'installed'
"#
        )
        .into_bytes(),
    )
}

struct Setup {
    _one: tokio::sync::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    home: PathBuf,
    state: PathBuf,
    d: Arc<Daemon>,
    sent: UnboundedReceiver<String>,
    server: Server,
}

impl Setup {
    /// A gasho-daemon that has started on a machine without the tools.
    async fn new() -> Setup {
        let one = ONE.lock().await;
        let dir = tempfile::tempdir().unwrap();
        // A name with a space and letters of another language, as users have.
        let (home, state) = (dir.path().join("利用 者"), dir.path().join(r"利用 者\.config\gasho"));
        std::fs::create_dir_all(&state).unwrap();
        let root = std::env::var("SystemRoot").unwrap();
        // SAFETY: on Windows, the environment may be changed while other threads read it.
        unsafe {
            std::env::set_var("USERPROFILE", &home);
            std::env::set_var("LOCALAPPDATA", home.join(r"AppData\Local"));
            std::env::set_var("PATH", format!(r"{root}\System32;{root}"));
        }
        // As main does, before anything is installed.
        own_bin_on_path(&state);
        let (d, sent) = make_with(&state, |cfg| {
            cfg.agy_bin = "agy".into();
            cfg.qwen_bin = "qwen".into();
        });

        let server = Server::start();
        for (tool, program, folder, version) in AGENTS {
            server.answer(&format!("/{tool}.ps1"), installer(program, folder, version));
        }
        let made = dir.path().join("made");
        std::fs::create_dir_all(made.join("bin")).unwrap();
        std::fs::write(made.join("p.cs"), PROGRAM).unwrap();
        powershell(
            "Set-Location -LiteralPath $env:FILE; \
             Add-Type -TypeDefinition (Get-Content -Raw p.cs) -OutputAssembly bin\\gh.exe -OutputType ConsoleApplication",
            &made,
        );
        let program = std::fs::read(made.join(r"bin\gh.exe")).unwrap();
        let zipped = Command::new(format!(r"{root}\System32\tar.exe"))
            .args(["-a", "-cf", "gh.zip", "bin/gh.exe"])
            .current_dir(&made)
            .status()
            .unwrap();
        assert!(zipped.success());
        let zip = std::fs::read(made.join("gh.zip")).unwrap();
        server.answer("/gh/latest", Answer::Redirect("/gh/tag/v2.108.0".into()));
        server.answer(
            "/gh/download/v2.108.0/gh_2.108.0_checksums.txt",
            Answer::Body(format!("{}  gh_2.108.0_windows_amd64.zip\n", sha256(&zip)).into_bytes()),
        );
        server.answer(
            "/gh/download/v2.108.0/gh_2.108.0_windows_amd64.zip",
            Answer::Redirect("/gh/asset".into()),
        );
        server.answer("/gh/asset", Answer::Body(zip));
        let asset = |name: &str, digest: String| json!({"name": name, "digest": digest, "browser_download_url": format!("{}/git/asset", server.base)});
        let release = json!({"tag_name": "v2.56.1.windows.2", "assets": [
            asset("Git-2.56.1.2-64-bit.exe", format!("sha256:{}", "1".repeat(64))),
            asset("PortableGit-2.56.1.2-arm64.7z.exe", format!("sha256:{}", "2".repeat(64))),
            asset("PortableGit-2.56.1.2-64-bit.7z.exe", format!("sha256:{}", sha256(&program))),
        ]});
        server.answer("/git/latest", Answer::Body(release.to_string().into_bytes()));
        server.answer("/git/asset", Answer::Body(program));

        let url = |path: &str| format!("{}{path}", server.base);
        let sources = Sources {
            claude: url("/claude.ps1"),
            codex: url("/codex.ps1"),
            antigravity: url("/antigravity.ps1"),
            qwen: url("/qwen.ps1"),
            gh: url("/gh"),
            git: url("/git"),
            ..Sources::official()
        };
        assert!(d.tools.sources.set(sources).is_ok());
        Setup {
            _one: one,
            _dir: dir,
            home,
            state,
            d,
            sent,
            server,
        }
    }

    async fn next(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let until = async {
            loop {
                let v: Value = serde_json::from_str(&self.sent.recv().await.unwrap()).unwrap();
                if wanted(&v) {
                    return v;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(90), until)
            .await
            .unwrap_or_else(|_| panic!("no {what}"))
    }

    async fn ask(&mut self, m: Value) -> Value {
        let id = m["requestId"].clone();
        self.d.on_hub_message(serde_json::from_value(m).unwrap());
        let r = self
            .next("answer", |v| v["type"] == "command.result" && v["requestId"] == id)
            .await;
        r["result"].clone()
    }

    /// Installs `tool`, and gives what is told of it once that is over.
    async fn install(&mut self, tool: &str) -> Value {
        let begun = self
            .ask(json!({"type": "setup.install", "requestId": tool, "tool": tool, "termsAccepted": true}))
            .await;
        assert_eq!(begun["ok"], json!(true), "{begun}");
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
        r["setupTools"].as_array().unwrap().clone()
    }

    fn runs(&self) -> String {
        std::fs::read_to_string(self.home.join("runs")).unwrap_or_default()
    }

    /// What is left in the folder the tools are fetched into.
    fn left(&self) -> Vec<String> {
        let Ok(all) = std::fs::read_dir(self.state.join("tools")) else {
            return Vec::new();
        };
        all.flatten().map(|e| e.file_name().into_string().unwrap()).collect()
    }
}

// 1, 3, 4: the agents are installed by their makers' scripts, with an execution policy of that process alone, and are
// found by the gasho-daemon that was running before, and by the sessions it starts.
#[tokio::test]
async fn the_agents_are_installed_and_found_without_a_restart() {
    let mut s = Setup::new().await;
    for t in s.tools().await {
        assert_eq!(t["installed"], json!(false), "{t}");
        assert!(t.get("manualCommand").is_none(), "{t}");
    }
    let policy = || powershell("Get-ExecutionPolicy -Scope CurrentUser", Path::new(""));
    let before = policy();
    for (tool, _, _, version) in AGENTS {
        let t = s.install(tool).await;
        assert_eq!((&t["installed"], &t["version"]), (&json!(true), &json!(version)), "{t}");
    }
    assert_eq!(
        s.runs().lines().collect::<Vec<_>>(),
        ["claude Bypass", "codex Bypass", "agy Bypass", "qwen Bypass"]
    );
    assert_eq!(policy(), before);
    assert!(s.left().is_empty(), "{:?}", s.left());
    let env = crate::managed::own_clean_env();
    for (_, program, ..) in AGENTS {
        let found = gasho_os::process::find_program(program, Some(env["PATH"].as_ref()));
        assert!(found.is_some_and(|f| f.starts_with(&s.home)), "{program}");
    }
}

// 1: why an installer failed is told, in the letters it said it in.
#[tokio::test]
async fn why_an_installer_failed_is_told() {
    let mut s = Setup::new().await;
    for (script, said) in [
        ("throw '署名が合いません。'", "署名が合いません。"),
        (
            "$ErrorActionPreference = 'Stop'; Write-Error 'no network'; exit 1",
            "no network",
        ),
        ("Write-Output 'この版は使えません。'; exit 3", "終了コード 3"),
        ("<html>not { a script</html>", "終了コード 1"),
    ] {
        s.server.answer("/claude.ps1", Answer::Body(script.into()));
        let t = s.install("claude").await;
        assert_eq!(t["installed"], json!(false), "{t}");
        assert!(t["install"]["error"].as_str().unwrap().contains(said), "{t}");
    }
}

// 2, 4: Git and the GitHub CLI are installed without an administrator, and found as the agents are. Claude Code finds
// the bash of that Git.
#[tokio::test]
async fn git_and_the_github_cli_are_installed_and_found_without_a_restart() {
    let mut s = Setup::new().await;
    let git = s.install("git").await;
    assert_eq!(
        (&git["installed"], &git["version"]),
        (&json!(true), &json!("2.56.1.windows.2")),
        "{git}"
    );
    let gh = s.install("gh").await;
    assert_eq!(
        (&gh["installed"], &gh["version"]),
        (&json!(true), &json!("2.108.0")),
        "{gh}"
    );
    assert!(s.home.join(r".local\bin\gh.exe").is_file());
    assert_eq!(s.left(), ["git"]);
    let bash = gasho_os::process::git_bash().unwrap();
    assert!(bash.starts_with(s.state.join(r"tools\git")), "{}", bash.display());
}

// 2: what is not what its release lists is not run.
#[tokio::test]
async fn git_and_a_github_cli_whose_sha256_differs_are_not_installed() {
    let mut s = Setup::new().await;
    s.server.answer("/git/asset", Answer::Body(b"something else".to_vec()));
    s.server.answer("/gh/asset", Answer::Body(b"something else".to_vec()));
    for tool in ["git", "gh"] {
        let t = s.install(tool).await;
        assert_eq!(t["installed"], json!(false), "{t}");
        assert!(t["install"]["error"].as_str().unwrap().contains("SHA-256"), "{t}");
    }
    assert!(s.left().is_empty(), "{:?}", s.left());
    assert!(!s.home.join(r".local\bin\gh.exe").exists());
    // A release without a SHA-256 is not taken either.
    let release = json!({"assets": [{"name": "PortableGit-3.0.0-64-bit.7z.exe", "browser_download_url": "x"}]});
    s.server
        .answer("/git/latest", Answer::Body(release.to_string().into_bytes()));
    let t = s.install("git").await;
    assert!(t["install"]["error"].as_str().unwrap().contains("SHA-256"), "{t}");
}
