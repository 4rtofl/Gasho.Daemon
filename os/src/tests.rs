// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What both systems must do alike: the same tests run on each.
use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use crate::ipc::blocking;
use crate::{fs, process, time};

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A program that runs for a minute, after one that it starts does too: the number of that one goes to `file`.
fn two_sleepers(file: &Path) -> Command {
    if cfg!(windows) {
        let mut c = Command::new("powershell.exe");
        let inner = format!(
            "$p = Start-Process -PassThru -WindowStyle Hidden ping.exe -ArgumentList '-n','60','127.0.0.1'; \
             Set-Content -Encoding ascii -Path '{}' -Value $p.Id; Start-Sleep 60",
            file.display()
        );
        c.args(["-NoProfile", "-NonInteractive", "-Command", &inner]);
        c
    } else {
        let mut c = Command::new("/bin/sh");
        c.arg("-c")
            .arg(format!("sleep 60 & echo $! >'{}'; wait", file.display()));
        c
    }
}

fn number_in(file: &Path) -> Option<i32> {
    std::fs::read_to_string(file).ok()?.trim().parse().ok()
}

#[test]
fn a_group_ends_with_what_its_first_process_started() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("pid");
    let mut child = process::spawn_group(&mut two_sleepers(&file)).unwrap();
    let pid = child.id() as i32;
    until("the second process", || number_in(&file).is_some());
    let second = number_in(&file).unwrap();
    assert!(process::is_alive(pid) && process::is_alive(second) && process::group_alive(pid));
    process::signal_group(pid, process::SIGTERM);
    let status = child.wait().unwrap();
    assert_eq!(process::signal_of(&status), Some(process::SIGTERM));
    until("the end of both", || {
        !process::is_alive(second) && !process::group_alive(pid)
    });
    // One that is gone is no matter.
    process::signal_group(pid, process::SIGKILL);
    process::signal(pid, process::SIGTERM);
}

#[test]
fn a_connection_carries_lines_both_ways_and_ends_when_one_side_closes() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("日本 語.sock");
    let nobody = blocking::LocalStream::connect(&socket).err().unwrap();
    assert_eq!(nobody.kind(), std::io::ErrorKind::NotFound);
    let listener = blocking::LocalListener::bind(&socket).unwrap();
    assert!(
        blocking::LocalListener::bind(&socket).is_err(),
        "a path is one listener's"
    );
    let server = std::thread::spawn(move || {
        for _ in 0..3 {
            let (mut c, _) = listener.accept().unwrap();
            let mut buf = [0u8; 5];
            c.read_exact(&mut buf).unwrap();
            c.write_all(&buf).unwrap();
            c.write_all(&vec![b'x'; 200_000]).unwrap();
            c.shutdown(std::net::Shutdown::Write).unwrap();
        }
    });
    for _ in 0..3 {
        let mut c = blocking::LocalStream::connect(&socket).unwrap();
        // A read waits on one clone while the other writes.
        let mut reading = c.try_clone().unwrap();
        let read = std::thread::spawn(move || {
            let mut all = Vec::new();
            reading.read_to_end(&mut all).unwrap();
            all
        });
        std::thread::sleep(Duration::from_millis(50));
        c.write_all(b"hello").unwrap();
        let all = read.join().unwrap();
        assert_eq!((&all[..5], all.len()), (&b"hello"[..], 200_005));
    }
    server.join().unwrap();
    // Its listener is gone, and what it left is there: nobody listens.
    let refused = blocking::LocalStream::connect(&socket).err().unwrap();
    assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
}

#[test]
fn a_read_waits_no_longer_than_told() {
    let (a, _b) = blocking::LocalStream::pair().unwrap();
    a.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    let e = (&a).read(&mut [0u8; 8]).unwrap_err();
    assert!(matches!(
        e.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ));
}

#[cfg(feature = "tokio")]
mod with_tokio {
    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    use crate::{ipc, unix_socket};

    #[tokio::test]
    async fn a_pair_carries_lines_both_ways() {
        let (a, b) = ipc::LocalStream::pair().unwrap();
        let ((a_read, mut a_write), (b_read, mut b_write)) = (a.into_split(), b.into_split());
        a_write.write_all(b"to b\n").await.unwrap();
        b_write.write_all(b"to a\n").await.unwrap();
        let (mut a_lines, mut b_lines) = (BufReader::new(a_read).lines(), BufReader::new(b_read).lines());
        let heard = async { (a_lines.next_line().await.unwrap(), b_lines.next_line().await.unwrap()) };
        let heard = tokio::time::timeout(Duration::from_secs(10), heard).await.unwrap();
        assert_eq!(heard, (Some("to a".into()), Some("to b".into())));
    }

    #[tokio::test]
    async fn a_connection_carries_lines_both_ways_and_ends_when_one_side_closes() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("a.sock");
        let listener = ipc::LocalListener::bind(&socket).unwrap();
        tokio::spawn(async move {
            while let Ok((c, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (read, mut write) = c.into_split();
                    let mut lines = BufReader::new(read).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if line == "end" {
                            break;
                        }
                        write.write_all(format!("{line}!\n").as_bytes()).await.unwrap();
                    }
                    write.write_all(&vec![b'x'; 200_000]).await.unwrap();
                    let _ = write.shutdown().await;
                });
            }
        });
        let all = (0..20).map(|n| {
            let socket = socket.clone();
            tokio::spawn(async move {
                let c = ipc::LocalStream::connect(&socket).await.unwrap();
                let (read, mut write) = c.into_split();
                let mut read = BufReader::new(read);
                let mut line = String::new();
                write.write_all(format!("{n}\n").as_bytes()).await.unwrap();
                read.read_line(&mut line).await.unwrap();
                assert_eq!(line, format!("{n}!\n"));
                write.write_all(b"end\n").await.unwrap();
                let mut rest = Vec::new();
                read.read_to_end(&mut rest).await.unwrap();
                assert_eq!(rest.len(), 200_000);
            })
        });
        for one in all.collect::<Vec<_>>() {
            one.await.unwrap();
        }
    }

    #[tokio::test]
    async fn an_accept_that_is_dropped_loses_no_connection() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("a.sock");
        let listener = ipc::LocalListener::bind(&socket).unwrap();
        for _ in 0..3 {
            assert!(
                tokio::time::timeout(Duration::from_millis(20), listener.accept())
                    .await
                    .is_err()
            );
        }
        let mut c = ipc::LocalStream::connect(&socket).await.unwrap();
        c.write_all(b"x").await.unwrap();
        let (mut s, _) = listener.accept().await.unwrap();
        assert_eq!(s.read_u8().await.unwrap(), b'x');
        // Dropped without a word, it ends the other's reading.
        drop(s);
        let n = tokio::time::timeout(Duration::from_secs(10), c.read(&mut [0u8; 4]))
            .await
            .unwrap();
        assert!(matches!(n, Ok(0) | Err(_)), "{n:?}");
    }

    // Codex's app-server listens on a Unix socket on Windows too.
    #[tokio::test]
    async fn a_unix_socket_carries_bytes_both_ways() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("c.sock");
        let e = unix_socket::UnixStream::connect(&socket).await.err().unwrap();
        assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
        let listener = unix_socket::UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (mut c, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 5];
            c.read_exact(&mut buf).await.unwrap();
            c.write_all(&buf).await.unwrap();
            c.shutdown().await.unwrap();
        });
        let mut c = unix_socket::UnixStream::connect(&socket).await.unwrap();
        c.write_all(b"hello").await.unwrap();
        let mut all = Vec::new();
        c.read_to_end(&mut all).await.unwrap();
        assert_eq!(all, b"hello");
        server.await.unwrap();
    }
}

#[test]
fn a_private_folder_and_what_is_made_in_it_are_this_users_alone() {
    let dir = tempfile::tempdir().unwrap();
    let inner = dir.path().join("a/b");
    fs::create_private_dir_all(&inner).unwrap();
    fs::create_private_dir_all(&inner).unwrap();
    assert!(fs::create_private_dir(&inner).is_err());
    assert!(fs::is_private(&inner).unwrap() && fs::is_private(&dir.path().join("a")).unwrap());
    assert!(fs::is_own(&inner).unwrap());
    let file = inner.join("f");
    let mut o = std::fs::OpenOptions::new();
    fs::OpenPrivate::private(o.write(true).create_new(true))
        .open(&file)
        .unwrap();
    assert!(fs::is_private(&file).unwrap());
    // One that others may read until then.
    let open = dir.path().join("open");
    std::fs::write(&open, "x").unwrap();
    fs::make_private(&open).unwrap();
    assert!(fs::is_private(&open).unwrap());
    assert_eq!(std::fs::read_to_string(&open).unwrap(), "x");
}

/// A folder that everybody may read, and what is made in it too.
#[cfg(windows)]
fn public() -> tempfile::TempDir {
    let all = std::env::var_os("ProgramData").unwrap();
    tempfile::Builder::new().prefix("gasho-").tempdir_in(all).unwrap()
}

#[cfg(windows)]
#[test]
fn a_file_that_is_made_private_at_once_is_so_in_any_folder_and_with_a_path_of_any_length() {
    let dir = public();
    let deep = (0..10).fold(dir.path().to_path_buf(), |d, _| {
        d.join("a name of some thirty characters")
    });
    fs::create_private_dir_all(&deep).unwrap();
    for folder in [dir.path(), &deep] {
        let path = folder.join("f");
        let mut file = fs::create_private_file(&path).unwrap();
        file.write_all(b"one").unwrap();
        // It is written at the end, wherever it was read.
        std::io::Seek::rewind(&mut file).unwrap();
        file.write_all(b" two").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one two");
        assert!(fs::is_own_alone(&file).unwrap());
        let again = fs::create_private_file(&path).unwrap_err();
        assert_eq!(again.kind(), std::io::ErrorKind::AlreadyExists);
    }
}

#[cfg(windows)]
#[test]
fn a_folder_is_held_only_when_it_is_this_users_alone_and_stays_in_its_place_then() {
    let dir = public();
    let [open, mine, link, moved] = ["open", "mine", "link", "moved"].map(|name| dir.path().join(name));
    std::fs::create_dir(&open).unwrap();
    assert!(!fs::is_private(&open).unwrap());
    fs::create_private_dir(&mine).unwrap();
    fs::link_dir(&mine, &link).unwrap();
    for refused in [&open, &link] {
        let e = fs::hold_private_dir(refused).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}");
    }
    let held = fs::hold_private_dir(&mine).unwrap();
    assert!(std::fs::rename(&mine, &moved).is_err() && std::fs::remove_dir(&mine).is_err());
    std::fs::write(mine.join("f"), "x").unwrap();
    drop(held);
    // Whatever it is, when that is not asked.
    for any in [&open, &link, &mine] {
        let held = fs::hold_dir(any).unwrap();
        assert!(std::fs::rename(any, &moved).is_err());
        assert_eq!(fs::id_of(&held).unwrap(), fs::id_at(any).unwrap());
    }
    // Who only pins it does not keep it there, and knows it from the next of its name.
    let pinned = fs::pin(&mine).unwrap();
    std::fs::rename(&mine, &moved).unwrap();
    assert_eq!(fs::id_of(&pinned).unwrap(), fs::id_at(&moved).unwrap());
    std::fs::remove_dir_all(&moved).unwrap();
    fs::create_private_dir(&mine).unwrap();
    assert!(!fs::id_of(&pinned).is_ok_and(|id| id == fs::id_at(&mine).unwrap()));
}

#[test]
fn a_link_to_a_folder_leads_there_is_moved_and_goes_alone() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::real_path(dir.path()).unwrap().join("日本 語");
    for v in ["versions/1", "versions/2"] {
        std::fs::create_dir_all(root.join(v)).unwrap();
        std::fs::write(root.join(v).join("v"), v).unwrap();
    }
    let current = root.join("current");
    let aside = root.join("current.new");
    let read = || std::fs::read_to_string(current.join("v")).unwrap();
    fs::replace_link_dir(Path::new("versions/1"), &current, &aside).unwrap();
    assert_eq!(read(), "versions/1");
    assert!(current.symlink_metadata().unwrap().is_symlink());
    fs::replace_link_dir(Path::new("versions/2"), &current, &aside).unwrap();
    assert_eq!(read(), "versions/2");
    assert!(!aside.exists());
    assert_eq!(fs::real_path(&current).unwrap(), root.join("versions").join("2"));
    assert!(std::fs::read_link(&current).unwrap().ends_with("2"));
    fs::remove_link(&current).unwrap();
    assert!(current.symlink_metadata().is_err());
    assert!(root.join("versions/2/v").exists());
}

#[test]
fn a_file_is_told_from_another_by_what_it_is() {
    let dir = tempfile::tempdir().unwrap();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));
    std::fs::write(&a, "").unwrap();
    std::fs::write(&b, "").unwrap();
    let id = fs::id_at(&a).unwrap();
    assert_eq!(fs::id_of(&std::fs::File::open(&a).unwrap()).unwrap(), id);
    assert_ne!(fs::id_at(&b).unwrap(), id);
}

#[test]
fn the_local_time_and_back() {
    let now = 1_798_000_000;
    let mut tm = time::local(now).unwrap();
    assert_eq!(time::seconds(&mut tm), now);
    assert!(time::offset(now).unwrap().abs() <= 14 * 3600);
}

#[test]
fn random_bytes_differ_each_time() {
    let mut made = std::collections::HashSet::new();
    for _ in 0..100 {
        let mut b = [0u8; 16];
        crate::random::fill(&mut b);
        assert!(made.insert(b), "{b:?}");
    }
}
