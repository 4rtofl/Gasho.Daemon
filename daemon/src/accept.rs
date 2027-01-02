// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Takes the connections of a listener for as long as the daemon runs: one that cannot be taken (no file descriptor is
// left for a while, say) is tried again, and does not end the listening.
use std::future::Future;
use std::io;

use gasho_os::ipc::{LocalListener, LocalStream};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};

/// A listener that connections are taken from.
pub(crate) trait Accept: Send + Sync + 'static {
    type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static;

    fn incoming(&self) -> impl Future<Output = io::Result<Self::Stream>> + Send;
}

impl Accept for LocalListener {
    type Stream = LocalStream;

    async fn incoming(&self) -> io::Result<LocalStream> {
        self.accept().await.map(|(c, _)| c)
    }
}

impl Accept for TcpListener {
    type Stream = TcpStream;

    async fn incoming(&self) -> io::Result<TcpStream> {
        self.accept().await.map(|(c, _)| c)
    }
}

pub(crate) struct Acceptor<A> {
    listener: A,
    /// Which listener it is, in the log.
    what: &'static str,
}

impl<A: Accept> Acceptor<A> {
    pub(crate) fn new(listener: A, what: &'static str) -> Acceptor<A> {
        Acceptor { listener, what }
    }

    /// The next connection.
    pub(crate) async fn next(&mut self) -> A::Stream {
        let _ = (&self.listener, self.what);
        todo!()
    }
}
