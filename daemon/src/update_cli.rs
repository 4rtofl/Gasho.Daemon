// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon update [VERSION]` (#26): has the gasho-daemon running as the service update itself, as the "更新" of
// Gasho's screen does (daemon.update), and waits for the end. Without VERSION, the latest release of the channel the
// Gasho server told the daemon (release.channel, in daemon.status; Gasho.Epic#261): <releases>/latest.json on Beta,
// <releases>/stable/latest.json on Stable. One older than the version that runs is no update: no version goes back by
// it (a version is gone back to only when named). It asks through the control socket (daemon.status, daemon.update), says each step of the update as
// the daemon reports it, and once the daemon has switched `current` and ended, waits for the new version's trial by
// the files of the layout, as `gasho-daemon install` does (installer.rs):
//
//   0  the version runs and is confirmed (or ran already)
//   1  the update failed (nothing changed), or the new version did not start well and went back by itself
//   2  it had not ended when this stopped waiting
use std::time::Duration;

use gasho_protocol::{DaemonUpdateInfo, DaemonUpdateStep, ReleaseChannel};
use serde_json::{Value, json};

use crate::control::Request;
use crate::install::{is_version, layout_in};
use crate::installer::{EXIT_ROLLED_BACK, EXIT_UNSETTLED, TrialEnd, trial_wait, wait_for_trial};
use crate::self_update::{compare_versions, current_version};
use crate::terminal::BoxFuture;

pub const UPDATE_USAGE: &str = "  update [VERSION]                                 update the gasho-daemon that runs as a service to VERSION (default:
                                                   the latest release of the Gasho server's channel, Beta or Stable,
                                                   unless it is older than the one that runs), as Gasho's screen does, and wait until it runs
                                                   and is confirmed (0), or failed or went back (1), or is not settled (2)";

/// How long the daemon may take to download, check and switch: the download (release.rs), the check and the inputs
/// still to type (trial.rs), and some time besides.
pub const SWITCH_WAIT: Duration = Duration::from_secs((10 + 1 + 5 + 2) * 60);

/// Looks up the latest release's version on a channel (release::latest_version); None while it has none.
pub type Latest<'a> = Box<dyn Fn(ReleaseChannel) -> BoxFuture<'a, Result<Option<String>, String>> + 'a>;

/// What `gasho-daemon update` needs: the control socket, the latest release, where to print, and time.
pub struct UpdateCliIo<'a> {
    pub request: Request<'a>,
    /// The latest release's version on a channel (release::latest_version); None while it has none.
    pub latest: Latest<'a>,
    pub out: Box<dyn Fn(&str) + 'a>,
    pub sleep: Box<dyn Fn(Duration) -> BoxFuture<'a, ()> + 'a>,
    /// Date.now().
    pub now: Box<dyn Fn() -> i64 + 'a>,
    /// What runs install.sh, for a daemon that does not run as the service.
    pub install_command: String,
    /// Where the releases are, for the messages.
    pub releases: String,
    /// Where the service's log is, for the messages.
    pub log_hint: String,
    pub poll: Duration,
    pub switch_wait: Duration,
}

/// The daemon's state on the control socket.
struct Status {
    version: String,
    home: Option<String>,
    update: DaemonUpdateInfo,
    /// The release channel (absent from an older daemon, and Beta until the Gasho server says one).
    channel: ReleaseChannel,
}

fn status_of(v: &Value) -> Result<Status, String> {
    if v.get("ok") != Some(&Value::Bool(true)) {
        let error = v.get("error").and_then(Value::as_str).unwrap_or("no answer");
        return Err(format!("gasho-daemon could not say how it runs: {error}"));
    }
    let update = serde_json::from_value(v.get("update").cloned().unwrap_or_default())
        .map_err(|e| format!("a bad answer from gasho-daemon: {e}"))?;
    Ok(Status {
        version: v.get("version").and_then(Value::as_str).unwrap_or_default().into(),
        home: v.get("home").and_then(Value::as_str).map(str::to_string),
        update,
        channel: match v.get("channel").and_then(Value::as_str) {
            Some("stable") => ReleaseChannel::Stable,
            _ => ReleaseChannel::Beta,
        },
    })
}

fn step_line(step: DaemonUpdateStep, version: &str) -> Option<String> {
    Some(match step {
        DaemonUpdateStep::Install => {
            format!("installing gasho-daemon {version} (downloading it unless it is installed)")
        }
        DaemonUpdateStep::Check => format!("checking that gasho-daemon {version} starts"),
        DaemonUpdateStep::Wait => "waiting for the inputs still to be typed into sessions".into(),
        DaemonUpdateStep::Restart => format!("switched to gasho-daemon {version}; the service starts it"),
        DaemonUpdateStep::Trial | DaemonUpdateStep::Unrecognized => return None,
    })
}

pub async fn update_command(args: &[String], io: &UpdateCliIo<'_>) -> Result<u8, String> {
    let usage = || format!("usage: gasho-daemon\n{UPDATE_USAGE}");
    let wanted = match args {
        [] => None,
        [v] if is_version(v) => Some(v.clone()),
        [v] if !v.starts_with('-') => return Err(format!("not a version: {v} (x.y.z)\n{}", usage())),
        _ => return Err(usage()),
    };
    let status = (io.request)(json!({ "op": "daemon.status" }))
        .await
        .and_then(|v| status_of(&v))
        .map_err(|e| {
            format!(
                "{e}\n\ngasho-daemon updates itself only while it runs as the service install.sh set up. To install it (or set it up again) on this machine:\n  {}",
                io.install_command
            )
        })?;
    if !status.update.can_update {
        let mut said = status
            .update
            .reason
            .clone()
            .unwrap_or_else(|| "this gasho-daemon cannot update itself".into());
        if let Some(c) = &status.update.command {
            said.push_str(&format!("\n  {c}"));
        }
        return Err(said);
    }
    let from = status.version.clone();
    let target = match wanted {
        Some(v) => v,
        None => {
            let channel = status.channel;
            let url = crate::release::latest_url(&io.releases, channel);
            let latest = (io.latest)(channel).await?.ok_or_else(|| match channel {
                ReleaseChannel::Stable => format!(
                    "no release is Stable yet at {url}: name the version, as gasho-daemon update 1.2.3"
                ),
                _ => format!(
                    "no release is the latest yet at {url} (there are pre-releases only): name the version, as gasho-daemon update 1.2.3"
                ),
            })?;
            // Not on Stable just after it was chosen either: the version stays until the channel catches up.
            if is_version(&from) && compare_versions(&latest, &from).is_lt() {
                let name = if channel == ReleaseChannel::Stable {
                    "Stable"
                } else {
                    "the latest"
                };
                (io.out)(&format!(
                    "gasho-daemon {from} runs, which is newer than {name} release ({latest}): it stays at {from} until a newer one is out"
                ));
                return Ok(0);
            }
            latest
        }
    };
    if target == from {
        (io.out)(&format!("gasho-daemon {target} runs already"));
        return Ok(0);
    }
    let Some(home) = status.home.clone() else {
        return Err("gasho-daemon did not say where its versions are".into());
    };
    let layout = layout_in(std::path::Path::new(&home));
    let trial_ms = status.update.trial_ms.map_or(crate::self_update::TRIAL_MS, |t| t.0);

    let since = (io.now)();
    let started = (io.request)(json!({ "op": "daemon.update", "version": target })).await?;
    if started.get("ok") != Some(&Value::Bool(true)) {
        let error = started
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or("it did not begin");
        return Err(format!("gasho-daemon {from} did not update to {target}: {error}"));
    }
    (io.out)(&format!("updating gasho-daemon {from} to {target}"));

    // Until the daemon has switched `current` and ended (or the new version answers already).
    let mut said: Option<DaemonUpdateStep> = None;
    let mut waited = Duration::ZERO;
    loop {
        match (io.request)(json!({ "op": "daemon.status" }))
            .await
            .and_then(|v| status_of(&v))
        {
            Ok(s) if s.version == target => break,
            Ok(s) => {
                if let Some(f) = s
                    .update
                    .failed
                    .as_ref()
                    .filter(|f| f.version == target && f.at.0 >= since)
                {
                    (io.out)(&format!("gasho-daemon {from} did not update to {target}: {}", f.error));
                    return Ok(1);
                }
                if let Some(p) = s.update.progress.as_ref().filter(|p| p.version == target)
                    && said != Some(p.step)
                {
                    said = Some(p.step);
                    if let Some(line) = step_line(p.step, &target) {
                        (io.out)(&line);
                    }
                    if p.step == DaemonUpdateStep::Restart {
                        break;
                    }
                }
            }
            // Ended: for the new version, once `current` is switched to it; else it ended for another reason, and the
            // service starts it again.
            Err(_) if current_version(&layout).as_deref() == Some(target.as_str()) => break,
            Err(_) => {}
        }
        if waited >= io.switch_wait {
            (io.out)(&format!(
                "gasho-daemon {from} has not switched to {target} yet; see the log: {}",
                io.log_hint
            ));
            return Ok(EXIT_UNSETTLED);
        }
        (io.sleep)(io.poll).await;
        waited += io.poll;
    }
    if said != Some(DaemonUpdateStep::Restart) {
        (io.out)(&format!("switched to gasho-daemon {target}; the service starts it"));
    }
    let wait = trial_wait(trial_ms);
    (io.out)(&format!(
        "waiting for gasho-daemon {target} to start and be confirmed (its trial takes {} s; up to {} s)",
        trial_ms / 1000,
        wait.as_secs()
    ));
    Ok(match wait_for_trial(&layout, &from, &target, since, wait).await {
        Some(TrialEnd::Confirmed) => {
            (io.out)(&format!("gasho-daemon {target} runs and is confirmed"));
            0
        }
        Some(TrialEnd::RolledBack { error }) => {
            (io.out)(&format!(
                "gasho-daemon {target} did not start well, so it went back to {from}: {}",
                error.unwrap_or_else(|| "no reason recorded".into())
            ));
            (io.out)(&format!("see the log: {}", io.log_hint));
            EXIT_ROLLED_BACK
        }
        None => {
            (io.out)(&format!(
                "gasho-daemon {target} is not confirmed yet; it goes back to {from} by itself if it does not start well. See the log: {}",
                io.log_hint
            ));
            EXIT_UNSETTLED
        }
    })
}

#[cfg(test)]
mod tests;
