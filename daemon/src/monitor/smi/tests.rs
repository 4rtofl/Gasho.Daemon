// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::path::Path;
use std::time::Duration;

use super::*;

/// A program in `dir` that writes its process id to pids, and then does `then`.
fn program(dir: &Path, then: &str) -> PathBuf {
    let file = dir.join("nvidia-smi");
    let pids = dir.join("pids");
    crate::util::write_program(&file, &format!("#!/bin/sh\necho $$ >> '{}'\n{then}\n", pids.display()));
    file
}

fn pids(dir: &Path) -> Vec<i32> {
    std::fs::read_to_string(dir.join("pids"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.parse().unwrap())
        .collect()
}

/// Whether the process is there, one that ended and that nobody waited for too.
fn there(pid: i32) -> bool {
    // SAFETY: signal 0 only asks.
    unsafe { libc::kill(pid, 0) == 0 }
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

const ROWS: &str = "printf '%s\\n' '0, 00000000:01:00.0, NVIDIA GeForce RTX 4090, 62, 2048, 24564' \
     '1, 00000000:02:00.0, NVIDIA GeForce RTX 3060, 5, 100, 12288'; exec sleep 600";

// 4rtofl/Gasho.Daemon#639, conditions 2, 3 and 5.
#[tokio::test]
async fn it_runs_only_while_it_is_wanted_and_nothing_of_it_stays() {
    let dir = tempfile::tempdir().unwrap();
    let bin = program(dir.path(), ROWS);
    let smi = Smi::new(move || Some(bin.clone()));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(pids(dir.path()).is_empty(), "nobody wanted it");

    smi.want(true);
    let mut listener = smi.listen();
    let Told::Rows(rows) = told(&mut listener).await else {
        panic!("no rows")
    };
    let ids: Vec<_> = rows.iter().map(|g| g.id.as_str()).collect();
    assert_eq!(ids, ["0000:01:00.0", "0000:02:00.0"], "both, of one answer");
    assert!(matches!(listener.next().await, Told::Silent), "it told nothing since");

    smi.want(false);
    smi.ended().await;
    let first = pids(dir.path());
    assert_eq!(first.len(), 1);
    assert!(!there(first[0]), "it was ended, and waited for");

    // Again: another one, after the first.
    smi.want(true);
    let mut listener = smi.listen();
    assert!(matches!(told(&mut listener).await, Told::Rows(_)));
    smi.want(false);
    smi.ended().await;
    let all = pids(dir.path());
    assert_eq!(all.len(), 2);
    assert!(!all.iter().any(|p| there(*p)));
}

// 4rtofl/Gasho.Daemon#639, condition 4.
#[tokio::test]
async fn one_that_ends_by_itself_is_waited_for_and_told() {
    let dir = tempfile::tempdir().unwrap();
    let bin = program(dir.path(), "echo 'No devices were found'; exit 6");
    let smi = Smi::new(move || Some(bin.clone()));
    smi.want(true);
    assert!(matches!(told(&mut smi.listen()).await, Told::Failed));
    let pids = pids(dir.path());
    assert_eq!(pids.len(), 1, "it is not started again at once");
    assert!(!there(pids[0]));
}

#[tokio::test]
async fn one_that_is_not_there_is_told() {
    let smi = Smi::new(|| None);
    smi.want(true);
    assert!(matches!(told(&mut smi.listen()).await, Told::Failed));
    let smi = Smi::new(|| Some("/nonexistent/nvidia-smi".into()));
    smi.want(true);
    assert!(matches!(told(&mut smi.listen()).await, Told::Failed));
}
