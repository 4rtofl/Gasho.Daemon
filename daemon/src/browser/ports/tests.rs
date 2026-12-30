// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

#[test]
fn the_lists_of_the_systems_are_read() {
    assert_eq!(
        from_lsof("p10\ncnode\nf20\nn*:5173\nf21\nn[::1]:5173\np11\ncMy\\x20App\nf3\nn127.0.0.1:80\n"),
        [
            (5173, Some((10, "node".into()))),
            (5173, Some((10, "node".into()))),
            (80, Some((11, "My App".into()))),
        ]
    );
    #[cfg(not(target_os = "macos"))]
    {
        let line = |state: &str, uid: &str| {
            format!(
                "   0: 0100007F:1435 00000000:0000 {state} 00000000:00000000 00:00000000 00000000  {uid}        0 777 1 0 100 0"
            )
        };
        assert_eq!(listener(&line("0A", "1000"), "1000"), Some((5173, "777".into())));
        assert_eq!(listener(&line("01", "1000"), "1000"), None);
        assert_eq!(listener(&line("0A", "0"), "1000"), None);
    }
}

/// A process that holds `listener` and, when it is told to end, exits with whether anything has connected to it.
fn holder(listener: std::net::TcpListener) -> std::process::Child {
    use std::io::BufRead;
    use std::os::unix::process::CommandExt;
    let script = r#"$SIG{TERM} = sub {}; $| = 1; print "ready\n"; sleep 60;
            my $r = ""; vec($r, 0, 1) = 1; exit(select($r, undef, undef, 0) > 0 ? 1 : 0);"#;
    let mut child = std::process::Command::new("perl")
        .args(["-e", script])
        .stdin(std::os::fd::OwnedFd::from(listener))
        .stdout(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    out.read_line(&mut line).unwrap();
    assert_eq!(line, "ready\n");
    child
}

fn connected(mut child: std::process::Child) -> bool {
    // SAFETY: the child is this test's.
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    child.wait().unwrap().code() == Some(1)
}

// 4rtofl/Gasho.Daemon#429, 13: the port of another process is told, by its name, and nothing connects to it
#[tokio::test]
async fn a_port_a_process_listens_on_is_told_and_not_connected_to() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let ports = async |not: &[i32]| -> Vec<BrowserPort> {
        let mut p = listening(not).await.unwrap();
        p.retain(|p| p.port.0 == i64::from(port));
        p
    };
    // gasho-daemon's own is left out; then a child has it alone.
    assert_eq!(ports(&[]).await, []);
    let child = holder(listener);
    let told = ports(&[]).await;
    let hidden = ports(&[child.id() as i32]).await;
    assert!(!connected(child));
    assert_eq!(told.len(), 1);
    let name = told[0].process.as_deref().unwrap_or_default();
    assert!(name.starts_with("perl"), "{name}");
    assert_eq!(hidden, []);
    for w in listening(&[]).await.unwrap().windows(2) {
        assert!(w[0].port.0 < w[1].port.0);
    }
    // The holder does tell of a connection.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    let child = holder(listener);
    let _connection = std::net::TcpStream::connect(at).unwrap();
    assert!(connected(child));
}
