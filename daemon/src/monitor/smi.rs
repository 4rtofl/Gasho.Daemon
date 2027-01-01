// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// nvidia-smi, which tells how busy NVIDIA's GPUs are: gasho-daemon is linked statically and cannot open the driver's
// library. It runs on while someone looks, and tells anew every 2 s, as starting it each time takes longer than what it
// tells.
//
// One task has it, and only that task starts and ends it: another is not started before the one before has ended and
// was waited for. Starting a process happens on the runtime's thread (runtime() in main.rs).
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use gasho_protocol::MonitorGpu;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::watch;

use super::gpu;

const ARGS: [&str; 3] = [
    "--query-gpu=index,pci.bus_id,name,utilization.gpu,memory.used,memory.total",
    "--format=csv,noheader,nounits",
    "--loop=2",
];
/// The lines of one answer come together: this long after the last one, they are all there.
const QUIET: Duration = Duration::from_millis(100);
/// How long what it tells next is waited for. It and the samples each keep their own 2 s, and it may be just about to.
const NEXT: Duration = Duration::from_millis(500);
/// How long after it ended by itself it is started again, while it is wanted.
const AGAIN: Duration = Duration::from_secs(30);

/// What it told.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    /// It does not run, and was waited for.
    Off,
    /// Nothing since the last time.
    Silent,
    /// The GPUs, in one answer.
    Rows(Vec<MonitorGpu>),
    /// It is not there, or it ended by itself.
    Failed,
}

/// The task that has nvidia-smi.
pub struct Smi {
    wanted: watch::Sender<bool>,
    told: watch::Receiver<Told>,
}

impl Smi {
    /// `find` is asked for the program each time it is started.
    pub fn new(find: impl Fn() -> Option<PathBuf> + Send + 'static) -> Smi {
        let (wanted, want) = watch::channel(false);
        let (tell, told) = watch::channel(Told::Off);
        tokio::spawn(keep(find, want, tell));
        Smi { wanted, told }
    }

    /// Has it run, or ends it.
    pub fn want(&self, wanted: bool) {
        self.wanted.send_replace(wanted);
    }

    /// Hears what it tells from now on.
    pub fn listen(&self) -> Listener {
        let mut told = self.told.clone();
        told.mark_unchanged();
        Listener(told)
    }

    /// Waits until it no longer runs, once it is not wanted.
    pub async fn ended(&self) {
        let _ = self.told.clone().wait_for(|t| *t == Told::Off).await;
    }
}

pub struct Listener(watch::Receiver<Told>);

impl Listener {
    /// What it told since the last time, waited for a little: Rows, Failed or Silent.
    pub async fn next(&mut self) -> Told {
        if *self.0.borrow() == Told::Failed {
            return Told::Failed;
        }
        let heard = async {
            while self.0.changed().await.is_ok() {
                let told = self.0.borrow_and_update().clone();
                if matches!(told, Told::Rows(_) | Told::Failed) {
                    return told;
                }
            }
            Told::Failed
        };
        tokio::time::timeout(NEXT, heard).await.unwrap_or(Told::Silent)
    }
}

/// nvidia-smi in the PATH, or where WSL puts it.
pub fn find() -> Option<PathBuf> {
    let wsl = Path::new("/usr/lib/wsl/lib/nvidia-smi");
    crate::self_update::which("nvidia-smi").or_else(|| crate::install::executable(wsl).then(|| wsl.to_path_buf()))
}

/// Whether it is wanted; not once nobody can say so any longer.
fn is_wanted(want: &watch::Receiver<bool>) -> bool {
    want.has_changed().is_ok() && *want.borrow()
}

async fn unwanted(want: &mut watch::Receiver<bool>) {
    let _ = want.wait_for(|w| !*w).await;
}

async fn keep(find: impl Fn() -> Option<PathBuf>, mut want: watch::Receiver<bool>, tell: watch::Sender<Told>) {
    loop {
        tell.send_replace(Told::Off);
        if want.wait_for(|w| *w).await.is_err() {
            return;
        }
        tell.send_replace(Told::Silent);
        while is_wanted(&want) {
            if let Some(program) = find() {
                run(&program, &mut want, &tell).await;
            }
            if !is_wanted(&want) {
                break;
            }
            tell.send_replace(Told::Failed);
            tokio::select! {
                () = unwanted(&mut want) => {}
                () = tokio::time::sleep(AGAIN) => {}
            }
        }
    }
}

/// Runs it until it is no longer wanted or ends by itself. It has ended, and was waited for, when this returns.
async fn run(program: &Path, want: &mut watch::Receiver<bool>, tell: &watch::Sender<Told>) {
    let started = tokio::process::Command::new(program)
        .args(ARGS)
        .env_clear()
        .envs(crate::managed::own_clean_env())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn();
    let Ok(mut child) = started else { return };
    if let Some(out) = child.stdout.take() {
        let mut lines = BufReader::new(out).lines();
        let mut rows = Vec::new();
        loop {
            tokio::select! {
                // What it told as it is no longer wanted is dropped.
                biased;
                () = unwanted(want) => break,
                line = lines.next_line() => match line {
                    Ok(Some(line)) => rows.extend(gpu::row(&line)),
                    _ => break,
                },
                () = tokio::time::sleep(QUIET), if !rows.is_empty() => {
                    tell.send_replace(Told::Rows(std::mem::take(&mut rows)));
                }
            }
        }
    }
    // It may have ended already: it is waited for all the same.
    let _ = child.start_kill();
    let _ = child.wait().await;
}

#[cfg(test)]
pub(crate) mod tests;
