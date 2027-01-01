// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Where the direct way is listened on, and who is let in: a Unix socket in the state folder that its user alone may
// open (0600), and, whoever opened it, only processes of that user (the kernel says whose the other end is). No port of
// the network is opened. What the connections say is serve.rs's: another kind of way (a named pipe of Windows) is added
// here, by giving `serve::take` its connections.
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;

use crate::log;

/// The socket, in the state folder.
pub const SOCKET: &str = "direct.sock";

/// The most bytes of a socket's path: macOS allows 103, and its end.
const MAX_SOCKET_PATH: usize = 100;

pub fn socket_of(state_dir: &Path) -> PathBuf {
    state_dir.join(SOCKET)
}

/// The user gasho-daemon runs as.
pub fn own_user() -> u32 {
    // SAFETY: geteuid(2) has no arguments and cannot fail.
    unsafe { libc::geteuid() }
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
    if let Err(e) = std::os::unix::net::UnixStream::connect(file)
        && e.kind() == ErrorKind::ConnectionRefused
    {
        let _ = std::fs::remove_file(file);
    }
}

/// Listens on `file` and gives `take` each connection of the user `owner`; any other is closed without a word. A socket
/// that a gasho-daemon that was killed left is replaced; one that answers is left alone (Err).
pub async fn listen(file: &Path, owner: u32, take: impl Fn(UnixStream) + Send + 'static) -> Result<Listening, String> {
    let wrong = |e: std::io::Error| format!("{}: {e}", file.display());
    if file.as_os_str().len() > MAX_SOCKET_PATH {
        return Err(format!(
            "{}: the path is too long for a socket ({MAX_SOCKET_PATH} bytes at most)",
            file.display()
        ));
    }
    if UnixStream::connect(file).await.is_ok() {
        return Err(format!("{}: another gasho-daemon answers there", file.display()));
    }
    match std::fs::remove_file(file) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(wrong(e)),
        _ => {}
    }
    let listener = UnixListener::bind(file).map_err(wrong)?;
    if let Err(e) = std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)) {
        let _ = std::fs::remove_file(file);
        return Err(wrong(e));
    }
    let accepting = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((c, _)) => match c.peer_cred() {
                    Ok(peer) if peer.uid() == owner => take(c),
                    Ok(peer) => log!("direct: refused a connection of another user (uid {})", peer.uid()),
                    Err(e) => log!("direct: refused a connection whose user is not known: {e}"),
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
