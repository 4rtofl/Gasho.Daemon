// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

/// Unix sockets take a path of about 100 bytes at most (104 on macOS).
pub const MAX_PATH_BYTES: usize = 100;

/// As gasho-terminal-host has them: each call blocks.
pub mod blocking {
    pub use std::os::unix::net::{UnixListener as LocalListener, UnixStream as LocalStream};
}

#[cfg(feature = "tokio")]
pub use tokio::net::{UnixListener as LocalListener, UnixStream as LocalStream};

#[cfg(feature = "tokio")]
pub use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
