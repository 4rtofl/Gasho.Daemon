// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The socket may be opened by its user alone (0600), and, whoever opened it, only processes of that user are let in: the
// kernel says whose the other end is.
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use gasho_os::ipc::LocalStream;

pub type User = u32;

/// The user gasho-daemon runs as.
pub fn own_user() -> User {
    // SAFETY: geteuid(2) has no arguments and cannot fail.
    unsafe { libc::geteuid() }
}

/// Lets nobody else open the socket `file`.
pub fn make_own(file: &Path) -> std::io::Result<()> {
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))
}

/// Whether the other end of `c` is a process of `owner`; Err: why it is not let in.
pub fn let_in(c: &LocalStream, owner: User) -> Result<(), String> {
    match c.peer_cred() {
        Ok(peer) if peer.uid() == owner => Ok(()),
        Ok(peer) => Err(format!("of another user (uid {})", peer.uid())),
        Err(e) => Err(format!("whose user is not known: {e}")),
    }
}
