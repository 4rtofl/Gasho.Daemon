// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The named pipe is made with the permissions that let in the user gasho-daemon runs as alone, and nobody over the
// network (os/src/windows/ipc.rs): Windows refuses everybody else as they open it, so there is no connection of another
// user to look at. The same goes for the file that names the pipe.
use std::path::Path;

use gasho_os::ipc::LocalStream;

/// The user gasho-daemon runs as: no other can be asked for.
#[derive(Clone, Copy)]
pub struct User;

pub fn own_user() -> User {
    User
}

pub fn make_own(_file: &Path) -> std::io::Result<()> {
    Ok(())
}

pub fn let_in(_c: &LocalStream, _owner: User) -> Result<(), String> {
    Ok(())
}
