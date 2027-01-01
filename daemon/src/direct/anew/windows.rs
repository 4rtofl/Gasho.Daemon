// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Windows has no way to run a program in the place of another: gasho-daemon ends, and gasho-daemon-service starts it
// again, as after an update (UPDATE_EXIT_CODE). One that a person started in a terminal is theirs to start again. The
// sessions' terminals go on either way, and nobody has to wait for them: a process that ended is gone here.

pub fn take_children() {}

pub async fn wait_for_children() {}

/// Says why this process ends instead.
pub async fn exec() -> std::io::Error {
    std::io::Error::other(if crate::self_update::run_as_service() {
        "gasho-daemon-service starts it again"
    } else {
        "start gasho-daemon again"
    })
}
