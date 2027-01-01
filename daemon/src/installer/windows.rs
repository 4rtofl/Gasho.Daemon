// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-daemon's place in Windows, all of it the user's own (HKEY_CURRENT_USER, %LOCALAPPDATA%): gasho-daemon-service
// starts with the sign-in and keeps gasho-daemon running (service/src/main.rs), and `current` is on the PATH.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gasho_os::{fs, process, registry};

use crate::install::{Layout, binary_in};

/// Beside gasho-daemon in a release for Windows.
pub const SERVICE: &str = "gasho-daemon-service";
/// Its name in what starts with the sign-in.
const RUN_NAME: &str = "GashoDaemon";
/// gasho-daemon-service gives gasho-daemon 20 s to end.
const STOP_WAIT: Duration = Duration::from_secs(50);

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
    process::spawn_apart(&mut c).map_err(|e| format!("{}: {e}", service.display()))?;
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
/// what gasho-daemon keeps beside it stay. While a session's terminal runs from a version's folder, nothing is changed.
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
    let aside = put_aside(layout)?;
    std::fs::remove_dir_all(&layout.root).map_err(|e| format!("{}: {e}", layout.root.display()))?;
    println!("removed {}", layout.root.display());
    if let Some(aside) = aside {
        remove_later(&aside);
    }
    Ok(())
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
/// into the temporary folder.
fn put_aside(layout: &Layout) -> Result<Option<PathBuf>, String> {
    let program = crate::install::this_program();
    let inside = |root: &Path| program.starts_with(root);
    if !inside(&layout.root) && !fs::real_path(&layout.root).is_ok_and(|r| inside(&r)) {
        return Ok(None);
    }
    let aside = std::env::temp_dir().join(format!("gasho-daemon-removed-{}.exe", std::process::id()));
    std::fs::rename(&program, &aside).map_err(|e| format!("{}: {e}", program.display()))?;
    Ok(Some(aside))
}

/// Removes the file once this process has ended. Left when that fails, it is in the temporary folder.
fn remove_later(file: &Path) {
    let mut c = std::process::Command::new(process::power_shell());
    c.args(["-NoProfile", "-NonInteractive", "-Command"])
        .arg("Wait-Process -Id $env:GASHO_PID -ErrorAction SilentlyContinue; Remove-Item -LiteralPath $env:GASHO_FILE")
        .env("GASHO_PID", std::process::id().to_string())
        .env("GASHO_FILE", file)
        .current_dir(std::env::temp_dir());
    let _ = process::spawn_apart(&mut c);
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
