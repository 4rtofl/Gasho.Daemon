// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

/// What a run told, once it ended.
#[derive(Debug, Default)]
struct Told {
    stdout: String,
    stderr: String,
    code: Option<i64>,
    error: Option<String>,
}

/// Runs whose agent is /bin/sh, run with the environment `SECRET=from-the-account` (and PATH), unless the session is
/// "logged-out": what they send comes out of the receiver.
fn runs(data_dir: &Path) -> (Arc<Runs>, mpsc::UnboundedReceiver<ToHost>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let of: RunOf = Arc::new(|session: String| {
        Box::pin(async move {
            if session == "logged-out" {
                return Err("ログインしていません。".to_string());
            }
            Ok(RunSpec {
                program: "/bin/sh".into(),
                env: vec![
                    ("PATH".into(), std::env::var("PATH").unwrap_or_default()),
                    ("SECRET".into(), "from-the-account".into()),
                ],
            })
        })
    });
    let send: SendFn = Arc::new(move |m| {
        let _ = tx.send(m);
    });
    (Runs::new("probe", of, data_dir.to_path_buf(), send), rx)
}

fn ask(id: i64, script: &str) -> RunAsk {
    RunAsk {
        id,
        session_id: "s1".into(),
        args: vec!["-c".into(), script.into()],
        cwd: None,
        stdin: false,
        timeout_ms: None,
    }
}

/// What the run `id` told until its run.exit (within 20 s).
async fn told(rx: &mut mpsc::UnboundedReceiver<ToHost>, id: i64) -> Told {
    let mut t = Told::default();
    let within = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(m) = rx.recv().await {
            match m {
                ToHost::RunOutput { data, id: i, stream } if i.0 == id => match stream {
                    ToHostStream::Stdout => t.stdout.push_str(&data),
                    _ => t.stderr.push_str(&data),
                },
                ToHost::RunExit { code, error, id: i } if i.0 == id => {
                    t.code = code.map(|c| c.0);
                    t.error = error;
                    return;
                }
                _ => {}
            }
        }
    });
    within.await.expect("no run.exit within 20 s");
    t
}

/// Whether the process `pid` is there.
fn alive(pid: i32) -> bool {
    // SAFETY: kill(2) with no signal only asks whether the process is there.
    unsafe { libc::kill(pid, 0) == 0 }
}

async fn gone(pid: i32) {
    for _ in 0..200 {
        if !alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{pid} is still there");
}

#[tokio::test]
async fn runs_the_agent_with_the_accounts_environment_in_the_plugins_folder_and_tells_its_output_and_end() {
    let dir = tempfile::tempdir().unwrap();
    let (runs, mut rx) = runs(dir.path());
    runs.start(ask(1, "echo \"$SECRET $PWD\"; echo なにか >&2; exit 3"));
    let t = told(&mut rx, 1).await;
    let here = dir.path().canonicalize().unwrap();
    assert_eq!(t.stdout, format!("from-the-account {}\n", here.display()));
    assert_eq!(t.stderr, "なにか\n");
    assert_eq!((t.code, t.error), (Some(3), None));
    assert_eq!(runs.running(), 0);

    // Nothing of gasho-daemon's own environment (its HOME), but what the account gives; in the folder asked for.
    runs.start(RunAsk {
        cwd: Some("/".into()),
        ..ask(2, "echo \"[$HOME] $PWD\"")
    });
    assert_eq!(told(&mut rx, 2).await.stdout, "[] /\n");
}

#[tokio::test]
async fn its_stdin_takes_what_is_written_until_it_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (runs, mut rx) = runs(dir.path());
    runs.start(RunAsk {
        stdin: true,
        ..ask(1, "cat")
    });
    runs.input(1, Some("一行め\n".into()), false);
    runs.input(1, Some("二行め".into()), true);
    let t = told(&mut rx, 1).await;
    assert_eq!((t.stdout.as_str(), t.code), ("一行め\n二行め", Some(0)));

    // Without `stdin`, it is closed at once.
    runs.start(ask(2, "cat; echo closed"));
    runs.input(2, Some("ignored".into()), true);
    assert_eq!(told(&mut rx, 2).await.stdout, "closed\n");
}

#[tokio::test]
async fn a_stop_ends_its_whole_group() {
    let dir = tempfile::tempdir().unwrap();
    let (runs, mut rx) = runs(dir.path());
    let pid = dir.path().join("pid");
    runs.start(ask(1, &format!("sleep 60 & echo $! > '{}'; wait", pid.display())));
    for _ in 0..200 {
        if std::fs::read_to_string(&pid).is_ok_and(|p| p.ends_with('\n')) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let child: i32 = std::fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
    assert!(alive(child));
    runs.stop(1);
    let t = told(&mut rx, 1).await;
    // A signal ended it.
    assert_eq!((t.code, t.error), (None, None));
    gone(child).await;
}

#[tokio::test]
async fn what_it_started_is_stopped_once_it_has_ended() {
    let dir = tempfile::tempdir().unwrap();
    let (runs, mut rx) = runs(dir.path());
    // The sleep keeps the output open after sh has ended.
    runs.start(ask(1, "sleep 60 & echo $!"));
    let t = told(&mut rx, 1).await;
    assert_eq!(t.code, Some(0));
    gone(t.stdout.trim().parse().unwrap()).await;
}

// As plugins' components' commands (4rtofl/Gasho.Daemon#469): not only while its output is open.
#[tokio::test]
async fn what_it_started_that_ignores_sigterm_is_stopped_too_when_it_holds_none_of_its_output() {
    let dir = tempfile::tempdir().unwrap();
    let (runs, mut rx) = runs(dir.path());
    let stubborn = "trap '' TERM; touch ready; i=0; while [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done";
    runs.start(ask(
        1,
        &format!("({stubborn}) </dev/null >/dev/null 2>&1 & until [ -e ready ]; do sleep 0.05; done; echo $!"),
    ));
    let t = told(&mut rx, 1).await;
    assert_eq!(t.code, Some(0));
    gone(t.stdout.trim().parse().unwrap()).await;
}

#[tokio::test]
async fn all_it_wrote_comes_before_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let (runs, mut rx) = runs(dir.path());
    // More than a pipe holds and than is read at a time.
    runs.start(ask(1, "yes | head -c 1000000; echo last"));
    let t = told(&mut rx, 1).await;
    assert_eq!((t.stdout.len(), t.code), (1_000_005, Some(0)));
    assert!(t.stdout.ends_with("last\n"));
}

// Takes STOP twice: what left the group gets neither signal, and holds the output open.
#[tokio::test]
async fn nothing_comes_after_its_end_from_what_left_its_group() {
    let dir = tempfile::tempdir().unwrap();
    let (runs, mut rx) = runs(dir.path());
    // perl, since macOS has no setsid(1). It writes for 30 s at most, and sh ends once it has left the group.
    let script = r#"
        perl -MPOSIX=setsid -e '
            $| = 1;
            setsid() or die;
            open(F, ">", "pid"); print F $$; close(F);
            for (1..300) { print "still\n"; select(undef, undef, undef, 0.1) }
        ' &
        until [ -s pid ]; do sleep 0.05; done
    "#;
    runs.start(ask(1, script));
    let t = told(&mut rx, 1).await;
    assert_eq!((t.code, t.error), (Some(0), None));
    assert!(t.stdout.starts_with("still\n"), "{}", t.stdout);
    let late = tokio::time::timeout(Duration::from_secs(1), rx.recv()).await;
    assert!(late.is_err(), "after run.exit: {late:?}");
    // Its output is closed: the next it writes ends it.
    let pid = std::fs::read_to_string(dir.path().join("pid")).unwrap();
    gone(pid.parse().unwrap()).await;
}

#[tokio::test]
async fn past_its_time_it_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let (runs, mut rx) = runs(dir.path());
    let started = std::time::Instant::now();
    runs.start(RunAsk {
        timeout_ms: Some(200),
        ..ask(1, "sleep 60")
    });
    let t = told(&mut rx, 1).await;
    assert_eq!(t.code, None);
    // At least MIN_TIMEOUT: 200 ms is raised to a second.
    assert!(started.elapsed() >= MIN_TIMEOUT);
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn what_does_not_start_tells_why() {
    let dir = tempfile::tempdir().unwrap();
    let (runs, mut rx) = runs(dir.path());
    runs.start(RunAsk {
        session_id: "logged-out".into(),
        ..ask(1, "echo no")
    });
    let t = told(&mut rx, 1).await;
    assert_eq!(
        (t.stdout.as_str(), t.error.as_deref()),
        ("", Some("ログインしていません。"))
    );

    for cwd in ["relative", "/no/such/folder"] {
        runs.start(RunAsk {
            cwd: Some(cwd.into()),
            ..ask(2, "echo no")
        });
        assert_eq!(told(&mut rx, 2).await.error.as_deref(), Some(BAD_CWD));
    }

    // At most MAX_RUNS at once, and an id once.
    for id in 0..MAX_RUNS as i64 {
        runs.start(ask(100 + id, "sleep 60"));
    }
    runs.start(ask(100, "echo no"));
    assert_eq!(told(&mut rx, 100).await.error.as_deref(), Some(SAME_ID));
    runs.start(ask(99, "echo no"));
    assert_eq!(told(&mut rx, 99).await.error.as_deref(), Some(TOO_MANY));
    assert_eq!(runs.running(), MAX_RUNS);

    // Once the daemon part has ended: every run is stopped, and none starts.
    runs.stop_all().await;
    assert_eq!(runs.running(), 0);
    runs.start(ask(3, "echo no"));
    // The stopped ones end first.
    assert_eq!(told(&mut rx, 3).await.error.as_deref(), Some(STOPPED));
}

#[test]
fn text_cut_in_the_middle_of_a_character_waits_for_its_rest() {
    let mut t = Utf8Text::default();
    let bytes = "あい".as_bytes();
    assert_eq!(t.push(&bytes[..2]), "");
    assert_eq!(t.push(&bytes[2..4]), "あ");
    assert_eq!(t.push(&bytes[4..]), "い");
    // Bytes that are no UTF-8 become U+FFFD, and what follows is read.
    assert_eq!(t.push(b"a\xffb"), "a\u{FFFD}b");
    assert_eq!(t.push(&bytes[..1]), "");
    assert_eq!(t.finish(), "\u{FFFD}");
}
