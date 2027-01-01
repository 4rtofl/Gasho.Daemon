// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Where the direct way is listened on, and who is let in: a socket in the state folder that its user alone may open (a
// named pipe on Windows), and only processes of that user (unix.rs, windows.rs). No port of the network is opened. What
// the connections say is serve.rs's.
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use gasho_os::ipc::{LocalListener, LocalStream, MAX_PATH_BYTES, blocking};
use tokio::task::JoinHandle;

use crate::log;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
pub use unix::{User, own_user};
#[cfg(unix)]
use unix::{let_in, make_own};
#[cfg(windows)]
pub use windows::{User, own_user};
#[cfg(windows)]
use windows::{let_in, make_own};

/// The socket, in the state folder.
pub const SOCKET: &str = "direct.sock";

pub fn socket_of(state_dir: &Path) -> PathBuf {
    state_dir.join(SOCKET)
}

/// The direct way while it is open: dropped, it is closed and its socket is gone. The connections let in go on.
pub struct Listening {
    file: PathBuf,
    accepting: JoinHandle<()>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.accepting.abort();
        let _ = std::fs::remove_file(&self.file);
    }
}

/// Takes away the socket of a gasho-daemon that was killed, where none answers.
pub fn sweep(file: &Path) {
    if let Err(e) = blocking::LocalStream::connect(file)
        && e.kind() == ErrorKind::ConnectionRefused
    {
        let _ = std::fs::remove_file(file);
    }
}

/// Listens on `file` and gives `take` each connection of the user `owner`; any other is closed without a word. A socket
/// that a gasho-daemon that was killed left is replaced; one that answers is left alone (Err).
pub async fn listen(
    file: &Path,
    owner: User,
    take: impl Fn(LocalStream) + Send + 'static,
) -> Result<Listening, String> {
    let wrong = |e: std::io::Error| format!("{}: {e}", file.display());
    if file.as_os_str().len() > MAX_PATH_BYTES {
        return Err(format!(
            "{}: the path is too long for a socket ({MAX_PATH_BYTES} bytes at most)",
            file.display()
        ));
    }
    if LocalStream::connect(file).await.is_ok() {
        return Err(format!("{}: another gasho-daemon answers there", file.display()));
    }
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(wrong(e)),
        _ => {}
    }
    let listener = LocalListener::bind(file).map_err(wrong)?;
    if let Err(e) = make_own(file) {
        let _ = std::fs::remove_file(file);
        return Err(wrong(e));
    }
    let accepting = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((c, _)) => match let_in(&c, owner) {
                    Ok(()) => take(c),
                    Err(why) => log!("direct: refused a connection {why}"),
                },
                // Too many open files, say: others may close meanwhile.
                Err(e) => {
                    log!("direct: cannot accept a connection: {e}");
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            }
        }
    });
    Ok(Listening {
        file: file.to_path_buf(),
        accepting,
    })
}

#[cfg(test)]
mod tests;
