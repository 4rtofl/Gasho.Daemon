// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// gasho-plugin-host: runs the hub parts of plugins of plugin API 2 (WebAssembly components of world
// gasho:plugin/hub-plugin) beside gasho-hub, which starts it as a child process while an enabled plugin has one
// (4rtofl/Gasho.Epic#1176). The two say HubToPluginHost and PluginHostToHub to each other, one message per line of JSON
// over the Unix socket this process has at fd 3, as gasho-daemon and `node daemon.js` do (protocol.ts;
// docs/plugin-host.md tells the rest). It ends, stopping its parts, when the socket closes or on SIGTERM. Its log, and
// the parts', goes to stderr, one line each.
//
//   gasho-plugin-host --cache-dir <folder>    serve gasho-hub over fd 3
//   gasho-plugin-host check <hub.wasm>       run a hub part once (CI: the signed binary runs wasmtime's code)
//   gasho-plugin-host --version
mod check;
mod imports;
mod parts;
mod world;

use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use gasho_protocol::{
    HubToPluginHost, Int, PluginAnyTree, PluginAppInfo, PluginCaller, PluginHostToHub, PluginScreenAction, PluginTree,
    PluginTree2, PluginViewContext,
};
use gasho_wasm_host::core::{AppInfo, CallContext, ViewContext};
use gasho_wasm_host::tree_2;
use gasho_wasm_host::views::Drawn;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use parts::{HubParts, Start};
use world::World;

/// Gasho.Daemon's version (build.rs).
pub const VERSION: &str = env!("GASHO_DAEMON_VERSION");
/// A line longer than this is not read as a message.
const MAX_LINE: usize = 32 << 20;

/// A line of the log, on stderr.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        eprintln!("gasho-plugin-host: {}", format_args!($($arg)*))
    };
}

const USAGE: &str = "gasho-plugin-host --cache-dir <folder> | check <hub.wasm> | --version";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("{VERSION}");
            ExitCode::SUCCESS
        }
        Some("check") => match check::main(&args[1..]) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("gasho-plugin-host check: {e}");
                ExitCode::FAILURE
            }
        },
        Some("--cache-dir") if args.len() == 2 => {
            if let Err(e) = check_fd_3() {
                log!("{e}");
                return ExitCode::FAILURE;
            }
            let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    log!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            match rt.block_on(serve(PathBuf::from(&args[1]))) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    log!("{e}");
                    ExitCode::FAILURE
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// Fails, saying why, unless fd 3 is a Unix stream socket, as gasho-hub gives it: before anything is made or written
/// there (another fd 3, a file or a pipe of what started this process, is not written to).
fn check_fd_3() -> Result<(), String> {
    const STARTED: &str = "gasho-hub starts gasho-plugin-host with its Unix socket at fd 3";
    // SAFETY: fstat only fills the struct it is given.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(3, &mut st) } != 0 {
        let e = std::io::Error::last_os_error();
        return Err(format!("fd 3 is not open ({e}): {STARTED}"));
    }
    let socket = st.st_mode & libc::S_IFMT == libc::S_IFSOCK;
    // SAFETY: getsockname and getsockopt only fill what they are given, within the lengths given.
    let unix_stream = socket
        && unsafe {
            let mut addr: libc::sockaddr_storage = std::mem::zeroed();
            let mut len = std::mem::size_of::<libc::sockaddr_storage>() as libc::socklen_t;
            let mut kind: libc::c_int = 0;
            let mut kind_len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
            libc::getsockname(3, (&raw mut addr).cast(), &mut len) == 0
                && i32::from(addr.ss_family) == libc::AF_UNIX
                && libc::getsockopt(
                    3,
                    libc::SOL_SOCKET,
                    libc::SO_TYPE,
                    (&raw mut kind).cast(),
                    &mut kind_len,
                ) == 0
                && kind == libc::SOCK_STREAM
        };
    if !unix_stream {
        return Err(format!("fd 3 is not a Unix socket: {STARTED}"));
    }
    Ok(())
}

/// Serves gasho-hub over the socket at fd 3 until it closes (or SIGTERM).
async fn serve(cache_dir: PathBuf) -> Result<(), String> {
    // SAFETY: fd 3 is the socket gasho-hub gave this process (check_fd_3 said so); nothing else here owns it.
    let socket = unsafe { std::os::unix::net::UnixStream::from_raw_fd(3) };
    socket
        .set_nonblocking(true)
        .map_err(|e| format!("fd 3 is not the socket of gasho-hub: {e}"))?;
    let socket = tokio::net::UnixStream::from_std(socket).map_err(|e| format!("fd 3: {e}"))?;
    let (reader, mut writer) = socket.into_split();
    let (out, mut out_rx) = mpsc::unbounded_channel::<String>();
    let writing = tokio::spawn(async move {
        while let Some(line) = out_rx.recv().await {
            if writer.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    let send: Arc<dyn Fn(PluginHostToHub) + Send + Sync> = Arc::new(move |m| {
        if let Ok(mut line) = serde_json::to_string(&m) {
            line.push('\n');
            let _ = out.send(line);
        }
    });
    send(PluginHostToHub::Hello {
        api: gasho_wasm_host::API.into(),
        version: VERSION.into(),
    });
    let parts = HubParts::new(cache_dir, send.clone());
    let mut lines = BufReader::new(reader);
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .map_err(|e| format!("SIGTERM: {e}"))?;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let mut line = (&mut lines).take(MAX_LINE as u64 + 1);
        let read = tokio::select! {
            r = line.read_until(b'\n', &mut buf) => r,
            _ = term.recv() => break,
        };
        match read {
            Ok(0) | Err(_) => break,
            Ok(_) if buf.last() != Some(&b'\n') => {
                if buf.len() > MAX_LINE {
                    log!("a line longer than {MAX_LINE} bytes: the socket is closed");
                }
                break;
            }
            Ok(_) => {}
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<HubToPluginHost>(line) {
            Ok(m) => on_message(&parts, &send, m),
            Err(e) => log!("a message that is not HubToPluginHost ({e})"),
        }
    }
    parts.stop_all().await;
    drop(parts);
    drop(send);
    let _ = tokio::time::timeout(Duration::from_secs(2), writing).await;
    Ok(())
}

fn app_of(app: &PluginAppInfo) -> AppInfo {
    AppInfo {
        kind: app.kind.clone(),
        revision: u32::try_from(app.revision.0).unwrap_or(1),
        narrow: app.narrow,
        settings: Value::Object(app.settings.clone()).to_string(),
        utc_offset: app
            .utc_offset
            .as_ref()
            .and_then(|m| i32::try_from(m.0).ok())
            .unwrap_or(0),
        hidden: app.visible == Some(false),
        kept: app.kept.clone().unwrap_or_default().into_iter().collect(),
    }
}

/// A view's context, from plugin.view.render's: its session and worktree found in what gasho-hub told.
fn view_of(world: &World, machine: Option<&str>, v: &PluginViewContext) -> ViewContext {
    let mut params: Vec<(String, String)> = v.params.clone().unwrap_or_default().into_iter().collect();
    params.sort();
    ViewContext {
        slot: v.slot.clone(),
        id: v.id.clone(),
        params,
        session: world.session(machine, v.session_id.as_deref()),
        worktree: world.worktree(machine, v.worktree.as_deref()),
        selected_text: v.selected_text.clone(),
        reply_text: v.reply_text.clone(),
        text_before: v.text_before.clone(),
        text_after: v.text_after.clone(),
        file_path: v.file_path.clone(),
        attachment: v.attachment.as_ref().and_then(|a| {
            let a = serde_json::to_value(a).ok()?;
            Some((
                a.get("name")?.as_str()?.to_string(),
                a.get("url")?.as_str()?.to_string(),
                a.get("mediaType").and_then(Value::as_str).map(str::to_string),
            ))
        }),
        drafts: v.drafts.clone().unwrap_or_default(),
        app: app_of(&v.app),
    }
}

fn caller_of(c: &PluginCaller) -> String {
    serde_json::to_value(c)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "app".into())
}

/// A tree, as the protocol has those of its revision.
fn tree_of(d: Drawn) -> Result<(Int, PluginAnyTree), String> {
    let tree = if d.revision == tree_2::REVISION {
        serde_json::from_value::<PluginTree2>(d.tree).map(PluginAnyTree::from)
    } else {
        serde_json::from_value::<PluginTree>(d.tree).map(PluginAnyTree::from)
    };
    Ok((Int(i64::from(d.revision)), tree.map_err(|e| e.to_string())?))
}

fn tree_message(request_id: String, r: Result<Drawn, String>) -> PluginHostToHub {
    let (revision, tree, error) = match r.and_then(tree_of) {
        Ok((revision, tree)) => (Some(revision), Some(tree), None),
        Err(e) => (None, None, Some(e)),
    };
    PluginHostToHub::PluginViewTree {
        error,
        request_id,
        revision,
        tree,
    }
}

fn on_message(parts: &Arc<HubParts>, send: &Arc<dyn Fn(PluginHostToHub) + Send + Sync>, m: HubToPluginHost) {
    use HubToPluginHost as H;
    let (parts, send) = (parts.clone(), send.clone());
    match m {
        H::PluginStart {
            api,
            data_dir,
            path,
            permissions,
            plugin,
            settings,
            sha256,
            shared,
            version,
        } => parts.start(Start {
            plugin,
            version,
            api,
            sha256,
            path: PathBuf::from(path),
            data_dir: PathBuf::from(data_dir),
            settings,
            shared,
            permissions: permissions
                .iter()
                .flatten()
                .filter_map(|p| serde_json::to_value(p).ok()?.as_str().map(str::to_string))
                .collect(),
        }),
        H::PluginStop { plugin } => parts.stop(&plugin),
        H::PluginSettings { plugin, settings } => parts.settings(&plugin, settings),
        H::PluginShared { key, plugin, value } => parts.shared(&plugin, key, value),
        H::Daemons {
            machines,
            sessions,
            worktrees,
        } => {
            let changed = parts.world.lock().unwrap().update(machines, sessions, worktrees);
            for what in changed {
                parts.changed_all(what);
            }
        }
        H::PluginRequest {
            caller,
            machine,
            method,
            params,
            plugin,
            request_id,
            session_id,
            timeout_ms,
            write,
        } => {
            tokio::spawn(async move {
                let session = parts
                    .world
                    .lock()
                    .unwrap()
                    .session(machine.as_deref(), session_id.as_deref());
                let context = CallContext {
                    kind: if write == Some(true) { "write" } else { "read" }.into(),
                    caller: caller_of(&caller),
                    machine,
                    session,
                };
                let ms = if timeout_ms.0 <= 0 { 15_000 } else { timeout_ms.0 };
                let timeout = Duration::from_millis(ms.clamp(1000, 120_000) as u64);
                let (result, error) = match parts.request(&plugin, method, params, context, timeout).await {
                    Ok(r) => (r, None),
                    Err(f) => (None, Some(f.visible())),
                };
                send(PluginHostToHub::PluginResponse {
                    error,
                    request_id,
                    result,
                });
            });
        }
        H::PluginViewRender {
            instance,
            machine,
            plugin,
            request_id,
            view,
        } => {
            tokio::spawn(async move {
                let view = view_of(&parts.world.lock().unwrap(), machine.as_deref(), &view);
                let r = parts.render(&plugin, instance, view).await;
                send(tree_message(request_id, r));
            });
        }
        H::PluginViewContributions {
            app,
            machine,
            place,
            plugin,
            request_id,
            session_id,
            worktree,
        } => {
            tokio::spawn(async move {
                let (session, worktree) = {
                    let w = parts.world.lock().unwrap();
                    (
                        w.session(machine.as_deref(), session_id.as_deref()),
                        w.worktree(machine.as_deref(), worktree.as_deref()),
                    )
                };
                let revision = app_of(&app).revision;
                let r = parts.contributions(&plugin, place, session, worktree, revision).await;
                send(tree_message(request_id, r));
            });
        }
        H::PluginViewEvent {
            event,
            instance,
            machine: _,
            place,
            plugin,
            request_id,
            session_id: _,
            worktree: _,
        } => {
            tokio::spawn(async move {
                let event = serde_json::to_value(&event).unwrap_or_default();
                let r = parts.event(&plugin, instance, place, &event).await;
                let (screen, error) = match r.and_then(|a| {
                    serde_json::from_value::<Vec<PluginScreenAction>>(Value::Array(a)).map_err(|e| e.to_string())
                }) {
                    Ok(s) => (Some(s), None),
                    Err(e) => (None, Some(e)),
                };
                send(PluginHostToHub::PluginViewResult {
                    error,
                    request_id,
                    screen,
                });
            });
        }
        H::PluginViewClose { instance, plugin } => parts.close(&plugin, instance),
        H::DaemonsResult {
            error,
            request_id,
            result,
        } => parts.daemons_result(&request_id, result, error),
        H::PluginSharedResult { error, request_id } => parts.shared_result(&request_id, error),
        // No part sets a setting yet.
        H::PluginSettingResult { .. } | H::Unrecognized => {}
    }
}
