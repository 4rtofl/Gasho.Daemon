// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-daemon's place in Windows, all of it the user's own (HKEY_CURRENT_USER, %LOCALAPPDATA%): gasho-daemon-service
// starts with the sign-in and keeps gasho-daemon running (service/src/main.rs), and `current` is on the PATH.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gasho_os::{fs, process, registry};

use crate::install::{Layout, binary_in, is_version};

/// Beside gasho-daemon in a release for Windows.
pub const SERVICE: &str = "gasho-daemon-service";
/// Its name in what starts with the sign-in.
const RUN_NAME: &str = "GashoDaemon";
/// gasho-daemon-service gives gasho-daemon 20 s to end.
const STOP_WAIT: Duration = Duration::from_secs(50);
/// How long a file that cannot be removed is tried again: a program that just ended, or one that looks for viruses, may
/// have it for a moment.
const REMOVE_WAIT: Duration = Duration::from_secs(10);
/// The service's files in gasho-daemon's folder, beside those of the layout (service/src/windows.rs, log_hint).
const SERVICE_FILES: [&str; 4] = ["service.json", "service.pid", "gasho-daemon.log", "gasho-daemon.log.1"];

/// The programs of a release, by their files.
pub fn programs() -> Vec<String> {
    [crate::install::PROGRAM, super::TERMINAL_HOST, SERVICE]
        .map(fs::program_file)
        .into()
}

/// Puts `current` on the user's PATH.
pub fn put_on_path(layout: &Layout, _home: &Path) -> Result<(), String> {
    let dir = layout.current.to_string_lossy().into_owned();
    let (path, expand) = user_path()?;
    if folders(&path).any(|d| same(d, &dir)) {
        println!("{dir} is on the PATH already");
        return Ok(());
    }
    let gap = if path.is_empty() || path.ends_with(';') {
        ""
    } else {
        ";"
    };
    match set_user_path(&format!("{path}{gap}{dir}"), expand) {
        Ok(()) => println!("added {dir} to the PATH; open a new terminal to use gasho-daemon"),
        Err(e) => println!(
            "could not add {dir} to the PATH: {e}; run {} instead",
            binary_in(&layout.current).display()
        ),
    }
    Ok(())
}

fn user_path() -> Result<(String, bool), String> {
    registry::read(registry::ENVIRONMENT, "Path")
        .map(|p| p.unwrap_or((String::new(), true)))
        .map_err(|e| format!("the user's PATH: {e}"))
}

fn set_user_path(path: &str, expand: bool) -> std::io::Result<()> {
    registry::write(registry::ENVIRONMENT, "Path", path, expand)?;
    registry::environment_changed();
    Ok(())
}

fn folders(path: &str) -> impl Iterator<Item = &str> {
    path.split(';').filter(|d| !d.is_empty())
}

fn same(a: &str, b: &str) -> bool {
    a.trim_end_matches('\\').eq_ignore_ascii_case(b.trim_end_matches('\\'))
}

/// Where the service's log is, for a message.
pub fn log_hint(_home: &Path) -> String {
    let log = crate::install::layout_of().root.join("gasho-daemon.log");
    format!("Get-Content -Tail 100 \"{}\"", log.display())
}

/// Has the sign-in start gasho-daemon-service with `file`, and (re)starts it now.
pub fn activate(file: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
    let program = crate::setup::service_argv(&text)
        .and_then(|argv| argv.into_iter().next())
        .ok_or_else(|| format!("{} does not say what to run", file.display()))?;
    let service = Path::new(&program).with_file_name(fs::program_file(SERVICE));
    if !service.is_file() {
        return Err(format!("{} is not there", service.display()));
    }
    registry::write(registry::RUN, RUN_NAME, &run_line(&service, file), false)
        .map_err(|e| format!("could not have the sign-in start gasho-daemon: {e}"))?;
    stop(file.parent().unwrap_or(Path::new("")))?;
    let mut c = std::process::Command::new(&service);
    c.arg(file).current_dir(crate::util::home_dir());
    process::spawn_apart(&c).map_err(|e| format!("{}: {e}", service.display()))?;
    Ok(())
}

fn run_line(service: &Path, file: &Path) -> String {
    format!("\"{}\" \"{}\"", service.display(), file.display())
}

/// The gasho-daemon-service that runs: it keeps service.pid from being written for as long as it does.
fn running(root: &Path) -> Option<i32> {
    let file = root.join("service.pid");
    match std::fs::OpenOptions::new().write(true).open(&file) {
        Ok(_) => None,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => std::fs::read_to_string(&file).ok()?.trim().parse().ok(),
    }
}

/// Ends gasho-daemon-service, and with it gasho-daemon. The sessions' terminals go on.
fn stop(root: &Path) -> Result<(), String> {
    let until = Instant::now() + STOP_WAIT;
    let Some(pid) = running(root) else { return Ok(()) };
    process::signal(pid, process::SIGTERM);
    while running(root).is_some() {
        if Instant::now() >= until {
            return Err(format!("{SERVICE} ({pid}) does not end"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(())
}

/// `uninstall`: takes away what `install` put in place, and the hooks in Claude Code's settings. The registration and
/// what gasho-daemon keeps beside it stay, and so does what is not gasho-daemon's in the folder it is installed in. While
/// a session's terminal runs from a version's folder, nothing is changed.
pub fn uninstall(layout: &Layout, hooks: &dyn Fn() -> Result<(), String>) -> Result<(), String> {
    if !layout.versions.is_dir() {
        return Err(format!("no gasho-daemon is installed in {}", layout.root.display()));
    }
    let terminals = terminals_of(layout)?;
    if terminals > 0 {
        return Err(format!(
            "{terminals} terminal(s) of Gasho's sessions still run; end the sessions first (gasho-daemon session list, gasho-daemon session remove <session>)"
        ));
    }
    registry::remove(registry::RUN, RUN_NAME).map_err(|e| format!("what starts with the sign-in: {e}"))?;
    println!("gasho-daemon does not start with the sign-in any more");
    stop(&layout.root)?;
    println!("stopped gasho-daemon");
    if let Err(e) = hooks() {
        println!("could not take the hooks out of Claude Code's settings: {e}");
    }
    let dir = layout.current.to_string_lossy().into_owned();
    let (path, expand) = user_path()?;
    if folders(&path).any(|d| same(d, &dir)) {
        let left: Vec<&str> = folders(&path).filter(|d| !same(d, &dir)).collect();
        set_user_path(&left.join(";"), expand).map_err(|e| format!("the user's PATH: {e}"))?;
        println!("took {dir} off the PATH");
    }
    let root = layout.root.as_path();
    let aside = put_aside(layout, &crate::install::this_program(), &std::env::temp_dir())?;
    let left = remove_layout(layout, aside.as_deref());
    if let Some(aside) = &aside {
        let empty = left.as_ref().is_ok_and(Vec::is_empty);
        remove_later(aside, (empty && aside.parent() == Some(root)).then_some(root));
    }
    let left = left?;
    if left.is_empty() {
        println!("removed {}", root.display());
    } else {
        println!("took gasho-daemon out of {}", root.display());
        println!(
            "left the folder, for what is not gasho-daemon's in it: {}",
            left.join(", ")
        );
    }
    Ok(())
}

/// Takes away what gasho-daemon put in its folder, and the folder when nothing else is in it: whoever chose it
/// (GASHO_DAEMON_HOME) may keep other things there. `aside` (put_aside) is left for remove_later. Gives the names of
/// what else is there.
fn remove_layout(layout: &Layout, aside: Option<&Path>) -> Result<Vec<String>, String> {
    let root = layout.root.as_path();
    let until = Instant::now() + REMOVE_WAIT;
    while let Err(e) = remove_own(layout) {
        if Instant::now() >= until {
            return Err(format!(
                "could not take all of gasho-daemon out of {}: {e}",
                root.display()
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let all = names_in(root).map_err(|e| format!("{}: {e}", root.display()))?;
    let waits = aside.filter(|a| a.parent() == Some(root)).and_then(Path::file_name);
    let left: Vec<String> = all.into_iter().filter(|n| waits.is_none_or(|w| *w != **n)).collect();
    if left.is_empty()
        && waits.is_none()
        && let Err(e) = std::fs::remove_dir(root)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        // A terminal may be in it.
        println!("left {}, which is empty: {e}", root.display());
    }
    Ok(left)
}

fn remove_own(layout: &Layout) -> Result<(), String> {
    let of = |path: &Path| {
        let path = path.display().to_string();
        move |e: std::io::Error| format!("{path}: {e}")
    };
    // The link, and nothing of where it leads. What is no link there is not gasho-daemon's.
    if layout.current.is_symlink() {
        fs::remove_link(&layout.current).map_err(of(&layout.current))?;
    }
    let versions = &layout.versions;
    for name in names_in(versions).map_err(of(versions))? {
        if is_of_a_version(&name) {
            let path = versions.join(name);
            remove_real(&path).map_err(of(&path))?;
        }
    }
    if versions.is_dir() && names_in(versions).map_err(of(versions))?.is_empty() {
        std::fs::remove_dir(versions).map_err(of(versions))?;
    }
    let records = [
        &layout.update_file,
        &layout.trial_file,
        &layout.rollback_file,
        &layout.last_error_file,
    ];
    let mut own: Vec<String> = records
        .iter()
        .filter_map(|f| Some(f.file_name()?.to_string_lossy().into_owned()))
        .chain(SERVICE_FILES.map(String::from))
        .collect();
    // What was there before as service.json (write_service_file) may be another program's.
    let bak = "service.json.bak";
    if std::fs::read_to_string(layout.root.join(bak)).is_ok_and(|text| starts_gasho_daemon(&text)) {
        own.push(bak.into());
    }
    for name in names_in(&layout.root).map_err(of(&layout.root))? {
        // `<file>.<process>.tmp`: of a file that was being written (self_update::write_whole).
        let whole = name
            .strip_suffix(".tmp")
            .and_then(|n| n.rsplit_once('.'))
            .filter(|(_, pid)| pid.parse::<u32>().is_ok())
            .map_or(name.as_str(), |(file, _)| file);
        let path = layout.root.join(&name);
        if own.iter().any(|o| o == whole) && path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            remove_real(&path).map_err(of(&path))?;
        }
    }
    Ok(())
}

/// Whether a name in `versions` is a version's, or of one being put together (self_update::staging_dir).
fn is_of_a_version(name: &str) -> bool {
    is_version(name)
        || name
            .strip_prefix('.')
            .and_then(|n| n.split_once('-'))
            .is_some_and(|(version, _)| is_version(version))
}

fn starts_gasho_daemon(service: &str) -> bool {
    let program = fs::program_file(crate::install::PROGRAM);
    crate::setup::service_argv(service)
        .and_then(|argv| argv.into_iter().next())
        .is_some_and(|p| Path::new(&p).file_name().is_some_and(|n| *n == *program))
}

/// The names in `dir`, in order. None where there is no such folder.
fn names_in(dir: &Path) -> std::io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut names = entries
        .map(|e| Ok(e?.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<Vec<String>>>()?;
    names.sort();
    Ok(names)
}

/// Removes a file, or a folder with what is in it. A link stays: gasho-daemon makes none but `current`.
fn remove_real(path: &Path) -> std::io::Result<()> {
    let m = path.symlink_metadata()?;
    if m.is_dir() {
        std::fs::remove_dir_all(path)
    } else if m.is_file() {
        std::fs::remove_file(path)
    } else {
        Ok(())
    }
}

/// How many terminals of sessions run from the folders of the versions.
fn terminals_of(layout: &Layout) -> Result<usize, String> {
    let real = fs::real_path(&layout.versions).map_err(|e| format!("{}: {e}", layout.versions.display()))?;
    let host = fs::program_file(super::TERMINAL_HOST);
    let all = process::running_programs().map_err(|e| format!("the processes: {e}"))?;
    Ok(all
        .lines()
        .map(Path::new)
        .filter(|p| p.starts_with(&real) && p.file_name().is_some_and(|n| *n == *host))
        .count())
}

/// Windows lets no program that runs be removed, but lets it be renamed: this one, when it is one of the versions', goes
/// into the temporary folder `temp`, or, where that is on another disk, to which nothing can be renamed, into the folder
/// that gasho-daemon is installed in.
fn put_aside(layout: &Layout, program: &Path, temp: &Path) -> Result<Option<PathBuf>, String> {
    let inside = |root: &Path| program.starts_with(root);
    if !inside(&layout.root) && !fs::real_path(&layout.root).is_ok_and(|r| inside(&r)) {
        return Ok(None);
    }
    let name = format!("gasho-daemon-removed-{}.exe", std::process::id());
    let to = |dir: &Path| {
        let aside = dir.join(&name);
        std::fs::rename(program, &aside).map(|()| aside)
    };
    to(temp)
        .or_else(|_| to(&layout.root))
        .map(Some)
        .map_err(|e| format!("{}: {e}", program.display()))
}

/// Removes `file` once this process has ended, and then the folder `root`, which holds nothing else (it stays when it
/// does).
fn remove_later(file: &Path, root: Option<&Path>) {
    let mut c = std::process::Command::new(process::power_shell());
    c.args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg(
            "Wait-Process -Id $env:GASHO_PID -ErrorAction SilentlyContinue; Remove-Item -LiteralPath $env:GASHO_FILE; \
             if ($env:GASHO_FOLDER) { [IO.Directory]::Delete($env:GASHO_FOLDER) }",
        )
        .env("GASHO_PID", std::process::id().to_string())
        .env("GASHO_FILE", file)
        .env("GASHO_FOLDER", root.unwrap_or(Path::new("")))
        .current_dir(std::env::temp_dir());
    let _ = process::spawn_apart(&c);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_sign_in_starts_is_quoted_and_a_folder_of_the_path_is_found_however_it_is_written() {
        assert_eq!(
            run_line(
                Path::new(r"C:\a b\gasho-daemon-service.exe"),
                Path::new(r"C:\a b\service.json")
            ),
            r#""C:\a b\gasho-daemon-service.exe" "C:\a b\service.json""#
        );
        assert!(same(r"C:\Users\Me\current\", r"c:\users\me\CURRENT"));
        assert!(!same(r"C:\Users\Me\current2", r"c:\users\me\current"));
        assert_eq!(folders(r"C:\a;;C:\b;").collect::<Vec<_>>(), [r"C:\a", r"C:\b"]);
    }

    /// What gasho-daemon puts in its folder `root`, with what an update that was cut off left.
    fn installed(root: &Path) -> Layout {
        let layout = crate::install::layout_in(root);
        for file in [
            "versions/1.27.2/gasho-daemon.exe",
            "versions/1.27.3/claude-plugin/skills/a/SKILL.md",
            "versions/.1.27.4-12-abc/gasho-daemon.exe",
            "versions/.1.27.4-12-abc.tar.gz",
            "update.json",
            "trial.json",
            "trial.json.123.tmp",
            "rollback.json",
            "last-error.json",
            "service.json",
            "service.pid",
            "gasho-daemon.log",
            "gasho-daemon.log.1",
        ] {
            put(&root.join(file), "");
        }
        let service = crate::setup::service_json(&[binary_in(&layout.current).display().to_string()], root);
        put(&root.join("service.json.bak"), &service);
        crate::self_update::switch_to(&layout, "1.27.3").unwrap();
        layout
    }

    fn put(file: &Path, text: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    // The review of 4rtofl/Gasho.Epic#1571: GASHO_DAEMON_HOME may be a folder that holds other things.
    #[test]
    fn a_folder_that_holds_nothing_else_goes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("daemon");
        let layout = installed(&root);
        assert_eq!(remove_layout(&layout, None), Ok(vec![]));
        assert!(!root.exists());
        // Taken away already.
        assert_eq!(remove_layout(&layout, None), Ok(vec![]));
    }

    #[test]
    fn what_is_not_gasho_daemons_stays_with_the_folder_it_is_in() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Tools");
        let elsewhere = dir.path().join("elsewhere");
        put(&elsewhere.join("keep.txt"), "kept");
        let layout = installed(&root);
        let theirs = [
            "notes.txt",
            "mine/deep/keep.txt",
            "versions/mine.txt",
            "versions/tools/keep.txt",
            // What was there as service.json before gasho-daemon came.
            "service.json.bak",
            "other.json.123.tmp",
        ];
        for file in theirs {
            put(&root.join(file), "kept");
        }
        fs::link_dir(&elsewhere, &root.join("link")).unwrap();

        let left = [
            "link",
            "mine",
            "notes.txt",
            "other.json.123.tmp",
            "service.json.bak",
            "versions",
        ];
        assert_eq!(remove_layout(&layout, None), Ok(left.map(String::from).into()));
        assert_eq!(names(&root), left);
        assert_eq!(names(&layout.versions), ["mine.txt", "tools"]);
        for file in theirs
            .map(|f| root.join(f))
            .into_iter()
            .chain([root.join("link/keep.txt")])
        {
            assert_eq!(std::fs::read_to_string(&file).unwrap(), "kept", "{}", file.display());
        }
    }

    #[test]
    fn current_is_taken_away_as_the_link_it_is_and_nothing_of_where_it_leads() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Tools");
        let elsewhere = dir.path().join("elsewhere");
        put(&elsewhere.join("keep.txt"), "kept");
        let layout = installed(&root);
        fs::replace_link_dir(&elsewhere, &layout.current, &root.join("aside")).unwrap();
        assert_eq!(remove_layout(&layout, None), Ok(vec![]));
        assert!(!root.exists());
        assert_eq!(names(&elsewhere), ["keep.txt"]);

        // A folder of that name is none that gasho-daemon made.
        put(&layout.current.join("keep.txt"), "kept");
        assert_eq!(remove_layout(&layout, None), Ok(vec!["current".into()]));
        assert_eq!(names(&layout.current), ["keep.txt"]);
    }

    #[test]
    fn a_program_that_cannot_go_to_the_temporary_folder_waits_in_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Tools");
        let layout = installed(&root);
        let program = layout.versions.join("1.27.2").join("gasho-daemon.exe");
        let temp = dir.path().join("temp");
        assert_eq!(
            put_aside(&layout, &dir.path().join("gasho-daemon.exe"), &temp),
            Ok(None)
        );
        // The temporary folder is on another disk, say: here it is not there.
        let aside = put_aside(&layout, &program, &temp).unwrap().unwrap();
        assert_eq!(aside.parent(), Some(root.as_path()));
        assert_eq!(remove_layout(&layout, Some(&aside)), Ok(vec![]));
        assert_eq!(names(&root), [aside.file_name().unwrap().to_string_lossy()]);

        std::fs::create_dir(&temp).unwrap();
        put(&program, "");
        let aside = put_aside(&layout, &program, &temp).unwrap().unwrap();
        assert_eq!(aside.parent(), Some(temp.as_path()));
        assert!(!program.exists());
    }

    #[test]
    fn a_service_is_running_only_while_it_holds_its_file() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(running(dir.path()), None);
        let file = dir.path().join("service.pid");
        // Left by one that ended.
        std::fs::write(&file, "1234").unwrap();
        assert_eq!(running(dir.path()), None);
        let held = std::fs::OpenOptions::new()
            .write(true)
            .share_mode(1)
            .open(&file)
            .unwrap();
        assert_eq!(running(dir.path()), Some(1234));
        drop(held);
        assert_eq!(running(dir.path()), None);
    }
}
