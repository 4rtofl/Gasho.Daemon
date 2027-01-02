// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Runs in the place of this process: its number, its output and its children stay.
use std::sync::OnceLock;

use super::LOOK_EVERY;

/// The processes this one has started and did not wait for (the relays of the agents, the terminals), handed to itself
/// run anew, which waits for them: to the kernel they are still its children.
const CHILDREN_ENV: &str = "GASHO_CHILDREN";

static CHILDREN: OnceLock<Vec<i32>> = OnceLock::new();

/// Takes the children of the gasho-daemon before out of the environment. At the start of main.
pub fn take_children() {
    let Ok(text) = std::env::var(CHILDREN_ENV) else { return };
    // SAFETY: called at the start of main, before any other thread runs.
    unsafe { std::env::remove_var(CHILDREN_ENV) };
    let _ = CHILDREN.set(text.split(',').filter_map(|p| p.parse().ok()).collect());
}

/// Waits for those children as they end: one that ended and is not waited for looks as if it still ran.
pub async fn wait_for_children() {
    let mut left = CHILDREN.get().cloned().unwrap_or_default();
    while !left.is_empty() {
        // SAFETY: waitpid(2) of a process by its id, without waiting; the status is not asked for.
        left.retain(|pid| unsafe { libc::waitpid(*pid, std::ptr::null_mut(), libc::WNOHANG) } == 0);
        tokio::time::sleep(LOOK_EVERY).await;
    }
}

/// The processes whose parent this one is, as `ps` lists them.
async fn children() -> Vec<String> {
    let listed = tokio::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid="])
        .stdin(std::process::Stdio::null())
        .output()
        .await;
    let Ok(listed) = listed else { return Vec::new() };
    let own = std::process::id().to_string();
    String::from_utf8_lossy(&listed.stdout)
        .lines()
        .filter_map(|l| l.trim().split_once(char::is_whitespace))
        .filter(|(_, parent)| parent.trim() == own)
        .map(|(pid, _)| pid.to_string())
        .collect()
}

/// Runs this program anew in the place of this process, with the same arguments. Returns only when it cannot.
pub async fn exec() -> std::io::Error {
    use std::os::unix::process::CommandExt;
    let children = children().await.join(",");
    std::process::Command::new(crate::install::this_program())
        .args(std::env::args_os().skip(1))
        .env(CHILDREN_ENV, children)
        .exec()
}
