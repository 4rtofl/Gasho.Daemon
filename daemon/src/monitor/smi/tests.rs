// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use tokio::time::sleep;

use super::*;

/// A program in `dir` that writes its process id to pids, and then does `then`.
pub(crate) fn program(dir: &Path, then: &str) -> PathBuf {
    let file = dir.join("nvidia-smi");
    let pids = dir.join("pids");
    crate::util::write_program(&file, &format!("#!/bin/sh\necho $$ >> '{}'\n{then}\n", pids.display()));
    file
}

/// Those of the programs started, in their order.
pub(crate) fn pids(dir: &Path) -> Vec<i32> {
    std::fs::read_to_string(dir.join("pids"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.parse().unwrap())
        .collect()
}

/// Whether the process is there, one that ended and that nobody waited for too.
pub(crate) fn there(pid: i32) -> bool {
    // SAFETY: signal 0 only asks.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Waits until `is`.
pub(crate) async fn until(what: &str, mut is: impl FnMut() -> bool) {
    let waited = async {
        while !is() {
            sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), waited)
        .await
        .unwrap_or_else(|_| panic!("waited for {what}"));
}

/// What it tells next that is not Silent.
async fn told(listener: &mut Listener) -> Told {
    let heard = async {
        loop {
            match listener.next().await {
                Told::Silent => {}
                told => return told,
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(20), heard)
        .await
        .expect("it told nothing")
}

pub(crate) const ROWS: &str = "printf '%s\\n' '0, 00000000:01:00.0, NVIDIA GeForce RTX 4090, 62, 2048, 24564' \
     '1, 00000000:02:00.0, NVIDIA GeForce RTX 3060, 5, 100, 12288'; exec sleep 600";

// 4rtofl/Gasho.Daemon#639, conditions 2, 3 and 5.
#[tokio::test]
async fn it_runs_only_while_it_is_wanted_and_nothing_of_it_stays() {
    let dir = tempfile::tempdir().unwrap();
    let bin = program(dir.path(), ROWS);
    let smi = Smi::new(move || Some(bin.clone()));
    sleep(Duration::from_millis(200)).await;
    assert!(pids(dir.path()).is_empty(), "nobody wanted it");

    let mut listener = smi.run_for(1);
    let Told::Rows(rows) = told(&mut listener).await else {
        panic!("no rows")
    };
    let ids: Vec<_> = rows.iter().map(|g| g.id.as_str()).collect();
    assert_eq!(ids, ["0000:01:00.0", "0000:02:00.0"], "both, of one answer");
    assert_eq!(listener.next().await, Told::Silent, "it told nothing since");

    smi.stop();
    smi.ended().await;
    let first = pids(dir.path());
    assert_eq!(first.len(), 1);
    assert!(!there(first[0]), "it was ended, and waited for");

    // Again: another one, after the first.
    assert!(matches!(told(&mut smi.run_for(2)).await, Told::Rows(_)));
    smi.stop();
    smi.ended().await;
    let all = pids(dir.path());
    assert_eq!(all.len(), 2);
    assert!(!all.iter().any(|p| there(*p)));
}

// So short off that the one before was not seen to be unwanted.
#[tokio::test]
async fn off_and_on_at_once_another_one_runs_and_nothing_of_the_one_before_is_told() {
    // As its usage it tells how many were started up to it.
    let counts = "n=$(wc -l < \"$(dirname \"$0\")/pids\")\n\
         printf '0, 00000000:01:00.0, NVIDIA, %d, 1, 1\\n' $n; exec sleep 600";
    // Before it told, while its answer is not known to be whole, and after.
    for after in [0, 30, 60, 90, 200] {
        let dir = tempfile::tempdir().unwrap();
        let bin = program(dir.path(), counts);
        let smi = Smi::new(move || Some(bin.clone()));
        let _first = smi.run_for(1);
        until("the first to start", || !pids(dir.path()).is_empty()).await;
        sleep(Duration::from_millis(after)).await;
        let before = pids(dir.path());
        smi.stop();
        let mut second = smi.run_for(2);
        let Told::Rows(rows) = told(&mut second).await else {
            panic!("no rows")
        };
        assert!(
            rows[0].usage.unwrap() > before.len() as f64,
            "{rows:?} after {after} ms"
        );
        assert!(!there(before[0]), "the one before was ended, and waited for");
        smi.stop();
        smi.ended().await;
    }
}

// Once gasho-daemon ends, a message that still comes starts nothing.
#[tokio::test]
async fn closed_it_is_never_started_again() {
    let dir = tempfile::tempdir().unwrap();
    let bin = program(dir.path(), ROWS);
    let smi = Smi::new(move || Some(bin.clone()));
    assert!(matches!(told(&mut smi.run_for(1)).await, Told::Rows(_)));
    smi.close();
    smi.run_for(2);
    smi.ended().await;
    smi.run_for(3);
    smi.stop();
    smi.run_for(4);
    sleep(Duration::from_millis(300)).await;
    let all = pids(dir.path());
    assert_eq!(all.len(), 1);
    assert!(!there(all[0]));
}

#[tokio::test]
async fn closed_while_it_is_looked_for_it_is_not_started() {
    let dir = tempfile::tempdir().unwrap();
    let bin = program(dir.path(), ROWS);
    let (looks, mut looked) = tokio::sync::mpsc::unbounded_channel();
    let (found, held) = mpsc::channel::<()>();
    let smi = Smi::new(move || {
        looks.send(()).ok();
        held.recv().ok();
        Some(bin.clone())
    });
    smi.run_for(1);
    looked.recv().await.unwrap();
    smi.close();
    drop(found);
    tokio::time::timeout(Duration::from_secs(5), smi.ended())
        .await
        .expect("it waits for what does not run");
    sleep(Duration::from_millis(300)).await;
    assert!(pids(dir.path()).is_empty());
}

// Off and on while it is looked for: it is not taken for one that is not there, and waited for 30 s.
#[tokio::test]
async fn off_and_on_while_it_is_looked_for_it_runs_once_it_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let bin = program(dir.path(), ROWS);
    let (looks, mut looked) = tokio::sync::mpsc::unbounded_channel();
    let (found, held) = mpsc::channel::<()>();
    let smi = Smi::new(move || {
        looks.send(()).ok();
        held.recv().ok();
        Some(bin.clone())
    });
    smi.run_for(1);
    looked.recv().await.unwrap();
    smi.stop();
    let mut second = smi.run_for(2);
    // It is still looked for as it is wanted again.
    sleep(Duration::from_millis(100)).await;
    drop(found);
    assert!(matches!(told(&mut second).await, Told::Rows(_)));
    assert_eq!(pids(dir.path()).len(), 1);
    assert_eq!(looked.try_recv().ok(), None, "looked for once");
    smi.stop();
    smi.ended().await;
}

// As when gasho-daemon is killed: nothing in it ends nvidia-smi then.
#[cfg(target_os = "linux")]
#[test]
fn it_ends_with_the_thread_that_started_it() {
    let dir = tempfile::tempdir().unwrap();
    let (bin, at) = (program(dir.path(), ROWS), dir.path().to_path_buf());
    let runs = move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let smi = Smi::new(move || Some(bin.clone()));
            smi.run_for(1);
            until("it to start", || !pids(&at).is_empty()).await;
            std::mem::forget(smi);
        });
        // Dropped, it would end it.
        std::mem::forget(runtime);
    };
    std::thread::spawn(runs).join().unwrap();
    let pid = pids(dir.path())[0];
    let end = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let mut status = 0;
        // SAFETY: a child of this process, which nothing else waits for any longer.
        if unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) } == pid {
            assert!(
                libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGKILL,
                "{status}"
            );
            return;
        }
        assert!(std::time::Instant::now() < end, "it goes on");
        std::thread::sleep(Duration::from_millis(10));
    }
}

// 4rtofl/Gasho.Daemon#639, condition 4.
#[tokio::test]
async fn one_that_ends_by_itself_is_waited_for_and_told() {
    let dir = tempfile::tempdir().unwrap();
    let bin = program(dir.path(), "echo 'No devices were found'; exit 6");
    let smi = Smi::new(move || Some(bin.clone()));
    assert_eq!(told(&mut smi.run_for(1)).await, Told::Failed);
    let pids = pids(dir.path());
    assert_eq!(pids.len(), 1, "it is not started again at once");
    assert!(!there(pids[0]));
}

/// What is not nvidia-smi, or one that is broken, would fill the memory of gasho-daemon.
async fn more_than_it_tells(then: &str) {
    let dir = tempfile::tempdir().unwrap();
    let bin = program(dir.path(), then);
    let smi = Smi::new(move || Some(bin.clone()));
    let mut listener = smi.run_for(1);
    // On a slow machine, what it told up to a pause may have been taken for an answer.
    while told(&mut listener).await != Told::Failed {}
    let pids = pids(dir.path());
    assert!(pids.len() == 1 && !there(pids[0]), "{then}");
}

#[tokio::test]
async fn one_that_tells_without_end_is_ended() {
    let row = "0, 00000000:01:00.0, NVIDIA, 62, 2048, 24564";
    let lines = format!("exec yes '{row}'");
    let now_and_then = format!("while :; do echo '{}'; sleep 0.01; done", [row; 64].join("\n"));
    tokio::join!(
        // One line.
        more_than_it_tells("exec tr '\\0' x < /dev/zero"),
        more_than_it_tells(&lines),
        // Never quiet for so long that the answer is whole.
        more_than_it_tells(&now_and_then),
    );
}

/// Those of a large machine are no more than it tells.
#[tokio::test]
async fn one_that_tells_of_many_gpus_is_heard() {
    let dir = tempfile::tempdir().unwrap();
    let rows: String = (0..100)
        .map(|n| format!("{n}, 00000000:{n:02x}:00.0, NVIDIA H200 NVL, 62, 2048, 24564\n"))
        .collect();
    let all = dir.path().join("rows");
    std::fs::write(&all, rows).unwrap();
    let bin = program(dir.path(), &format!("cat '{}'; exec sleep 600", all.display()));
    let smi = Smi::new(move || Some(bin.clone()));
    let Told::Rows(rows) = told(&mut smi.run_for(1)).await else {
        panic!("no rows")
    };
    assert_eq!(rows.len(), 100);
}

#[tokio::test]
async fn one_that_is_not_there_is_told() {
    let smi = Smi::new(|| None);
    assert_eq!(told(&mut smi.run_for(1)).await, Told::Failed);
    let smi = Smi::new(|| Some("/nonexistent/nvidia-smi".into()));
    assert_eq!(told(&mut smi.run_for(1)).await, Told::Failed);
}

// A folder of the PATH that does not answer.
#[tokio::test]
async fn one_that_is_looked_for_without_end_is_told() {
    let (release, held) = mpsc::channel::<()>();
    let smi = Smi::new(move || {
        held.recv().ok();
        None
    });
    assert_eq!(told(&mut smi.run_for(1)).await, Told::Failed);
    drop(release);
}
