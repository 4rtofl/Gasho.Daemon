// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// 4rtofl/Gasho.Daemon#475, 11.
use std::pin::pin;
use std::sync::mpsc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use super::*;
use crate::cache::sha256_hex;

const LONG: Duration = Duration::from_secs(10);
/// Long enough for what does not wait.
const SHORT: Duration = Duration::from_millis(200);

/// Polls `f` once: it waits from then on.
fn waits<F: Future>(f: std::pin::Pin<&mut F>) {
    let polled = f.poll(&mut Context::from_waker(Waker::noop()));
    assert!(matches!(polled, Poll::Pending));
}

#[tokio::test]
async fn the_smallest_of_those_that_wait_is_next() {
    let turns = Turns::new();
    // The first has its turn at once, whatever its size.
    let first = turns.turn(100).await;
    let order: Arc<Mutex<Vec<(usize, char)>>> = Arc::default();
    let mut all = Vec::new();
    for (size, name) in [(30, 'a'), (10, 'b'), (20, 'c'), (10, 'd')] {
        let mut turn = Box::pin({
            let turns = turns.clone();
            async move { turns.turn(size).await }
        });
        waits(turn.as_mut());
        let order = order.clone();
        all.push(tokio::spawn(async move {
            let _turn = turn.await;
            order.lock().unwrap().push((size, name));
        }));
    }
    assert!(order.lock().unwrap().is_empty());
    drop(first);
    for t in all {
        tokio::time::timeout(LONG, t).await.unwrap().unwrap();
    }
    // Of the same size, the one that came first.
    assert_eq!(*order.lock().unwrap(), [(10, 'b'), (10, 'd'), (20, 'c'), (30, 'a')]);
}

#[tokio::test]
async fn one_that_no_longer_waits_does_not_keep_the_turn() {
    let turns = Turns::new();
    let first = turns.turn(1).await;
    let mut next = pin!(turns.turn(9));
    {
        // Let go of while it waits.
        let mut gone = pin!(turns.turn(1));
        waits(gone.as_mut());
        waits(next.as_mut());
    }
    // And once it was given its turn, before it could take it.
    let mut late = Box::pin(turns.turn(2));
    waits(late.as_mut());
    drop(first);
    drop(late);
    let next = tokio::time::timeout(LONG, next).await.unwrap();
    drop(next);
    tokio::time::timeout(LONG, turns.turn(1)).await.unwrap();
}

#[tokio::test]
async fn what_is_not_wanted_any_more_is_not_run_and_the_next_has_its_turn() {
    let turns = Turns::new();
    let first = turns.turn(1).await;
    let work: fn() = || panic!("it ran");
    let mut not = pin!(turns.run(1, || false, work));
    let mut next = pin!(turns.run(2, || true, || "ran"));
    waits(not.as_mut());
    waits(next.as_mut());
    drop(first);
    assert!(tokio::time::timeout(LONG, not).await.unwrap().unwrap().is_none());
    let ran = tokio::time::timeout(LONG, next).await.unwrap().unwrap();
    assert_eq!(ran, Some("ran"));
}

// What runs on a thread goes on when nobody waits for it any more: its turn is over when it has ended.
#[tokio::test]
async fn a_turn_lasts_until_its_work_has_ended_also_when_nobody_waits_for_it() {
    let turns = Turns::new();
    let (began, begins) = mpsc::channel();
    let (go, goes) = mpsc::channel::<()>();
    let work = move || {
        began.send(()).unwrap();
        let _ = goes.recv_timeout(LONG);
    };
    let asked = tokio::spawn({
        let turns = turns.clone();
        async move { turns.run(1, || true, work).await }
    });
    tokio::task::spawn_blocking(move || begins.recv_timeout(LONG).unwrap())
        .await
        .unwrap();
    asked.abort();
    assert!(asked.await.unwrap_err().is_cancelled());
    let mut next = pin!(turns.turn(1));
    assert!(tokio::time::timeout(SHORT, next.as_mut()).await.is_err());
    go.send(()).unwrap();
    tokio::time::timeout(LONG, next).await.unwrap();
}

#[tokio::test]
async fn compiled_code_is_loaded_without_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new(&crate::engine::config()).unwrap();
    let cache = || ComponentCache::new(dir.path());
    let turns = Turns::new();
    let (before, new) = (b"(component)".to_vec(), b"(component )".to_vec());
    let sha = sha256_hex(&before);
    let load = |bytes: &Vec<u8>| turns.load(cache(), &engine, sha256_hex(bytes), bytes.clone(), || true);
    assert!(load(&before).await.unwrap().unwrap().compiled);

    let held = turns.turn(1).await;
    let loaded = tokio::time::timeout(LONG, load(&before)).await.unwrap();
    assert!(!loaded.unwrap().unwrap().compiled);
    let mut waiting = pin!(load(&new));
    assert!(tokio::time::timeout(SHORT, waiting.as_mut()).await.is_err());
    // Compiled code that is broken is compiled again, in its turn.
    let compiled = cache().compiled_path(&engine, &sha);
    std::fs::remove_file(&compiled).unwrap();
    std::fs::write(&compiled, "broken").unwrap();
    let mut again = pin!(load(&before));
    assert!(tokio::time::timeout(SHORT, again.as_mut()).await.is_err());
    drop(held);
    // Together: the smaller of the two has the turn first, and gives it back only when it is polled.
    let both = async { tokio::join!(waiting, again) };
    let (new, before) = tokio::time::timeout(LONG, both).await.unwrap();
    assert!(new.unwrap().unwrap().compiled);
    assert!(before.unwrap().unwrap().compiled);
}
