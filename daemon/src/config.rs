// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The working server's registration with the Gasho server (credentials.ts), stored in ~/.config/gasho/daemon.json
// (mode 0600), and the daemon's settings from the environment (config.ts). Same files and same variables as the
// TypeScript gasho-daemon, so that either can run with what the other wrote.
use std::fs;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gasho_os::fs::OpenPrivate;
use gasho_protocol::{DeviceKind, PairRequest, PairResponse};
use serde::{Deserialize, Serialize};

use crate::util::home_dir;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Credentials {
    /// Base URL of the Gasho server, e.g. http://192.168.1.10:7742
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

/// Lets only this user enter the state folder `dir`. One that GASHO_DAEMON_CONFIG chose may hold other things: on
/// Windows, where a folder's rights pass to what is in it, those keep theirs, and only the folder and daemon.env, which
/// may hold secrets, are closed (what gasho-daemon makes there from then on is this user's alone).
pub fn close_state_dir(dir: &Path) -> std::io::Result<()> {
    if std::env::var_os("GASHO_DAEMON_CONFIG").is_none() {
        return gasho_os::fs::make_private_dir(dir);
    }
    gasho_os::fs::make_private_dir_alone(dir)?;
    let settings = dir.join("daemon.env");
    if cfg!(windows) && settings.is_file() {
        gasho_os::fs::make_private(&settings)?;
    }
    Ok(())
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

/// The registration in `file`, or None when there is no such file. Err: there is one that cannot be read, or that lacks
/// something: it is not taken for none.
pub fn registered(file: &Path) -> Result<Option<Credentials>, String> {
    match fs::symlink_metadata(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => load_credentials(file).map(Some),
    }
}

/// Writes a file beside `file` and renames it over, so that a save that fails, or ends on the way, leaves the
/// registration before. Through a link, the file it links to is replaced.
pub fn save_credentials(file: &Path, c: &Credentials) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        gasho_os::fs::create_private_dir_all(dir)?;
    }
    let mut text = serde_json::to_string_pretty(c).map_err(std::io::Error::other)?;
    text.push('\n');
    // A link to a file not there yet is written through too.
    let file = gasho_os::fs::real_path(file).unwrap_or_else(|_| match (fs::read_link(file), file.parent()) {
        (Ok(to), Some(dir)) => dir.join(to),
        _ => file.to_path_buf(),
    });
    // A name of this process: `gasho-daemon register` may save while the running gasho-daemon does (move_server).
    let mut tmp = file.clone().into_os_string();
    tmp.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    // What a process of the same id left, with whatever mode it has.
    let _ = fs::remove_file(&tmp);
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .private()
        .open(&tmp)?;
    f.write_all(text.as_bytes())
        .and_then(|()| f.sync_all())
        // Wherever it is kept (GASHO_DAEMON_CONFIG), it is this user's alone.
        .and_then(|()| gasho_os::fs::make_private(&tmp))
        .and_then(|()| fs::rename(&tmp, &file))
        .inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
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

/// ws(s)://host:port/ws/daemon -> http(s)://host:port, the reverse of `daemon_url`.
pub fn server_url(hub_url: &str) -> Result<String, String> {
    let (scheme, host) = split_url(hub_url)?;
    let scheme = match scheme.as_str() {
        "ws" => "http",
        "wss" => "https",
        other => other,
    };
    origin(&format!("{scheme}://{host}"))
}

/// The registration code for `install` and `register`, when there is no --code.
pub const CODE_ENV: &str = "GASHO_CODE";

/// Takes the registration code out of this process's environment, so that nothing it starts gets it. An empty one is
/// none.
pub fn take_code() -> Option<String> {
    let code = std::env::var(CODE_ENV).ok().filter(|c| !c.is_empty());
    // SAFETY: called at the start of main, before any other thread runs.
    unsafe { std::env::remove_var(CODE_ENV) };
    code
}

/// Exchanges a registration code for this machine's id and token. With `allow_http`, also over http to a public IP
/// address.
pub fn register(server: &str, code: &str, name: &str, allow_http: bool) -> Result<Credentials, String> {
    let base = origin(server)?;
    may_register(&base, allow_http)?;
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

/// The host of `host[:port]` as `split_url` gives it, an IPv6 address with its brackets and without a user name; None
/// when the port is none.
fn host_of(authority: &str) -> Option<&str> {
    let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let end = if authority.starts_with('[') {
        authority.find(']')? + 1
    } else {
        authority.find(':').unwrap_or(authority.len())
    };
    let (host, port) = authority.split_at(end);
    let port_ok = port.is_empty()
        || port
            .strip_prefix(':')
            .is_some_and(|p| p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok());
    (port_ok && !host.is_empty()).then_some(host)
}

/// Why a URL does not take the place of the Gasho server's by itself (`may_follow`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NotFollowed {
    /// It is no http(s) URL.
    Invalid,
    /// It has a user name in it.
    UserName,
    OtherHost,
    /// It is http where the URL now is https.
    Http,
}

impl NotFollowed {
    pub fn why(self) -> &'static str {
        match self {
            NotFollowed::Invalid => "not an http(s) URL",
            NotFollowed::UserName => "it has a user name in it",
            NotFollowed::OtherHost => "it is on another host",
            NotFollowed::Http => "it is http in place of https",
        }
    }
}

/// Whether the Gasho server's URL is changed from `from` to `to` without registering again: on the same host only, to
/// any port, and from http to https but not back (4rtofl/Gasho.Epic#1430; gasho-senju and Gasho.GPUI have the same
/// rule).
pub fn may_follow(from: &str, to: &str) -> Result<(), NotFollowed> {
    let split = |url: &str| split_url(url).ok().filter(|(s, _)| s == "http" || s == "https");
    let ((from_scheme, from), (to_scheme, to)) = split(from).zip(split(to)).ok_or(NotFollowed::Invalid)?;
    if to.contains('@') {
        return Err(NotFollowed::UserName);
    }
    let (from, to) = host_of(&from).zip(host_of(&to)).ok_or(NotFollowed::Invalid)?;
    if from != to {
        return Err(NotFollowed::OtherHost);
    }
    if from_scheme == "https" && to_scheme == "http" {
        return Err(NotFollowed::Http);
    }
    Ok(())
}

/// Why asking `/.well-known/gasho-hub` gave no new URL of the Gasho server.
#[derive(Clone, Debug, PartialEq)]
pub enum NoNewUrl {
    /// It named none.
    NoAnswer(String),
    /// It named `to`, or redirected there, which is not followed by itself: this machine is to be registered again.
    NotFollowed { to: String, why: NotFollowed },
}

/// `may_follow`, with what to tell of `to`: its scheme, host and port, in visible characters alone.
fn follow(from: &str, to: &str) -> Result<(), NoNewUrl> {
    may_follow(from, to).map_err(|why| {
        let (scheme, authority) = split_url(to).unwrap_or_default();
        let host = authority.rsplit('@').next().unwrap_or_default();
        let shown: String = format!("{scheme}://{host}")
            .chars()
            .take(200)
            .map(|c| if c.is_ascii_graphic() { c } else { '?' })
            .collect();
        match why {
            NotFollowed::Invalid => NoNewUrl::NoAnswer(format!("{}: {shown}", why.why())),
            why => NoNewUrl::NotFollowed { to: shown, why },
        }
    })
}

/// Where a redirect of `url` to `location` goes, as `new URL(location, url)` gives it.
fn redirected(url: &str, location: &str) -> Result<String, String> {
    let scheme = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    if location.split_once(':').is_some_and(|(s, _)| scheme(s)) {
        return Ok(location.to_string());
    }
    if location.starts_with("//") {
        return Ok(format!("{}:{location}", split_url(url)?.0));
    }
    let base = origin(url)?;
    if location.starts_with('/') {
        return Ok(format!("{base}{location}"));
    }
    // Beside the last part of the path.
    let rest = url.split_once("://").map_or("", |(_, r)| r);
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let path = rest.find('/').map_or("/", |i| &rest[i..]);
    let folder = &path[..=path.rfind('/').unwrap_or(0)];
    Ok(format!("{base}{folder}{location}"))
}

/// The answer to a GET: where it redirects to, if it does, and its body.
struct Answer {
    status: u16,
    location: Option<String>,
    body: String,
}

/// Redirects followed to find the Gasho server, at most.
const MAX_REDIRECTS: usize = 10;

/// Where `server` says the Gasho server now is: its `/.well-known/gasho-hub` answers `{"hub":"http://<host>:7742"}` once
/// the screen (gasho-web) has taken over its port (4rtofl/Gasho.Epic#4). The origin of that URL, when it may be
/// followed (`may_follow`), or why there is none.
pub fn discover_hub(server: &str) -> Result<String, NoNewUrl> {
    let until = Instant::now() + Duration::from_secs(5);
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        // discover_with looks at where a redirect goes before it is followed.
        .max_redirects(0)
        .build()
        .new_agent();
    discover_with(server, |url| {
        let mut res = agent
            .get(url)
            .config()
            .timeout_global(Some(until.saturating_duration_since(Instant::now())))
            .build()
            .header("accept", "application/json")
            .call()
            .map_err(|e| format!("fetch failed: {e}"))?;
        let location = res.headers().get("location").and_then(|l| l.to_str().ok());
        Ok(Answer {
            status: res.status().as_u16(),
            location: location.map(str::to_string),
            body: if res.status().is_success() {
                res.body_mut()
                    .with_config()
                    .limit(64 * 1024)
                    .read_to_string()
                    .map_err(|e| e.to_string())?
            } else {
                String::new()
            },
        })
    })
}

fn discover_with(server: &str, get: impl Fn(&str) -> Result<Answer, String>) -> Result<String, NoNewUrl> {
    let none = NoNewUrl::NoAnswer;
    let base = origin(server).map_err(none)?;
    let mut url = format!("{base}/.well-known/gasho-hub");
    for _ in 0..=MAX_REDIRECTS {
        let answer = get(&url).map_err(none)?;
        if let (301 | 302 | 303 | 307 | 308, Some(location)) = (answer.status, &answer.location) {
            let next = redirected(&url, location).map_err(none)?;
            follow(&url, &next)?;
            url = next;
            continue;
        }
        if !(200..300).contains(&answer.status) {
            return Err(none(format!("{url}: {}", answer.status)));
        }
        let v: serde_json::Value = serde_json::from_str(&answer.body).map_err(|e| none(format!("not JSON: {e}")))?;
        let hub = v
            .get("hub")
            .and_then(|h| h.as_str())
            .ok_or_else(|| none("no hub in the answer".into()))?;
        follow(&base, hub)?;
        return origin(hub).map_err(none);
    }
    Err(none(format!("{base}/.well-known/gasho-hub: too many redirects")))
}

/// Where an http URL goes.
#[derive(PartialEq)]
enum HttpTo {
    /// This machine, or a Tailscale address (its own, and the names of its MagicDNS): it stays on this machine, or
    /// Tailscale encrypts it.
    Kept,
    /// A private or link-local address, or a name, which does not say where it goes.
    Network,
    PublicAddress,
}

/// None when `server` is not http.
fn http_to(server: &str) -> Option<HttpTo> {
    let (_, authority) = split_url(server).ok().filter(|(s, _)| s == "http")?;
    let host = host_of(&authority).unwrap_or(&authority);
    let ip = host.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>();
    Some(match ip.map(|ip| ip.to_canonical()) {
        Err(_) if host == "localhost" || host.ends_with(".localhost") || host.ends_with(".ts.net") => HttpTo::Kept,
        Err(_) => HttpTo::Network,
        Ok(ip) if ip.is_loopback() => HttpTo::Kept,
        // Tailscale's 100.64.0.0/10 and fd7a:115c:a1e0::/48.
        Ok(IpAddr::V4(a)) if a.octets()[0] == 100 && a.octets()[1] & 0xc0 == 64 => HttpTo::Kept,
        Ok(IpAddr::V6(a)) if a.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0] => HttpTo::Kept,
        Ok(IpAddr::V4(a)) if a.is_private() || a.is_link_local() || a.is_unspecified() => HttpTo::Network,
        Ok(IpAddr::V6(a)) if a.is_unique_local() || a.is_unicast_link_local() || a.is_unspecified() => HttpTo::Network,
        Ok(_) => HttpTo::PublicAddress,
    })
}

/// What `register` and the log tell of a Gasho server at an http URL; None for https, this machine and Tailscale.
pub fn http_notice(server: &str) -> Option<String> {
    http_to(server).filter(|to| *to != HttpTo::Kept)?;
    Some(format!(
        "{server} is http: what goes between this machine and the Gasho server is not encrypted. Use it on a network you trust only; register a machine you take elsewhere with a Tailscale address or an https URL"
    ))
}

/// Whether a machine is newly registered with `server`: http to a public IP address only with `allow_http`. What is
/// registered already is not asked.
fn may_register(server: &str, allow_http: bool) -> Result<(), String> {
    if allow_http || http_to(server) != Some(HttpTo::PublicAddress) {
        return Ok(());
    }
    Err(format!(
        "not registered: {server} is http to a public IP address, so the connection is not encrypted. Use an https URL or a Tailscale address, or add --allow-http to register with it as it is"
    ))
}

/// Writes `server` into the registration in `file`, keeping the rest (the token and the machine id are the same on
/// the server's new port). Only when the registration there is still the one for `machine_id`.
pub fn move_server(file: &Path, machine_id: &str, server: &str) -> Result<(), String> {
    let mut c = load_credentials(file)?;
    if c.machine_id != machine_id {
        return Err(format!("{} now holds another registration", file.display()));
    }
    c.server = server.to_string();
    save_credentials(file, &c).map_err(|e| format!("{}: {e}", file.display()))
}

/// What the daemon needs from the environment (config.ts), for the parts this version has.
#[derive(Clone, Debug)]
pub struct DaemonConfig {
    pub hub_url: String,
    /// The Gasho server in daemon.json, where the daemon asks where it went when `hub_url` does not answer as one
    /// (hub_client.rs); None when GASHO_HUB_URL names the connection.
    pub server: Option<String>,
    pub machine_id: String,
    pub token: String,
    /// It is not connected to a Gasho server, and opens the direct way where that is enabled (direct.rs): `hub_url` and
    /// `token` are empty.
    pub direct: bool,
    pub hook_port: u16,
    pub hook_secret: Option<String>,
    pub claude_dir: PathBuf,
    pub claude_bin: String,
    /// Codex: GASHO_CODEX_BIN, or `codex` on PATH.
    pub codex_bin: String,
    /// Antigravity CLI: GASHO_AGY_BIN, or `agy` on PATH.
    pub agy_bin: String,
    /// Qwen Code: GASHO_QWEN_BIN, or `qwen` on PATH.
    pub qwen_bin: String,
    /// codex-acp, which Codex's sessions run over while the setting codex-acp is on (codex_acp.rs):
    /// GASHO_CODEX_ACP_BIN, or `codex-acp` on PATH.
    pub codex_acp_bin: String,
    /// agy's hooks file, where the hook that asks about writes outside a session's folder goes (agy_hooks.rs):
    /// GASHO_AGY_HOOKS_FILE, or ~/.gemini/config/hooks.json.
    pub agy_hooks_file: PathBuf,
    /// The home folder whose ~/.gemini holds agy's login and conversations: Antigravity's account "home" (accounts.rs).
    pub agy_home: PathBuf,
    /// Codex's account "home": the CODEX_HOME gasho-daemon was given, if any (else ~/.codex, which Codex takes by
    /// itself).
    pub codex_home: Option<PathBuf>,
    /// Where the saved accounts are kept (accounts.json, accounts/): the state folder when None. The mock agents keep
    /// theirs apart (mock_agents.rs).
    pub accounts_dir: Option<PathBuf>,
    /// Where the automations and their runs are kept (automations.json, …): the state folder when None. The mock agents
    /// keep theirs apart, with the sample Reactions.
    pub automations_dir: Option<PathBuf>,
    /// The folders of the automations' conversations, one per automation (reactions.rs): out of ~/.config, which can be
    /// a git repository, where Claude Code's question whether to trust a folder trusts the whole repository.
    pub reactions_dir: PathBuf,
    pub poll_interval_ms: u64,
    /// Where the daemon keeps its own files; next to the registration.
    pub state_dir: PathBuf,
    /// The daemon parts' own files, one folder per plugin: a Claude Code running there is no session.
    pub plugin_data_dir: PathBuf,
    /// The components of the plugins' daemon parts, as the Gasho server handed them over, and the images they show.
    pub plugin_cache_dir: PathBuf,
    /// False when GASHO_PLUGINS=none: no plugin's daemon part runs on this working server.
    pub run_plugins: bool,
    /// The GitHub CLI run for the daemon parts (github.read, github.write): GASHO_GH_BIN, or `gh` on PATH.
    pub gh_bin: String,
    /// Files sent with inputs, one folder per session; Claude reads them from here.
    pub attachments_dir: PathBuf,
    /// Given to the Claude Codes that Gasho starts as CLAUDE_CODE_TMPDIR (claude_tmp.rs).
    pub claude_tmp_dir: PathBuf,
    /// After how long without activity the sessions started from Gasho are hibernated (ms); None when that is turned
    /// off (`GASHO_HIBERNATE=off`; hibernate.rs).
    pub hibernate_after_ms: Option<i64>,
    /// The mocks' folder while the mock agents are on (mock_agents::prepare); None with the real agents.
    pub mock_home: Option<PathBuf>,
}

impl DaemonConfig {
    /// Where the saved accounts are kept: accounts_dir, else the state folder.
    pub fn accounts_state_dir(&self) -> PathBuf {
        self.accounts_dir.clone().unwrap_or_else(|| self.state_dir.clone())
    }

    /// Where the automations are kept: automations_dir, else the state folder.
    pub fn automations_state_dir(&self) -> PathBuf {
        self.automations_dir.clone().unwrap_or_else(|| self.state_dir.clone())
    }

    /// Where the folders of the automations' conversations were kept before reactions_dir: reactions/ in the
    /// automations' folder (reactions.rs).
    pub fn old_reactions_dir(&self) -> PathBuf {
        self.automations_state_dir().join("reactions")
    }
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
    let (hub_url, server) = match std::env::var("GASHO_HUB_URL") {
        Ok(u) => (u, None),
        Err(_) => (daemon_url(&creds.server)?, Some(creds.server.clone())),
    };
    Ok(DaemonConfig {
        hub_url,
        server,
        token: creds.token.clone(),
        direct: false,
        ..load_direct_config(&creds.machine_id)?
    })
}

/// The settings of a gasho-daemon that is not connected to a Gasho server (direct.rs).
pub fn load_direct_config(machine_id: &str) -> Result<DaemonConfig, String> {
    let state_dir = credentials_path().parent().map(Path::to_path_buf).unwrap_or_default();
    let poll = std::env::var("GASHO_POLL_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0);
    Ok(DaemonConfig {
        hub_url: String::new(),
        server: None,
        machine_id: machine_id.into(),
        token: String::new(),
        direct: true,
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
        agy_bin: std::env::var("GASHO_AGY_BIN")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "agy".into()),
        qwen_bin: std::env::var("GASHO_QWEN_BIN")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "qwen".into()),
        codex_acp_bin: std::env::var("GASHO_CODEX_ACP_BIN")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "codex-acp".into()),
        agy_hooks_file: crate::agy_hooks::default_file(),
        agy_home: crate::util::home_dir(),
        codex_home: std::env::var_os("CODEX_HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from),
        accounts_dir: None,
        automations_dir: None,
        reactions_dir: xdg("XDG_DATA_HOME", &[".local", "share"])
            .join("gasho")
            .join("reactions"),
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
        mock_home: None,
        state_dir,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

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

    // 4rtofl/Gasho.Epic#1254
    #[test]
    fn the_server_of_a_websocket_is_at_the_http_url_of_the_same_host() {
        assert_eq!(
            server_url("ws://192.168.1.10:7742/ws/daemon").unwrap(),
            "http://192.168.1.10:7742"
        );
        assert_eq!(
            server_url("wss://gasho.example/ws/daemon").unwrap(),
            "https://gasho.example"
        );
        assert!(server_url("nonsense").is_err());
    }

    // 4rtofl/Gasho.Epic#1430: the same rule in gasho-daemon, gasho-senju and Gasho.GPUI.
    #[test]
    fn a_url_is_changed_by_itself_on_the_same_host_only_and_from_http_to_https_but_not_back() {
        for (from, to) in [
            ("http://box:7740", "http://box:7740"),
            ("http://box:7740", "http://box:7742"),
            ("http://box:7740", "HTTP://Box:7742/x"),
            ("http://box", "http://box:7742"),
            ("http://box:7740", "https://box"),
            ("http://box:7740", "https://box:8443/"),
            ("https://box", "https://box:8443"),
            ("http://192.168.1.10:7740", "http://192.168.1.10:7742"),
            ("http://[fd00::1]:7740", "http://[fd00::1]:7742"),
        ] {
            assert_eq!(may_follow(from, to), Ok(()), "{from} -> {to}");
        }
        for (from, to, why) in [
            ("https://box", "http://box", NotFollowed::Http),
            ("https://box", "http://box:7742", NotFollowed::Http),
            ("http://box:7740", "http://elsewhere:7742", NotFollowed::OtherHost),
            ("http://box:7740", "https://box.elsewhere.test", NotFollowed::OtherHost),
            (
                "http://192.168.1.10:7740",
                "https://box.tail1234.ts.net",
                NotFollowed::OtherHost,
            ),
            ("http://127.0.0.1:7740", "http://localhost:7742", NotFollowed::OtherHost),
            ("http://[fd00::1]:7740", "http://[fd00::2]:7742", NotFollowed::OtherHost),
            ("https://box", "http://elsewhere", NotFollowed::OtherHost),
            ("http://box:7740", "http://me@box:7742", NotFollowed::UserName),
            ("http://box:7740", "https://me:word@box", NotFollowed::UserName),
            ("http://box:7740", "http://box@elsewhere", NotFollowed::UserName),
            ("http://box:7740", "http://box:7742@elsewhere", NotFollowed::UserName),
            ("http://box:7740", "ftp://box", NotFollowed::Invalid),
            ("http://box:7740", "ws://box", NotFollowed::Invalid),
            ("http://box:7740", "http://box:7742x", NotFollowed::Invalid),
            ("http://box:7740", "http://box:+80", NotFollowed::Invalid),
            ("http://box:7740", "http://", NotFollowed::Invalid),
            ("http://box:7740", "box:7742", NotFollowed::Invalid),
        ] {
            assert_eq!(may_follow(from, to), Err(why), "{from} -> {to}");
        }
    }

    /// Looks for the Gasho server on a network that has the `answers` alone: a URL, its status, and where it redirects
    /// to (3xx) or its body. What was found, and the URLs asked.
    fn discover(server: &str, answers: &[(&str, u16, &str)]) -> (Result<String, NoNewUrl>, Vec<String>) {
        let asked = std::cell::RefCell::new(Vec::new());
        let found = discover_with(server, |url| {
            asked.borrow_mut().push(url.to_string());
            let (_, status, text) = answers.iter().find(|(u, ..)| *u == url).ok_or("no such host")?;
            let redirect = (300..400).contains(status);
            Ok(Answer {
                status: *status,
                location: redirect.then(|| text.to_string()),
                body: if redirect { String::new() } else { text.to_string() },
            })
        });
        (found, asked.into_inner())
    }

    fn not_followed(to: &str, why: NotFollowed) -> Result<String, NoNewUrl> {
        Err(NoNewUrl::NotFollowed { to: to.into(), why })
    }

    // 4rtofl/Gasho.Daemon#389, 1
    #[test]
    fn what_well_known_names_or_redirects_to_is_not_followed_from_https_to_http_to_another_host_or_with_a_user_name() {
        let at = "https://box/.well-known/gasho-hub";
        for (server, answer, to, why) in [
            (
                "https://box",
                r#"{"hub":"http://box:7742"}"#,
                "http://box:7742",
                NotFollowed::Http,
            ),
            (
                "https://box",
                r#"{"hub":"https://elsewhere"}"#,
                "https://elsewhere",
                NotFollowed::OtherHost,
            ),
            (
                "https://box",
                r#"{"hub":"https://me:word@box"}"#,
                "https://box",
                NotFollowed::UserName,
            ),
        ] {
            let (found, asked) = discover(server, &[(at, 200, answer)]);
            assert_eq!(found, not_followed(to, why), "{answer}");
            assert_eq!(asked, vec![at]);
        }
        // A redirect is looked at before it is followed: the URL it names is not asked.
        for (location, to, why) in [
            ("http://box/.well-known/gasho-hub", "http://box", NotFollowed::Http),
            (
                "https://elsewhere/.well-known/gasho-hub",
                "https://elsewhere",
                NotFollowed::OtherHost,
            ),
            (
                "//elsewhere/.well-known/gasho-hub",
                "https://elsewhere",
                NotFollowed::OtherHost,
            ),
            ("https://me@box/x", "https://box", NotFollowed::UserName),
        ] {
            let (found, asked) = discover("https://box", &[(at, 302, location)]);
            assert_eq!(found, not_followed(to, why), "{location}");
            assert_eq!(asked, vec![at]);
        }
        // Also the second one.
        let (found, asked) = discover(
            "http://box:7740",
            &[
                ("http://box:7740/.well-known/gasho-hub", 301, "https://box/a"),
                ("https://box/a", 307, "http://box:7742/a"),
            ],
        );
        assert_eq!(found, not_followed("http://box:7742", NotFollowed::Http));
        assert_eq!(asked, vec!["http://box:7740/.well-known/gasho-hub", "https://box/a"]);
        // What is told of it is one line of visible characters.
        let (found, _) = discover(
            "https://box",
            &[(at, 200, "{\"hub\":\"http://else\\nwhere\\u001b[1m\"}")],
        );
        assert_eq!(found, not_followed("http://else?where?[1m", NotFollowed::OtherHost));
    }

    // 4rtofl/Gasho.Daemon#389, 2
    #[test]
    fn another_port_of_the_same_host_and_https_in_place_of_http_are_followed_also_through_redirects() {
        let at = "http://box:7740/.well-known/gasho-hub";
        for (answer, found) in [
            (r#"{"hub":"http://Box:7742/"}"#, "http://box:7742"),
            (r#"{"hub":"https://box:443"}"#, "https://box"),
            (r#"{"hub":"https://box:8443"}"#, "https://box:8443"),
        ] {
            assert_eq!(discover("http://box:7740", &[(at, 200, answer)]).0, Ok(found.into()));
        }
        let hub = r#"{"hub":"https://box:8443"}"#;
        for (location, next) in [
            ("https://box/.well-known/gasho-hub", "https://box/.well-known/gasho-hub"),
            ("http://box:8080/hub?x=1", "http://box:8080/hub?x=1"),
            ("//box:8080/hub", "http://box:8080/hub"),
            ("/hub", "http://box:7740/hub"),
            ("hub.json", "http://box:7740/.well-known/hub.json"),
        ] {
            let (found, asked) = discover("http://box:7740", &[(at, 302, location), (next, 200, hub)]);
            assert_eq!(found, Ok("https://box:8443".into()), "{location}");
            assert_eq!(asked, vec![at, next]);
        }
        // Redirects without an end, or to no http(s) URL, name no Gasho server.
        for location in ["/.well-known/gasho-hub", "mailto:me", "ftp://box/"] {
            assert!(
                matches!(
                    discover("http://box:7740", &[(at, 302, location)]).0,
                    Err(NoNewUrl::NoAnswer(_))
                ),
                "{location}"
            );
        }
    }

    // 4rtofl/Gasho.Daemon#389, 3
    #[test]
    fn http_is_told_of_but_for_this_machine_and_tailscale() {
        for quiet in [
            "https://gasho.example",
            "https://203.0.113.5:7742",
            "http://localhost:7742",
            "http://127.0.0.1:7742",
            "http://127.1.2.3",
            "http://[::1]:7742",
            "http://[::ffff:127.0.0.1]:7742",
            "http://100.64.0.1:7742",
            "http://100.127.255.255:7742",
            "http://[fd7a:115c:a1e0::1]:7742",
            "http://box.tail1234.ts.net:7742",
        ] {
            assert_eq!(http_notice(quiet), None, "{quiet}");
        }
        for told in [
            "http://box:7742",
            "http://box.local:7742",
            "http://192.168.1.10:7742",
            "http://10.0.0.1",
            "http://172.16.0.1:7742",
            "http://169.254.1.1:7742",
            "http://100.128.0.1:7742",
            "http://[fd00::1]:7742",
            "http://[fe80::1]:7742",
            "http://203.0.113.5:7742",
            "http://localhost.elsewhere.test:7742",
            "http://127.0.0.1@box:7742",
        ] {
            let notice = http_notice(told).unwrap_or_else(|| panic!("nothing told of {told}"));
            assert!(notice.contains("not encrypted"), "{notice}");
        }
    }

    // 4rtofl/Gasho.Daemon#389, 4
    #[test]
    fn http_to_a_public_ip_address_is_registered_with_only_when_allowed() {
        for public in [
            "http://203.0.113.5:7742",
            "HTTP://203.0.113.5/x",
            "http://box@203.0.113.5:7742",
            "http://100.128.0.1:7742",
            "http://[2001:db8::1]:7742",
            "http://[::ffff:203.0.113.5]:7742",
        ] {
            let e = register(public, "123456", "box", false).unwrap_err();
            assert!(e.contains("--allow-http"), "{public}: {e}");
            assert_eq!(may_register(public, true), Ok(()), "{public}");
        }
        for fine in [
            "https://203.0.113.5:7742",
            "http://127.0.0.1:7742",
            "http://192.168.1.10:7742",
            "http://100.64.0.1:7742",
            "http://169.254.1.1:7742",
            "http://[::1]:7742",
            "http://[fd00::1]:7742",
            "http://[fe80::1]:7742",
            // Where a name goes can change: told of only.
            "http://gasho.example:7742",
        ] {
            assert_eq!(may_register(fine, false), Ok(()), "{fine}");
        }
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

    // 4rtofl/Gasho.Epic#1626: the registration before was emptied first, and lost when the new one was not written.
    #[test]
    fn a_registration_that_cannot_be_saved_or_is_cut_short_leaves_the_one_before() {
        use std::os::unix::process::ExitStatusExt;
        const DIR: &str = "GASHO_TEST_CREDENTIALS_SAVE_DIR";
        let c = |token: &str| Credentials {
            server: "http://hub:7740".into(),
            machine_id: "m1".into(),
            token: token.into(),
            name: "ubuntu".into(),
        };
        if let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) {
            save_credentials(&dir.join("daemon.json"), &c("after")).unwrap_err();
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("daemon.json");
        let files = || -> Vec<PathBuf> { fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().path()).collect() };
        save_credentials(&file, &c("before")).unwrap();
        for (cut_short, code, signal) in [(false, Some(0), None), (true, None, Some(libc::SIGXFSZ))] {
            let out = crate::util::test_again_with_little_room(
                module_path!(),
                "a_registration_that_cannot_be_saved_or_is_cut_short_leaves_the_one_before",
                0,
                cut_short,
                (DIR, dir.path()),
            );
            assert_eq!((out.status.code(), out.status.signal()), (code, signal), "{out:?}");
            assert_eq!(load_credentials(&file).unwrap(), c("before"), "cut short: {cut_short}");
            if !cut_short {
                assert_eq!(files().len(), 1);
            }
            // What was cut short is its owner's alone from its start.
            for f in files() {
                let mode = fs::metadata(&f).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "{}", f.display());
            }
        }
        save_credentials(&file, &c("after")).unwrap();
        assert_eq!(load_credentials(&file).unwrap(), c("after"));
    }

    #[test]
    fn a_registration_that_is_a_link_is_saved_in_the_file_it_links_to() {
        let dir = tempfile::tempdir().unwrap();
        let (file, kept) = (dir.path().join("daemon.json"), dir.path().join("kept.json"));
        std::os::unix::fs::symlink("kept.json", &file).unwrap();
        let c = |token: &str| Credentials {
            server: "http://hub:7740".into(),
            machine_id: "m1".into(),
            token: token.into(),
            name: "ubuntu".into(),
        };
        // Once to a file not there yet, once over it.
        for token in ["one", "two"] {
            save_credentials(&file, &c(token)).unwrap();
            assert!(file.is_symlink());
            assert_eq!(load_credentials(&kept).unwrap(), c(token));
        }
    }

    // 4rtofl/Gasho.Daemon#50: the Gasho server moved from 7740 to 7742; started again, the daemon goes to 7742.
    #[test]
    fn the_gasho_servers_new_url_is_kept_with_the_same_token_and_machine() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("gasho").join("daemon.json");
        let c = Credentials {
            server: "http://box:7740".into(),
            machine_id: "m1".into(),
            token: "secret".into(),
            name: "ubuntu".into(),
        };
        save_credentials(&file, &c).unwrap();
        move_server(&file, "m1", "http://box:7742").unwrap();
        let moved = load_credentials(&file).unwrap();
        assert_eq!(
            moved,
            Credentials {
                server: "http://box:7742".into(),
                ..c.clone()
            }
        );
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(daemon_url(&moved.server).unwrap(), "ws://box:7742/ws/daemon");
        // Registered again meanwhile (another machine id): that registration is left alone.
        assert!(move_server(&file, "m0", "http://elsewhere:7742").is_err());
        assert_eq!(load_credentials(&file).unwrap().server, "http://box:7742");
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
