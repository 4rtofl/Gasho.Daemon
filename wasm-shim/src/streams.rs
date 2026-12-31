// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// stream<u8> and future<result<_, stream-error>> between the guest and the host (wasm-host/src/streams.rs): the only
// streams and futures the WIT has outside WASI (process.child). A stream the host writes is fed by gsw_stream_write, one
// "stream-taken" for each chunk; a stream the guest writes comes as "stream-data", each held until gsw_stream_ack.
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use serde_json::json;
use tokio::sync::{mpsc, oneshot};
use wasmtime::component::{
    ComponentType, Destination, Lift, Lower, Source, StreamConsumer, StreamProducer, StreamResult, VecBuffer,
};
use wasmtime::{AsContextMut, Result, StoreContextMut};

use crate::events::Events;
use crate::value::base64;

/// The error of the future of `write-stdin` (WIT gasho:plugin/process.stream-error).
#[derive(Clone, Copy, ComponentType, Lift, Lower)]
#[component(enum)]
#[repr(u8)]
pub enum StreamError {
    #[component(name = "closed")]
    Closed,
    #[component(name = "failed")]
    Failed,
}

/// Fed by the host.
pub struct Produced {
    pub rx: mpsc::UnboundedReceiver<Vec<u8>>,
    pub rest: Vec<u8>,
    pub at: usize,
    pub events: Arc<Events>,
    pub inst: u64,
    pub id: u64,
}

impl Drop for Produced {
    fn drop(&mut self) {
        self.events
            .push(json!({"ev": "stream-closed", "inst": self.inst, "stream": self.id}));
    }
}

impl<D> StreamProducer<D> for Produced {
    type Item = u8;
    type Buffer = VecBuffer<u8>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, D>,
        dst: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        if dst.remaining(store.as_context_mut())? == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        while self.at >= self.rest.len() {
            match self.rx.poll_recv(cx) {
                Poll::Ready(Some(chunk)) => {
                    self.rest = chunk;
                    self.at = 0;
                }
                Poll::Ready(None) => return Poll::Ready(Ok(StreamResult::Dropped)),
                Poll::Pending if finish => return Poll::Ready(Ok(StreamResult::Cancelled)),
                Poll::Pending => return Poll::Pending,
            }
        }
        let mut dst = dst.as_direct(store, 8192);
        let room = dst.remaining()?;
        let n = room.len().min(self.rest.len() - self.at);
        room[..n].copy_from_slice(&self.rest[self.at..self.at + n]);
        dst.mark_written(n);
        self.at += n;
        if self.at >= self.rest.len() {
            self.events.push(json!({
                "ev": "stream-taken", "inst": self.inst, "stream": self.id, "len": self.rest.len(),
            }));
        }
        Poll::Ready(Ok(StreamResult::Completed))
    }
}

/// Taken by the host.
pub struct Consumed {
    /// gsw_stream_ack (true) or gsw_stream_drop (false) of each chunk, in turn.
    pub acks: mpsc::UnboundedReceiver<bool>,
    pub waiting: bool,
    pub events: Arc<Events>,
    pub inst: u64,
    pub id: u64,
}

impl Drop for Consumed {
    fn drop(&mut self) {
        self.events
            .push(json!({"ev": "stream-end", "inst": self.inst, "stream": self.id}));
    }
}

impl Consumed {
    fn poll_ack(&mut self, cx: &mut Context<'_>, finish: bool) -> Poll<Result<StreamResult>> {
        match self.acks.poll_recv(cx) {
            Poll::Ready(Some(true)) => {
                self.waiting = false;
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(_) => Poll::Ready(Ok(StreamResult::Dropped)),
            // The chunk is the host's already; its ack is taken by the next one.
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<D> StreamConsumer<D> for Consumed {
    type Item = u8;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<D>,
        src: Source<Self::Item>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        if self.waiting {
            return self.poll_ack(cx, finish);
        }
        let mut src = src.as_direct(store);
        let buf = src.remaining()?;
        if buf.is_empty() {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let n = buf.len();
        self.events.push(json!({
            "ev": "stream-data", "inst": self.inst, "stream": self.id, "data": base64(buf),
        }));
        src.mark_read(n);
        self.waiting = true;
        self.poll_ack(cx, finish)
    }
}

pub type FutureResult = oneshot::Receiver<std::result::Result<(), StreamError>>;
