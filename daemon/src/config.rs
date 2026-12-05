// The working server's registration with the Gasho server (credentials.ts), stored in ~/.config/gasho/daemon.json
// (mode 0600), and the daemon's settings from the environment (config.ts). Same files and same variables as the
// TypeScript gasho-daemon, so that either can run with what the other wrote.
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use gasho_protocol::{DeviceKind, PairRequest, PairResponse};
use serde::{Deserialize, Serialize};

use crate::util::home_dir;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credentials {
    /// Base URL of the Gasho server, e.g. http://192.168.1.10:7740
    pub server: String,
    pub machine_id: String,
    pub token: String,
    pub name: String,
}

pub fn credentials_path() -> PathBuf {
    match std::env::var_os("GASHO_DAEMON_CONFIG") {
        Some(p) => PathBuf::from(p),
        None => home_dir().join(".config").join("gasho").join("daemon.json"),
    }
}

pub fn load_credentials(file: &Path) -> Result<Credentials, String> {
    let raw = fs::read_to_string(file).map_err(|_| {
        format!(
            "{} not found. Register this machine first: gasho-daemon register --server <url> --code <code>",
            file.display()
        )
    })?;
    let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", file.display()))?;
    let field = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let incomplete = || format!("{} is incomplete; register this machine again", file.display());
    Ok(Credentials {
        server: field("server").ok_or_else(incomplete)?,
        machine_id: field("machineId").ok_or_else(incomplete)?,
        token: field("token").ok_or_else(incomplete)?,
        name: v.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
    })
}

pub fn save_credentials(file: &Path, c: &Credentials) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let mut text = serde_json::to_string_pretty(c).map_err(std::io::Error::other)?;
    text.push('\n');
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(file)?;
    f.write_all(text.as_bytes())?;
    fs::set_permissions(file, fs::Permissions::from_mode(0o600))
}

/// The scheme, the host (and port) and the path of a URL, as `new URL` splits it; without the query and the fragment.
fn split_url(url: &str) -> Result<(String, String), String> {
    let (scheme, rest) = url.split_once("://").ok_or_else(|| format!("Invalid URL: {url}"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err(format!("Invalid URL: {url}"));
    }
    Ok((scheme.to_ascii_lowercase(), host.to_ascii_lowercase()))
}

/// `URL.origin`: http(s)://host[:port], without the default port.
pub fn origin(url: &str) -> Result<String, String> {
    let (scheme, host) = split_url(url)?;
    let host = match (scheme.as_str(), host.rsplit_once(':')) {
        ("http", Some((h, "80"))) | ("https", Some((h, "443"))) => h.to_string(),
        _ => host,
    };
    Ok(format!("{scheme}://{host}"))
}

/// http(s)://host:port -> ws(s)://host:port/ws/daemon
pub fn daemon_url(server: &str) -> Result<String, String> {
    let base = origin(server)?;
    let (scheme, host) = base.split_once("://").unwrap_or(("http", &base));
    Ok(format!(
        "{}://{host}/ws/daemon",
        if scheme == "https" { "wss" } else { "ws" }
    ))
}

/// Exchanges a registration code for this machine's id and token.
pub fn register(server: &str, code: &str, name: &str) -> Result<Credentials, String> {
    let base = origin(server)?;
    let body = PairRequest {
        code: code.to_string(),
        kind: DeviceKind::Machine,
        name: name.to_string(),
    };
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut res = agent
        .post(&format!("{base}/api/pair"))
        .header("content-type", "application/json")
        .send(serde_json::to_string(&body).map_err(|e| e.to_string())?)
        .map_err(|e| format!("fetch failed: {e}"))?;
    let status = res.status();
    let text = res.body_mut().read_to_string().unwrap_or_default();
    let data: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
    let pair: Option<PairResponse> = serde_json::from_value(data.clone()).ok();
    match pair {
        Some(PairResponse {
            device_id,
            token: Some(token),
            name: given,
        }) if status.is_success() && !device_id.is_empty() => Ok(Credentials {
            server: base,
            machine_id: device_id,
            token,
            name: if given.is_empty() { name.to_string() } else { given },
        }),
        _ => {
            let why = data
                .get("error")
                .and_then(|e| e.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| status.canonical_reason().unwrap_or("").to_string());
            Err(format!("registration failed ({}): {why}", status.as_u16()))
        }
    }
}

/// What the daemon needs from the environment (config.ts), for the parts this version has.
#[derive(Clone, Debug)]
pub struct DaemonConfig {
    pub hub_url: String,
    pub machine_id: String,
    pub token: String,
    pub hook_port: u16,
    pub hook_secret: Option<String>,
    pub claude_dir: PathBuf,
    pub claude_bin: String,
    /// Codex: GASHO_CODEX_BIN, or `codex` on PATH.
    pub codex_bin: String,
    pub poll_interval_ms: u64,
    /// Where the daemon keeps its own files; next to the registration.
    pub state_dir: PathBuf,
    /// The daemon parts' own files, one folder per plugin: a Claude Code running there is no session.
    pub plugin_data_dir: PathBuf,
    /// The code of the plugins' daemon parts, as the Gasho server handed it over.
    pub plugin_cache_dir: PathBuf,
    /// False when GASHO_PLUGINS=none: no plugin's daemon part runs on this working server.
    pub run_plugins: bool,
    /// The GitHub CLI the daemon parts' ctx.github runs: GASHO_GH_BIN, or `gh` on PATH.
    pub gh_bin: String,
    /// Files sent with inputs, one folder per session; Claude reads them from here.
    pub attachments_dir: PathBuf,
    /// Given to the Claude Codes that Gasho starts as CLAUDE_CODE_TMPDIR (claude_tmp.rs).
    pub claude_tmp_dir: PathBuf,
    /// After how long without activity the sessions started from Gasho are hibernated (ms); None when that is turned
    /// off (`GASHO_HIBERNATE=off`; hibernate.rs).
    pub hibernate_after_ms: Option<i64>,
}

/// A port given in the environment, else 7741 (`Number(env.GASHO_HOOK_PORT ?? 7741)`).
pub fn hook_port() -> Result<u16, String> {
    match std::env::var("GASHO_HOOK_PORT") {
        Ok(p) => p
            .trim()
            .parse()
            .map_err(|_| format!("GASHO_HOOK_PORT is not a port: {p}")),
        Err(_) => Ok(7741),
    }
}

fn env_or(name: &str, fallback: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| fallback.to_string())
}

fn xdg(name: &str, fallback: &[&str]) -> PathBuf {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => PathBuf::from(v),
        _ => fallback.iter().fold(home_dir(), |p, s| p.join(s)),
    }
}

pub fn load_config(creds: &Credentials) -> Result<DaemonConfig, String> {
    let state_dir = credentials_path().parent().map(Path::to_path_buf).unwrap_or_default();
    let hub_url = match std::env::var("GASHO_HUB_URL") {
        Ok(u) => u,
        Err(_) => daemon_url(&creds.server)?,
    };
    let poll = std::env::var("GASHO_POLL_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0);
    Ok(DaemonConfig {
        hub_url,
        machine_id: creds.machine_id.clone(),
        token: creds.token.clone(),
        hook_port: hook_port()?,
        hook_secret: std::env::var("GASHO_HOOK_SECRET").ok().filter(|s| !s.is_empty()),
        claude_dir: std::env::var_os("GASHO_CLAUDE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join(".claude")),
        claude_bin: env_or("GASHO_CLAUDE_BIN", "claude"),
        codex_bin: std::env::var("GASHO_CODEX_BIN")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "codex".into()),
        poll_interval_ms: poll.unwrap_or(3000),
        plugin_data_dir: xdg("XDG_DATA_HOME", &[".local", "share"])
            .join("gasho")
            .join("plugin-data"),
        plugin_cache_dir: xdg("XDG_CACHE_HOME", &[".cache"]).join("gasho").join("daemon-plugins"),
        run_plugins: std::env::var("GASHO_PLUGINS").as_deref() != Ok("none"),
        gh_bin: env_or("GASHO_GH_BIN", "gh"),
        attachments_dir: xdg("XDG_DATA_HOME", &[".local", "share"])
            .join("gasho")
            .join("attachments"),
        claude_tmp_dir: crate::claude_tmp::claude_tmp_root(
            &state_dir,
            std::env::var("GASHO_CLAUDE_TMPDIR").ok().as_deref(),
            std::env::var("XDG_CACHE_HOME").ok().as_deref(),
        ),
        hibernate_after_ms: crate::hibernate::hibernate_after_ms(
            std::env::var("GASHO_HIBERNATE").ok().as_deref(),
            std::env::var("GASHO_HIBERNATE_AFTER_MINUTES").ok().as_deref(),
        ),
        state_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_as_credentials_ts() {
        assert_eq!(
            daemon_url("http://192.168.1.10:7740").unwrap(),
            "ws://192.168.1.10:7740/ws/daemon"
        );
        assert_eq!(
            daemon_url("https://gasho.example/x?y#z").unwrap(),
            "wss://gasho.example/ws/daemon"
        );
        assert_eq!(origin("HTTP://Host:80/a").unwrap(), "http://host");
        assert_eq!(origin("https://h:443").unwrap(), "https://h");
        assert_eq!(origin("https://h:8443/").unwrap(), "https://h:8443");
        assert!(origin("nonsense").is_err());
    }

    // hub-client.test.ts:17
    #[test]
    fn the_registration_is_saved_for_this_user_only_and_read_back_a_missing_or_incomplete_file_says_to_register_again()
    {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("gasho").join("daemon.json");
        assert!(
            load_credentials(&file)
                .unwrap_err()
                .starts_with(&format!("{} not found. Register this machine first", file.display()))
        );
        let c = |token: &str| Credentials {
            server: "http://hub:7740".into(),
            machine_id: "m1".into(),
            token: token.into(),
            name: "ubuntu".into(),
        };
        save_credentials(&file, &c("secret")).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(
            fs::metadata(file.parent().unwrap()).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(load_credentials(&file).unwrap(), c("secret"));
        // Saved over a file that others could read, it is made private again.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        save_credentials(&file, &c("secret2")).unwrap();
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(load_credentials(&file).unwrap().token, "secret2");

        fs::write(&file, r#"{"server":"http://hub:7740","machineId":"m1"}"#).unwrap();
        assert!(
            load_credentials(&file)
                .unwrap_err()
                .ends_with("is incomplete; register this machine again")
        );
        fs::write(&file, r#"{"server":"http://hub:7740","machineId":"m1","token":"t"}"#).unwrap();
        assert_eq!(load_credentials(&file).unwrap().name, "");
    }

    #[test]
    fn credentials_round_trip_in_the_ts_form() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sub").join("daemon.json");
        let c = Credentials {
            server: "http://h:7740".into(),
            machine_id: "m".into(),
            token: "t".into(),
            name: "n".into(),
        };
        save_credentials(&file, &c).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            "{\n  \"server\": \"http://h:7740\",\n  \"machineId\": \"m\",\n  \"token\": \"t\",\n  \"name\": \"n\"\n}\n"
        );
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(load_credentials(&file).unwrap(), c);
        fs::write(&file, r#"{"server":"s","machineId":"m","token":"t"}"#).unwrap();
        assert_eq!(load_credentials(&file).unwrap().name, "");
        fs::write(&file, r#"{"server":"s","machineId":"m"}"#).unwrap();
        assert!(load_credentials(&file).unwrap_err().contains("incomplete"));
    }
}
