// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The line of a panic, which the release builds of gasho-daemon end at (panic = "abort").
use std::panic::PanicHookInfo;

use crate::write::global;

/// From now on, a panic is written to the program's own log (`global`), with where and why, after what the hook before
/// this one does with it.
///
/// Writing it waits for nothing that the thread that panicked may hold: it goes to the end of the file that is open, by
/// the system's clock, and if the redactor cannot be had, without the why. What the hook before does is its own: one that
/// waits keeps this one from being reached.
pub fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        if let Some(log) = global() {
            let place = info.location().map_or_else(|| "?".into(), ToString::to_string);
            log.panicked(&place, without_quoted(reason(info)));
        }
    }));
}

fn reason<'a>(info: &'a PanicHookInfo) -> &'a str {
    let payload = info.payload();
    let text = payload.downcast_ref::<&str>().copied();
    text.or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("?")
}

/// The reason without the text that could not be cut where it was asked to: std quotes it, and it may be a
/// conversation's.
fn without_quoted(reason: &str) -> &str {
    let of_a_text = ["byte index ", "start byte index ", "end byte index ", "begin "];
    if !of_a_text.iter().any(|s| reason.starts_with(s)) {
        return reason;
    }
    let quoted = [" of `", " when slicing `"].iter().filter_map(|s| reason.find(s));
    &reason[..quoted.min().unwrap_or(reason.len())]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Level, Line, Log, Options, set_global};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const DIR: &str = "GASHO_LOG_TEST_PANIC_DIR";
    const HELD: &str = "GASHO_LOG_TEST_PANIC_HELD";

    // The release build of gasho-daemon ends at a panic, after its hooks: one that waits for a lock that the thread
    // itself has would keep it from ending, and from noting that the version on trial failed
    // (daemon/src/daemon/trial.rs).
    #[test]
    fn a_panic_while_the_log_is_held_is_written_and_the_hook_after_it_runs() {
        if let Some(dir) = std::env::var_os(DIR).map(std::path::PathBuf::from) {
            let log = Log::open(Options::new(&dir));
            log.write(Level::Info, "x", "before");
            set_global(log.clone());
            install_panic_hook();
            // As the hook of a version on trial: the one before it, and then its own.
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                previous(info);
                std::fs::write(dir.join("ran"), "").unwrap();
                // What panic = "abort" does after the hooks.
                std::process::abort();
            }));
            let _log = log.hold();
            let _secrets = (std::env::var(HELD).unwrap() == "secrets").then(|| log.redactor().hold());
            panic!("while it was held");
        }
        for held in ["log", "secrets"] {
            let tmp = tempfile::tempdir().unwrap();
            let name = module_path!().split_once("::").unwrap().1;
            let name = format!("{name}::a_panic_while_the_log_is_held_is_written_and_the_hook_after_it_runs");
            let mut child = {
                let _alone = crate::step::alone();
                Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", &name])
                    .env(DIR, tmp.path())
                    .env(HELD, held)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap()
            };
            let until = Instant::now() + Duration::from_secs(60);
            let ended = loop {
                if let Some(status) = child.try_wait().unwrap() {
                    break status;
                }
                if Instant::now() > until {
                    child.kill().unwrap();
                    panic!("the panic did not end ({held})");
                }
                std::thread::sleep(Duration::from_millis(20));
            };
            assert!(!ended.success());
            assert!(tmp.path().join("ran").exists(), "{held}");
            let files = std::fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().path());
            let held_lines: String = files
                .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
                .map(|p| std::fs::read_to_string(p).unwrap())
                .collect();
            let lines: Vec<Line> = held_lines.lines().filter_map(Line::parse).collect();
            assert_eq!(lines.len(), 2, "{held_lines}");
            assert_eq!((lines[1].level, lines[1].from.as_str()), (Level::Error, "panic"));
            assert!(lines[1].text.contains("panic.rs:"), "{}", lines[1].text);
            // Without the secrets, why cannot be told.
            assert_eq!(
                lines[1].text.ends_with(": while it was held"),
                held == "log",
                "{}",
                lines[1].text
            );
        }
    }

    #[test]
    fn the_text_that_was_cut_is_not_told() {
        for (said, want) in [
            (
                "byte index 1 is not a char boundary; it is inside 'あ' (bytes 0..3) of `あの話`",
                "byte index 1 is not a char boundary; it is inside 'あ' (bytes 0..3)",
            ),
            (
                "begin <= end (4 <= 1) when slicing `what was said`",
                "begin <= end (4 <= 1)",
            ),
            ("no such part of `x`", "no such part of `x`"),
        ] {
            assert_eq!(without_quoted(said), want);
        }
    }
}
