// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Updating gasho-daemon from Gasho (daemon.update; self-update.ts). Each version is installed in a folder of its own
// (Layout in install.rs) and the service runs the one `current` links to. An update installs the new version beside the
// running one, runs it once to see that it starts, waits for the inputs still to be typed into sessions (they are not
// kept over a restart), writes the update and its trial, switches `current` (switch_on_trial), and ends with
// UPDATE_EXIT_CODE; the service manager (systemd: Restart=on-failure, launchd: KeepAlive) starts the new version. Until
// the switch nothing changes, so a failed update leaves the running version as it was. The sessions' terminals are
// processes of their own and go on (each runs from the folder of the version that started it, which is kept while it
// runs).
//
// A version is installed from the releases (release.rs, GASHO_DAEMON_RELEASES): the tarball of this machine is
// downloaded beside the versions, checked against the manifest's size and SHA-256, unpacked into a hidden folder and
// renamed into versions/<version>. A version there already (a 1.x, or the TypeScript 0.x that install.sh switched from)
// is switched to as it is: that is how Gasho goes back to the version before. npm is not used.
//
// The new version is on trial until it has been up for a while and its check passed (confirm). One that ends before
// that is taken back at its next start, which it makes itself (start_on_trial): it switches `current` to the version
// before and ends, for the service to start that one. `gasho-daemon run` does that before anything else (main.rs),
// before it reads its settings or reaches the network, so that a version that fails as it starts still goes back.
// Why a version on trial ended goes to last-error.json (record_failure), for the version before to show it.
//
// The files (update.json, trial.json, rollback.json, last-error.json), the folders and the link are those of the
// TypeScript gasho-daemon: either goes back to the other, and either takes the other's trial.
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use gasho_protocol::{
    CommandResult, DaemonUpdateInfo, DaemonUpdateInfoFailed, DaemonUpdateInfoProgress, DaemonUpdateInfoRolledBack,
    DaemonUpdateStep, Int,
};
use serde_json::{Value, json};

use crate::install::{Install, Layout, cli_in, install_command, is_version, machine, program_in, version_dir};
use crate::setup::{LAUNCHD_LABEL, SYSTEMD_UNIT, ServiceForm, service_form};
use crate::util::{Run, aside, now_ms, panic_reason, shown};

/// How gasho-daemon ends to be started again as another version (EX_TEMPFAIL: the service manager restarts it).
pub const UPDATE_EXIT_CODE: i32 = 75;
const CHECK_TIMEOUT: Duration = Duration::from_secs(60);
/// After the switch: time for the last step to reach the Gasho server before the process ends.
const EXIT_DELAY: Duration = Duration::from_millis(500);
/// How long a version started by an update is on trial, as the Gasho server's (GASHO_DAEMON_PROBATION_MS).
pub const TRIAL_MS: i64 = 60_000;
/// The longest trial, as the Gasho server takes it: longer, the screen would not say it goes back.
pub const TRIAL_MAX_MS: i64 = 3_600_000;
/// How long a version that went back by itself is told about.
const ROLLBACK_SHOWN_MS: i64 = 7 * 24 * 3_600_000;
/// Why a version on trial ended, when it did not record it (it was killed, or ended without saying why).
const ENDED_UNCONFIRMED: &str = "起動したあと、確かめが済む前に止まりました。";

/// How long a version started by an update is on trial: GASHO_DAEMON_PROBATION_MS rounded, when it is one up to
/// TRIAL_MAX_MS (msUpTo in config.ts), else TRIAL_MS.
pub fn trial_ms_of(value: Option<&str>) -> i64 {
    value
        .filter(|v| !v.is_empty())
        .and_then(js_number)
        .and_then(Int::from_f64)
        .map(|n| n.0)
        .filter(|n| *n > 0 && *n <= TRIAL_MAX_MS)
        .unwrap_or(TRIAL_MS)
}

/// `Number(text)` for a decimal number: blank is 0, anything else not a number is NaN (None).
fn js_number(text: &str) -> Option<f64> {
    let t = crate::js::trim(text);
    if t.is_empty() {
        return Some(0.0);
    }
    match t {
        "Infinity" | "+Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        _ if t
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-')) =>
        {
            t.parse().ok()
        }
        _ => None,
    }
}

/// The last update, kept beside the versions (the version to go back to), or the last one that went back by itself.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateRecord {
    pub from: String,
    pub to: String,
    pub at: i64,
    pub error: Option<String>,
}

/// An update on trial: the version it came from and went to, and how many times the new one was started.
#[derive(Clone, Debug, PartialEq)]
pub struct Trial {
    pub from: String,
    pub to: String,
    pub at: i64,
    pub starts: i64,
}

fn trial_json(t: &Trial) -> Value {
    json!({ "from": t.from, "to": t.to, "at": t.at, "starts": t.starts })
}

/// Runs a command for an update: its stdout, or the end of what it said, as a line of the log has it (`util::aside`).
async fn run(cmd: &str, args: &[&str], cwd: &Path, timeout: Duration) -> Result<String, String> {
    let o = Run {
        cwd: Some(cwd),
        timeout,
        max_buffer: 16 * 1024 * 1024,
        ..Run::default()
    };
    crate::util::run(cmd, args, &o).await.map_err(|e| {
        let text = format!("{}\n{}", e.stderr, e.stdout);
        let lines: Vec<&str> = crate::js::trim(&text).split('\n').collect();
        let said = lines[lines.len().saturating_sub(5)..].join("\n");
        if e.killed {
            "時間がかかりすぎたので止めました".to_string()
        } else if said.is_empty() {
            e.logged()
        } else {
            e.logged_as(said)
        }
    })
}

/// Node.js, for the service's PATH and to run the TypeScript gasho-daemon (a 0.x to go back to): the first `node` on
/// PATH (the service's PATH has its folder first).
pub fn node_of() -> String {
    which("node").map_or_else(|| "node".into(), |p| p.to_string_lossy().into_owned())
}

/// The first `name` on PATH that may be run.
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|d| !d.as_os_str().is_empty())
        .find_map(|d| gasho_os::process::find_program(&d.join(name).to_string_lossy(), None))
}

/// `Date.now().toString(36)`.
pub(crate) fn base36(mut n: u64) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(n % 36) as usize]);
        n /= 36;
        if n == 0 {
            break;
        }
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

/// A hidden folder of `versions` to put `version` together in, before it is renamed into place (prune removes one an
/// install left).
pub fn staging_dir(layout: &Layout, version: &str) -> PathBuf {
    layout.versions.join(format!(
        ".{version}-{}-{}",
        std::process::id(),
        base36(now_ms().max(0) as u64)
    ))
}

/// Whether `version` comes from the releases: 1.x. The TypeScript gasho-daemon (0.x) is on npm only, and is gone back
/// to only while it is installed.
pub fn from_releases(version: &str) -> bool {
    version.split('.').next() == Some("1")
}

/// Runs blocking work (ureq, the file system) on a thread of its own.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

/// Installs `version` of gasho-daemon in its folder of `versions` from the releases at `releases`, unless it is there
/// (then it is used as it is, the TypeScript one too). The tarball is downloaded and unpacked beside the versions in
/// hidden places (removed whatever happens; prune removes what a killed update left), checked, and renamed into
/// place, so that a folder of `versions` is always a whole install.
pub async fn install_version(layout: &Layout, version: &str, node: &str, releases: &str) -> Result<PathBuf, String> {
    let dir = version_dir(layout, version);
    if program_in(&dir, node).is_some() {
        return Ok(dir);
    }
    if !from_releases(version) {
        return Err(if version.starts_with("0.") {
            format!(
                "gasho-daemon {version} は TS 版（npm の 0.x）で、この working server に入っていないので、Gasho からは入れられません。TS 版へは、入っている版（前の版）にだけ戻せます。"
            )
        } else {
            format!("gasho-daemon {version} は 1.x ではないので、この版からは更新できません。")
        });
    }
    let (base, v) = (releases.to_string(), version.to_string());
    let manifest = blocking(move || crate::release::manifest(&base, &v)).await?;
    let machine = machine();
    let Some(asset) = manifest.platforms.get(&machine).cloned() else {
        return Err(format!(
            "gasho-daemon {version} には、このマシン（{machine}）のものがありません。"
        ));
    };
    std::fs::create_dir_all(&layout.versions).map_err(|e| format!("{}: {e}", layout.versions.display()))?;
    let staged = staging_dir(layout, version);
    let mut tarball = staged.clone().into_os_string();
    tarball.push(".tar.gz");
    let tarball = PathBuf::from(tarball);
    let url = crate::release::asset_url(releases, version, &asset);
    let (l, v, s, t) = (layout.clone(), version.to_string(), staged.clone(), tarball.clone());
    let result = blocking(move || {
        crate::release::download(&url, &asset, &t)?;
        std::fs::create_dir(&s).map_err(|e| format!("{}: {e}", s.display()))?;
        crate::release::unpack(&t, &s)?;
        crate::installer::finish_version(&l, &v, &s).map_err(|_| {
            format!(
                "gasho-daemon {v} の tarball に、gasho-daemon・gasho-terminal-host・claude-plugin/ がそろっていません。"
            )
        })
    })
    .await;
    let _ = std::fs::remove_file(&tarball);
    let _ = std::fs::remove_dir_all(&staged);
    result
}

/// Runs the installed version once as the service would (program_in), with `version`, which loads all of it, and
/// checks that it says it is `version`. Why not, as a line of the log has it.
pub async fn check_version(dir: &Path, version: &str, node: &str) -> Result<(), String> {
    let argv =
        program_in(dir, node).unwrap_or_else(|| vec![node.to_string(), cli_in(dir).to_string_lossy().into_owned()]);
    let mut args: Vec<&str> = argv[1..].iter().map(String::as_str).collect();
    args.push("version");
    let out = run(&argv[0], &args, dir, CHECK_TIMEOUT)
        .await
        .map_err(|e| format!("入れた gasho-daemon {version} が起動しませんでした：{e}"))?;
    let said = crate::js::trim(out.trim_end_matches(|c: char| crate::js::is_space(c)))
        .rsplit('\n')
        .next()
        .map(crate::js::trim)
        .unwrap_or("");
    if said != version {
        let said = match said {
            "" => "不明な版".to_string(),
            v if is_version(v) => v.to_string(),
            other => aside(other),
        };
        return Err(format!("入れた gasho-daemon が {version} ではなく {said} でした。"));
    }
    Ok(())
}

/// Points `current` at `version`, at once: the link is made aside and renamed over the old one.
pub fn switch_to(layout: &Layout, version: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(&layout.root)?;
    let mut tmp = layout.current.clone().into_os_string();
    tmp.push(format!(".{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let versions = layout.versions.file_name().unwrap_or_default();
    gasho_os::fs::replace_link_dir(&Path::new(versions).join(version), &layout.current, &tmp)
}

/// The version `current` links to, if it links to one.
pub fn current_version(layout: &Layout) -> Option<String> {
    let target = std::fs::read_link(&layout.current).ok()?;
    let version = target.file_name()?.to_string_lossy().into_owned();
    is_version(&version).then_some(version)
}

/// The versions installed in `versions`, oldest first.
pub fn installed_versions(layout: &Layout, node: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(&layout.versions)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| is_version(n) && program_in(&version_dir(layout, n), node).is_some())
                .collect()
        })
        .unwrap_or_default();
    names.sort_by(|a, b| compare_versions(a, b));
    names
}

pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |s: &str| -> Vec<f64> { s.split('.').map(|p| p.parse::<f64>().unwrap_or(f64::NAN)).collect() };
    let (pa, pb) = (parts(a), parts(b));
    for i in 0..3 {
        let d = pa.get(i).copied().unwrap_or(0.0) - pb.get(i).copied().unwrap_or(0.0);
        if d != 0.0 && !d.is_nan() {
            return if d < 0.0 {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Greater
            };
        }
    }
    std::cmp::Ordering::Equal
}

/// Notes that `current` goes from one version to another: the new one can go back to the old one.
fn record_update(layout: &Layout, from: &str, to: &str) -> std::io::Result<()> {
    write_json(&layout.update_file, &json!({ "from": from, "to": to, "at": now_ms() }))
}

fn read_json(file: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()
}

pub fn read_record(file: &Path) -> Option<UpdateRecord> {
    let r = read_json(file)?;
    Some(UpdateRecord {
        from: r.get("from")?.as_str()?.into(),
        to: r.get("to")?.as_str()?.into(),
        at: Int::from_json(r.get("at")?)?.0,
        error: r.get("error").and_then(Value::as_str).map(str::to_string),
    })
}

/// Written aside and renamed over the file, so that it is never read half written, and stays as it was when this fails.
pub(crate) fn write_whole(file: &Path, text: &[u8]) -> std::io::Result<()> {
    let mut tmp = file.as_os_str().to_os_string();
    tmp.push(format!(".{}.tmp", std::process::id()));
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, file))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

fn write_json(file: &Path, value: &Value) -> std::io::Result<()> {
    write_whole(file, format!("{}\n", crate::js::stringify_pretty(value)).as_bytes())
}

pub fn read_trial(file: &Path) -> Option<Trial> {
    let t = read_json(file)?;
    let from = t.get("from")?.as_str()?;
    let to = t.get("to")?.as_str()?;
    if !is_version(from) || !is_version(to) {
        return None;
    }
    let num = |k: &str| t.get(k).and_then(Int::from_json).map_or(0, |n| n.0);
    Some(Trial {
        from: from.into(),
        to: to.into(),
        at: num("at"),
        starts: num("starts"),
    })
}

/// Starts the trial of `to`: written before `current` is switched, so that the new version's starts are counted.
pub fn begin_trial(layout: &Layout, from: &str, to: &str, now: i64) -> std::io::Result<()> {
    std::fs::create_dir_all(&layout.root)?;
    let _ = std::fs::remove_file(&layout.last_error_file);
    let trial = Trial {
        from: from.into(),
        to: to.into(),
        at: now,
        starts: 0,
    };
    write_json(&layout.trial_file, &trial_json(&trial))?;
    switch_to(layout, to)
}

/// update.json and trial.json as they were before an update, to put them back when it fails.
pub struct Records([(PathBuf, std::io::Result<Vec<u8>>); 2]);

impl Records {
    fn of(layout: &Layout) -> Records {
        Records([&layout.update_file, &layout.trial_file].map(|f| (f.clone(), std::fs::read(f))))
    }

    /// As well as it can: one that cannot be written stays as the update left it, for a version that `current` does not
    /// link to (StartPlan::DropTrial).
    pub fn put_back(&self) {
        for (file, before) in &self.0 {
            let _ = match before {
                Ok(text) => write_whole(file, text),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::remove_file(file),
                Err(_) => Ok(()),
            };
        }
    }
}

/// Goes from one version to another, on trial. All is written before `current` is switched, for from then on the
/// service starts the new version, whatever is told of the update: when something cannot be written (a full disk),
/// `current` stays, and the records are put back. Returns the records before, for a failure of what follows.
pub fn switch_on_trial(layout: &Layout, from: &str, to: &str, now: i64) -> std::io::Result<Records> {
    std::fs::create_dir_all(&layout.root)?;
    let before = Records::of(layout);
    match record_update(layout, from, to).and_then(|()| begin_trial(layout, from, to, now)) {
        Ok(()) => Ok(before),
        Err(e) => {
            before.put_back();
            Err(e)
        }
    }
}

/// What gasho-daemon run as the service does first, by the trial on record and the version `current` links to.
#[derive(Debug, PartialEq)]
pub enum StartPlan {
    /// No trial, or a trial of `current` that is not this version (started by hand): start.
    Start,
    /// A trial of another version than `current` (a switch that did not finish, one done by hand): forget it, start.
    DropTrial,
    /// The first start of this version on trial: count it, then start.
    Try(Trial),
    /// This version on trial started before and ended without being confirmed: go back to the version before.
    Rollback(Trial),
}

pub fn plan_start(trial: Option<Trial>, current: Option<&str>, version: &str) -> StartPlan {
    let Some(trial) = trial else { return StartPlan::Start };
    if Some(trial.to.as_str()) != current {
        return StartPlan::DropTrial;
    }
    if trial.to != version {
        return StartPlan::Start;
    }
    if trial.starts >= 1 {
        return StartPlan::Rollback(trial);
    }
    StartPlan::Try(trial)
}

/// What gasho-daemon `run`, as the service, does before anything else (see the top of this file): counts its start
/// when it is on trial, or takes it back when it started before and was not confirmed: `current` goes back to the
/// version before, with why (rollback.json). Returns the version it went back to; the process then ends with
/// UPDATE_EXIT_CODE, for the service to start that one. Nothing here may fail the start: what cannot be read is no
/// trial, and what cannot be written is logged.
pub fn start_on_trial(layout: &Layout, version: &str, log: &dyn Fn(&str), now: i64) -> Option<String> {
    let plan = plan_start(
        read_trial(&layout.trial_file),
        current_version(layout).as_deref(),
        version,
    );
    let trial = match plan {
        StartPlan::Start => return None,
        StartPlan::DropTrial => {
            let _ = std::fs::remove_file(&layout.trial_file);
            return None;
        }
        StartPlan::Try(t) => {
            let counted = Trial {
                starts: t.starts + 1,
                ..t
            };
            if let Err(e) = write_json(&layout.trial_file, &trial_json(&counted)) {
                log(&format!("could not count the start on trial: {e}"));
            }
            return None;
        }
        StartPlan::Rollback(t) => t,
    };
    let Trial { from, to, .. } = trial;
    // Only whether it is there: the Node.js named does not matter.
    if program_in(&version_dir(layout, &from), "node").is_none() {
        log(&format!(
            "{to} did not start well, but {from} is not installed any more; staying with {to}"
        ));
        let _ = std::fs::remove_file(&layout.trial_file);
        return None;
    }
    let error = read_json(&layout.last_error_file)
        .and_then(|l| l.get("message").and_then(Value::as_str).map(str::to_string))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| ENDED_UNCONFIRMED.into());
    if let Err(e) = switch_to(layout, &from) {
        log(&format!(
            "{to} did not start well, but could not go back to {from}: {e}"
        ));
        return None;
    }
    let back = json!({ "from": to, "to": from, "error": error, "at": now });
    if let Err(e) = write_json(&layout.rollback_file, &back) {
        log(&format!("could not write {}: {e}", layout.rollback_file.display()));
    }
    let _ = std::fs::remove_file(&layout.trial_file);
    let _ = std::fs::remove_file(&layout.last_error_file);
    log(&format!(
        "{to} did not start well; went back to {from}: {}",
        panic_reason(&error)
    ));
    Some(from)
}

/// A stop of `version` on trial (SIGTERM, a restart of the machine) is not a failure: its next start tries it again.
/// By the trial on record, so that it holds from the moment start_on_trial counted the start.
pub fn stopped_on_trial(layout: &Layout, version: &str) {
    let Some(trial) = read_trial(&layout.trial_file) else {
        return;
    };
    if trial.to != version || trial.starts == 0 {
        return;
    }
    // When it cannot be written, the next start goes back: better than not starting at all.
    let _ = write_json(&layout.trial_file, &trial_json(&Trial { starts: 0, ..trial }));
}

/// On trial, why `version` is ending: its next start goes back to the version before, with it (recordFailure). Only
/// for the trial start_on_trial counted.
pub fn record_failure(layout: &Layout, version: &str, message: &str, now: i64) {
    let Some(trial) = read_trial(&layout.trial_file) else {
        return;
    };
    if trial.to != version || trial.starts == 0 {
        return;
    }
    let units: Vec<u16> = message.encode_utf16().take(2000).collect();
    let message = String::from_utf16_lossy(&units);
    // When it cannot be written, the next start goes back all the same, without saying why.
    let _ = write_json(&layout.last_error_file, &json!({ "message": message, "at": now }));
}

/// The versions that running processes use: a session's terminal runs from the folder of the version that started it,
/// and gasho-daemon itself from its own. None when the processes cannot be listed (then nothing is removed).
pub fn versions_in(layout: &Layout, processes: &str) -> std::collections::HashSet<String> {
    let mut used = std::collections::HashSet::new();
    let mut dirs = vec![layout.versions.clone()];
    if let Ok(real) = gasho_os::fs::real_path(&layout.versions)
        && real != layout.versions
    {
        dirs.push(real);
    }
    for dir in dirs {
        let prefix = format!("{}{}", dir.display(), std::path::MAIN_SEPARATOR);
        for line in processes.split('\n') {
            let mut from = 0;
            while let Some(at) = line[from..].find(&prefix) {
                let start = from + at + prefix.len();
                let version = line[start..].split(std::path::is_separator).next().unwrap_or("");
                if is_version(version) {
                    used.insert(version.to_string());
                }
                from = start;
            }
        }
    }
    used
}

#[cfg(windows)]
async fn list_processes() -> Option<String> {
    let all = tokio::task::spawn_blocking(gasho_os::process::running_programs).await;
    all.ok()?.ok()
}

#[cfg(unix)]
async fn list_processes() -> Option<String> {
    let o = Run {
        cwd: Some(Path::new("/")),
        timeout: Duration::from_secs(10),
        max_buffer: 16 * 1024 * 1024,
        ..Run::default()
    };
    crate::util::run("ps", &["-A", "-o", "args="], &o).await.ok()
}

/// Whether gasho-daemon runs as the service `service install` set up, which starts it again when it ends: on Linux, in
/// the systemd user service's cgroup; on macOS, started by launchd (its parent) as the agent.
pub fn run_as_service() -> bool {
    if cfg!(target_os = "linux") {
        let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        return cgroup.split('\n').any(|l| l.ends_with(&format!("/{SYSTEMD_UNIT}")));
    }
    if cfg!(target_os = "macos") {
        let parent = gasho_os::process::parent();
        return std::env::var("XPC_SERVICE_NAME").as_deref() == Ok(LAUNCHD_LABEL) && parent == 1;
    }
    if cfg!(windows) {
        // Told by gasho-daemon-service (service/src/windows.rs), which starts it itself.
        let told = std::env::var("GASHO_DAEMON_SERVICE")
            .ok()
            .and_then(|pid| pid.parse().ok());
        return told.is_some_and(|pid: i32| pid > 0 && pid == gasho_os::process::parent());
    }
    false
}

/// How this gasho-daemon was installed and runs, for updates from Gasho.
#[derive(Clone, Debug)]
pub struct UpdateSetup {
    pub install: Install,
    pub layout: Layout,
    /// Run as the service `service install` set up.
    pub service: bool,
    /// The service's file (checkServiceStartsBinary reads it).
    pub service_file: Option<PathBuf>,
}

type Callback<T> = Box<dyn Fn() -> T + Send + Sync>;

pub struct UpdaterOptions {
    pub setup: UpdateSetup,
    /// The running version (DAEMON_VERSION).
    pub version: String,
    pub node: String,
    /// Where the versions are downloaded from (releases_base).
    pub releases: String,
    /// How many inputs are still to be typed into sessions.
    pub waiting: Callback<usize>,
    /// The update's state changed (sent to the Gasho server with the capabilities).
    pub changed: Callback<()>,
    /// Ends the process, for the service to start the new version.
    pub exit: Box<dyn Fn(i32) + Send + Sync>,
    /// How long a version started by an update is on trial (TRIAL_MS).
    pub trial_ms: i64,
    pub wait: Duration,
    pub poll: Duration,
    /// Date.now().
    pub now: Callback<i64>,
}

#[derive(Default)]
struct UpdateState {
    progress: Option<DaemonUpdateInfoProgress>,
    failed: Option<DaemonUpdateInfoFailed>,
    installed: Vec<String>,
    previous: Option<String>,
    rolled_back: Option<DaemonUpdateInfoRolledBack>,
    /// This version's trial, when it was started by an update as the service and is not confirmed yet.
    trial: Option<Trial>,
}

fn progress(version: &str, step: DaemonUpdateStep, at: i64) -> DaemonUpdateInfoProgress {
    DaemonUpdateInfoProgress {
        at: Int(at),
        step,
        version: version.into(),
    }
}

fn step_log(step: DaemonUpdateStep) -> &'static str {
    match step {
        DaemonUpdateStep::Install => "installing",
        DaemonUpdateStep::Check => "checking",
        DaemonUpdateStep::Wait => "waiting for the inputs still to be typed",
        DaemonUpdateStep::Restart => "switched; ending so that the service starts it",
        DaemonUpdateStep::Trial | DaemonUpdateStep::Unrecognized => "on trial",
    }
}

fn info_without_update(reason: &str, command: Option<String>) -> DaemonUpdateInfo {
    DaemonUpdateInfo {
        can_update: false,
        command,
        failed: None,
        installed: None,
        previous: None,
        progress: None,
        reason: Some(reason.into()),
        rolled_back: None,
        trial_ms: None,
    }
}

/// What a gasho-daemon that cannot be updated (built from a clone) tells the Gasho server.
pub fn repo_info() -> DaemonUpdateInfo {
    info_without_update(
        "リポジトリの clone からビルドして動かしているので、Gasho からは更新できません。git pull してビルドし直してから、gasho-daemon を動かし直してください。",
        None,
    )
}

fn result(ok: bool, error: Option<String>) -> CommandResult {
    CommandResult {
        account: None,
        automation_id: None,
        automation_runs: None,
        changes: None,
        cloneable: None,
        github_error: None,
        github_refs: None,
        resolved_git_hub_refs: None,
        folders: None,
        gone: None,
        conflict: None,
        ended: None,
        error,
        heading_id: None,
        history: None,
        in_use: None,
        login: None,
        stopped_turns: None,
        needs_trust: None,
        ok,
        path: None,
        queued: None,
        scheduled_id: None,
        session_id: None,
        setup_tools: None,
        skills: None,
        trust_warnings: None,
        unapplied: None,
        warning: None,
        written: None,
    }
}

/// The update of this gasho-daemon from Gasho: whether it can be, the one under way, and this version's trial.
pub struct Updater {
    o: UpdaterOptions,
    state: Mutex<UpdateState>,
}

impl Updater {
    pub fn new(o: UpdaterOptions) -> std::sync::Arc<Updater> {
        std::sync::Arc::new(Updater {
            o,
            state: Mutex::new(UpdateState::default()),
        })
    }

    pub fn layout(&self) -> &Layout {
        &self.o.setup.layout
    }

    fn now(&self) -> i64 {
        (self.o.now)()
    }

    fn managed(&self) -> bool {
        matches!(self.o.setup.install, Install::Managed { .. })
    }

    /// How long a version started by an update is on trial.
    pub fn trial_ms(&self) -> i64 {
        self.o.trial_ms
    }

    /// Reads the versions installed beside this one, the one it replaced, its trial and what went back by itself.
    pub fn load(&self) {
        if !self.managed() {
            return;
        }
        let layout = self.layout();
        let version = &self.o.version;
        let installed = installed_versions(layout, &self.o.node);
        let trial = read_trial(&layout.trial_file);
        let record = read_record(&layout.update_file);
        let back = read_record(&layout.rollback_file);
        let mut s = self.state.lock().unwrap();
        // Only the service's process counts its starts (start_on_trial); one started by hand is not on trial.
        s.trial = trial.filter(|t| self.o.setup.service && &t.to == version);
        let from = s
            .trial
            .as_ref()
            .map(|t| t.from.clone())
            .or_else(|| record.filter(|r| &r.to == version).map(|r| r.from));
        s.previous = from.filter(|f| installed.contains(f));
        s.installed = installed;
        s.rolled_back = back
            .filter(|b| &b.to == version && self.now() - b.at < ROLLBACK_SHOWN_MS)
            .map(|b| DaemonUpdateInfoRolledBack {
                at: Int(b.at),
                error: b.error,
                from: b.from,
                to: b.to,
            });
        if let Some(t) = &s.trial
            && s.progress.is_none()
        {
            s.progress = Some(progress(version, DaemonUpdateStep::Trial, t.at));
        }
    }

    /// Whether this version is on trial (just started by an update).
    pub fn on_trial(&self) -> bool {
        self.state.lock().unwrap().trial.is_some()
    }

    pub fn info(&self) -> DaemonUpdateInfo {
        if let Install::Repo { .. } = &self.o.setup.install {
            return repo_info();
        }
        if !self.o.setup.service {
            return info_without_update(
                "常駐させずに動かしているので、Gasho からは更新できません。working server でこのコマンドを実行すると、常駐させて Gasho から更新できるようになります。",
                Some(install_command()),
            );
        }
        let s = self.state.lock().unwrap();
        let installed: Vec<String> = s.installed.iter().filter(|v| **v != self.o.version).cloned().collect();
        DaemonUpdateInfo {
            can_update: true,
            command: None,
            failed: s.failed.clone(),
            installed: (!installed.is_empty()).then_some(installed),
            previous: s.previous.clone(),
            progress: s.progress.clone(),
            reason: None,
            rolled_back: s.rolled_back.clone(),
            trial_ms: Some(Int(self.trial_ms())),
        }
    }

    /// Begins an update to `version` (or back to it); the result says whether it has begun.
    pub fn start(self: &std::sync::Arc<Self>, version: &str) -> CommandResult {
        let info = self.info();
        if !info.can_update {
            return result(
                false,
                Some(info.reason.unwrap_or_else(|| "Gasho からは更新できません。".into())),
            );
        }
        if !is_version(version) {
            return result(false, Some("版の指定が正しくありません。".into()));
        }
        if version == self.o.version {
            return result(false, Some(format!("すでに {version} で動いています。")));
        }
        {
            let mut s = self.state.lock().unwrap();
            if let Some(p) = &s.progress
                && p.step != DaemonUpdateStep::Trial
            {
                return result(false, Some(format!("{} に更新している途中です。", p.version)));
            }
            s.failed = None;
        }
        // At once, as the TypeScript one does before its first await: a second start is refused meanwhile.
        self.step(version, DaemonUpdateStep::Install);
        let me = self.clone();
        let version = version.to_string();
        tokio::spawn(async move { me.run(&version).await });
        result(true, None)
    }

    fn step(&self, version: &str, step: DaemonUpdateStep) {
        self.state.lock().unwrap().progress = Some(progress(version, step, self.now()));
        crate::log!("update to {version}: {}", step_log(step));
        (self.o.changed)();
    }

    async fn run(&self, version: &str) {
        if let Err(error) = self.try_update(version).await {
            crate::log!("update to {version} failed: {error}");
            {
                let mut s = self.state.lock().unwrap();
                s.progress = s
                    .trial
                    .as_ref()
                    .map(|t| progress(&self.o.version, DaemonUpdateStep::Trial, t.at));
                s.failed = Some(DaemonUpdateInfoFailed {
                    at: Int(self.now()),
                    error: shown(&error),
                    version: version.into(),
                });
            }
            (self.o.changed)();
        }
    }

    async fn try_update(&self, version: &str) -> Result<(), String> {
        let (layout, node) = (self.layout(), &self.o.node);
        let dir = install_version(layout, version, node, &self.o.releases).await?;
        // A service's file of the form before runs lib/cli.js alone: the version would neither start nor go back.
        if !cli_in(&dir).exists() {
            self.check_service_starts_binary(version)?;
        }
        self.step(version, DaemonUpdateStep::Check);
        check_version(&dir, version, node).await?;
        self.load();
        self.wait_for_inputs(version).await?;
        // A version still on trial is replaced as if it had been confirmed: it is the one the new version came from.
        switch_on_trial(layout, &self.o.version, version, self.now()).map_err(|e| e.to_string())?;
        self.state.lock().unwrap().trial = None;
        self.step(version, DaemonUpdateStep::Restart);
        tokio::time::sleep(EXIT_DELAY).await;
        (self.o.exit)(UPDATE_EXIT_CODE);
        Ok(())
    }

    /// Ends this version's trial once it has been up for a while and its check passed (Daemon): what went back by
    /// itself before is forgotten, and the versions no longer needed are removed.
    pub async fn confirm(&self) {
        if !self.on_trial() {
            return;
        }
        let layout = self.layout();
        // Not the trial of a version an update under way has just switched to.
        if read_trial(&layout.trial_file).is_some_and(|t| t.to == self.o.version) {
            let _ = std::fs::remove_file(&layout.trial_file);
        }
        let _ = std::fs::remove_file(&layout.rollback_file);
        let _ = std::fs::remove_file(&layout.last_error_file);
        {
            let mut s = self.state.lock().unwrap();
            s.trial = None;
            if s.progress.as_ref().is_some_and(|p| p.step == DaemonUpdateStep::Trial) {
                s.progress = None;
            }
        }
        crate::log!("{} started well; it is no longer on trial", self.o.version);
        self.load();
        (self.o.changed)();
        self.settle_service();
        // Confirmed already: a folder that cannot be removed is no reason to end this version.
        self.prune().await;
    }

    /// As the service and not on trial (confirmed, or started without one): a launchd agent of the form before
    /// (SERVICE_SCRIPT on current), as `service install` wrote it, is rewritten to start the copy (setup::copy_plist_of),
    /// the file before kept as <file>.bak. launchd reads it when it loads the agent again (the next login, `gasho-daemon
    /// service install`); the agent loaded now goes on starting current's gasho-daemon, which runs the copy (main.rs).
    /// Not on trial, so that a version on trial that goes back to one that does not know the copy's form (1.110.0 and
    /// older, the TypeScript one) leaves it the file it was updated with; nor without the copy, which launchd could not
    /// start; nor during an update.
    pub fn settle_service(&self) {
        let Some(file) = self.o.setup.service_file.as_deref() else {
            return;
        };
        if !self.o.setup.service || !self.managed() || self.on_trial() {
            return;
        }
        // An update under way leaves it to the version it goes to.
        if self
            .state
            .lock()
            .unwrap()
            .progress
            .as_ref()
            .is_some_and(|p| p.step != DaemonUpdateStep::Trial)
        {
            return;
        }
        let layout = self.layout();
        if !crate::install::executable(&layout.service_copy) {
            return;
        }
        let Ok(before) = std::fs::read_to_string(file) else {
            return;
        };
        let Some(after) = crate::setup::copy_plist_of(&before, layout) else {
            return;
        };
        let mut bak = file.as_os_str().to_os_string();
        bak.push(".bak");
        match write_whole(Path::new(&bak), before.as_bytes()).and_then(|_| write_whole(file, after.as_bytes())) {
            Ok(()) => crate::log!(
                "rewrote {} to start {} (the file before is {}); launchd starts it from when it loads the agent again (the next login, or gasho-daemon service install)",
                file.display(),
                layout.service_copy.display(),
                Path::new(&bak).display()
            ),
            Err(e) => crate::log!("could not rewrite {}: {e}", file.display()),
        }
    }

    fn check_service_starts_binary(&self, version: &str) -> Result<(), String> {
        let file = self.o.setup.service_file.as_deref();
        let text = file.and_then(|f| std::fs::read_to_string(f).ok());
        if text.is_some_and(|t| {
            matches!(
                service_form(&t, self.layout()),
                Some(ServiceForm::Script | ServiceForm::Copy | ServiceForm::Current)
            )
        }) {
            return Ok(());
        }
        Err(format!(
            "gasho-daemon {version} には lib/cli.js が無いので、この working server の常駐の設定（{}）では起動できません。working server で {} を実行してから、もう一度更新してください。",
            file.map_or_else(|| "不明".into(), |f| f.display().to_string()),
            install_command()
        ))
    }

    /// On trial, why this version is ending (a panic, a failure to start): its next start goes back to the version
    /// before, with it.
    pub fn record_failure(&self, message: &str) {
        if self.on_trial() {
            record_failure(self.layout(), &self.o.version, message, self.now());
        }
    }

    /// On trial, a stop (SIGTERM, a restart of the machine) is not a failure: the next start tries this version again.
    pub fn stopped_on_trial(&self) {
        if self.on_trial() {
            stopped_on_trial(self.layout(), &self.o.version);
        }
    }

    /// Waits until no input is left to type (they would be lost with the restart); gives up after a while.
    async fn wait_for_inputs(&self, version: &str) -> Result<(), String> {
        let until = tokio::time::Instant::now() + self.o.wait;
        let mut n = (self.o.waiting)();
        if n == 0 {
            return Ok(());
        }
        self.step(version, DaemonUpdateStep::Wait);
        while n > 0 {
            if tokio::time::Instant::now() >= until {
                return Err(format!(
                    "送るのを待っている入力が {n} 件残っているので、更新をやめました。入力が送られてから、もう一度更新してください。"
                ));
            }
            tokio::time::sleep(self.o.poll).await;
            n = (self.o.waiting)();
        }
        Ok(())
    }

    /// Removes the folders of the versions no longer needed: all but the running one, the one to go back to, and those
    /// a running process uses; and what an update left half-done. Returns the versions removed.
    pub async fn prune(&self) -> Vec<String> {
        let Some(list) = list_processes().await else {
            return Vec::new();
        };
        self.prune_with(&list)
    }

    pub fn prune_with(&self, processes: &str) -> Vec<String> {
        if !self.managed() || self.state.lock().unwrap().progress.is_some() {
            return Vec::new();
        }
        let layout = self.layout();
        let mut keep = versions_in(layout, processes);
        keep.insert(self.o.version.clone());
        if let Some(p) = self.state.lock().unwrap().previous.clone() {
            keep.insert(p);
        }
        if let Some(c) = current_version(layout) {
            keep.insert(c);
        }
        let mut removed = Vec::new();
        let names: Vec<String> = std::fs::read_dir(&layout.versions)
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        for name in names {
            // Left by an update that did not finish (none is under way now).
            let leftover = name.starts_with('.');
            if !leftover && (!is_version(&name) || keep.contains(&name)) {
                continue;
            }
            let path = layout.versions.join(&name);
            let gone = if path.is_dir() && !path.is_symlink() {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            if let Err(e) = gone {
                crate::log!("could not remove the versions no longer used: {}: {e}", path.display());
                continue;
            }
            if !leftover {
                removed.push(name);
            }
        }
        if !removed.is_empty() {
            crate::log!("removed the versions no longer used: {}", removed.join(", "));
            self.load();
            (self.o.changed)();
        }
        removed
    }
}

#[cfg(all(test, unix))]
mod tests;
