// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon install` (#25): what install.sh runs once it has downloaded a release, checked it and unpacked it. It
// puts the release in its folder of the layout (versions/<version>/, flat, as the tarball has it), links `current` and
// ~/.local/bin/gasho-daemon to it, writes the service's file (systemd, launchd) and, by what it finds installed:
//
//   - another version (the TypeScript gasho-daemon 0.x, or a 1.x): takes over from it as an update does. It writes
//     update.json and trial.json (from that version, to this one), switches `current`, has the service manager start
//     this version, and waits until its trial ends: confirmed, or gone back to the version before by itself
//     (start_on_trial in self_update.rs), or still not settled after a while
//   - this version: sets the service's file and the links right
//   - nothing: registers with --server and --code (or GASHO_CODE) when given, and starts the service once registered
//
// and last runs `doctor`. The pieces that put a release in place (place_release, finish_version) are for the update
// from GitHub Releases too (#26).
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::CODE_ENV;
use crate::install::{Install, Layout, PROGRAM, binary_in, is_version, version_dir};
use crate::self_update::{self, read_record, read_trial};
use crate::setup;

/// What a release has beside gasho-daemon, at the top of its tarball.
pub const TERMINAL_HOST: &str = "gasho-terminal-host";
pub const PLUGIN_DIR: &str = "claude-plugin";

/// How `gasho-daemon install` ends: the version is running (or set up to), it went back to the version before, or its
/// trial had not ended when it stopped waiting.
pub const EXIT_ROLLED_BACK: u8 = 1;
pub const EXIT_UNSETTLED: u8 = 2;

/// The arguments of `gasho-daemon install` (install.sh passes on its own).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstallArgs {
    pub server: Option<String>,
    pub code: Option<String>,
    pub name: Option<String>,
    /// Registers over http with a public IP address too (config::register).
    pub allow_http: bool,
}

/// Reads them, with the code of the environment (config::take_code) in place of a --code that is not there.
pub fn parse_args(args: &[String], env_code: Option<String>) -> Result<InstallArgs, String> {
    let mut out = InstallArgs::default();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--allow-http" {
            out.allow_http = true;
            i += 1;
            continue;
        }
        let value = || {
            args.get(i + 1)
                .filter(|v| !v.starts_with("--"))
                .cloned()
                .ok_or_else(|| format!("{} needs a value", args[i]))
        };
        match args[i].as_str() {
            "--server" => out.server = Some(value()?),
            "--code" => out.code = Some(value()?),
            "--name" => out.name = Some(value()?),
            other => return Err(format!("unknown argument: {other}")),
        }
        i += 2;
    }
    out.code = out.code.or(env_code);
    if out.server.is_some() != out.code.is_some() {
        return Err(format!("--server and --code (or {CODE_ENV}) go together"));
    }
    if out.name.is_some() && out.server.is_none() {
        return Err(format!("--name goes with --server and --code (or {CODE_ENV})"));
    }
    if out.allow_http && out.server.is_none() {
        return Err(format!("--allow-http goes with --server and --code (or {CODE_ENV})"));
    }
    Ok(out)
}

// ---- putting a release in place ----

/// Whether `dir` holds a whole release: gasho-daemon that may be run, gasho-terminal-host and claude-plugin/.
pub fn whole_release(dir: &Path) -> bool {
    crate::install::executable(&binary_in(dir))
        && dir.join(gasho_os::fs::program_file(TERMINAL_HOST)).is_file()
        && dir.join(PLUGIN_DIR).is_dir()
}

/// Copies a file, a folder (with what is in it) or a link, keeping the mode of files.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        return gasho_os::fs::link(&std::fs::read_link(from)?, to);
    }
    if meta.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        return Ok(());
    }
    std::fs::copy(from, to).map(|_| ())
}

/// The TypeScript gasho-daemon's skills, in the sessions it started before the switch, call gasho-daemon as
/// `current/node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon`: a link there to the release's gasho-daemon keeps them
/// working. Remove it once every machine has switched and those sessions are gone.
pub const TS_SKILLS_LINK: &str = "node_modules/@4rtofl/gasho-daemon/bin/gasho-daemon";

/// Where the TypeScript gasho-daemon looks for a version's program (`binaryIn` in its install.ts):
/// node_modules/@4rtofl/gasho-daemon/native/<machine>/gasho-daemon. Without a link there to the release's gasho-daemon,
/// a TypeScript version gone back to from this one does not take this one for installed: it would neither go back to it
/// when its trial fails nor show it as the previous version. Remove it with TS_SKILLS_LINK.
pub fn ts_program_link() -> PathBuf {
    Path::new("node_modules/@4rtofl/gasho-daemon/native")
        .join(crate::install::machine())
        .join(PROGRAM)
}

/// Makes a link at `rel` in `dir` to `dir`'s gasho-daemon, replacing what is there.
fn link_to_program(dir: &Path, rel: &Path) -> std::io::Result<()> {
    let link = dir.join(rel);
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let _ = std::fs::remove_file(&link);
    // From the link's folder up to the version's folder.
    let up = rel.parent().map_or(0, |p| p.components().count());
    let target = (0..up).fold(PathBuf::new(), |p, _| p.join("..")).join(PROGRAM);
    gasho_os::fs::link_file(&target, &link)
}

/// Makes the links through which the TypeScript gasho-daemon reaches the release's gasho-daemon: TS_SKILLS_LINK and
/// ts_program_link().
pub fn link_for_ts_skills(dir: &Path) -> std::io::Result<()> {
    link_to_program(dir, Path::new(TS_SKILLS_LINK))?;
    link_to_program(dir, &ts_program_link())
}

/// Finishes a release put together in `staged` (a hidden folder of `versions`, staging_dir): adds the link for the
/// TypeScript skills and renames it into versions/<version>, replacing a folder there that is not a whole release.
pub fn finish_version(layout: &Layout, version: &str, staged: &Path) -> Result<PathBuf, String> {
    let dir = version_dir(layout, version);
    link_for_ts_skills(staged).map_err(|e| format!("{}: {e}", staged.display()))?;
    if !whole_release(staged) {
        return Err(format!(
            "{} is not a whole release of gasho-daemon ({PROGRAM}, {TERMINAL_HOST} and {PLUGIN_DIR}/)",
            staged.display()
        ));
    }
    // A folder left without a whole release (by hand) is replaced.
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::rename(staged, &dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// Puts the release unpacked in `from` in versions/<version>: copied into a hidden folder first and then renamed, so
/// that a folder of `versions` is always a whole release. One there already is kept (it may run the sessions'
/// terminals), with the link for the TypeScript skills made again.
pub fn place_release(layout: &Layout, version: &str, from: &Path) -> Result<PathBuf, String> {
    let dir = version_dir(layout, version);
    if whole_release(&dir) {
        link_for_ts_skills(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        return Ok(dir);
    }
    if !whole_release(from) {
        return Err(format!(
            "{} has no whole release of gasho-daemon beside it ({PROGRAM}, {TERMINAL_HOST} and {PLUGIN_DIR}/): run gasho-daemon install from what install.sh unpacked",
            from.display()
        ));
    }
    std::fs::create_dir_all(&layout.versions).map_err(|e| format!("{}: {e}", layout.versions.display()))?;
    let staged = self_update::staging_dir(layout, version);
    let result = (|| {
        std::fs::create_dir(&staged).map_err(|e| format!("{}: {e}", staged.display()))?;
        for name in [PROGRAM, TERMINAL_HOST, PLUGIN_DIR] {
            copy_tree(&from.join(name), &staged.join(name))
                .map_err(|e| format!("{}: {e}", from.join(name).display()))?;
        }
        finish_version(layout, version, &staged)
    })();
    let _ = std::fs::remove_dir_all(&staged);
    result
}

// ---- ~/.local/bin and PATH ----

/// Where `gasho-daemon install` links gasho-daemon, for the shell and for the skills of the sessions.
pub fn bin_dir(home: &Path) -> PathBuf {
    home.join(".local").join("bin")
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

/// Whether `dir` is one of the folders of a PATH.
pub fn on_path(dir: &Path, path: &str) -> bool {
    std::env::split_paths(path).any(|d| !d.as_os_str().is_empty() && d.components().eq(dir.components()))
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

// ---- the service ----

/// Writes `text` over the service's file, which stays as it was when it cannot be written: emptied, the service would
/// not start at the next login. Through a link (a unit kept with dotfiles), the file it links to is replaced.
fn replace_service_file(file: &Path, text: &str) -> std::io::Result<()> {
    let real = gasho_os::fs::real_path(file).unwrap_or_else(|_| file.to_path_buf());
    self_update::write_whole(&real, text.as_bytes())
}

/// Writes the service's file, keeping a different one before it as <file>.bak. Returns whether it changed.
pub fn write_service_file(file: &Path, text: &str) -> Result<bool, String> {
    let shown = file.display();
    let old = std::fs::read_to_string(file).ok();
    if old.as_deref() == Some(text) {
        return Ok(false);
    }
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if let Some(old) = old {
        std::fs::write(format!("{shown}.bak"), old).map_err(|e| format!("{shown}.bak: {e}"))?;
        println!("kept the old file as {shown}.bak");
    }
    replace_service_file(file, text).map_err(|e| format!("{shown}: {e}"))?;
    println!("wrote {shown}");
    Ok(true)
}

/// Puts `program` at the copy's path when the service's file `text` starts the copy (macOS), before the file is
/// written: launchd cannot start a copy that is not there, and it reads the file at the next login too.
pub fn place_copy_for(layout: &Layout, text: &str, program: &Path) -> Result<(), String> {
    if setup::service_form(text, layout) != Some(setup::ServiceForm::Copy) {
        return Ok(());
    }
    crate::install::place_service_copy(program, layout)
        .map(|_| ())
        .map_err(|e| format!("{}: {e}", layout.service_copy.display()))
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

/// Takes over from `before` as an update does: writes the service's file `text` for this version, the update and its
/// trial (from `before` to `version`, at `since`), switches `current` and has the service manager start it
/// (`activate`). When one of them fails, all goes back as it was (the version before, its records, its service's file);
/// the service manager, when it could not start this version, is given that again, so that gasho-daemon is not left
/// stopped, nor run against a file of another version.
pub fn take_over(
    layout: &Layout,
    file: &Path,
    text: &str,
    before: &str,
    version: &str,
    since: i64,
    activate: &dyn Fn(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let old = std::fs::read_to_string(file).ok();
    let put_file_back = || {
        if let Some(old) = &old {
            let _ = replace_service_file(file, old);
        }
    };
    write_service_file(file, text)?;
    let records = self_update::switch_on_trial(layout, before, version, since).map_err(|e| {
        put_file_back();
        format!("could not switch to {version}, so gasho-daemon {before} stays: {e}")
    })?;
    println!("switching from gasho-daemon {before} to {version}");
    if let Err(e) = activate(file) {
        let _ = self_update::switch_to(layout, before);
        records.put_back();
        put_file_back();
        let _ = activate(file);
        return Err(format!(
            "could not restart the service, so gasho-daemon {before} stays: {e}"
        ));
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

// ---- the trial ----

/// How the trial of `to`, switched to from `from` at `since`, ended.
#[derive(Debug, PartialEq)]
pub enum TrialEnd {
    Confirmed,
    RolledBack { error: Option<String> },
}

/// How the trial of `to` stands, by the files of the layout: confirmed when `current` is `to` and no trial of it is on
/// record (the version confirmed removes it), gone back when the record of what went back by itself says so since
/// the switch. None while it is on trial.
pub fn trial_end(layout: &Layout, from: &str, to: &str, since: i64) -> Option<TrialEnd> {
    if let Some(back) = read_record(&layout.rollback_file)
        && back.from == to
        && back.to == from
        && back.at >= since
    {
        return Some(TrialEnd::RolledBack { error: back.error });
    }
    let current = self_update::current_version(layout);
    let on_trial = read_trial(&layout.trial_file).is_some_and(|t| t.to == to);
    (current.as_deref() == Some(to) && !on_trial).then_some(TrialEnd::Confirmed)
}

/// Waits until the trial ends, or `wait` has gone by.
pub async fn wait_for_trial(layout: &Layout, from: &str, to: &str, since: i64, wait: Duration) -> Option<TrialEnd> {
    let until = tokio::time::Instant::now() + wait;
    loop {
        if let Some(end) = trial_end(layout, from, to, since) {
            return Some(end);
        }
        if tokio::time::Instant::now() >= until {
            return None;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// How long to wait for the trial: the trial itself, and time for the service manager to start each version (systemd
/// waits 5 s before a restart, launchd as long) and for the version before to start again when it goes back.
pub fn trial_wait(trial_ms: i64) -> Duration {
    Duration::from_millis(trial_ms.max(0) as u64) + Duration::from_secs(120)
}

/// What is installed, as `gasho-daemon install` finds it.
#[derive(Debug, PartialEq)]
pub enum Found {
    Nothing,
    This,
    /// Another version, which `current` links to and which is there to go back to.
    Other(String),
}

pub fn found(layout: &Layout, version: &str) -> Found {
    match self_update::current_version(layout) {
        Some(v) if v == version => Found::This,
        Some(v) if is_version(&v) && crate::install::program_in(&version_dir(layout, &v), "node").is_some() => {
            Found::Other(v)
        }
        _ => Found::Nothing,
    }
}

/// The install of `version` as `gasho-daemon install` leaves it.
pub fn managed(version: &str) -> Install {
    Install::Managed {
        version: version.into(),
    }
}

#[cfg(all(test, unix))]
mod tests;
