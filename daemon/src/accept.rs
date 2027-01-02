// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Takes the connections of a listener for as long as the daemon runs: one that cannot be taken (no file descriptor is
// left for a while, say) is tried again, and does not end the listening.
use std::future::Future;
use std::io;
use std::time::Duration;

use gasho_os::ipc::{LocalListener, LocalStream};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::Instant;

use crate::log;

/// Before the next try after one that failed.
const RETRY_WAIT: Duration = Duration::from_millis(100);
/// Failures are logged this many times at most, until none comes for QUIET.
const LOG_LIMIT: u32 = 3;
const QUIET: Duration = Duration::from_secs(60);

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
    /// The failures logged since the last QUIET without one.
    logged: u32,
    failed: Option<Instant>,
}

impl<A: Accept> Acceptor<A> {
    pub(crate) fn new(listener: A, what: &'static str) -> Acceptor<A> {
        Acceptor {
            listener,
            what,
            logged: 0,
            failed: None,
        }
    }

    /// The next connection.
    pub(crate) async fn next(&mut self) -> A::Stream {
        loop {
            let tried = self.listener.incoming().await;
            match tried {
                Ok(c) => return c,
                Err(e) => {
                    self.log(e);
                    tokio::time::sleep(RETRY_WAIT).await;
                }
            }
        }
    }

    fn log(&mut self, e: io::Error) {
        if self.failed.is_none_or(|t| t.elapsed() >= QUIET) {
            self.logged = 0;
        }
        self.failed = Some(Instant::now());
        if self.logged >= LOG_LIMIT {
            return;
        }
        self.logged += 1;
        let more = if self.logged == LOG_LIMIT {
            " (not logged again until a minute passes without a failure)"
        } else {
            ""
        };
        log!("{}: cannot accept a connection: {e}{more}", self.what);
    }
}

// For the tests of the control socket and of the hooks, which are for Unix.
#[cfg(all(test, unix))]
pub(crate) mod fake {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// A listener that keeps failing like this takes nothing more, so that a loop that does not wait between its tries
    /// ends up here, and is told by the number of them.
    const GIVE_UP: usize = 1000;

    /// `listener`, whose first `failures` tries fail with `error`.
    pub(crate) struct Flaky<A> {
        listener: A,
        failures: usize,
        error: &'static str,
        tries: Arc<AtomicUsize>,
    }

    impl<A> Flaky<A> {
        pub(crate) fn new(listener: A, failures: usize, error: &'static str) -> Flaky<A> {
            Flaky {
                listener,
                failures,
                error,
                tries: Arc::default(),
            }
        }

        pub(crate) fn tries(&self) -> Arc<AtomicUsize> {
            self.tries.clone()
        }
    }

    impl<A: Accept> Accept for Flaky<A> {
        type Stream = A::Stream;

        async fn incoming(&self) -> io::Result<A::Stream> {
            let n = self.tries.fetch_add(1, Ordering::SeqCst);
            if n < self.failures {
                if n >= GIVE_UP {
                    std::future::pending::<()>().await;
                }
                return Err(io::Error::other(self.error));
            }
            self.listener.incoming().await
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::DuplexStream;
    use tokio::sync::{Mutex, mpsc};
    use tokio::time::{advance, timeout};

    use super::*;
    use crate::util::shown_with;

    /// A listener whose tries end as it is told.
    struct Told(Mutex<mpsc::UnboundedReceiver<io::Result<DuplexStream>>>);

    impl Accept for Told {
        type Stream = DuplexStream;

        async fn incoming(&self) -> io::Result<DuplexStream> {
            match self.0.lock().await.recv().await {
                Some(next) => next,
                None => std::future::pending().await,
            }
        }
    }

    type Tell = mpsc::UnboundedSender<io::Result<DuplexStream>>;

    fn told(what: &'static str) -> (Tell, Acceptor<Told>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (tx, Acceptor::new(Told(Mutex::new(rx)), what))
    }

    /// Fails `failures` times, then gives a connection, and takes it.
    async fn fail_then_take(tell: &Tell, acceptor: &mut Acceptor<Told>, failures: usize) {
        for _ in 0..failures {
            tell.send(Err(io::Error::other("no file descriptor is left"))).unwrap();
        }
        tell.send(Ok(tokio::io::duplex(1).0)).unwrap();
        timeout(Duration::from_secs(30), acceptor.next()).await.unwrap();
    }

    // 4rtofl/Gasho.Daemon#681
    #[tokio::test(start_paused = true)]
    async fn failures_that_come_between_connections_are_logged_at_most_three_times() {
        let what = "the listener that fails every other time";
        let (tell, mut acceptor) = told(what);
        for _ in 0..20 {
            fail_then_take(&tell, &mut acceptor, 1).await;
        }
        let lines = shown_with(what);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].contains("no file descriptor is left"), "{lines:?}");
    }

    // 4rtofl/Gasho.Daemon#681
    #[tokio::test(start_paused = true)]
    async fn failures_are_logged_again_only_after_a_minute_without_one() {
        let what = "the listener that is quiet for a while";
        let (tell, mut acceptor) = told(what);
        fail_then_take(&tell, &mut acceptor, 5).await;
        assert_eq!(shown_with(what).len(), 3);
        advance(Duration::from_secs(59)).await;
        fail_then_take(&tell, &mut acceptor, 1).await;
        assert_eq!(shown_with(what).len(), 3);
        advance(Duration::from_secs(61)).await;
        fail_then_take(&tell, &mut acceptor, 1).await;
        assert_eq!(shown_with(what).len(), 4);
    }
}
