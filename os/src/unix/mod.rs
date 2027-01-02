// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

pub mod errno;
pub mod fs;
pub mod ipc;
pub mod machine;
pub mod process;
pub mod random;
pub mod time;
pub mod tty;

#[cfg(feature = "tokio")]
pub mod unix_socket {
    pub use tokio::net::{UnixListener, UnixStream};

    /// Whether a program listens on `socket`. Blocks.
    pub fn listens(socket: &std::path::Path) -> bool {
        std::os::unix::net::UnixStream::connect(socket).is_ok()
    }
}
