// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The files of the log of `gasho-daemon run` (docs/logs.md, 4rtofl/Gasho.Epic#2232), written by the crate gasho-log: what
// `log!` says (util.rs), with the secrets that gasho-daemon knows hidden, the start, the stop, and a panic. Every other
// command, and the relays of ACP, only print. `gasho-daemon logs` reads them, and daemon/logs.rs for the screens.
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use gasho_log::{Log, Mirror, Options, Redactor};

use crate::daemon::DAEMON_VERSION;
use crate::install::Install;
use crate::log;
use crate::util::KEPT_STDOUT;

/// The folder of the files, or `off` for none.
pub const ENV: &str = "GASHO_DAEMON_RUNLOG";
const APP: &str = "gasho-daemon";

/// Where the files go: as `given` (ENV) says; else beside the registration, when that was put elsewhere (`config`,
/// GASHO_DAEMON_CONFIG), so that a gasho-daemon of a test does not write among the files of the machine's own; else where
/// the system keeps logs.
fn folder(given: Option<OsString>, config: Option<OsString>, default: Option<PathBuf>) -> Option<PathBuf> {
    let set = |v: Option<OsString>| v.filter(|v| !v.is_empty());
    match set(given) {
        Some(off) if off == "off" => None,
        Some(dir) => Some(dir.into()),
        None => match set(config) {
            Some(file) => Some(Path::new(&file).parent()?.join("logs").join(APP)),
            None => default,
        },
    }
}

/// As the environment of this process says. None: the log is turned off, or there is no home folder to have it in.
fn own_folder() -> Option<PathBuf> {
    folder(
        std::env::var_os(ENV),
        std::env::var_os("GASHO_DAEMON_CONFIG"),
        gasho_log::default_dir(APP),
    )
}

/// `gasho-daemon logs`, with what follows that, whether a gasho-daemon runs or not.
pub fn print(args: &[String]) -> Result<(), String> {
    gasho_log::logs_command(own_folder().as_deref(), args)
}

/// Opens the log of this process. It starts a thread (which starts no process), so it is called once nothing changes the
/// environment any more. On a stdout that is a file (launchd's), which nothing ever cuts, only the start and the failures
/// are shown from then on; and in the words of the files of the log, also with those turned off.
pub fn open() {
    let redactor = Redactor::new();
    let on_file = gasho_log::stdout_is_file();
    if on_file {
        let _ = KEPT_STDOUT.set(redactor.clone());
    }
    let Some(dir) = own_folder() else { return };
    let log = Log::open(Options {
        mirror: Mirror::Stdout {
            prefix: "[gasho-daemon]",
            all: !on_file,
        },
        redactor,
        ..Options::new(dir)
    });
    gasho_log::set_global(log);
    gasho_log::install_panic_hook();
}

/// The line of the start, with the version.
pub fn started(install: &Install) {
    let how = match install {
        Install::Repo { .. } => "built from a clone",
        Install::Managed { .. } => "installed",
    };
    let line = format!(
        "gasho-daemon {DAEMON_VERSION} started (pid {}, {}, {how})",
        std::process::id(),
        crate::install::machine()
    );
    match gasho_log::global() {
        Some(log) => log.start(&line),
        None => crate::util::print_log(&line),
    }
}

/// The line of the stop, right before the process ends with `code`.
pub fn stopped(code: i32) {
    log!("gasho-daemon {DAEMON_VERSION} stopped (exit code {code})");
}

/// The line of the stop, right before this process runs gasho-daemon anew in its place (direct.rs).
pub fn stopped_to_run_anew() {
    log!("gasho-daemon {DAEMON_VERSION} stopped, to run anew");
}

/// Hides `secret` from here on, wherever a line has it.
pub fn hide(secret: &str) {
    if let Some(secrets) = gasho_log::global().map(Log::redactor).or(KEPT_STDOUT.get()) {
        secrets.add_secret(secret);
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::process::{Command, Stdio};

    use super::*;
    use crate::util::{aside, filed};

    #[test]
    fn the_folder_is_the_one_given_or_beside_a_registration_put_elsewhere_or_the_system_s() {
        let of = |given: &str, config: &str| folder(Some(given.into()), Some(config.into()), Some("/logs".into()));
        assert_eq!(of("", ""), Some("/logs".into()));
        assert_eq!(folder(None, None, Some("/logs".into())), Some("/logs".into()));
        assert_eq!(of("", "/t/daemon.json"), Some("/t/logs/gasho-daemon".into()));
        assert_eq!(of("/given", "/t/daemon.json"), Some("/given".into()));
        assert_eq!(of("off", "/t/daemon.json"), None);
        assert_eq!(folder(None, None, None), None);
    }

    // What is kept is not what was said in a conversation, in launchd's gasho-daemon.log as in the files of the log.
    #[test]
    fn a_stdout_that_is_a_file_has_its_lines_as_the_files_of_the_log_keep_them_and_a_pipe_as_before() {
        const HERE: &str = "GASHO_TEST_RUNLOG_STDOUT";
        if std::env::var_os(HERE).is_some() {
            open();
            hide("told-secret");
            log!("cannot read {}{} of told-secret", aside("Contoso"), filed(" (code 7)"));
            crate::log_local!("plugin x: failed to reach Contoso");
            return;
        }
        let module = module_path!().split_once("::").unwrap().1;
        let name = format!(
            "{module}::a_stdout_that_is_a_file_has_its_lines_as_the_files_of_the_log_keep_them_and_a_pipe_as_before"
        );
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("logs");
        for given in [logs.as_os_str(), "off".as_ref()] {
            let run = |stdout: Stdio| {
                let o = Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", &name, "--nocapture"])
                    .env(HERE, "1")
                    .env(ENV, given)
                    .stdout(stdout)
                    .output()
                    .unwrap();
                assert!(o.status.success(), "{o:?}");
                String::from_utf8(o.stdout).unwrap()
            };
            let file = dir.path().join("stdout");
            run(File::create(&file).unwrap().into());
            let said = std::fs::read_to_string(&file).unwrap();
            assert!(
                said.contains("[gasho-daemon] cannot read … (code 7) of …\n"),
                "{given:?}: {said}"
            );
            assert!(!said.contains("Contoso"), "{given:?}: {said}");

            let said = run(Stdio::piped());
            for line in ["cannot read Contoso of ", "plugin x: failed to reach Contoso"] {
                let line = format!("[gasho-daemon] {line}");
                assert!(said.contains(&line), "{given:?}: {said}");
            }
            assert!(!said.contains("(code 7)"), "{given:?}: {said}");
        }
    }
}
