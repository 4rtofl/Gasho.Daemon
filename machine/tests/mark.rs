// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The mark of a machine (4rtofl/Gasho.Daemon#641, 4rtofl/Gasho.Senju#109). Every file is in a folder that is thrown
//! away: the mark of the machine the tests run on is neither read nor made.
use std::fs;
use std::path::Path;
use std::sync::{Arc, Barrier};

use gasho_machine::{host_of, mark, mark_file_in, os_name_in};
use gasho_protocol::MachineOs;

fn is_mark(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// Gasho.Daemon#641, 2; Gasho.Senju#109, 1
#[test]
fn whoever_comes_first_makes_it_and_everyone_after_reads_the_same() {
    let home = tempfile::tempdir().unwrap();
    // The folder is not there yet: neither gasho-hub nor gasho-daemon has run.
    let file = home.path().join(".local/share/gasho/machine-mark");
    let first = mark(&file).unwrap();
    assert!(is_mark(&first), "{first}");
    for _ in 0..3 {
        assert_eq!(mark(&file).unwrap(), first);
    }
    // Nothing else is left beside it.
    let left: Vec<_> = fs::read_dir(file.parent().unwrap()).unwrap().collect();
    assert_eq!(left.len(), 1, "{left:?}");
}

// Gasho.Senju#109, 1
#[test]
fn those_that_start_at_the_same_time_get_the_same() {
    for _ in 0..20 {
        let home = tempfile::tempdir().unwrap();
        let file = Arc::new(home.path().join("gasho/machine-mark"));
        let start = Arc::new(Barrier::new(8));
        let all: Vec<_> = (0..8)
            .map(|_| {
                let (file, start) = (file.clone(), start.clone());
                std::thread::spawn(move || {
                    start.wait();
                    mark(&file).unwrap()
                })
            })
            .collect();
        let marks: Vec<String> = all.into_iter().map(|t| t.join().unwrap()).collect();
        assert!(marks.iter().all(|m| *m == marks[0]), "{marks:?}");
    }
}

// Gasho.Daemon#641, 3: made of nothing of the machine, so that nothing of the machine can be read from it, nor
// guessed and compared: the same machine gives another one to another home.
#[test]
fn it_is_random_and_not_made_of_the_machine() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (a, b) = (
        mark(&a.path().join("machine-mark")).unwrap(),
        mark(&b.path().join("machine-mark")).unwrap(),
    );
    assert_ne!(a, b);
}

#[test]
fn what_is_no_mark_is_made_again_and_one_with_a_line_break_is_read() {
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("machine-mark");
    for broken in ["", "my-laptop\n", "0123456789ABCDEF0123456789ABCDEF"] {
        fs::write(&file, broken).unwrap();
        let made = mark(&file).unwrap();
        assert!(is_mark(&made), "{broken:?}: {made}");
        assert_eq!(mark(&file).unwrap(), made);
    }
    fs::write(&file, "0123456789abcdef0123456789abcdef\r\n").unwrap();
    assert_eq!(mark(&file).unwrap(), "0123456789abcdef0123456789abcdef");
}

#[cfg(unix)]
#[test]
fn only_the_person_reads_it() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("gasho/machine-mark");
    mark(&file).unwrap();
    assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
}

// Every program of a machine must look in the same place, whatever its environment besides the home folder is.
#[test]
fn the_file_is_under_the_home_folder_whatever_xdg_says() {
    let with = |vars: &'static [(&'static str, &'static str)]| {
        mark_file_in(|k| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| v.into()))
    };
    if cfg!(windows) {
        let file = with(&[
            ("LOCALAPPDATA", r"C:\Users\x\AppData\Local"),
            ("APPDATA", r"C:\Roaming"),
        ])
        .unwrap();
        assert_eq!(
            file,
            Path::new(r"C:\Users\x\AppData\Local")
                .join("gasho")
                .join("machine-mark")
        );
    } else {
        let file = with(&[("HOME", "/home/x"), ("XDG_DATA_HOME", "/elsewhere")]).unwrap();
        assert_eq!(file, Path::new("/home/x/.local/share/gasho/machine-mark"));
    }
    assert_eq!(with(&[]), None);
    assert_eq!(with(&[("HOME", ""), ("LOCALAPPDATA", "")]), None);
}

// Without a mark the machine is still told of, and nothing fails.
#[test]
fn a_mark_that_cannot_be_kept_is_left_out_and_the_os_is_told() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("file"), "").unwrap();
    let host = host_of(Some(&dir.path().join("file/gasho/machine-mark")));
    assert_eq!(host.mark, None);
    let os = match std::env::consts::OS {
        "macos" => Some(MachineOs::Macos),
        "linux" => Some(MachineOs::Linux),
        "windows" => Some(MachineOs::Windows),
        _ => None,
    };
    assert_eq!(host.os, os);
    assert_eq!(host_of(None), host);
    let host = host_of(Some(&dir.path().join("machine-mark")));
    assert!(host.mark.is_some_and(|m| is_mark(&m)));
}

#[test]
fn a_linux_is_named_by_its_os_release() {
    let name = |text: &str| os_name_in(text);
    assert_eq!(
        name("PRETTY_NAME=\"Ubuntu 24.04.3 LTS\"\nNAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\n").as_deref(),
        Some("Ubuntu")
    );
    assert_eq!(name("ID=arch\nNAME='Arch Linux'\n").as_deref(), Some("Arch Linux"));
    assert_eq!(name("NAME=Fedora\n").as_deref(), Some("Fedora"));
    for none in ["", "NAME=\n", "NAME=\"\"\n", "ID=x\n"] {
        assert_eq!(name(none), None, "{none:?}");
    }
    // What a person could have written there is kept short.
    assert_eq!(name(&format!("NAME={}\n", "x".repeat(500))).unwrap().len(), 60);
}
