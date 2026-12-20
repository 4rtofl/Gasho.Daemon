// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The fence of WASI around a part: its own folder (data-dir) and no other, at the same path as on the host, so that the
// paths it gives commands are those it reads; no environment, no arguments, no network (wasmtime-wasi denies every
// address and name lookup unless told); stdin closed; what it writes to stdout and stderr goes to the host's log, one
// line at a time.
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::AsyncWrite;
use wasmtime::Result;
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder};

/// What a part writes to the host's log: a line of its stdout or stderr ("stdout", "stderr"), or of host.log.
pub type LogSink = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// A line longer than this is written in pieces.
const MAX_LINE: usize = 16 * 1024;

/// WASI for a part whose folder is `data_dir` (made already), writing to `log`.
pub fn wasi(data_dir: &Path, log: LogSink) -> Result<WasiCtx> {
    let guest = data_dir.to_string_lossy().into_owned();
    let mut b = WasiCtxBuilder::new();
    b.preopened_dir(data_dir, &guest, FsPerms::ReadWrite)?
        .initial_cwd(&guest)
        .stdout(LogStream {
            log: log.clone(),
            stream: "stdout",
        })
        .stderr(LogStream { log, stream: "stderr" })
        .allow_tcp(false)
        .allow_udp(false)
        .allow_ip_name_lookup(false);
    Ok(b.build())
}

/// stdout or stderr of a part, into the host's log.
struct LogStream {
    log: LogSink,
    stream: &'static str,
}

impl IsTerminal for LogStream {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for LogStream {
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        Box::new(LineWriter {
            log: self.log.clone(),
            stream: self.stream,
            line: Vec::new(),
        })
    }
}

/// Writes whole lines to the log; what is left when it is dropped, too.
struct LineWriter {
    log: LogSink,
    stream: &'static str,
    line: Vec<u8>,
}

impl LineWriter {
    fn flush_line(&mut self) {
        let text = String::from_utf8_lossy(&self.line);
        let text = text.trim_end_matches(['\n', '\r']);
        if !text.trim().is_empty() {
            (self.log)(self.stream, text);
        }
        self.line.clear();
    }
}

impl AsyncWrite for LineWriter {
    fn poll_write(mut self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        for &b in buf {
            self.line.push(b);
            if b == b'\n' || self.line.len() >= MAX_LINE {
                self.flush_line();
            }
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        if !self.line.is_empty() {
            self.flush_line();
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for LineWriter {
    fn drop(&mut self) {
        if !self.line.is_empty() {
            self.flush_line();
        }
    }
}
