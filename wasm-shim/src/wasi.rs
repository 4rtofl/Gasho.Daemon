// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The WASI of a store: only the folders the host names, no environment, no arguments, no network; stdout and stderr go
// to the host a line at a time (a "log" event).
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use serde_json::{Value, json};
use tokio::io::AsyncWrite;
use wasmtime::{Result, bail};
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxBuilder};

use crate::events::Events;

pub fn build(config: &Value, events: Arc<Events>, inst: u64) -> Result<WasiCtx> {
    let mut b = WasiCtxBuilder::new();
    for p in config["preopens"].as_array().into_iter().flatten() {
        let (Some(host), Some(guest)) = (p["host"].as_str(), p["guest"].as_str()) else {
            bail!("a preopen needs host and guest");
        };
        let perms = if p["readOnly"].as_bool() == Some(true) {
            FsPerms::ReadOnly
        } else {
            FsPerms::ReadWrite
        };
        b.preopened_dir(host, guest, perms)?;
    }
    if let Some(cwd) = config["cwd"].as_str() {
        b.initial_cwd(cwd);
    }
    let max = config["maxLogLine"].as_u64().unwrap_or(u64::MAX).max(1) as usize;
    let log = |stream| LogStream {
        events: events.clone(),
        inst,
        stream,
        max,
    };
    b.stdout(log("stdout"))
        .stderr(log("stderr"))
        .allow_tcp(false)
        .allow_udp(false)
        .allow_ip_name_lookup(false);
    Ok(b.build())
}

#[derive(Clone)]
struct LogStream {
    events: Arc<Events>,
    inst: u64,
    stream: &'static str,
    max: usize,
}

impl IsTerminal for LogStream {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for LogStream {
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        Box::new(LineWriter {
            to: self.clone(),
            line: Vec::new(),
        })
    }
}

struct LineWriter {
    to: LogStream,
    line: Vec<u8>,
}

impl LineWriter {
    fn flush_line(&mut self) {
        if self.line.is_empty() {
            return;
        }
        self.to.events.push(json!({
            "ev": "log", "inst": self.to.inst, "stream": self.to.stream,
            "line": String::from_utf8_lossy(&self.line),
        }));
        self.line.clear();
    }
}

impl AsyncWrite for LineWriter {
    fn poll_write(mut self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        for &b in buf {
            self.line.push(b);
            if b == b'\n' || self.line.len() >= self.to.max {
                self.flush_line();
            }
        }
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        self.flush_line();
        Poll::Ready(Ok(()))
    }
}

impl Drop for LineWriter {
    fn drop(&mut self) {
        self.flush_line();
    }
}
