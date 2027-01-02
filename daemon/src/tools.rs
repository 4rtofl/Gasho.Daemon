// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How the agents, Git and the GitHub CLI are installed on this machine, and what is read of them
// (4rtofl/Gasho.Epic#2163); daemon/tools.rs answers the Gasho server with it.
//
// Each is installed the way its maker documents, for the user gasho-daemon runs as, into ~/.local/bin (on Windows, where
// its maker puts it: tools/windows.rs):
//   Claude Code     https://code.claude.com/docs/en/setup
//   Codex           https://github.com/openai/codex
//   Antigravity CLI https://antigravity.google/docs/getting-started?tab=cli
//   Qwen Code       https://github.com/QwenLM/qwen-code
//   GitHub CLI      https://github.com/cli/cli#installation (the release's own archive, which needs no administrator)
//   Git             https://git-scm.com/install/linux, https://git-scm.com/install/mac
// Git comes from the system's packages, and the installers need a downloader and tar: what only an administrator can
// install is never tried, and the command to run is given instead. On Windows nothing needs one.
//
// The installers run without a terminal (a session of their own, nothing on stdin), so that one that asks something,
// as sudo does for a password, ends instead of waiting for an answer.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use gasho_protocol::{AgentStatus, GitIdentity, SetupToolId};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::util::{Run, RunError, aside, run};

#[cfg(windows)]
mod windows;

/// How long an installer may take: they download some hundreds of MB.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// How long a download of gasho-daemon's own may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const SCRIPT_LIMIT: u64 = 4 * 1024 * 1024;
const ARCHIVE_LIMIT: u64 = 256 * 1024 * 1024;
/// How much of what an installer said last is told when it fails.
const SAID_LINES: usize = 6;
const SAID_CHARS: usize = 600;

/// The folder of gasho-daemon's state folder that `own_bin_on_path` puts on PATH.
const FOLDER: &str = "tools";

/// Where the tools come from and go to.
#[derive(Clone, Debug)]
pub struct Sources {
    pub home: PathBuf,
    /// Where the programs the installers need, and Git, are looked for.
    pub path: String,
    /// std::env::consts::OS.
    pub os: &'static str,
    /// gasho-daemon runs as root: an administrator's command needs no sudo.
    pub root: bool,
    /// The installers' URLs.
    pub claude: String,
    pub codex: String,
    pub antigravity: String,
    pub qwen: String,
    /// The GitHub CLI's releases.
    pub gh: String,
    /// The releases of Git for Windows, as GitHub's API tells them. Read on Windows alone.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub git: String,
}

impl Sources {
    pub fn official() -> Sources {
        let script = |unix: &str, windows: &str| if cfg!(windows) { windows } else { unix }.to_string();
        Sources {
            home: crate::util::home_dir(),
            path: std::env::var("PATH").unwrap_or_default(),
            os: std::env::consts::OS,
            root: gasho_os::machine::is_root(),
            claude: script("https://claude.ai/install.sh", "https://claude.ai/install.ps1"),
            codex: script(
                "https://chatgpt.com/codex/install.sh",
                "https://chatgpt.com/codex/install.ps1",
            ),
            antigravity: script(
                "https://antigravity.google/cli/install.sh",
                "https://antigravity.google/cli/install.ps1",
            ),
            qwen: script(
                "https://qwen-code-assets.oss-cn-hangzhou.aliyuncs.com/installation/install-qwen-standalone.sh",
                "https://qwen-code-assets.oss-cn-hangzhou.aliyuncs.com/installation/install-qwen-standalone.ps1",
            ),
            gh: "https://github.com/cli/cli/releases".into(),
            git: "https://api.github.com/repos/git-for-windows/git/releases".into(),
        }
    }

    /// The program `name` on `path`.
    pub fn which(&self, name: &str) -> Option<PathBuf> {
        std::env::split_paths(&self.path)
            .filter(|d| !d.as_os_str().is_empty())
            .find_map(|d| gasho_os::process::find_program(&d.join(name).to_string_lossy(), None))
    }

    /// Where the installers put their programs.
    pub fn bin(&self) -> PathBuf {
        crate::installer::bin_dir(&self.home)
    }

    /// The environment of the installers, Git and the GitHub CLI: what the sessions have, and how to reach the network.
    /// Not the rest of gasho-daemon's: a GH_TOKEN there would have the GitHub CLI refuse to log in.
    fn env(&self) -> Vec<(String, String)> {
        let mut env = crate::managed::own_clean_env();
        for k in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
            "no_proxy",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
        ] {
            if let Ok(v) = std::env::var(k) {
                env.insert(k.into(), v);
            }
        }
        let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        env.insert(home.into(), self.home.to_string_lossy().into_owned());
        env.insert("PATH".into(), self.path.clone());
        env.insert("TERM".into(), "dumb".into());
        env.insert("NO_COLOR".into(), "1".into());
        env.into_iter().collect()
    }
}

/// How a tool is called for the person, and in the log.
pub fn name_of(tool: SetupToolId) -> &'static str {
    match tool {
        SetupToolId::Claude => "Claude Code",
        SetupToolId::Codex => "Codex",
        SetupToolId::Antigravity => "Antigravity CLI",
        SetupToolId::Qwen => "Qwen Code",
        SetupToolId::Git => "Git",
        SetupToolId::Gh => "GitHub CLI",
        SetupToolId::Unrecognized => "?",
    }
}

// ---- what an administrator installs ----

/// The command that installs `package` from the system's packages, which the person runs. None when this machine has no
/// package manager that is known here.
fn admin_command(o: &Sources, package: &str) -> Option<String> {
    let sudo = if o.root { "" } else { "sudo " };
    [
        ("apt-get", "apt-get install -y"),
        ("dnf", "dnf install -y"),
        ("yum", "yum install -y"),
        ("zypper", "zypper install -y"),
        ("pacman", "pacman -S --needed"),
        ("apk", "apk add"),
    ]
    .into_iter()
    .find(|(program, _)| o.which(program).is_some())
    .map(|(program, install)| {
        // A machine just made has no list of Debian's packages yet.
        let update = match program {
            "apt-get" => format!("{sudo}apt-get update && "),
            _ => String::new(),
        };
        format!("{update}{sudo}{install} {package}")
    })
}

/// What keeps gasho-daemon from installing `tool` alone.
#[derive(Debug, PartialEq)]
pub struct Needs {
    /// For the person.
    pub why: String,
    /// What the person runs on this machine as its administrator.
    pub command: Option<String>,
}

/// What `tool`, which is not installed, needs from an administrator first; None when gasho-daemon can install it.
pub fn needs(o: &Sources, tool: SetupToolId) -> Option<Needs> {
    if o.os == "windows" {
        return None;
    }
    let missing = |what: &str, package: &str| {
        let command = admin_command(o, package);
        let how = match command {
            Some(_) => "working server で、次のコマンドを実行してから、もう一度試してください。",
            None => "working server に管理者の権限で入れてから、もう一度試してください。",
        };
        Needs {
            why: format!("{what}{how}"),
            command,
        }
    };
    match tool {
        SetupToolId::Git if o.os == "macos" => Some(Needs {
            why: "Git は、Apple の Command Line Tools で入ります。working server で、次のコマンドを実行してください。"
                .into(),
            command: Some("xcode-select --install".into()),
        }),
        SetupToolId::Git => Some(missing("Git を入れるには、管理者の権限が要ります。", "git")),
        // gasho-daemon fetches and unpacks it by itself.
        SetupToolId::Gh => None,
        _ => {
            let without = |p: &str| {
                missing(
                    &format!(
                        "{} の導入に要る {p} が、この working server にありません。",
                        name_of(tool)
                    ),
                    p,
                )
            };
            if o.which("curl").is_none() && o.which("wget").is_none() {
                return Some(without("curl"));
            }
            [shell_of(tool), "tar"]
                .into_iter()
                .find(|p| o.which(p).is_none())
                .map(without)
        }
    }
}

// ---- installing ----

/// The shell that the maker of `tool` has its installer run with.
fn shell_of(tool: SetupToolId) -> &'static str {
    if tool == SetupToolId::Codex { "sh" } else { "bash" }
}

/// The folder on PATH that gasho-daemon fills by itself (see own_bin_on_path).
pub fn own_bin(state_dir: &Path) -> PathBuf {
    state_dir.join(FOLDER).join("bin")
}

/// The folders gasho-daemon looks for the tools in after those of PATH.
fn folders(state_dir: &Path) -> Vec<PathBuf> {
    #[cfg(windows)]
    return windows::folders(state_dir);
    #[cfg(not(windows))]
    vec![own_bin(state_dir)]
}

/// Puts `folders` at the end of this process's PATH, which the sessions get too. gasho-daemon finds the tools on the
/// PATH it was started with, which may lack where the installers put them. The folders are not there until a tool has
/// been installed, so this changes nothing of what is found before; a tool found elsewhere on PATH is still taken from
/// there. Called before any other thread runs.
pub fn own_bin_on_path(state_dir: &Path) {
    let path = std::env::var("PATH").unwrap_or_default();
    let more: Vec<PathBuf> = folders(state_dir)
        .into_iter()
        .filter(|f| f.is_absolute() && !crate::installer::on_path(f, &path))
        .collect();
    if more.is_empty() {
        return;
    }
    let all = std::env::split_paths(&path).filter(|d| !path.is_empty() || !d.as_os_str().is_empty());
    // One with the sign between the folders in it cannot be there.
    let Ok(path) = std::env::join_paths(all.chain(more)) else {
        return;
    };
    // SAFETY: called at the start of main, before any other thread runs.
    unsafe { std::env::set_var("PATH", path) };
}

/// When gasho-daemon does not find `program` (a name on PATH) but it is where the installers put it: links it in
/// `own_bin`. Gives whether it is found now. On Windows, where the installers put them is on PATH itself (`folders`): a
/// link would be a copy that no update reaches where links are not allowed.
pub fn link(o: &Sources, state_dir: &Path, program: &str) -> Result<bool, String> {
    if crate::machine::found(program) {
        return Ok(true);
    }
    if cfg!(windows) {
        return Ok(false);
    }
    let there = o.bin().join(gasho_os::fs::program_file(program));
    if program.contains(std::path::is_separator) || !there.is_file() || !crate::install::executable(&there) {
        return Ok(false);
    }
    let dir = own_bin(state_dir);
    let to = dir.join(gasho_os::fs::program_file(program));
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    match std::fs::remove_file(&to) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", to.display())),
        _ => {}
    }
    gasho_os::fs::link_file(&there, &to).map_err(|e| format!("{}: {e}", to.display()))?;
    Ok(crate::machine::found(program))
}

/// A folder for one installation, taken away once it is over.
struct Scratch(PathBuf);

impl Scratch {
    fn new(state_dir: &Path) -> Result<Scratch, String> {
        let dir = state_dir.join(FOLDER).join(crate::managed::random_uuid());
        gasho_os::fs::create_private_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(Scratch(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn agent(url: &str, redirects: u32) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(FETCH_TIMEOUT))
        // What is fetched is run: no redirect leads away from HTTPS. (The tests' server has none.)
        .https_only(url.starts_with("https://"))
        .max_redirects(redirects)
        .max_redirects_will_error(redirects > 0)
        .user_agent(format!("gasho-daemon/{}", crate::daemon::DAEMON_VERSION))
        .build()
        .new_agent()
}

/// What GET `url` gives, following redirects.
fn fetch(url: &str, limit: u64) -> Result<Vec<u8>, String> {
    let failed = |e: &dyn std::fmt::Display| format!("{url} を取れませんでした：{e}");
    let mut res = agent(url, 10).get(url).call().map_err(|e| failed(&e))?;
    if res.status().as_u16() != 200 {
        return Err(failed(&format!("HTTP {}", res.status().as_u16())));
    }
    res.body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| failed(&e))
}

async fn fetched(url: String, limit: u64) -> Result<Vec<u8>, String> {
    tokio::task::spawn_blocking(move || fetch(&url, limit))
        .await
        .map_err(|e| e.to_string())?
}

const NOT_FROM_HERE: &str = "Gasho からは入れられません。";

/// Installs `tool` the way its maker documents. `began` is called once it is fetched and is being installed.
pub async fn install(
    o: &Sources,
    state_dir: &Path,
    tool: SetupToolId,
    began: impl Fn() + Send + Sync,
) -> Result<(), String> {
    let url = match tool {
        SetupToolId::Claude => &o.claude,
        SetupToolId::Codex => &o.codex,
        SetupToolId::Antigravity => &o.antigravity,
        SetupToolId::Qwen => &o.qwen,
        SetupToolId::Gh => return install_gh(o, state_dir, began).await,
        #[cfg(windows)]
        SetupToolId::Git => return windows::install_git(o, state_dir, began).await,
        #[cfg(not(windows))]
        SetupToolId::Git => return Err(NOT_FROM_HERE.into()),
        SetupToolId::Unrecognized => return Err(NOT_FROM_HERE.into()),
    };
    let scratch = Scratch::new(state_dir)?;
    let script = fetched(url.clone(), SCRIPT_LIMIT).await?;
    let file = scratch.0.join(if cfg!(windows) { "install.ps1" } else { "install.sh" });
    std::fs::write(&file, script).map_err(|e| format!("{}: {e}", file.display()))?;
    began();
    run_installer(o, installer(o, tool, &file)?, &scratch.0.join("said")).await
}

/// What runs the installer of `tool`.
#[cfg(not(windows))]
fn installer(o: &Sources, tool: SetupToolId, script: &Path) -> Result<tokio::process::Command, String> {
    let shell = o
        .which(shell_of(tool))
        .ok_or_else(|| format!("{} がありません。", shell_of(tool)))?;
    let mut c = tokio::process::Command::new(shell);
    c.arg(script).env_clear().envs(o.env());
    Ok(c)
}

#[cfg(windows)]
fn installer(o: &Sources, _tool: SetupToolId, script: &Path) -> Result<tokio::process::Command, String> {
    Ok(windows::installer(o, script))
}

/// Runs an installer without a terminal. What it says goes to the file `said`, not through a pipe, which a program it
/// leaves running would keep open.
async fn run_installer(o: &Sources, mut c: tokio::process::Command, said: &Path) -> Result<(), String> {
    let out = std::fs::File::create(said).map_err(|e| format!("{}: {e}", said.display()))?;
    let err = out.try_clone().map_err(|e| format!("{}: {e}", said.display()))?;
    c.current_dir(&o.home)
        // Codex's installer asks nothing with it (it would on a terminal).
        .env("CODEX_NON_INTERACTIVE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    // In a session of its own: without a terminal, /dev/tty included, and ended as a whole by kill_group.
    let mut child = gasho_os::process::spawn_session(&mut c).map_err(|e| format!("導入を始められませんでした：{e}"))?;
    let group = child.id();
    let status = match tokio::time::timeout(INSTALL_TIMEOUT, child.wait()).await {
        Ok(status) => status.map_err(|e| e.to_string())?,
        Err(_) => {
            kill_group(group);
            let _ = child.wait().await;
            return Err(format!(
                "{} 分たっても終わらなかったので、やめました。",
                INSTALL_TIMEOUT.as_secs() / 60
            ));
        }
    };
    if status.success() {
        return Ok(());
    }
    let text = std::fs::read(said).unwrap_or_default();
    let how = match status.code() {
        Some(code) => format!("導入が失敗しました（終了コード {code}）。"),
        None => "導入が途中で止められました。".into(),
    };
    Err(match last_said(&String::from_utf8_lossy(&text)) {
        said if said.is_empty() => how,
        said => format!("{how}\n{said}"),
    })
}

/// The last lines of what a program said, without its colors.
fn last_said(text: &str) -> String {
    let plain = regex::Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|[\x00-\x08\x0b-\x1f\x7f]")
        .map(|r| r.replace_all(text, "").into_owned())
        .unwrap_or_default();
    let lines: Vec<&str> = plain.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
    let last = lines[lines.len().saturating_sub(SAID_LINES)..].join("\n");
    let skip = last.chars().count().saturating_sub(SAID_CHARS);
    last.chars().skip(skip).collect()
}

fn kill_group(pid: Option<u32>) {
    if let Some(pid) = pid {
        gasho_os::process::signal_group(pid as i32, gasho_os::process::SIGKILL);
    }
}

// ---- the GitHub CLI ----

/// This machine's processor as the GitHub CLI's releases call it.
pub fn gh_arch() -> Option<&'static str> {
    match std::env::consts::ARCH {
        "x86_64" => Some("amd64"),
        "aarch64" => Some("arm64"),
        "x86" => Some("386"),
        "arm" => Some("armv6"),
        _ => None,
    }
}

/// The latest release's version: where GitHub sends <releases>/latest on to (<releases>/tag/v2.108.0).
fn gh_latest(releases: &str) -> Result<String, String> {
    let url = format!("{releases}/latest");
    let res = agent(&url, 0)
        .get(&url)
        .call()
        .map_err(|e| format!("{url} を読めませんでした：{e}"))?;
    res.headers()
        .get("location")
        .and_then(|l| l.to_str().ok())
        .and_then(|l| l.rsplit_once("/tag/v"))
        .map(|(_, version)| version.to_string())
        .filter(|v| v.split('.').count() == 3 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)))
        .ok_or_else(|| {
            format!(
                "GitHub CLI の最新の版が分かりませんでした（{url} が HTTP {}）。",
                res.status().as_u16()
            )
        })
}

/// Fetches the latest release's archive, checked against the SHA-256 the release lists for it. Gives its name too.
fn fetch_gh(releases: &str, os: &str) -> Result<(String, Vec<u8>), String> {
    let arch = gh_arch().ok_or("この working server の CPU で動く GitHub CLI がありません。")?;
    let version = gh_latest(releases)?;
    let (os, kind) = match os {
        "macos" => ("macOS", "zip"),
        "windows" => ("windows", "zip"),
        _ => ("linux", "tar.gz"),
    };
    let name = format!("gh_{version}_{os}_{arch}");
    let base = format!("{releases}/download/v{version}");
    let sums = fetch(&format!("{base}/gh_{version}_checksums.txt"), SCRIPT_LIMIT)?;
    let sums = String::from_utf8_lossy(&sums).into_owned();
    let file = format!("{name}.{kind}");
    let listed = sums
        .lines()
        .filter_map(|l| l.split_once(char::is_whitespace))
        .find(|(_, f)| f.trim() == file)
        .map(|(sum, _)| sum.to_ascii_lowercase())
        .ok_or_else(|| format!("GitHub CLI {version} に {file} がありません。"))?;
    Ok((name, fetch_checked(&format!("{base}/{file}"), &file, &listed)?))
}

/// What GET `url` gives, the file `file` of a release, whose SHA-256 the release says is `listed`.
fn fetch_checked(url: &str, file: &str, listed: &str) -> Result<Vec<u8>, String> {
    let archive = fetch(url, ARCHIVE_LIMIT)?;
    let sum: String = Sha256::digest(&archive).iter().map(|b| format!("{b:02x}")).collect();
    if sum != listed {
        return Err(format!("{file} の SHA-256 が、リリースの一覧と合いません。"));
    }
    Ok(archive)
}

/// Writes the gh of the archive `archive` (of the folder `name` in it) to `to`.
async fn unpack_gh(name: &str, archive: Vec<u8>, dir: &Path, to: &Path) -> Result<(), String> {
    #[cfg(windows)]
    if name.contains("_windows_") {
        return windows::unpack_gh(archive, dir, to).await;
    }
    let inside = format!("{name}/bin/gh");
    if name.contains("_macOS_") {
        let zip = dir.join("gh.zip");
        std::fs::write(&zip, archive).map_err(|e| format!("{}: {e}", zip.display()))?;
        let (from, into) = (zip.to_string_lossy(), dir.to_string_lossy());
        run("/usr/bin/ditto", &["-x", "-k", &from, &into], &Run::default())
            .await
            .map_err(|e| format!("GitHub CLI を展開できませんでした：{}", last_said(&e.message)))?;
        return std::fs::rename(dir.join(inside), to).map_err(|e| format!("{}: {e}", to.display()));
    }
    let failed = |e: std::io::Error| format!("GitHub CLI を展開できませんでした：{e}");
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&archive[..]));
    for entry in tar.entries().map_err(failed)? {
        let mut entry = entry.map_err(failed)?;
        if entry.path().map_err(failed)? == Path::new(&inside) {
            let mut program = Vec::new();
            entry.read_to_end(&mut program).map_err(failed)?;
            return std::fs::write(to, program).map_err(|e| format!("{}: {e}", to.display()));
        }
    }
    Err("GitHub CLI のアーカイブに gh がありません。".into())
}

async fn install_gh(o: &Sources, state_dir: &Path, began: impl Fn() + Send + Sync) -> Result<(), String> {
    let scratch = Scratch::new(state_dir)?;
    let (releases, os) = (o.gh.clone(), o.os);
    let (name, archive) = tokio::task::spawn_blocking(move || fetch_gh(&releases, os))
        .await
        .map_err(|e| e.to_string())??;
    began();
    let program = scratch.0.join("gh");
    unpack_gh(&name, archive, &scratch.0, &program).await?;
    let bin = o.bin();
    std::fs::create_dir_all(&bin).map_err(|e| format!("{}: {e}", bin.display()))?;
    // Made aside and renamed. cp writes it: what this process has open to write, a child that another thread starts has
    // open too until its exec, and Linux runs no program that is open to write (4rtofl/Gasho.Epic#1590).
    let aside = bin.join(format!(".gh.{}.tmp", crate::managed::random_uuid()));
    let placed = async {
        if cfg!(windows) {
            std::fs::copy(&program, &aside).map_err(|e| e.to_string())?;
        } else {
            let (from, to) = (program.to_string_lossy(), aside.to_string_lossy());
            run("cp", &[&from, &to], &Run::default()).await.map_err(|e| e.message)?;
        }
        gasho_os::fs::make_program(&aside).map_err(|e| e.to_string())?;
        std::fs::rename(&aside, bin.join(gasho_os::fs::program_file("gh"))).map_err(|e| e.to_string())
    };
    placed.await.map_err(|e| {
        let _ = std::fs::remove_file(&aside);
        format!("{} に置けませんでした：{}", bin.display(), last_said(&e))
    })
}

/// Runs a command of Git's or the GitHub CLI's, with Sources::env.
async fn command(o: &Sources, program: &str, args: &[&str], timeout: Duration) -> Result<String, RunError> {
    let env = o.env();
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let run_as = Run {
        timeout,
        env: &env,
        own_group: true,
        clear_env: true,
        ..Run::default()
    };
    run(program, args, &run_as).await
}

/// The version on "gh version 2.108.0 (2026-12-20)" and "git version 2.43.0".
pub fn version_of(output: &str) -> Option<String> {
    let mut words = output
        .lines()
        .next()?
        .split_whitespace()
        .skip_while(|w| *w != "version");
    words.next()?;
    words
        .next()
        .filter(|v| v.starts_with(|c: char| c.is_ascii_digit()))
        .map(String::from)
}

pub async fn version(o: &Sources, program: &str) -> Option<String> {
    let out = command(o, program, &["--version"], Duration::from_secs(10))
        .await
        .ok()?;
    version_of(&out)
}

/// What `gh auth status --json hosts` says of github.com.
pub fn gh_login_of(json: &str) -> AgentStatus {
    let Ok(v) = serde_json::from_str::<Value>(json) else {
        return AgentStatus::Unknown;
    };
    let Some(hosts) = v.get("hosts").and_then(Value::as_object) else {
        return AgentStatus::Unknown;
    };
    let accounts = hosts.get("github.com").and_then(Value::as_array);
    let active = accounts.and_then(|a| {
        a.iter()
            .find(|a| a.get("active").and_then(Value::as_bool) == Some(true))
            .or(a.first())
    });
    let Some(active) = active else {
        return AgentStatus::LoginRequired;
    };
    match active.get("state").and_then(Value::as_str) {
        Some("success") => AgentStatus::Available,
        // GitHub does not take the token. Another error, as no network, tells nothing of it.
        Some("error")
            if active
                .get("error")
                .and_then(Value::as_str)
                .is_some_and(|e| e.contains("401")) =>
        {
            AgentStatus::LoginRequired
        }
        Some("refresh_expired") => AgentStatus::LoginRequired,
        _ => AgentStatus::Unknown,
    }
}

/// Whether the GitHub CLI is logged in to github.com. It asks GitHub, and may renew its token meanwhile: it is given
/// time enough not to be stopped at that.
pub async fn gh_login(o: &Sources, gh: &str) -> AgentStatus {
    let wait = Duration::from_secs(60);
    let host = ["auth", "status", "--hostname", "github.com"];
    let old = match command(o, gh, &[&host[..], &["--json", "hosts"][..]].concat(), wait).await {
        Ok(out) => return gh_login_of(&out),
        Err(e) => e,
    };
    if !old.stderr.contains("unknown flag") {
        return AgentStatus::Unknown;
    }
    // One before --json: it exits with 1 when it is not logged in, and when GitHub does not take the token.
    match command(o, gh, &host, wait).await {
        Ok(_) => AgentStatus::Available,
        Err(e) if e.stderr.contains("not logged in") || e.stderr.contains("is invalid") => AgentStatus::LoginRequired,
        Err(_) => AgentStatus::Unknown,
    }
}

// ---- the login of the GitHub CLI ----

/// A `gh auth login` that has shown its code, until it ends.
pub struct GhLogin {
    pub code: String,
    pub url: String,
    child: tokio::process::Child,
    lines: tokio::io::Lines<tokio::io::BufReader<tokio::process::ChildStderr>>,
}

/// How long gh may take to show its code.
const CODE_TIMEOUT: Duration = Duration::from_secs(30);

/// Starts `gh auth login` with a device code. Without a terminal, gh shows the code and the page on stderr, asks nothing
/// and waits for the person (https://cli.github.com/manual/gh_auth_login).
pub async fn gh_login_start(o: &Sources, gh: &str) -> Result<GhLogin, String> {
    use tokio::io::AsyncBufReadExt;
    let mut c = tokio::process::Command::new(gasho_os::process::program(gh));
    c.args([
        "auth",
        "login",
        "--hostname",
        "github.com",
        "--git-protocol",
        "https",
        "--web",
    ])
    .env_clear()
    .envs(o.env())
    // The person opens the page on their own machine, not on this one.
    .env("GH_BROWSER", "true")
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    // In a session of its own: without a terminal, /dev/tty included, and ended as a whole by kill_group.
    let mut child = gasho_os::process::spawn_session(&mut c).map_err(|e| format!("gh を起動できませんでした：{e}"))?;
    let err = child.stderr.take().ok_or("gh の出力を読めません。")?;
    let mut lines = tokio::io::BufReader::new(err).lines();
    let read = async {
        let (mut code, mut said) = (None, Vec::new());
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(c) = code_in(&line) {
                code = Some(c);
            } else if let (Some(code), Some(url)) = (&code, url_in(&line)) {
                return Ok((code.clone(), url));
            }
            said.push(line);
        }
        // Nothing secret comes before a code, but for what an error may quote.
        Err(hidden(&last_said(&said.join("\n")), code.as_deref()))
    };
    let (code, url) = match tokio::time::timeout(CODE_TIMEOUT, read).await {
        Ok(Ok(found)) => found,
        Ok(Err(said)) => return Err(format!("GitHub CLI のログインを始められませんでした。\n{said}")),
        Err(_) => {
            kill_group(child.id());
            return Err("GitHub CLI が確認コードを出しませんでした。もう一度試してください。".into());
        }
    };
    Ok(GhLogin {
        code,
        url,
        child,
        lines,
    })
}

impl GhLogin {
    /// Waits for the login to end: Err with why when it did not log in.
    pub async fn wait(&mut self) -> Result<(), String> {
        let mut said = Vec::new();
        while let Ok(Some(line)) = self.lines.next_line().await {
            said.push(line);
        }
        match self.child.wait().await {
            Ok(status) if status.success() => Ok(()),
            _ => Err(format!(
                "GitHub CLI にログインできませんでした。\n{}",
                hidden(&last_said(&said.join("\n")), Some(&self.code))
            )),
        }
    }

    /// Gives it up.
    pub async fn stop(mut self) {
        kill_group(self.child.id());
        let _ = self.child.wait().await;
    }
}

/// The code of a line such as "! First copy your one-time code: ABCD-1234".
fn code_in(line: &str) -> Option<String> {
    let (_, code) = line.split_once("one-time code")?;
    code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .find(|w| w.len() >= 8 && w.contains('-') && w.len() <= 40)
        .map(String::from)
}

/// The page of a line such as "Open this URL to continue in your web browser: https://github.com/login/device".
fn url_in(line: &str) -> Option<String> {
    line.split_whitespace()
        .find(|w| w.starts_with("https://github.com/"))
        .map(String::from)
}

/// `text` without the login's code, or what looks like one or a token.
fn hidden(text: &str, code: Option<&str>) -> String {
    let text = match code {
        Some(code) => text.replace(code, "…"),
        None => text.to_string(),
    };
    for_log(&text)
}

/// `text` as it may be logged: without codes, tokens and email addresses.
pub fn for_log(text: &str) -> String {
    let words = regex::Regex::new(r"[^\s<>()\x22']+@[^\s<>()\x22']+")
        .map(|r| r.replace_all(text, "…").into_owned())
        .unwrap_or_default();
    crate::accounts::redacted(&words)
}

/// A failure of these in a line of the log: this module's own words, up to the first "：" or line break, and then what a
/// program or a server said, which the files of the log do not keep.
pub fn logged(why: &str) -> String {
    let text = for_log(why);
    match text.find(['：', '\n']) {
        Some(at) => {
            let end = at + text[at..].chars().next().map_or(0, char::len_utf8);
            format!("{}{}", &text[..end], aside(&text[end..]))
        }
        None => text,
    }
}

// ---- Git ----

/// Git here, when there is one to run. macOS has a /usr/bin/git that only offers to install the Command Line Tools while
/// they are not there: it is not run then.
pub async fn git(o: &Sources) -> Option<String> {
    let git = o.which("git")?;
    if o.os == "macos" && git == Path::new("/usr/bin/git") {
        command(o, "/usr/bin/xcode-select", &["-p"], Duration::from_secs(10))
            .await
            .ok()?;
    }
    Some(git.to_string_lossy().into_owned())
}

/// Who Git's global configuration says makes the commits.
pub async fn git_identity(o: &Sources, git: &str) -> GitIdentity {
    GitIdentity {
        name: git_global(o, git, "user.name").await,
        email: git_global(o, git, "user.email").await,
    }
}

async fn git_global(o: &Sources, git: &str, key: &str) -> Option<String> {
    let args = ["config", "--global", "--get", key];
    let out = command(o, git, &args, Duration::from_secs(10)).await.ok()?;
    Some(out.trim_end_matches('\n').to_string()).filter(|v| !v.is_empty())
}

/// The name and the email address as they are set, or what is wrong with them, for the person.
pub fn checked_identity(name: &str, email: &str) -> Result<(String, String), String> {
    let (name, email) = (name.trim(), email.trim());
    let plain = |s: &str| !s.is_empty() && !s.contains(|c: char| c.is_control() || c == '<' || c == '>');
    if !plain(name) || crate::util::js_len(name) > 200 {
        return Err("名前は 1〜200 文字で、改行と < > を入れずに書いてください。".into());
    }
    let address = email
        .split_once('@')
        .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty());
    if !plain(email) || !address || email.contains(char::is_whitespace) || crate::util::js_len(email) > 320 {
        return Err("メールアドレスの書き方が正しくありません。".into());
    }
    Ok((name.into(), email.into()))
}

/// Sets Git's global user.name and user.email. The error has neither.
pub async fn set_git_identity(o: &Sources, git: &str, name: &str, email: &str) -> Result<(), String> {
    for (key, value) in [("user.name", name), ("user.email", email)] {
        let args = ["config", "--global", "--replace-all", "--", key, value];
        if let Err(e) = command(o, git, &args, Duration::from_secs(10)).await {
            // Not e.message: it has the command, and so the value.
            let why = last_said(&e.stderr.replace(value, "…"));
            return Err(format!("Git の {key} を設定できませんでした。\n{}", why.trim())
                .trim()
                .into());
        }
    }
    Ok(())
}

/// Whether Qwen Code has a way to sign in: it has no command that tells, so the one chosen in its settings
/// (security.auth.selectedType, which its /auth writes too) stands for it. Nothing else is read of them.
pub fn qwen_login(home: &Path) -> AgentStatus {
    let text = match std::fs::read_to_string(home.join(".qwen").join("settings.json")) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return AgentStatus::LoginRequired,
        Err(_) => return AgentStatus::Unknown,
    };
    // Qwen Code takes comments there too: such settings are not read here.
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return AgentStatus::Unknown;
    };
    match v.pointer("/security/auth/selectedType").and_then(Value::as_str) {
        Some(t) if !t.is_empty() => AgentStatus::Available,
        _ => AgentStatus::LoginRequired,
    }
}

#[cfg(all(test, unix))]
mod tests;
