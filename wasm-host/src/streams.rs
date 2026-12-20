// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The streams of a command a part talks with (process.child): its stdout and stderr as a stream<u8> the part reads,
// and a stream<u8> the part writes, into its stdin.
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::oneshot;
use wasmtime::component::{
    Destination, FutureReader, Source, StreamConsumer, StreamProducer, StreamReader, StreamResult, VecBuffer,
};
use wasmtime::{AsContextMut, Result, StoreContextMut};

use crate::bindings::import::process::StreamError;

const BUFFER: usize = 8192;

struct ReadProducer {
    rx: Option<Pin<Box<dyn AsyncRead + Send + Sync>>>,
}

impl<D> StreamProducer<D> for ReadProducer {
    type Item = u8;
    type Buffer = VecBuffer<u8>;

    fn poll_produce<'a>(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut store: StoreContextMut<'a, D>,
        dst: Destination<'a, Self::Item, Self::Buffer>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        let Some(rx) = self.rx.as_mut() else {
            return Poll::Ready(Ok(StreamResult::Dropped));
        };
        // An empty read asks whether it may read: AsyncRead cannot tell, so it may.
        if dst.remaining(store.as_context_mut())? == Some(0) {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let mut dst = dst.as_direct(store, BUFFER);
        let mut buf = ReadBuf::new(dst.remaining()?);
        match rx.as_mut().poll_read(cx, &mut buf) {
            Poll::Ready(Ok(())) if buf.filled().is_empty() => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Ready(Ok(())) => {
                let n = buf.filled().len();
                dst.mark_written(n);
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(Err(_)) => Poll::Ready(Ok(StreamResult::Dropped)),
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// What `rx` gives, as a stream the part reads; a stream that has ended when there is none.
pub fn read_stream<S: AsContextMut>(
    store: S,
    rx: Option<impl AsyncRead + Send + Sync + 'static>,
) -> Result<StreamReader<u8>> {
    StreamReader::new(
        store,
        ReadProducer {
            rx: rx.map(|r| Box::pin(r) as Pin<Box<dyn AsyncRead + Send + Sync>>),
        },
    )
}

struct WriteConsumer {
    tx: Option<Pin<Box<dyn AsyncWrite + Send + Sync>>>,
    result: Option<oneshot::Sender<StreamError>>,
    flushing: bool,
}

impl WriteConsumer {
    fn failed(&mut self, e: StreamError) -> Poll<Result<StreamResult>> {
        if let Some(r) = self.result.take() {
            let _ = r.send(e);
        }
        self.tx = None;
        Poll::Ready(Ok(StreamResult::Dropped))
    }

    fn flush(&mut self, cx: &mut Context<'_>, finish: bool) -> Poll<Result<StreamResult>> {
        let Some(tx) = self.tx.as_mut() else {
            return self.failed(StreamError::Closed);
        };
        match tx.as_mut().poll_flush(cx) {
            Poll::Ready(Ok(())) => {
                self.flushing = false;
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Poll::Ready(Err(e)) => self.failed(error_of(&e)),
            Poll::Pending if finish => {
                self.flushing = false;
                Poll::Ready(Ok(StreamResult::Cancelled))
            }
            Poll::Pending => {
                self.flushing = true;
                Poll::Pending
            }
        }
    }
}

fn error_of(e: &std::io::Error) -> StreamError {
    if e.kind() == std::io::ErrorKind::BrokenPipe {
        StreamError::Closed
    } else {
        StreamError::Failed
    }
}

impl<D> StreamConsumer<D> for WriteConsumer {
    type Item = u8;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<D>,
        src: Source<Self::Item>,
        finish: bool,
    ) -> Poll<Result<StreamResult>> {
        if self.flushing {
            return self.flush(cx, finish);
        }
        let mut src = src.as_direct(store);
        let buf = src.remaining()?;
        if buf.is_empty() {
            return Poll::Ready(Ok(StreamResult::Completed));
        }
        let Some(tx) = self.tx.as_mut() else {
            return self.failed(StreamError::Closed);
        };
        match tx.as_mut().poll_write(cx, buf) {
            Poll::Ready(Ok(0)) => self.failed(StreamError::Closed),
            Poll::Ready(Ok(n)) => {
                src.mark_read(n);
                self.flush(cx, finish)
            }
            Poll::Ready(Err(e)) => self.failed(error_of(&e)),
            Poll::Pending if finish => Poll::Ready(Ok(StreamResult::Cancelled)),
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Writes what the part sends on `data` to `tx` (closed at the stream's end, when the consumer is dropped): a future of
/// how it went.
pub fn write_stream<S: AsContextMut>(
    mut store: S,
    data: StreamReader<u8>,
    tx: Option<impl AsyncWrite + Send + Sync + 'static>,
) -> Result<FutureReader<std::result::Result<(), StreamError>>> {
    let (result, rx) = oneshot::channel();
    data.pipe(
        &mut store,
        WriteConsumer {
            tx: tx.map(|t| Box::pin(t) as Pin<Box<dyn AsyncWrite + Send + Sync>>),
            result: Some(result),
            flushing: false,
        },
    )?;
    FutureReader::new(&mut store, async {
        wasmtime::error::Ok(match rx.await {
            Ok(e) => Err(e),
            Err(_) => Ok(()),
        })
    })
}
