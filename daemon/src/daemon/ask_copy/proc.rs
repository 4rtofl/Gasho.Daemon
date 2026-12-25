// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The agents' processes of the copies: each runs as plugin_runs.rs runs an agent for a daemon part (the session's
// account's environment and nothing of gasho-daemon's own, a process group of its own, stopped as a whole).
use std::path::Path;
use std::sync::Arc;

use gasho_protocol::{ToHost, ToHostStream};
use tokio::sync::mpsc;

use super::{Failed, Halt};
use crate::plugin_runs::{RunAsk, RunSpec, Runs, not_found};

/// The one run of a Proc's Runs.
const ID: i64 = 1;
/// Output kept per stream, in bytes: a longer answer is of no use.
pub(super) const MAX_OUTPUT: usize = 4 * 1024 * 1024;

/// Why a process did not start, or its exit code (none when a signal ended it).
#[derive(Clone, Debug)]
pub(super) enum End {
    Code(Option<i64>),
    NotFound,
    NotStarted(String),
}

pub(super) enum Heard {
    Stdout(String),
    Stderr(String),
    End(End),
}

/// A running agent. Its output comes from `next`, and its end last.
pub(super) struct Proc {
    runs: Arc<Runs>,
    heard: mpsc::UnboundedReceiver<ToHost>,
    not_found: String,
}

impl Proc {
    /// Starts the agent of `spec` with `args` in `dir`. Without `stdin`, its input is empty.
    pub(super) fn start(spec: &RunSpec, session_id: &str, args: Vec<String>, dir: &Path, stdin: bool) -> Proc {
        let (tx, heard) = mpsc::unbounded_channel();
        let not_found = not_found(&spec.program);
        let spec = spec.clone();
        let runs = Runs::new(
            "(ask-copy)",
            Arc::new(move |_| {
                let spec = spec.clone();
                Box::pin(async move { Ok(spec) })
            }),
            dir.to_path_buf(),
            Arc::new(move |m| {
                let _ = tx.send(m);
            }),
        );
        runs.start(RunAsk {
            id: ID,
            session_id: session_id.into(),
            args,
            cwd: None,
            stdin,
            timeout_ms: None,
        });
        Proc { runs, heard, not_found }
    }

    /// Writes to its stdin.
    pub(super) fn write(&self, data: String) {
        self.runs.input(ID, Some(data), false);
    }

    /// Stops it: SIGTERM to its group, then SIGKILL.
    pub(super) fn stop(&self) {
        self.runs.stop(ID);
    }

    /// Stops it, and waits until it has ended.
    pub(super) async fn end(&self) {
        self.runs.stop_all().await;
    }

    /// What it says next; its end is the last.
    pub(super) async fn next(&mut self) -> Heard {
        loop {
            match self.heard.recv().await {
                Some(ToHost::RunOutput { data, stream, .. }) => {
                    return match stream {
                        ToHostStream::Stdout => Heard::Stdout(data),
                        _ => Heard::Stderr(data),
                    };
                }
                Some(ToHost::RunExit { code, error, .. }) => {
                    return Heard::End(match error {
                        None => End::Code(code.map(|c| c.0)),
                        Some(e) if e == self.not_found => End::NotFound,
                        Some(e) => End::NotStarted(e),
                    });
                }
                Some(_) => {}
                None => return Heard::End(End::Code(None)),
            }
        }
    }
}

/// What a process said before it ended.
#[derive(Debug, Default)]
pub(super) struct Ended {
    pub code: Option<i64>,
    pub stdout: String,
    pub stderr: String,
}

/// Runs an agent to its end with its stdin empty, stopping it when `halt` says. `missing`: what the person is told when
/// its program is not there.
pub(super) async fn collect(
    spec: &RunSpec,
    session_id: &str,
    args: Vec<String>,
    dir: &Path,
    halt: &Halt,
    missing: &str,
) -> Result<Ended, Failed> {
    let mut proc = Proc::start(spec, session_id, args, dir, false);
    let mut ended = Ended::default();
    let mut halted = None;
    let waiting = halt.wait();
    tokio::pin!(waiting);
    let end = loop {
        tokio::select! {
            why = &mut waiting, if halted.is_none() => {
                halted = Some(why);
                proc.stop();
            }
            heard = proc.next() => match heard {
                Heard::Stdout(text) => keep(&mut ended.stdout, &text),
                Heard::Stderr(text) => keep(&mut ended.stderr, &text),
                Heard::End(end) => break end,
            },
        }
    };
    if let Some(why) = halted {
        return Err(Failed::Halted(why));
    }
    match end {
        End::Code(code) => Ok(Ended { code, ..ended }),
        End::NotFound => Err(Failed::say(missing)),
        End::NotStarted(e) => Err(Failed::Log(e)),
    }
}

/// Adds to what is kept of a stream, up to MAX_OUTPUT.
pub(super) fn keep(to: &mut String, text: &str) {
    if to.len() < MAX_OUTPUT {
        to.push_str(text);
    }
}
