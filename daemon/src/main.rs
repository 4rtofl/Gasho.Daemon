// gasho-daemon in Rust: what 4rtofl/Gasho's apps/daemon (TypeScript) does, moved part by part (4rtofl/Gasho.Daemon#11).
// This version registers the working server, connects to the Gasho server, sends its sessions and passes on Claude
// Code's hooks and status line reports (#2). It reads and writes the same files as the TypeScript one.
mod config;
mod daemon;
mod env_file;
mod git;
mod hooks;
mod hub_client;
mod machine;
mod repos;
mod sessions;
mod statusline;
mod util;

use std::process::ExitCode;

use crate::config::{credentials_path, load_config, load_credentials, register, save_credentials};
use crate::daemon::{DAEMON_VERSION, Daemon};
use crate::hooks::SECRET_ENV;

fn usage() -> String {
    format!(
        "usage: gasho-daemon <command>
  register --server URL --code CODE [--name NAME]  register this working server with the Gasho server
  run                                              start the daemon
  version                                          print the version

The registration is stored in {} (GASHO_DAEMON_CONFIG to change).
Settings such as {SECRET_ENV} can go in daemon.env beside it (NAME=value per line); every command reads it.
The hooks carry {SECRET_ENV} (if set) as a header; the daemon checks it.",
        credentials_path().display()
    )
}

/// This machine's name (`os.hostname()`).
fn hostname() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: gethostname writes at most `buf.len()` bytes into `buf`.
    if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } != 0 {
        return String::new();
    }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn main() -> ExitCode {
    // The daemon's own settings in daemon.env next to the registration, read by every command; a value set in the
    // shell wins.
    if let Some(dir) = credentials_path().parent() {
        let file = dir.join("daemon.env");
        if let Err(e) = env_file::load(&file) {
            eprintln!("could not read {}: {e}", file.display());
        }
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opt = |name: &str| {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let result: Result<ExitCode, String> = match args.first().map(String::as_str).unwrap_or("run") {
        "register" => (|| {
            let (Some(server), Some(code)) = (opt("--server"), opt("--code")) else {
                return Err(usage());
            };
            let name = opt("--name")
                .or_else(|| std::env::var("GASHO_MACHINE").ok())
                .unwrap_or_else(hostname);
            let creds = register(&server, &code, &name)?;
            let file = credentials_path();
            save_credentials(&file, &creds).map_err(|e| format!("{}: {e}", file.display()))?;
            println!(
                "registered \"{}\" ({}) with {}",
                creds.name, creds.machine_id, creds.server
            );
            println!("saved to {}", file.display());
            Ok(ExitCode::SUCCESS)
        })(),
        "run" => (|| {
            let creds = load_credentials(&credentials_path())?;
            let cfg = load_config(&creds)?;
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            let code = rt.block_on(async {
                // Stopped by the service manager, kill or Ctrl+C.
                let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                    .map_err(|e| e.to_string())?;
                tokio::select! {
                    code = Daemon::run(cfg) => Ok::<i32, String>(code),
                    _ = term.recv() => Ok(0),
                    _ = tokio::signal::ctrl_c() => Ok(0),
                }
            })?;
            Ok(ExitCode::from(code as u8))
        })(),
        "version" | "--version" => {
            println!("{DAEMON_VERSION}");
            Ok(ExitCode::SUCCESS)
        }
        _ => Err(usage()),
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
