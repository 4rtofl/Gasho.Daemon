// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// TEMPORARY (4rtofl/Gasho.Daemon#481): what the children of gasho-daemon hold besides their own ends, before anything
// is changed. Removed before the pull request is ready.
use std::collections::BTreeSet;
use std::process::Stdio;
use std::time::{Duration, Instant};

use crate::util::{Run, run_both};

/// Prints each descriptor from 3 on that it has: its number and its kind (p: a pipe, t: a terminal, s: a socket).
const PROBE: &str = r#"i=3; while [ $i -lt 120 ]; do if [ -e /dev/fd/$i ]; then
if [ -p /dev/fd/$i ]; then k=p; elif [ -t $i ]; then k=t; elif [ -S /dev/fd/$i ]; then k=s; else k=o; fi; echo $i$k; fi; i=$((i+1)); done"#;

const LIMIT: Duration = Duration::from_secs(4);

#[derive(Default)]
struct Count {
    children: usize,
    with_more: usize,
    kinds: std::collections::BTreeMap<char, usize>,
    late: usize,
    longest_ms: u128,
    odd: Vec<String>,
}

impl Count {
    fn take(&mut self, r: (Result<(String, String), crate::util::RunError>, Duration), base: &BTreeSet<String>) {
        self.children += 1;
        self.longest_ms = self.longest_ms.max(r.1.as_millis());
        match r.0 {
            Ok((out, _)) => {
                let more: Vec<&str> = out.lines().filter(|l| !base.contains(*l)).collect();
                self.with_more += usize::from(!more.is_empty());
                for m in more {
                    *self.kinds.entry(m.chars().last().unwrap()).or_default() += 1;
                }
            }
            Err(e) if e.killed => self.late += 1,
            Err(e) => self.odd.push(e.message),
        }
    }
    fn say(&self, name: &str) {
        println!(
            "481 {name}: children {}, with more ends {}, by kind {:?}, did not return in {LIMIT:?} {}, longest {} ms, other failures {} {:?}",
            self.children,
            self.with_more,
            self.kinds,
            self.late,
            self.longest_ms,
            self.odd.len(),
            self.odd.first()
        );
    }
}

async fn probe() -> (Result<(String, String), crate::util::RunError>, Duration) {
    let at = Instant::now();
    let o = Run {
        timeout: LIMIT,
        ..Run::default()
    };
    (run_both("/bin/sh", &["-c", PROBE], &o).await, at.elapsed())
}

/// As terminal.rs and acp_relay.rs start what outlives the daemon.
fn long() -> tokio::process::Child {
    let mut c = tokio::process::Command::new("/bin/sleep");
    c.arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // SAFETY: only setsid between fork and exec.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    c.spawn().unwrap()
}

fn current() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn base() -> BTreeSet<String> {
    let (out, _) = current().block_on(probe()).0.unwrap();
    out.lines().map(String::from).collect()
}

fn seconds() -> Duration {
    Duration::from_secs(std::env::var("TMP_481_SECONDS").unwrap().parse().unwrap())
}

/// Rounds of 8 commands and 2 long processes started at once, on `rt`.
fn rounds(rt: &tokio::runtime::Runtime, name: &str, base: &BTreeSet<String>) {
    let (mut n, end) = (Count::default(), Instant::now() + seconds());
    while Instant::now() < end {
        rt.block_on(async {
            let mut probes = Vec::new();
            let mut longs = Vec::new();
            for i in 0..10 {
                if i % 5 == 2 {
                    longs.push(tokio::spawn(async { long() }));
                } else {
                    probes.push(tokio::spawn(probe()));
                }
            }
            for p in probes {
                n.take(p.await.unwrap(), base);
            }
            for l in longs {
                let _ = l.await.unwrap().kill().await;
            }
        });
    }
    n.say(name);
}

#[test]
#[ignore]
fn tmp_481_measure() {
    let base = base();
    println!("481 of the test's own parent: {base:?}");

    // The daemon's own runtime (main.rs runtime()): one thread starts them all.
    rounds(&current(), "one thread, as the daemon", &base);

    // Not the daemon's: that the measure sees a leak where there is one.
    let many = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    rounds(&many, "four threads, not the daemon", &base);

    // The one place that starts a process on another thread: hooks::version_relays, as the daemon ends after an update.
    let dir = tempfile::tempdir().unwrap();
    crate::util::write_program(
        &crate::install::binary_in(dir.path()),
        "#!/bin/sh\necho 'hooks relay' >&2\nexit 1\n",
    );
    let (mut n, mut relays, mut not, mut longest) = (Count::default(), 0, 0, 0);
    let end = Instant::now() + seconds();
    let rt = current();
    while Instant::now() < end {
        rt.block_on(async {
            let d = dir.path().to_path_buf();
            let asked = tokio::task::spawn_blocking(move || {
                let at = Instant::now();
                (crate::hooks::version_relays(&d), at.elapsed().as_millis())
            });
            let mut probes = Vec::new();
            let mut longs = Vec::new();
            for i in 0..4 {
                if i == 1 {
                    longs.push(long());
                }
                probes.push(tokio::spawn(probe()));
            }
            let (yes, ms) = asked.await.unwrap();
            relays += 1;
            not += usize::from(!yes);
            longest = longest.max(ms);
            for p in probes {
                n.take(p.await.unwrap(), &base);
            }
            for mut l in longs {
                let _ = l.kill().await;
            }
        });
    }
    n.say("version_relays on another thread, the commands beside it");
    println!("481 version_relays: asked {relays}, answered false {not}, longest {longest} ms");

    // A login's terminal, open while the commands start.
    let rt = current();
    let mut n = Count::default();
    let mut said = String::new();
    for _ in 0..20 {
        let path = ("PATH".to_string(), "/usr/bin:/bin".to_string());
        let login =
            crate::accounts::pty::PtyChild::spawn("/bin/sh", &["-c".into(), format!("{PROBE}; sleep 30")], &[path])
                .unwrap();
        rt.block_on(async {
            for _ in 0..5 {
                n.take(probe().await, &base);
            }
        });
        said = login.output().replace("\r\n", " ");
    }
    n.say("a login's terminal open");
    println!("481 the login's own process has: {said:?}");

    // machine::terminal_works opens and closes its terminal on the daemon's thread.
    let mut n = Count::default();
    for _ in 0..50 {
        assert!(crate::machine::terminal_works());
        n.take(rt.block_on(probe()), &base);
    }
    n.say("after terminal_works");

    // What std's fork in place of posix_spawn costs: a pre_exec that does nothing.
    for fork in [false, true, false, true] {
        let mut ms: Vec<f64> = (0..200)
            .map(|_| {
                let mut c = std::process::Command::new("/usr/bin/true");
                if fork {
                    // SAFETY: does nothing.
                    unsafe { std::os::unix::process::CommandExt::pre_exec(&mut c, || Ok(())) };
                }
                let at = Instant::now();
                let mut child = c.spawn().unwrap();
                let took = at.elapsed().as_secs_f64() * 1000.0;
                child.wait().unwrap();
                took
            })
            .collect();
        ms.sort_by(f64::total_cmp);
        println!(
            "481 spawn() {}: median {:.2} ms, 99% {:.2} ms",
            if fork { "by fork" } else { "by posix_spawn" },
            ms[100],
            ms[198]
        );
    }
}
