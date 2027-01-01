// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use gasho_os::fs::is_program;

use super::*;
use crate::release::fake::{Answer, Server, sha256};

/// A zip of `files` (name, mode, contents), every second one stored rather than deflated.
pub(in crate::browser) fn zip_of(files: &[(&str, u32, &[u8])]) -> Vec<u8> {
    let (mut out, mut list) = (Vec::new(), Vec::new());
    for (n, (name, mode, body)) in files.iter().enumerate() {
        let stored = n % 2 == 1;
        let packed = if stored {
            body.to_vec()
        } else {
            let mut z = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
            z.write_all(body).unwrap();
            z.finish().unwrap()
        };
        let local = out.len() as u32;
        // Version, flags, method, time, date, CRC (not read), sizes and the name's length, the same in both heads.
        let mut both = Vec::new();
        for v in [20u16, 0, if stored { 0 } else { 8 }, 0, 0] {
            both.extend(v.to_le_bytes());
        }
        for v in [0, packed.len() as u32, body.len() as u32] {
            both.extend(v.to_le_bytes());
        }
        both.extend((name.len() as u16).to_le_bytes());
        both.extend(0u16.to_le_bytes());
        out.extend(b"PK\x03\x04");
        out.extend(&both);
        out.extend(name.as_bytes());
        out.extend(&packed);
        list.extend(b"PK\x01\x02\x14\x03");
        list.extend(&both);
        // The comment's length, the disk and the inner attributes.
        list.extend([0; 6]);
        list.extend((mode << 16).to_le_bytes());
        list.extend(local.to_le_bytes());
        list.extend(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend(&list);
    out.extend(b"PK\x05\x06\0\0\0\0");
    for _ in 0..2 {
        out.extend((files.len() as u16).to_le_bytes());
    }
    out.extend((list.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend([0, 0]);
    out
}

pub(in crate::browser) fn served(zip: &[u8]) -> (Server, Download) {
    let server = Server::start();
    server.answer("/c.zip", Answer::Body(zip.to_vec()));
    let d = Download {
        url: format!("{}/c.zip", server.base),
        asset: Asset {
            file: "c.zip".into(),
            sha256: sha256(zip),
            size: zip.len() as u64,
        },
        version: "9.9".into(),
    };
    (server, d)
}

fn names(dir: &Path) -> Vec<String> {
    let mut n: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    n.sort();
    n
}

const SCRIPT: &[u8] = b"#!/bin/sh\necho hi\n";

// 4rtofl/Gasho.Daemon#429, 8
#[test]
fn a_chromium_that_does_not_match_its_hash_is_not_put_in_place() {
    // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
    if !crate::util::test_is_alone(
        module_path!(),
        "a_chromium_that_does_not_match_its_hash_is_not_put_in_place",
    ) {
        return;
    }
    let zip = zip_of(&[("shell/chrome-headless-shell", 0o100_755, SCRIPT)]);
    let (_server, good) = served(&zip);
    let dir = tempfile::tempdir().unwrap();
    let mut other_hash = good.clone();
    other_hash.asset.sha256 = sha256(b"other");
    let mut other_size = good.clone();
    other_size.asset.size += 1;
    for d in [&other_hash, &other_size] {
        assert!(fetch(dir.path(), d, &mut |_| {}).is_err());
        assert_eq!(names(dir.path()), [""; 0]);
        assert_eq!(downloaded(dir.path(), d), None);
    }
    // The same one with its own hash is put in place, and runs.
    let mut told = Vec::new();
    let program = fetch(dir.path(), &good, &mut |n| told.push(n)).unwrap();
    assert_eq!(told.last(), Some(&good.asset.size));
    assert_eq!(downloaded(dir.path(), &good).as_ref(), Some(&program));
    let out = std::process::Command::new(&program).output().unwrap();
    assert_eq!(out.stdout, b"hi\n");
}

#[test]
fn a_new_version_takes_the_place_of_the_one_before_and_is_downloaded_once() {
    let zip = zip_of(&[
        ("shell/chrome-headless-shell", 0o100_755, SCRIPT),
        ("shell/icudtl.dat", 0o100_644, &[7; 5000]),
        ("shell/locales/ja.pak", 0o100_644, b"ja"),
    ]);
    let (server, d) = served(&zip);
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("8.0")).unwrap();
    std::fs::create_dir(dir.path().join(".download-left")).unwrap();
    fetch(dir.path(), &d, &mut |_| {}).unwrap();
    fetch(dir.path(), &d, &mut |_| {}).unwrap();
    assert_eq!(server.asked().len(), 1);
    assert_eq!(names(dir.path()), ["9.9"]);
    let put = dir.path().join("9.9");
    assert_eq!(names(&put), ["chrome-headless-shell", "icudtl.dat", "locales"]);
    assert_eq!(std::fs::read(put.join("icudtl.dat")).unwrap(), [7; 5000]);
    assert_eq!(std::fs::read(put.join("locales/ja.pak")).unwrap(), b"ja");
    assert!(!is_program(&put.join("icudtl.dat")));
}

#[test]
fn an_archive_that_would_write_elsewhere_or_holds_a_link_is_refused() {
    for (name, mode) in [
        ("shell/../../out", 0o100_644),
        ("/shell/out", 0o100_644),
        ("shell/link", 0o120_777),
    ] {
        let (_server, d) = served(&zip_of(&[(name, mode, b"x")]));
        let dir = tempfile::tempdir().unwrap();
        let into = dir.path().join("chromium");
        assert!(fetch(&into, &d, &mut |_| {}).is_err(), "{name}");
        assert_eq!(names(&into), [""; 0], "{name}");
        assert_eq!(names(dir.path()), ["chromium"], "{name}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_browser_in_path_is_found_and_one_from_a_snap_is_not() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let put = |d: &str, name: &str, body: &str| {
        let d = dir.path().join(d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(name), body).unwrap();
        std::fs::set_permissions(d.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
        d.join(name)
    };
    put("snap/bin", "chromium", "#!/bin/sh\n");
    put(
        "wrapped",
        "chromium-browser",
        "#!/bin/sh\nexec /snap/bin/chromium \"$@\"\n",
    );
    let path = |ds: &[&str]| {
        let ds: Vec<_> = ds.iter().map(|d| dir.path().join(d).display().to_string()).collect();
        ds.join(":")
    };
    // This machine's own, if it has one, comes first.
    let own = installed("", dir.path());
    assert_eq!(installed(&path(&["snap/bin", "wrapped"]), dir.path()), own);
    let edge = put("bin", "microsoft-edge", "#!/bin/sh\n");
    assert_eq!(
        installed(&path(&["snap/bin", "wrapped", "bin"]), dir.path()),
        own.or(Some(edge))
    );
}

// 4rtofl/Gasho.Daemon#429, 18: how a machine that bars the sandbox is known
#[test]
fn a_machine_that_bars_the_sandbox_is_known_by_its_settings() {
    let dir = tempfile::tempdir().unwrap();
    let sys = dir.path().join("sys");
    std::fs::create_dir_all(sys.join("kernel")).unwrap();
    std::fs::create_dir_all(sys.join("user")).unwrap();
    assert!(!bars_sandbox(dir.path()));
    for (name, open, barred) in [
        ("kernel/apparmor_restrict_unprivileged_userns", "0\n", "1\n"),
        ("kernel/unprivileged_userns_clone", "1\n", "0\n"),
        ("user/max_user_namespaces", "127000\n", "0\n"),
    ] {
        std::fs::write(sys.join(name), barred).unwrap();
        assert!(bars_sandbox(dir.path()), "{name}");
        std::fs::write(sys.join(name), open).unwrap();
        assert!(!bars_sandbox(dir.path()), "{name}");
    }
}
