// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How the tools are installed on Windows, each the way its maker documents for Windows and without the rights of an
// administrator:
//   the agents      their install.ps1, as the makers say to run it (`irm <url> | iex`), by the PowerShell of Windows
//   GitHub CLI      the release's zip, into ~\.local\bin
//   Git             Git for Windows' portable edition, into gasho-daemon's own folder: unlike its installer, it asks for
//                   no rights, and writes nothing into the registry. It has the bash that Claude Code runs commands with
//                   (https://gitforwindows.org/, README.portable)
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;

use super::{FOLDER, SCRIPT_LIMIT, Scratch, Sources, fetch, fetch_checked, last_said, own_bin, run_installer};
use crate::util::{Run, run};

/// Runs the installer of the file $env:GASHO_INSTALLER as `irm <url> | iex` does. So no execution policy is asked about
/// it, and it is read as the UTF-8 it is. Without `try`, what the installer throws would not always end this with 1.
const RUN: &str = "[Console]::OutputEncoding = [Text.Encoding]::UTF8; \
     try { Invoke-Expression ([IO.File]::ReadAllText($env:GASHO_INSTALLER)) } \
     catch { [Console]::Error.WriteLine($_); exit 1 }; exit 0";

/// What Git's setup removes when it is over.
const SETUP: &str = "post-install.bat";

/// Where Git is put.
fn git_dir(state_dir: &Path) -> PathBuf {
    state_dir.join(FOLDER).join("git")
}

/// Where the installers put the tools, each in a folder of its own. They write most of them into the PATH of the user's
/// registry too, which no running process hears of.
pub fn folders(state_dir: &Path) -> Vec<PathBuf> {
    let mut all = vec![
        own_bin(state_dir),
        // Claude Code, the GitHub CLI
        crate::installer::bin_dir(&crate::util::home_dir()),
    ];
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        all.extend([r"Programs\OpenAI\Codex\bin", r"agy\bin", r"qwen-code\bin"].map(|d| local.join(d)));
    }
    all.push(git_dir(state_dir).join("cmd"));
    all
}

/// A program of Windows itself.
fn of_windows(name: &str) -> PathBuf {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    Path::new(&root).join("System32").join(name)
}

/// What runs the installer `script`. The execution policy is that of this process and of what it starts alone: Qwen
/// Code's installer starts PowerShell again.
pub fn installer(o: &Sources, script: &Path) -> tokio::process::Command {
    let mut c = tokio::process::Command::new(of_windows(r"WindowsPowerShell\v1.0\powershell.exe"));
    c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass"])
        .args(["-Command", RUN])
        .env_clear()
        .envs(o.env())
        .env("GASHO_INSTALLER", script)
        // Of the PowerShell 7 that may have started gasho-daemon, whose modules this one cannot load.
        .env_remove("PSModulePath");
    c
}

/// Writes the gh.exe of the GitHub CLI's zip `archive` to `to`. Windows' own tar reads zip files.
pub async fn unpack_gh(archive: Vec<u8>, dir: &Path, to: &Path) -> Result<(), String> {
    let zip = dir.join("gh.zip");
    std::fs::write(&zip, archive).map_err(|e| format!("{}: {e}", zip.display()))?;
    let here = Run {
        cwd: Some(dir),
        ..Run::default()
    };
    // No folder is named to tar, which takes those with letters of other languages wrong.
    run(
        &of_windows("tar.exe").to_string_lossy(),
        &["-xf", "gh.zip", "bin/gh.exe"],
        &here,
    )
    .await
    .map_err(|e| format!("GitHub CLI を展開できませんでした：{}", last_said(&e.message)))?;
    std::fs::rename(dir.join(r"bin\gh.exe"), to).map_err(|e| format!("{}: {e}", to.display()))
}

/// Fetches the latest release of Git for Windows' portable edition, checked against the SHA-256 GitHub tells of it.
fn fetch_git(releases: &str) -> Result<Vec<u8>, String> {
    let kind = match std::env::consts::ARCH {
        "x86_64" => "-64-bit.7z.exe",
        "aarch64" => "-arm64.7z.exe",
        _ => return Err("この working server の CPU で動く Git for Windows がありません。".into()),
    };
    let release = fetch(&format!("{releases}/latest"), SCRIPT_LIMIT)?;
    let text = |v: &Value, key: &str| v.get(key).and_then(Value::as_str).map(String::from);
    let asset = serde_json::from_slice::<Value>(&release)
        .ok()
        .and_then(|r| {
            let assets = r.get("assets")?.as_array()?;
            assets.iter().find_map(|a| {
                let name = text(a, "name").filter(|n| n.starts_with("PortableGit-") && n.ends_with(kind))?;
                Some((name, text(a, "browser_download_url")?, text(a, "digest")?))
            })
        })
        .and_then(|(name, url, digest)| Some((name, url, digest.strip_prefix("sha256:")?.to_ascii_lowercase())));
    let Some((name, url, listed)) = asset else {
        return Err("Git for Windows の最新の版と、その SHA-256 が分かりませんでした。".into());
    };
    fetch_checked(&url, &name, &listed)
}

pub async fn install_git(o: &Sources, state_dir: &Path, began: impl Fn() + Send + Sync) -> Result<(), String> {
    let scratch = Scratch::new(state_dir)?;
    let releases = o.git.clone();
    let archive = tokio::task::spawn_blocking(move || fetch_git(&releases))
        .await
        .map_err(|e| e.to_string())??;
    began();
    let program = scratch.0.join("PortableGit.exe");
    std::fs::write(&program, archive).map_err(|e| format!("{}: {e}", program.display()))?;
    // It unpacks itself there without asking, then runs Git's own setup, which takes SETUP away as the last thing.
    let made = scratch.0.join("git");
    let mut c = tokio::process::Command::new(&program);
    c.arg("-y")
        .arg(format!("-o{}", made.display()))
        .env_clear()
        .envs(o.env());
    run_installer(o, c, &scratch.0.join("said")).await?;
    let set_up = || made.join(r"cmd\git.exe").is_file() && !made.join(SETUP).exists();
    if !within(Duration::from_secs(5 * 60), || set_up().then_some(())).await {
        return Err("Git for Windows の展開が終わりませんでした。".into());
    }
    let to = git_dir(state_dir);
    // One that does not work makes way; it goes with the scratch folder. What Windows still looks at in a folder just
    // written keeps it from being moved for a moment.
    let away = scratch.0.join("before");
    let moved = within(Duration::from_secs(30), || {
        if to.exists() {
            std::fs::rename(&to, &away).ok()?;
        }
        std::fs::rename(&made, &to).ok()
    });
    if moved.await {
        return Ok(());
    }
    Err(format!("{} に置けませんでした。", to.display()))
}

/// Whether `done` gives something before `limit` is over.
async fn within(limit: Duration, mut done: impl FnMut() -> Option<()>) -> bool {
    let end = tokio::time::Instant::now() + limit;
    while done().is_none() {
        if tokio::time::Instant::now() >= end {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    true
}
