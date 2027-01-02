// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-daemon's place on macOS and Linux: the link in ~/.local/bin and the line that puts it on PATH, and the service
// manager (launchd, systemd).
use std::path::{Path, PathBuf};

use super::{bin_dir, on_path};
use crate::install::{Layout, PROGRAM, binary_in};
use crate::setup;

/// The programs of a release, by their files.
pub fn programs() -> Vec<String> {
    [PROGRAM, super::TERMINAL_HOST].map(String::from).into()
}

/// Links ~/.local/bin/gasho-daemon to `current`'s, and puts ~/.local/bin on PATH in the login shell's file when it is
/// not on it.
pub fn put_on_path(layout: &Layout, home: &Path) -> Result<(), String> {
    match link_bin(layout, home).map_err(|e| format!("{}: {e}", bin_dir(home).display()))? {
        BinLink::Linked(link) => println!("linked {} to {}", link.display(), binary_in(&layout.current).display()),
        BinLink::Taken(link) => println!(
            "left {} as it is (it is not a link); run {} instead",
            link.display(),
            binary_in(&layout.current).display()
        ),
    }
    let bin = bin_dir(home);
    if !on_path(&bin, &std::env::var("PATH").unwrap_or_default()) {
        let shell = std::env::var("SHELL").unwrap_or_default();
        let zdotdir = std::env::var("ZDOTDIR").ok();
        let (rc, line) = rc_for(home, &shell, zdotdir.as_deref(), cfg!(target_os = "macos"));
        match add_line(&rc, &line) {
            Ok(true) => println!("added {} to PATH in {}", bin.display(), rc.display()),
            Ok(false) => println!("{} puts {} on PATH already", rc.display(), bin.display()),
            Err(e) => println!("could not add {} to PATH in {}: {e}", bin.display(), rc.display()),
        }
        println!("open a new shell to use gasho-daemon (or run: {line})");
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
pub enum BinLink {
    /// The link is there (made now, or as it was).
    Linked(PathBuf),
    /// Something else is at its place, left as it is.
    Taken(PathBuf),
}

/// Links ~/.local/bin/gasho-daemon to `current`'s gasho-daemon (made aside and renamed over the link before). A file
/// there that is no link is left as it is.
pub fn link_bin(layout: &Layout, home: &Path) -> std::io::Result<BinLink> {
    let dir = bin_dir(home);
    let link = dir.join(PROGRAM);
    let target = binary_in(&layout.current);
    match std::fs::symlink_metadata(&link) {
        Ok(m) if !m.file_type().is_symlink() => return Ok(BinLink::Taken(link)),
        Ok(_) if std::fs::read_link(&link)? == target => return Ok(BinLink::Linked(link)),
        _ => {}
    }
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".{PROGRAM}.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    gasho_os::fs::link_file(&target, &tmp)?;
    std::fs::rename(&tmp, &link)?;
    Ok(BinLink::Linked(link))
}

/// The files a login bash looks for, in its order. It reads the first one there, and none of the others.
const BASH_LOGIN_FILES: [&str; 3] = [".bash_profile", ".bash_login", ".profile"];

/// The one of BASH_LOGIN_FILES for the line: the one that has it already, else the one bash reads. ~/.bash_profile is
/// made only when none is there: beside the others, it would keep bash from reading them.
fn bash_login_file(home: &Path) -> PathBuf {
    let files = BASH_LOGIN_FILES.map(|name| home.join(name));
    files
        .iter()
        .find(|f| std::fs::read_to_string(f).is_ok_and(|text| text.contains(RC_MARK)))
        .or_else(|| files.iter().find(|f| f.exists()))
        .unwrap_or(&files[0])
        .clone()
}

/// The shell's file that puts ~/.local/bin on PATH, and the line for it: by the name of the login shell ($SHELL).
pub fn rc_for(home: &Path, shell: &str, zdotdir: Option<&str>, macos: bool) -> (PathBuf, String) {
    let name = Path::new(shell)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let export = r#"export PATH="$HOME/.local/bin:$PATH""#.to_string();
    match name.as_str() {
        "zsh" => (
            zdotdir
                .filter(|d| !d.is_empty())
                .map_or_else(|| home.to_path_buf(), PathBuf::from)
                .join(".zshrc"),
            export,
        ),
        // Terminal on macOS starts a login shell, which does not read .bashrc.
        "bash" if macos => (bash_login_file(home), export),
        "bash" => (home.join(".bashrc"), export),
        "fish" => (
            home.join(".config/fish/conf.d/gasho-daemon.fish"),
            r#"fish_add_path "$HOME/.local/bin""#.into(),
        ),
        _ => (home.join(".profile"), export),
    }
}

/// What marks the line `gasho-daemon install` adds, so that it is added once.
pub const RC_MARK: &str = "# added by gasho-daemon install";

/// Adds `line` (with RC_MARK) at the end of `file`, unless it has it. Returns whether it added it.
pub fn add_line(file: &Path, line: &str) -> std::io::Result<bool> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    if text.contains(RC_MARK) {
        return Ok(false);
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let gap = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().append(true).create(true).open(file)?;
    write!(f, "{gap}\n{RC_MARK}\n{line}\n")?;
    Ok(true)
}

/// Has the service manager read the service's file again and (re)start the daemon with it.
pub fn activate(file: &Path) -> Result<(), String> {
    let uid = gasho_os::machine::uid();
    run_steps(&setup::activate_commands(&file.to_string_lossy(), uid), None)
}

/// Runs the service manager's commands in turn, with `path` as their PATH when given. One that may fail does so
/// quietly; another that fails stops them, with why (what it said goes to stderr as it is).
pub fn run_steps(steps: &[setup::ServiceStep], path: Option<&std::ffi::OsStr>) -> Result<(), String> {
    for step in steps {
        let mut c = std::process::Command::new(&step.argv[0]);
        c.args(&step.argv[1..]).stdin(std::process::Stdio::null());
        if let Some(path) = path {
            c.env("PATH", path);
        }
        if step.may_fail {
            c.stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
        }
        let ran = c.status();
        let ok = ran.as_ref().is_ok_and(|s| s.success());
        if !ok && !step.may_fail {
            let why = match ran {
                Ok(s) => format!("Command failed: {} ({s})", step.argv.join(" ")),
                Err(e) => e.to_string(),
            };
            return Err(format!("{} failed: {why}", step.argv.join(" ")));
        }
    }
    Ok(())
}

/// Where the service's log is, for a message.
pub fn log_hint(home: &Path) -> String {
    if cfg!(target_os = "macos") {
        format!("tail -n 100 {}", home.join("Library/Logs/gasho-daemon.log").display())
    } else {
        "journalctl --user -u gasho-daemon -n 100".into()
    }
}
