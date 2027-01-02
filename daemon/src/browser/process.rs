// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A Chromium without a window, one per session, in a process group of its own. It is spoken to over the file
// descriptors 3 and 4 (cdp.rs) and listens on no port. Its data folder is the session's, never that of the browser the
// person uses. It keeps its sandbox: where the working server does not let it have one, it does not start, and the
// person is told.
use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_os::ipc::{OwnedReadHalf, OwnedWriteHalf};
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use super::cdp::{Cdp, Event};

/// How long it may take to answer after it was started.
const START_WAIT: Duration = Duration::from_secs(30);
/// How long it may take to end after it was asked to: it writes its cookies.
const END_WAIT: Duration = Duration::from_secs(3);
/// How many of the last lines it wrote are kept, to tell why it did not start.
const LINES: usize = 40;

/// The fineness it draws with. A screen of less is made from it by scaling down; it cannot be raised once it runs
/// (Emulation.setDeviceMetricsOverride's deviceScaleFactor does not reach the screencast).
pub const FINENESS: f64 = 2.0;

/// Where the machine lets only a program of a package have the sandbox.
pub const INSTALL_ONE: &str = "この working server の設定では、取ってきた Chromium を動かせません（sandbox が使えません）。Chrome をパッケージで入れてから、開き直してください。";

const ARGS: &[&str] = &[
    "--headless=new",
    "--remote-debugging-pipe",
    "--no-first-run",
    "--no-default-browser-check",
    "--no-service-autorun",
    "--disable-background-networking",
    "--disable-component-update",
    "--disable-default-apps",
    "--disable-extensions",
    "--disable-sync",
    "--disable-breakpad",
    "--disable-features=MediaRouter,Translate,OptimizationHints",
    // Its own store: neither the person's keyring nor a question about it.
    "--password-store=basic",
    "--use-mock-keychain",
    "--hide-crash-restore-bubble",
    "--mute-audio",
    // A page that is gone back to is read again: one that was kept would tell nothing of itself anew.
    "--disable-back-forward-cache",
    // A tab that is not in front is watched too, by another view.
    "--disable-renderer-backgrounding",
    "--disable-backgrounding-occluded-windows",
    "--disable-background-timer-throttling",
    "--force-device-scale-factor=2",
    "--window-size=1280,800",
];

pub struct Chromium {
    pub cdp: Arc<Cdp>,
    child: tokio::process::Child,
    group: i32,
}

/// Starts `program` with its data in `data`, and waits for its first answer. `shim` is a folder that is put first in
/// its PATH, made here.
pub async fn start(
    program: &Path,
    data: &Path,
    shim: &Path,
    env: &IndexMap<String, String>,
) -> Result<(Chromium, mpsc::UnboundedReceiver<Event>), String> {
    start_with(program, data, shim, env, &[]).await
}

/// The same, with more flags. Of one that both have, theirs counts.
pub async fn start_with(
    program: &Path,
    data: &Path,
    shim: &Path,
    env: &IndexMap<String, String>,
    flags: &[String],
) -> Result<(Chromium, mpsc::UnboundedReceiver<Event>), String> {
    let failed = |e: std::io::Error| format!("Chromium を起動できませんでした：{e}");
    std::fs::create_dir_all(data).map_err(failed)?;
    let path = with_shim(shim, env.get("PATH").map_or("", String::as_str)).map_err(failed)?;
    // On Linux the shim is enough, and leaves the page as it is.
    if cfg!(target_os = "macos") {
        bar_mail(data).map_err(failed)?;
    }
    let mut data_arg = std::ffi::OsString::from("--user-data-dir=");
    data_arg.push(data);
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(ARGS)
        .args(flags)
        .arg(data_arg)
        .arg("about:blank")
        .env_clear()
        .envs(env)
        .env("PATH", path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let (mut child, read, write) = spawn_with_pipes(&mut cmd).map_err(failed)?;
    let group = child.id().map_or(0, |p| p as i32);
    let said = Arc::new(Mutex::new(VecDeque::new()));
    let reading = child.stderr.take().map(|e| {
        let said = said.clone();
        tokio::spawn(async move {
            // Read to the end, or it would wait to write. Kept only until it runs: a line may hold a page's address.
            let mut lines = BufReader::new(e).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut said = said.lock().unwrap();
                if said.len() == LINES {
                    said.pop_front();
                }
                said.push_back(line);
            }
        })
    });
    let (cdp, events) = Cdp::over(read, write);
    let chromium = Chromium { cdp, child, group };
    let hello = chromium
        .cdp
        .call_within(START_WAIT, None, "Browser.getVersion", json!({}));
    if let Err(e) = hello.await {
        drop(chromium);
        // What it wrote last comes as it ends.
        if let Some(r) = reading {
            let _ = tokio::time::timeout(Duration::from_secs(1), r).await;
        }
        let said = said.lock().unwrap();
        return Err(why_not(said.iter().map(String::as_str), &e));
    }
    Ok((chromium, events))
}

/// Starts `cmd` in a group of its own, which reads from its file descriptor 3 and writes to 4: what it writes, and what
/// it reads.
#[cfg(unix)]
fn spawn_with_pipes(
    cmd: &mut tokio::process::Command,
) -> std::io::Result<(tokio::process::Child, OwnedReadHalf, OwnedWriteHalf)> {
    use std::os::fd::AsRawFd;
    let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
    let fd = theirs.as_raw_fd();
    // SAFETY: only fcntl and dup2, which are async-signal-safe, run between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            // Out of the way first: it may be 3 or 4 itself. It reads from 3 and writes to 4, both ends of one socket.
            let high = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 10);
            if high < 0 || libc::dup2(high, 3) < 0 || libc::dup2(high, 4) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = gasho_os::process::spawn_group_async(cmd)?;
    drop(theirs);
    ours.set_nonblocking(true)?;
    let (read, write) = tokio::net::UnixStream::from_std(ours)?.into_split();
    Ok((child, read, write))
}

/// Windows has no file descriptors to hand a program but its own three: not done yet (docs/windows.md).
#[cfg(windows)]
fn spawn_with_pipes(
    _: &mut tokio::process::Command,
) -> std::io::Result<(tokio::process::Child, OwnedReadHalf, OwnedWriteHalf)> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// `path` with `shim` first. In `shim` is an xdg-open that does nothing: a link to another program (mailto:) has
/// Chromium run xdg-open, which would open that program on the working server. (macOS has no such command: bar_mail.)
fn with_shim(shim: &Path, path: &str) -> std::io::Result<String> {
    let file = shim.join("xdg-open");
    if !file.exists() {
        std::fs::create_dir_all(shim)?;
        // Written whole before it has its name: another session's Chromium may start now.
        let new = shim.join(format!(".xdg-open-{}", super::unique()));
        std::fs::write(&new, "#!/bin/sh\nexit 0\n")?;
        gasho_os::fs::make_program(&new)?;
        std::fs::rename(&new, &file)?;
    }
    Ok(format!("{}:{path}", shim.display()))
}

/// Has the Chromium with its data in `data` refuse every way to a mail address, before it looks for a program. mailto:
/// is the one scheme it opens a program for without a question (external_protocol_handler.cc: GetBlockState); the
/// question about the others is never answered here. The list is that of the policy URLBlocklist, which it reads from
/// its data folder where no policy of the machine sets one (url_blocklist_manager.cc: GetPrefList). Not while it runs.
pub(super) fn bar_mail(data: &Path) -> std::io::Result<()> {
    let folder = data.join("Default");
    let file = folder.join("Preferences");
    let mut all: Value = match std::fs::read(&file) {
        // One that is broken Chromium would not read either.
        Ok(b) => serde_json::from_slice(&b).unwrap_or_default(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
        Err(e) => return Err(e),
    };
    let barred = json!(["mailto:*"]);
    if all["policy"]["url_blocklist"] == barred {
        return Ok(());
    }
    if !all.is_object() {
        all = json!({});
    }
    if !all["policy"].is_object() {
        all["policy"] = json!({});
    }
    all["policy"]["url_blocklist"] = barred;
    std::fs::create_dir_all(&folder)?;
    super::replace(&file, &all.to_string())
}

/// Why it did not start, for the person, from what it wrote.
fn why_not<'a>(said: impl Iterator<Item = &'a str>, otherwise: &str) -> String {
    let said: Vec<&str> = said.collect();
    let has = |part: &str| said.iter().any(|l| l.contains(part));
    if let Some((_, rest)) = said
        .iter()
        .find_map(|l| l.split_once("error while loading shared libraries: "))
    {
        let lib = rest.split(':').next().unwrap_or(rest);
        return format!(
            "Chromium を起動できませんでした。working server に {lib} がありません。Chrome か Chromium を入れるか、足りないライブラリを入れてください。"
        );
    }
    if has("without --no-sandbox is not supported") {
        return "Chromium を起動できませんでした。root では動きません。gasho-daemon を、ふつうの利用者で動かしてください。"
            .into();
    }
    if has("No usable sandbox") || has("SUID sandbox helper") {
        return INSTALL_ONE.into();
    }
    match said.iter().rev().find(|l| !l.trim().is_empty()) {
        Some(last) => format!(
            "Chromium を起動できませんでした：{}",
            last.chars().take(300).collect::<String>()
        ),
        None => format!("Chromium を起動できませんでした：{otherwise}"),
    }
}

impl Chromium {
    pub fn group(&self) -> i32 {
        self.group
    }

    /// Asks it to end, and ends what is left. When this returns, none of its processes runs.
    pub async fn end(mut self) {
        let _ = self
            .cdp
            .call_within(Duration::from_secs(1), None, "Browser.close", json!({}))
            .await;
        self.cdp.close();
        let _ = tokio::time::timeout(END_WAIT, self.child.wait()).await;
        self.kill();
        let _ = self.child.wait().await;
        // The others of the group are not ours to wait for: they are gone when the group is.
        for _ in 0..50 {
            if self.group <= 1 || !gasho_os::process::group_alive(self.group) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.group = 0;
    }

    fn kill(&self) {
        if self.group > 1 {
            gasho_os::process::signal_group(self.group, gasho_os::process::SIGKILL);
        }
    }
}

impl Drop for Chromium {
    fn drop(&mut self) {
        self.kill();
        self.cdp.close();
    }
}

#[cfg(all(test, unix))]
mod tests;
