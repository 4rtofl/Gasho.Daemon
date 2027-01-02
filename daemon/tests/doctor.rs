// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon doctor` as a person runs it, in a home of its own, where gasho-daemon is not registered.
#![cfg(unix)]

use std::path::Path;
use std::process::{Command, Stdio};

/// Written by another process, as write_program of src/util.rs does, for the other tests to start processes meanwhile.
fn write_exec(file: &Path, text: &str) {
    let done = Command::new("/bin/sh")
        .args(["-c", r#"printf '%s' "$2" > "$1" && chmod 755 "$1""#, "sh"])
        .arg(file)
        .arg(text)
        .status()
        .unwrap();
    assert!(done.success(), "{}", file.display());
}

/// What `doctor` says in `dir`, with its bin/ alone on PATH.
fn doctor(dir: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_gasho-daemon"))
        .arg("doctor")
        .env_clear()
        .env("HOME", dir)
        .env("PATH", dir.join("bin"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

// 4rtofl/Gasho.Daemon#489, 9
#[test]
fn doctor_neither_looks_for_nodejs_nor_warns_without_it() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("bin")).unwrap();
    let without = doctor(dir.path());
    // It did look at the rest.
    assert!(without.contains("Claude Code"), "{without}");
    assert!(!without.contains("Node.js"), "{without}");

    let ran = dir.path().join("ran");
    write_exec(
        &dir.path().join("bin/node"),
        &format!("#!/bin/sh\n: >'{}'\necho v24.0.0\n", ran.display()),
    );
    assert_eq!(doctor(dir.path()), without);
    assert!(!ran.exists());
}
