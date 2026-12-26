// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-plugin-host check <hub.wasm>`: runs a component as a hub part, in a folder of its own that is removed after,
// calls its method "echo" and draws its view "ok" (a page), and says what it answered, how long it took to run and how
// much memory this process had (the most, before and after). For CI: the signed gasho-plugin-host of darwin-arm64 runs
// wasmtime's code (the entitlements of scripts/gasho-daemon.entitlements: allow-jit and
// allow-unsigned-executable-memory, 4rtofl/Gasho.Epic#1319), in Gasho.Daemon's CI and in Gasho.Hub's release.
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gasho_protocol::DaemonPluginStatusState;
use gasho_wasm_host::cache;
use gasho_wasm_host::core::{AppInfo, CallContext, ViewContext};
use serde_json::json;

use crate::parts::{HubParts, Start};

/// The most memory this process has had, in bytes.
fn max_rss() -> u64 {
    // SAFETY: getrusage fills the struct it is given.
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) } != 0 {
        return 0;
    }
    let rss = u64::try_from(u.ru_maxrss).unwrap_or(0);
    // Bytes on macOS, KiB on Linux.
    if cfg!(target_os = "macos") { rss } else { rss * 1024 }
}

/// A new folder under `parent` for check to run in, that only this user can enter, removed when dropped: it holds the
/// compiled code check loads, which runs as native code, so no folder another put there before (under $TMPDIR, where
/// all may write) is taken.
fn work_dir(parent: &Path) -> std::io::Result<tempfile::TempDir> {
    use std::os::unix::fs::PermissionsExt as _;
    tempfile::Builder::new()
        .prefix("gasho-plugin-host-check-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)
}

pub fn main(args: &[String]) -> Result<ExitCode, String> {
    let [file] = args else {
        return Err("gasho-plugin-host check <hub.wasm>".into());
    };
    let path = std::fs::canonicalize(file).map_err(|e| format!("{file}: {e}"))?;
    let bytes = std::fs::read(&path).map_err(|e| format!("{file}: {e}"))?;
    let sha = cache::sha256_hex(&bytes);
    drop(bytes);
    let work = work_dir(&std::env::temp_dir()).map_err(|e| format!("$TMPDIR: {e}"))?;
    let dir = work.path().to_path_buf();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let before = max_rss();
    let r = rt.block_on(async {
        let parts = HubParts::new(dir.join("cache"), Arc::new(|_| {}));
        parts.start(Start {
            plugin: "check".into(),
            version: "0.0.0".into(),
            api: gasho_wasm_host::API.into(),
            sha256: sha,
            path: PathBuf::from(&path),
            data_dir: dir.join("data/check"),
            settings: Default::default(),
            shared: Default::default(),
            permissions: Vec::new(),
        });
        let started = Instant::now();
        loop {
            let st = parts.status();
            if let Some(f) = st.iter().find(|s| s.state == DaemonPluginStatusState::Failed) {
                return Err(f.error.clone().unwrap_or_default());
            }
            if st.iter().all(|s| s.state == DaemonPluginStatusState::Running) {
                break;
            }
            if started.elapsed() > Duration::from_secs(120) {
                return Err("component が動き出しませんでした。".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let ran = started.elapsed();
        let context = CallContext {
            kind: "read".into(),
            caller: "app".into(),
            machine: None,
            session: None,
        };
        let echo = parts
            .request(
                "check",
                "echo".into(),
                Some(json!({"check": true})),
                context,
                Duration::from_secs(30),
            )
            .await
            .map_err(|f| f.error)?;
        let view = ViewContext {
            slot: "page".into(),
            id: "ok".into(),
            app: AppInfo {
                kind: "check".into(),
                revision: gasho_wasm_host::tree_2::REVISION,
                settings: "{}".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let tree = parts.draw(parts.asked("check", "check"), view).await?.tree;
        parts.stop_all().await;
        Ok(json!({"echo": echo, "tree": tree, "startedInMs": ran.as_millis() as u64}))
    });
    let after = max_rss();
    drop(work);
    let mut out = r?;
    out["maxRssBefore"] = json!(before);
    out["maxRssAfter"] = json!(after);
    println!("{out}");
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    // The folder check runs in holds the compiled code it loads (run as native code): it is a new one each time, that
    // only this user can enter, so none that another put under $TMPDIR is taken.
    #[test]
    fn check_runs_in_a_new_folder_only_its_user_can_enter() {
        let tmp = tempfile::tempdir().unwrap();
        let a = work_dir(tmp.path()).unwrap();
        let b = work_dir(tmp.path()).unwrap();
        assert_ne!(a.path(), b.path());
        for d in [&a, &b] {
            assert_eq!(d.path().parent(), Some(tmp.path()));
            let mode = std::fs::metadata(d.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let (a_path, b_path) = (a.path().to_path_buf(), b.path().to_path_buf());
        drop((a, b));
        assert!(!a_path.exists() && !b_path.exists());
    }
}
