// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What this working server has, for the Gasho server's screens: its memory (memory.ts), Claude Code and Codex
// (claude-status.ts, codex.ts), whether it can start terminals, and the models as Claude Code's /model picker named
// them last (models.json, written by the sessions Gasho types into).
use std::path::Path;
use std::time::Duration;

use gasho_protocol::{AgentInfo, AgentStatus, Int, MachineMemory, ModelOption};
use serde::Deserialize;

use crate::util::RunError;
#[cfg(target_os = "macos")]
use crate::util::{Run, run};

/// /proc/meminfo: used is MemTotal - MemAvailable. None without them (a kernel older than 3.14 has no MemAvailable).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub fn memory_of_meminfo(text: &str) -> Option<MachineMemory> {
    let kb = |name: &str| {
        text.lines().find_map(|l| {
            let v = l.strip_prefix(name)?.strip_prefix(':')?.strip_suffix(" kB")?;
            let digits = v.trim_start();
            (v.len() > digits.len() && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| digits.parse::<i64>().ok().map(|n| n * 1024))
                .flatten()
        })
    };
    let total = kb("MemTotal").filter(|t| *t != 0)?;
    let available = kb("MemAvailable")?;
    Some(MachineMemory {
        total: Int(total),
        used: Int((total - available).max(0)),
    })
}

/// The output of macOS's vm_stat: used is what Activity Monitor calls Memory Used (the apps' memory that cannot be
/// purged, wired memory and what the compressor holds).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn memory_of_vm_stat(text: &str, total: i64) -> Option<MachineMemory> {
    let page_size = text
        .split("page size of ")
        .nth(1)?
        .split(" bytes")
        .next()?
        .parse::<i64>()
        .ok()?;
    let pages = |name: &str| {
        text.lines().find_map(|l| {
            let v = l.strip_prefix(name)?.strip_prefix(':')?;
            let digits = v.trim_start();
            let digits = digits.strip_suffix('.').unwrap_or(digits);
            (v.len() > v.trim_start().len() && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
                .then(|| digits.parse::<i64>().ok())
                .flatten()
        })
    };
    let used = (pages("Anonymous pages")? - pages("Pages purgeable")?
        + pages("Pages wired down")?
        + pages("Pages occupied by compressor")?)
        * page_size;
    if total <= 0 {
        return None;
    }
    Some(MachineMemory {
        total: Int(total),
        used: Int(used.clamp(0, total)),
    })
}

#[cfg(target_os = "macos")]
fn total_memory() -> i64 {
    let mut size: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: sysctlbyname writes at most `len` bytes into `size`.
    let ok = unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut size as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 { size as i64 } else { 0 }
}

/// This machine's memory now; none when it cannot be told.
pub async fn read_memory() -> Option<MachineMemory> {
    #[cfg(target_os = "linux")]
    {
        memory_of_meminfo(&tokio::fs::read_to_string("/proc/meminfo").await.ok()?)
    }
    #[cfg(target_os = "macos")]
    {
        let o = Run {
            timeout: Duration::from_secs(5),
            own_group: true,
            ..Run::default()
        };
        let out = run("/usr/bin/vm_stat", &[], &o).await.ok()?;
        memory_of_vm_stat(&out, total_memory())
    }
    #[cfg(windows)]
    {
        let (total, used) = gasho_os::machine::memory()?;
        Some(MachineMemory {
            total: Int(total as i64),
            used: Int(used as i64),
        })
    }
}

/// Runs an agent's command in a group of its own, for at most 10 s, with the environment its sessions start with
/// (gasho-daemon's own, cleaned) and `env`, the default account's: what it says of the login is then the sessions'.
async fn agent_command(bin: &str, args: &[&str], env: &[(String, String)]) -> Result<String, RunError> {
    crate::accounts::command(bin, args, env, Duration::from_secs(10)).await
}

/// The version on a line such as "2.1.327 (Claude Code)": `^(\d+\.\d+\.\d+\S*)\s+\(Claude Code\)\s*$`.
pub fn claude_version_of(output: &str) -> Option<String> {
    output.lines().find_map(|l| {
        let v = l.trim_end().strip_suffix("(Claude Code)")?;
        let version = v.trim_end();
        (version.len() < v.len() && is_version(version)).then(|| version.to_string())
    })
}

/// `\d+\.\d+\.\d+\S*`, whole.
fn is_version(s: &str) -> bool {
    let mut parts = s.splitn(3, '.');
    let digits = |p: Option<&str>| p.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    let (a, b, c) = (parts.next(), parts.next(), parts.next());
    let Some(c) = c else { return false };
    let lead = c.bytes().take_while(u8::is_ascii_digit).count();
    digits(a) && digits(b) && lead > 0 && !c.chars().any(char::is_whitespace)
}

/// Claude Code on this machine.
#[derive(Clone, Debug, PartialEq)]
pub struct ClaudeInfo {
    pub status: AgentStatus,
    pub subscription_type: Option<String>,
    pub version: Option<String>,
}

/// What `claude auth status --json` says; it exits with 1 when not logged in, and says so all the same.
pub fn claude_auth_of(stdout: Option<&str>) -> (AgentStatus, Option<String>) {
    let Some(v) = stdout.and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok()) else {
        return (AgentStatus::Unknown, None);
    };
    match v.get("loggedIn") {
        Some(serde_json::Value::Bool(true)) => (
            AgentStatus::Available,
            v.get("subscriptionType").and_then(|s| s.as_str()).map(str::to_string),
        ),
        Some(serde_json::Value::Bool(false)) => (AgentStatus::LoginRequired, None),
        _ => (AgentStatus::Unknown, None),
    }
}

/// Claude Code here, with the login of the account `env` names, whose .claude.json is `claude_json`. Gasho needs it, so
/// one that cannot be run is told as a state not known.
pub async fn detect_claude(bin: &str, env: &[(String, String)], claude_json: &Path) -> ClaudeInfo {
    let version = match agent_command(bin, &["--version"], env).await {
        Ok(out) => claude_version_of(&out),
        Err(_) => {
            return ClaudeInfo {
                status: AgentStatus::Unknown,
                subscription_type: None,
                version: None,
            };
        }
    };
    let (status, said) = match agent_command(bin, &["auth", "status", "--json"], env).await {
        Ok(out) => claude_auth_of(Some(&out)),
        Err(e) => claude_auth_of(Some(&e.stdout)),
    };
    let subscription_type = match said {
        Some(said) => {
            let shown = crate::accounts::plan_display_name(claude_json).await;
            Some(crate::accounts::claude_plan(&said, shown.as_deref()))
        }
        None => None,
    };
    ClaudeInfo {
        status,
        subscription_type,
        version,
    }
}

/// The version on a line such as "codex-cli 0.170.0": `^codex-cli\s+(\d+\.\d+\.\d+\S*)\s*$`.
pub fn codex_version_of(output: &str) -> Option<String> {
    output.lines().find_map(|l| {
        let v = l.strip_prefix("codex-cli")?;
        let version = v.trim();
        (v.len() > v.trim_start().len() && is_version(version)).then(|| version.to_string())
    })
}

/// What a failed `codex login status` says, from its stderr: "Not logged in" asks for a login. It exits with 1 as well
/// when it fails for another reason (settings that cannot be read), which logging in would not mend.
pub fn codex_login_status_of(stderr: Option<&str>) -> AgentStatus {
    let not_logged_in = stderr.is_some_and(|s| {
        s.lines()
            .any(|l| l.strip_prefix("Not logged in").is_some_and(|r| r.trim().is_empty()))
    });
    if not_logged_in {
        AgentStatus::LoginRequired
    } else {
        AgentStatus::Unknown
    }
}

/// Codex here, with the login of the account `env` names; none when it is not installed. Its login is told by
/// `codex login status`, which says "Not logged in" on stderr and exits with 1.
pub async fn detect_codex(bin: &str, env: &[(String, String)]) -> Option<AgentInfo> {
    let version = match agent_command(bin, &["--version"], env).await {
        Ok(out) => codex_version_of(&out),
        Err(e) if e.not_found => return None,
        Err(_) => {
            return Some(AgentInfo {
                status: AgentStatus::Unknown,
                version: None,
                can_launch: None,
                operations: None,
                models: None,
            });
        }
    };
    let status = match agent_command(bin, &["login", "status"], env).await {
        Ok(_) => AgentStatus::Available,
        Err(e) => codex_login_status_of(Some(&e.stderr)),
    };
    Some(AgentInfo {
        status,
        version,
        can_launch: None,
        operations: None,
        models: None,
    })
}

/// Antigravity CLI here; none when it is not installed. `agy --version` does not reach the network (it ends in about
/// 0.14 s, and connects to no proxy), so it is run each time. Its login is told by `agy models`, which exits with 0 once
/// logged in and with 1 when not, but asks Google's servers, so it is run only when `check_login`, when the version
/// changed, or when agy was not found logged in before (4rtofl/Gasho.Daemon#97). `env`: the default account's
/// (accounts.rs), whose login it tells.
pub async fn detect_antigravity(
    bin: &str,
    env: &[(String, String)],
    before: Option<&AgentInfo>,
    check_login: bool,
) -> Option<AgentInfo> {
    let version = match agent_command(bin, &["--version"], env).await {
        Ok(out) => crate::antigravity::agy_version_of(&out),
        Err(e) if e.not_found => return None,
        Err(_) => {
            return Some(AgentInfo {
                status: AgentStatus::Unknown,
                version: None,
                can_launch: None,
                operations: None,
                models: None,
            });
        }
    };
    let known = before.filter(|b| !check_login && b.status == AgentStatus::Available && b.version == version);
    let (status, version) = match known {
        Some(b) => (b.status, version),
        None => {
            let status = match agent_command(bin, &["models"], env).await {
                Ok(_) => AgentStatus::Available,
                Err(e) if e.code == Some(1) => AgentStatus::LoginRequired,
                Err(_) => AgentStatus::Unknown,
            };
            // agy may update itself while it runs agy models: its version is read again (--version asks no server).
            let again = agent_command(bin, &["--version"], env)
                .await
                .ok()
                .and_then(|out| crate::antigravity::agy_version_of(&out));
            (status, again.or(version))
        }
    };
    Some(AgentInfo {
        status,
        version,
        can_launch: None,
        operations: None,
        models: None,
    })
}

/// Qwen Code here; none when it is not installed. `qwen --version` reads only its own files. Whether it has a model to
/// use is not asked here (it has no command that tells without starting it): a session that starts says so (-32000).
pub async fn detect_qwen(bin: &str) -> Option<AgentInfo> {
    let (status, version) = match agent_command(bin, &["--version"], &[]).await {
        Ok(out) => (AgentStatus::Available, crate::antigravity::agy_version_of(&out)),
        Err(e) if e.not_found => return None,
        Err(_) => (AgentStatus::Unknown, None),
    };
    Some(AgentInfo {
        status,
        version,
        can_launch: None,
        operations: None,
        models: None,
    })
}

/// codex-acp (codex_acp.rs), when it is found: its version ("2.16.1"), or "" when its `--version` says none.
pub async fn detect_codex_acp(bin: &str) -> Option<String> {
    #[cfg(test)]
    if crate::daemon::antigravity::TEST_CODEX_ACP
        .lock()
        .unwrap()
        .iter()
        .any(|(b, _, _)| b == bin)
    {
        return crate::codex_acp::codex_acp_version_of(crate::codex_acp::fake::VERSION_LINE);
    }
    match agent_command(bin, &["--version"], &[]).await {
        Ok(out) => Some(crate::codex_acp::codex_acp_version_of(&out).unwrap_or_default()),
        Err(_) => None,
    }
}

/// Whether codex-acp is there to be run. Asked before each process of it that reads an account, which would else fall
/// back on Codex's app-server only once it failed.
pub fn codex_acp_found(bin: &str) -> bool {
    found(bin)
}

/// Whether a program is there to be run: `bin` as a path, or found on PATH.
pub fn found(bin: &str) -> bool {
    if bin.contains(std::path::is_separator) {
        let p = std::path::Path::new(bin);
        return p.is_file() && crate::install::executable(p);
    }
    crate::self_update::which(bin).is_some()
}

/// Whether this machine can open a pseudo-terminal, which the sessions Gasho starts run in.
#[cfg(unix)]
pub fn terminal_works() -> bool {
    let (mut master, mut slave) = (0, 0);
    // SAFETY: openpty writes the two descriptors, which are closed right after.
    let ok = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok != 0 {
        return false;
    }
    // SAFETY: the descriptors openpty gave.
    unsafe {
        libc::close(master);
        libc::close(slave);
    }
    true
}

/// Every Windows gasho-daemon runs on has pseudoconsoles.
#[cfg(windows)]
pub fn terminal_works() -> bool {
    true
}

/// models.json in the state folder: the models as Claude Code's /model picker names them, and when they were read.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Models {
    pub at: Int,
    pub options: Vec<ModelOption>,
}

pub async fn read_models(state_dir: &Path) -> Option<Models> {
    let text = tokio::fs::read_to_string(state_dir.join("models.json")).await.ok()?;
    serde_json::from_str(&text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo() {
        let m = memory_of_meminfo("MemTotal:       16000 kB\nMemFree: 1 kB\nMemAvailable:    6000 kB\n").unwrap();
        assert_eq!((m.total, m.used), (Int(16_384_000), Int(10_240_000)));
        assert!(memory_of_meminfo("MemTotal: 16000 kB\n").is_none());
    }

    #[test]
    fn vm_stat() {
        let text = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free:                               10.\nAnonymous pages:                        100.\nPages purgeable:                         10.\nPages wired down:                        20.\nPages occupied by compressor:             5.\n";
        let m = memory_of_vm_stat(text, 10_000_000).unwrap();
        assert_eq!(m.used, Int(115 * 16384));
        assert!(memory_of_vm_stat("page size of 16384 bytes\n", 1).is_none());
    }

    #[test]
    fn versions() {
        assert_eq!(claude_version_of("2.1.327 (Claude Code)\n").as_deref(), Some("2.1.327"));
        assert_eq!(
            claude_version_of("2.1.327-beta.1  (Claude Code) \n").as_deref(),
            Some("2.1.327-beta.1")
        );
        assert_eq!(claude_version_of("Claude Code 2.1"), None);
        assert_eq!(codex_version_of("codex-cli 0.170.0\n").as_deref(), Some("0.170.0"));
        assert_eq!(codex_version_of("codex-cli0.170.0"), None);
    }

    #[test]
    fn auth() {
        assert_eq!(
            claude_auth_of(Some(r#"{"loggedIn":true,"subscriptionType":"max"}"#)),
            (AgentStatus::Available, Some("max".into()))
        );
        assert_eq!(
            claude_auth_of(Some(r#"{"loggedIn":false}"#)),
            (AgentStatus::LoginRequired, None)
        );
        assert_eq!(claude_auth_of(Some("oops")), (AgentStatus::Unknown, None));
    }

    // memory.test.ts:10
    #[test]
    fn a_meminfo_without_mem_available_or_mem_total_tells_nothing() {
        assert_eq!(
            memory_of_meminfo("MemTotal:       16000000 kB\nMemFree:          400000 kB\n"),
            None
        );
        assert_eq!(memory_of_meminfo("MemAvailable:    6000000 kB\n"), None);
        assert_eq!(memory_of_meminfo(""), None);
    }

    /// What vm_stat prints, as memory.test.ts has it.
    const VM_STAT: &str = "Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                               10000.
Pages active:                            200000.
Pages inactive:                          190000.
Pages speculative:                         5000.
Pages throttled:                              0.
Pages wired down:                         60000.
Pages purgeable:                           4000.
\"Translation faults\":                 123456789.
File-backed pages:                       150000.
Anonymous pages:                         240000.
Pages stored in compressor:               90000.
Pages occupied by compressor:             30000.
";

    // memory.test.ts:37
    #[test]
    fn a_vm_stat_that_cannot_be_read_tells_nothing_and_used_never_passes_the_total() {
        assert_eq!(memory_of_vm_stat("vm_stat: failed", 1024), None);
        assert_eq!(
            memory_of_vm_stat(&VM_STAT.replace("Pages wired down", "Wired"), 1024),
            None
        );
        assert_eq!(memory_of_vm_stat(VM_STAT, 0), None);
        assert_eq!(
            memory_of_vm_stat(VM_STAT, 1024),
            Some(MachineMemory {
                total: Int(1024),
                used: Int(1024)
            })
        );
    }

    // codex.test.ts:20
    #[test]
    fn the_version_is_read_from_what_codex_version_prints() {
        assert_eq!(codex_version_of("codex-cli 0.170.0\n").as_deref(), Some("0.170.0"));
        assert_eq!(
            codex_version_of("WARNING: something\ncodex-cli 0.171.0-alpha.2\n").as_deref(),
            Some("0.171.0-alpha.2")
        );
        assert_eq!(codex_version_of("something else 1.2.3\n"), None);
        assert_eq!(codex_version_of(""), None);
    }

    // codex.test.ts:27
    #[test]
    fn only_not_logged_in_asks_for_a_login_another_failure_of_the_command_is_not_known() {
        assert_eq!(
            codex_login_status_of(Some("Not logged in\n")),
            AgentStatus::LoginRequired
        );
        assert_eq!(
            codex_login_status_of(Some("WARNING: no aliases\nNot logged in\n")),
            AgentStatus::LoginRequired
        );
        assert_eq!(
            codex_login_status_of(Some("Error loading configuration: CODEX_HOME points to /x\n")),
            AgentStatus::Unknown
        );
        // Stopped: it said nothing.
        assert_eq!(codex_login_status_of(Some("")), AgentStatus::Unknown);
        assert_eq!(codex_login_status_of(None), AgentStatus::Unknown);
    }

    // claude-status.test.ts:27
    #[test]
    fn auth_status_keeps_only_login_and_a_reported_subscription_type() {
        let status = |logged_in: bool, subscription_type: Option<serde_json::Value>| {
            let mut v = serde_json::json!({ "loggedIn": logged_in, "authMethod": "claude.ai", "email": "someone@example.com", "orgName": "組織" });
            if let Some(t) = subscription_type {
                v["subscriptionType"] = t;
            }
            v.to_string()
        };
        let auth = |s: &str| claude_auth_of(Some(s));
        assert_eq!(
            auth(&status(true, Some("pro".into()))),
            (AgentStatus::Available, Some("pro".into()))
        );
        assert_eq!(
            auth(&status(true, Some("max".into()))),
            (AgentStatus::Available, Some("max".into()))
        );
        assert_eq!(
            auth(&status(true, Some(serde_json::Value::Null))),
            (AgentStatus::Available, None)
        );
        assert_eq!(auth(&status(true, None)), (AgentStatus::Available, None));
        assert_eq!(
            auth(&status(false, Some("pro".into()))),
            (AgentStatus::LoginRequired, None)
        );
        assert_eq!(auth("{}"), (AgentStatus::Unknown, None));
        assert_eq!(auth("not json"), (AgentStatus::Unknown, None));
        assert_eq!(claude_auth_of(None), (AgentStatus::Unknown, None));
    }
}
