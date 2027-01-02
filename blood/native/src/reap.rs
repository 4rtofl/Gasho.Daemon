// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The wait for a child whose input was closed, off the caller's thread: it is given a time to end, and is killed
//! after it. std in Blood has no detached thread, and a Blood thread must be joined by someone.

use std::io::Write;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

struct Waited {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

static WAITED: Mutex<Vec<Waited>> = Mutex::new(Vec::new());

/// A line of the log, as gasho.util.log writes it.
fn log(message: &str) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = now.as_secs();
    let (mut days, day) = ((secs / 86400) as i64, secs % 86400);
    // The civil date of a count of days since 1970-01-01.
    days += 719468;
    let era = days / 146097;
    let doe = days - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let _ = writeln!(
        std::io::stderr(),
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z [gasho-daemon] {message}",
        day / 3600,
        day / 60 % 60,
        day % 60,
        now.subsec_millis()
    );
}

/// Whether the child is still running. One that has ended is reaped.
fn running(pid: i32) -> bool {
    let mut status = 0;
    // SAFETY: waitpid writes only `status`. -1 is no such child of ours: its number is not to be signalled.
    unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) == 0 }
}

fn wait(pid: i32, end: Instant, stop: &AtomicBool) {
    while running(pid) {
        let stopping = stop.load(Ordering::Acquire);
        if stopping || Instant::now() >= end {
            if !stopping {
                log("the agent's process did not end once its input was closed; killing it");
            }
            let mut status = 0;
            // SAFETY: the child was still running just now and only this thread reaps it: the number is its own.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, &mut status, 0);
            }
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Takes over the child `pid` (ours, not waited for elsewhere): it is killed if it has not ended `ms` later.
#[unsafe(no_mangle)]
pub extern "C" fn gn_end_later(pid: u32, ms: u64) {
    let Ok(pid) = i32::try_from(pid) else { return };
    if pid <= 0 {
        return;
    }
    let end = Instant::now() + Duration::from_millis(ms);
    let stop = Arc::new(AtomicBool::new(false));
    let theirs = stop.clone();
    let mut waited = WAITED.lock().unwrap_or_else(|e| e.into_inner());
    // Those that have ended are joined, so none keeps its stack.
    let mut k = 0;
    while k < waited.len() {
        if waited[k].thread.is_finished() {
            let _ = waited.swap_remove(k).thread.join();
        } else {
            k += 1;
        }
    }
    match std::thread::Builder::new().spawn(move || wait(pid, end, &theirs)) {
        Ok(thread) => waited.push(Waited { stop, thread }),
        // No thread: it is not left behind.
        Err(_) => wait(pid, Instant::now(), &AtomicBool::new(true)),
    }
}

/// This process is ending: those still running are killed now, as tokio's kill_on_drop does when the Rust version's
/// runtime goes, and are reaped before this returns.
#[unsafe(no_mangle)]
pub extern "C" fn gn_end_drain() {
    let all: Vec<Waited> = std::mem::take(&mut *WAITED.lock().unwrap_or_else(|e| e.into_inner()));
    for w in &all {
        w.stop.store(true, Ordering::Release);
    }
    for w in all {
        let _ = w.thread.join();
    }
}
