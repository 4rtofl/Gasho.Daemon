// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The accounts of Claude Code and Codex saved on this working server (4rtofl/Gasho.Daemon#132): several of each, one of
// them the default, which the sessions started from now on use. Logging in and out goes through the agents' own CLIs;
// Gasho never handles a token, and tells the Gasho server only an account's email address, plan, whether it is logged in
// and whether it is the default.
//
// The account "home" is the login each agent had before (~/.claude, ~/.codex), used as it is: its sessions start without
// CLAUDE_CONFIG_DIR (giving it ~/.claude would move .claude.json and, on macOS, the Keychain's item) and with the CODEX_HOME
// gasho-daemon has, if any. Each account added from Gasho has a folder of its own in the state folder
// (accounts/<agent>/<id>/), given to its sessions as CLAUDE_CONFIG_DIR or CODEX_HOME. Only its login is its own
// (Claude Code's .credentials.json and .claude.json, Codex's auth.json and the app-server's socket): every other entry is
// a symbolic link to the one of "home", so that its sessions keep the person's settings, skills and plugins, and write
// their conversations where gasho-daemon reads them. A link is added for an entry "home" gains each time a session starts.
// The list and the default are kept in accounts.json; an account's email address and plan are read from the CLI each
// time. Which of Claude Code's accounts are in the Cyber Verification Program (4rtofl/Gasho.Epic#1069), which their
// sessions show (SessionInfo.cvp), is judged by the models Claude Code offers them (4rtofl/Gasho.Epic#1442) and kept in
// accounts.json as last judged, for the time until they are read again.
//
// An account of Claude Code may also be an API connection (api.rs): a folder of its own as above, without a login,
// whose sessions reach the API at its URL with its key.
//
// Logging in to an account that is listed already adds none: its login is renewed (again.rs). Rows that are one account
// of Claude Code all the same are made one (merge.rs).
//
// Antigravity's CLI (agy) has no variable for its folder: it keeps its login in ~/.gemini/antigravity-cli/ (4rtofl/
// Gasho.Daemon#231). An account added from Gasho is a folder given to its agy as HOME, which holds a .gemini/ of its own
// with an antigravity-cli/ of its own: there, only the login (antigravity-oauth-token) and cache/ (the account's state:
// the sign-in method, the onboarding, its project) are its own. Every other entry is a link, at each of the three
// levels, to the one of "home": ~/.gemini/antigravity-cli's (the conversations), ~/.gemini's (the settings, hooks,
// skills) and the home folder's (what the session's commands read in ~). Its agy is also given
// AGY_CLI_FORCE_FILE_TOKEN_STORAGE, so that it keeps the login in that file rather than in the OS's keyring (the
// Keychain, the Secret Service), which is one for every HOME.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_os::fs::OpenPrivate;
use gasho_protocol::{
    AccountLogin, AgentAccount, AgentAccountApi, AgentAccounts, AgentKind, AgentStatus, CatalogModel, Int,
    MachineAccounts,
};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;

use crate::log;
use crate::managed::{own_clean_env, random_uuid};
use crate::util::{Run, aside, filed, json_error, now_ms, run};

mod again;
mod api;
mod codex_acp;
mod guard;
mod memory;
mod merge;
mod pty;
mod stdio_rpc;
#[cfg(all(test, unix))]
mod tests;

pub use api::{ApiConn, OTHER_LOGINS, is_api_env, key_of};
pub use codex_acp::{CodexAcpStart, codex_acp_state_of};
pub use guard::{redacted, too_wide};
pub use memory::MEMORY_SETTING;
use pty::PtyChild;
use stdio_rpc::StdioRpc;

/// The account each agent had before Gasho saved accounts.
pub const HOME: &str = "home";
/// The most accounts of an agent, "home" among them.
pub const MAX_ACCOUNTS: usize = 20;
/// How long a login may wait for the person, from its start.
#[cfg(not(test))]
const LOGIN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
#[cfg(test)]
const LOGIN_TIMEOUT: Duration = Duration::from_secs(20);
/// How long account.login.start waits for the CLI to give the URL (the Gasho server gives up on an answer after 15 s).
const URL_WAIT: Duration = Duration::from_secs(10);
/// How long account.login.code waits for the login to end once the code is typed.
const CODE_WAIT: Duration = Duration::from_secs(30);
/// How long a command that reads or ends a login may take.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// What Claude Code's sessions of an account keep apart from "home": its login.
const CLAUDE_OWN: [&str; 2] = [".credentials.json", ".claude.json"];
/// What the person answered Claude Code at its first start, in its .claude.json (Claude Code 2.1.355): an account's
/// folder without them has its sessions stop at those screens (the theme, Claude in Chrome), which nobody answers, or
/// show the notices of a first start again (4rtofl/Gasho.Epic#1325). Only these are ever taken from "home"'s: the rest
/// of that file is the account's (oauthAccount, userID, projects, caches) or counts what was done with it.
const CLAUDE_FIRST_START: [&str; 16] = [
    // The theme and the login.
    "hasCompletedOnboarding",
    "lastOnboardingVersion",
    // Claude in Chrome: its first screen, and whether sessions use the browser.
    "hasCompletedClaudeInChromeOnboarding",
    "claudeInChromeDefaultEnabled",
    // Notices seen.
    "hasSeenAutoModeEntryWarning",
    "hasSeenAutoModeOutsideReadPrompt",
    "hasSeenTasksHint",
    "lastReleaseNotesSeen",
    "lastClawdEntranceVersion",
    "hasUsedRemoteControl",
    // How this machine's Claude Code was installed and is updated: one for every account.
    "autoUpdates",
    "autoUpdatesProtectedForNative",
    "installMethod",
    // Done once to the plugins and settings, which every account's folder links to.
    "officialMarketplaceAutoInstallAttempted",
    "officialMarketplaceAutoInstalled",
    "opusProMigrationComplete",
];
/// The folders of "home" where gasho-daemon reads Claude Code's conversations and running sessions.
const CLAUDE_READ: [&str; 2] = ["projects", "sessions"];
/// What Codex's sessions of an account keep apart from "home": its login, and the socket of its app-server.
const CODEX_OWN: [&str; 2] = ["auth.json", "app-server-control"];
/// Where agy keeps its login and state, under HOME.
pub(crate) const AGY_DIR: &str = ".gemini/antigravity-cli";
/// What agy's processes of an account keep apart from "home", at each level of its HOME: the home folder but .gemini,
/// ~/.gemini but antigravity-cli, and of that its login and cache/.
const AGY_LEVELS: [(&str, &[&str]); 3] = [
    ("", &[".gemini"]),
    (".gemini", &["antigravity-cli"]),
    (AGY_DIR, &["antigravity-oauth-token", "cache"]),
];
/// What makes agy keep its login in a file under HOME, not in the OS's keyring.
pub const AGY_FILE_TOKEN: (&str, &str) = ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "1");
/// What agy shows when it waits for the code its page shows.
pub(crate) const AGY_ASKS: &str = "Paste the authorization code";
/// What Claude Code shows when it waits for the code its page shows.
pub(crate) const CLAUDE_ASKS: &str = "Paste code";

/// Where Accounts::api_conversations is kept, in the state folder.
const API_CONVERSATIONS: &str = "accounts/api-conversations.json";
/// The empty folder, in the state folder, where an agent is asked for the models it offers (model_catalog.rs).
pub const CATALOG_DIR: &str = "model-catalog";
/// How long the models Claude Code offers an account are kept before they are asked again.
const CATALOG_MAX_AGE_MS: i64 = 24 * 3_600_000;
/// After an account's models could not be read, how long until they are asked again.
const CATALOG_RETRY_MS: i64 = 3_600_000;

const NO_LOGIN: &str = "このログインは終わっています。もう一度ログインを始めてください。";
const NO_ACCOUNT: &str = "このアカウントは保存されていません。";
const NO_SAVE: &str = "アカウントの設定を保存できませんでした。";
const NO_KEY: &str = "このセッションの API 接続のキーを読めません。Gasho で API 接続を足し直してください。";

/// The agents whose accounts are saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Agent {
    Claude,
    Codex,
    Antigravity,
}

impl Agent {
    pub const ALL: [Agent; 3] = [Agent::Claude, Agent::Codex, Agent::Antigravity];

    pub fn of(kind: AgentKind) -> Option<Agent> {
        match kind {
            AgentKind::Claude => Some(Agent::Claude),
            AgentKind::Codex => Some(Agent::Codex),
            AgentKind::Antigravity => Some(Agent::Antigravity),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Antigravity => "antigravity",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Antigravity => "Antigravity",
        }
    }

    /// The levels of an account's folder (relative to it and to "home"'s), each with what is its own there: every other
    /// entry is a link to "home"'s.
    fn levels(self) -> &'static [(&'static str, &'static [&'static str])] {
        match self {
            Agent::Claude => &[("", &CLAUDE_OWN)],
            Agent::Codex => &[("", &CODEX_OWN)],
            Agent::Antigravity => &AGY_LEVELS,
        }
    }

    /// The file of an account's login, in its folder.
    fn login_file(self) -> &'static str {
        match self {
            Agent::Claude => ".credentials.json",
            Agent::Codex => "auth.json",
            Agent::Antigravity => ".gemini/antigravity-cli/antigravity-oauth-token",
        }
    }

    fn variable(self) -> &'static str {
        match self {
            Agent::Claude => "CLAUDE_CONFIG_DIR",
            Agent::Codex => "CODEX_HOME",
            Agent::Antigravity => "HOME",
        }
    }

    /// What its page shows the CLI waiting for, when its login takes a code.
    fn asks(self) -> &'static str {
        match self {
            Agent::Antigravity => AGY_ASKS,
            _ => CLAUDE_ASKS,
        }
    }
}

/// accounts.json: for each agent, the accounts added from Gasho (in the order they were added) and the default.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Saved {
    #[serde(default)]
    pub claude: SavedAgent,
    #[serde(default)]
    pub codex: SavedAgent,
    #[serde(default)]
    pub antigravity: SavedAgent,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct SavedAgent {
    pub default: String,
    #[serde(default)]
    pub accounts: Vec<String>,
    /// The accounts among `accounts` that are API connections (Claude Code's only), by id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub api: BTreeMap<String, ApiConn>,
    /// The accounts last judged to be in the Cyber Verification Program (Accounts::refresh_catalogs; Claude Code's
    /// only, not its API connections), "home" among them maybe. An older gasho-daemon kept here what the person said.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub cvp: BTreeSet<String>,
    /// Whose login each of `accounts` has, by id, where that was told when it was saved (again.rs).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub identities: BTreeMap<String, again::Identity>,
    /// The other names an account's folder is or was given to its sessions by, by id, the one given now last: links to
    /// it, beside it (Claude Code's only; again.rs).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub names: BTreeMap<String, Vec<String>>,
    /// The rows made one with another, by the id they had (Claude Code's only; merge.rs).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub merged: BTreeMap<String, merge::Merged>,
    /// The folders and API keys that were there, by id, as accounts.json could not be read: whose they are is not known,
    /// so they stay (Accounts::load).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub spared: BTreeSet<String>,
}

impl Default for SavedAgent {
    fn default() -> Self {
        SavedAgent {
            default: HOME.into(),
            accounts: Vec::new(),
            api: BTreeMap::new(),
            cvp: BTreeSet::new(),
            identities: BTreeMap::new(),
            names: BTreeMap::new(),
            merged: BTreeMap::new(),
            spared: BTreeSet::new(),
        }
    }
}

impl Saved {
    fn of(&self, agent: Agent) -> &SavedAgent {
        match agent {
            Agent::Claude => &self.claude,
            Agent::Codex => &self.codex,
            Agent::Antigravity => &self.antigravity,
        }
    }

    fn of_mut(&mut self, agent: Agent) -> &mut SavedAgent {
        match agent {
            Agent::Claude => &mut self.claude,
            Agent::Codex => &mut self.codex,
            Agent::Antigravity => &mut self.antigravity,
        }
    }

    /// What can be trusted of a file read: ids that name a folder of their own, each once, at most MAX_ACCOUNTS with
    /// "home", and a default among them.
    fn cleaned(mut self) -> Saved {
        for agent in Agent::ALL {
            let a = self.of_mut(agent);
            let mut seen = Vec::new();
            for id in std::mem::take(&mut a.accounts) {
                if is_account_id(&id) && !seen.contains(&id) && seen.len() + 1 < MAX_ACCOUNTS {
                    seen.push(id);
                }
            }
            a.accounts = seen;
            let accounts = &a.accounts;
            a.api
                .retain(|id, conn| agent == Agent::Claude && accounts.contains(id) && conn.is_valid());
            if a.default != HOME && (!a.accounts.contains(&a.default) || a.api.contains_key(&a.default)) {
                a.default = HOME.into();
            }
            let (accounts, api) = (&a.accounts, &a.api);
            a.cvp
                .retain(|id| agent == Agent::Claude && (id == HOME || accounts.contains(id)) && !api.contains_key(id));
            a.identities
                .retain(|id, _| accounts.contains(id) && !api.contains_key(id));
            a.names.retain(|id, names| {
                names.retain(|n| is_account_id(n) && !accounts.contains(n));
                agent == Agent::Claude && accounts.contains(id) && !names.is_empty()
            });
            // Also where the one it went to is gone since: the row's folder may still be there.
            a.merged.retain(|id, m| {
                agent == Agent::Claude
                    && is_account_id(id)
                    && !accounts.contains(id)
                    && (m.into == HOME || is_account_id(&m.into))
            });
        }
        self
    }
}

/// An id of an account added from Gasho: a UUID, which names its folder.
pub fn is_account_id(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

/// The names in the folder `dir` that are ids of accounts.
fn ids_in(dir: &Path) -> BTreeSet<String> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| is_account_id(name))
        .collect()
}

/// What the CLI said of an account.
#[derive(Clone, Debug, PartialEq)]
pub struct AccountState {
    pub status: AgentStatus,
    pub email: Option<String>,
    pub plan: Option<String>,
}

impl AccountState {
    const UNKNOWN: AccountState = AccountState {
        status: AgentStatus::Unknown,
        email: None,
        plan: None,
    };
}

/// A plan as the Gasho server takes it: a short name in lowercase letters (`^[a-z][a-z0-9_-]{0,31}$`).
pub fn plan_of(plan: Option<&str>) -> Option<String> {
    let p = plan?;
    let ok = p.len() <= 32
        && p.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
        && p.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
    ok.then(|| p.to_string())
}

/// An email address as the Gasho server takes it: at most 320 bytes, with an "@".
pub fn email_of(email: Option<&str>) -> Option<String> {
    let e = email?.trim();
    (!e.is_empty() && e.len() <= 320 && e.contains('@') && !e.chars().any(char::is_control)).then(|| e.to_string())
}

/// What `claude auth status --json` says of an account; it exits with 1 when not logged in, and says so all the same.
pub fn claude_state_of(stdout: &str) -> AccountState {
    let Ok(v) = serde_json::from_str::<Value>(stdout) else {
        return AccountState::UNKNOWN;
    };
    match v.get("loggedIn") {
        Some(Value::Bool(true)) => AccountState {
            status: AgentStatus::Available,
            email: email_of(v.get("email").and_then(Value::as_str)),
            plan: plan_of(v.get("subscriptionType").and_then(Value::as_str)),
        },
        Some(Value::Bool(false)) => AccountState {
            status: AgentStatus::LoginRequired,
            email: None,
            plan: None,
        },
        _ => AccountState::UNKNOWN,
    }
}

/// The plan of Claude Code's account, of which `claude auth status` said `said`: the name Claude Code shows for it
/// (`plan_display_name`), in lowercase, where that is a plan as the Gasho server takes it. Claude Code says "max" of
/// Ultra as well, and shows "Ultra". Whether it is "pro" is left to `said` alone: Fable is offered by that (daemon.rs and
/// the screens).
pub fn claude_plan(said: &str, shown: Option<&str>) -> String {
    match plan_of(shown.map(str::to_lowercase).as_deref()) {
        Some(p) if said != "pro" && p != "pro" => p,
        _ => said.to_string(),
    }
}

/// The name Claude Code shows for the plan of the claude.ai account it is signed in with (`oauthAccount.planDisplayName`
/// of its .claude.json, "Ultra"), if it keeps one.
pub async fn plan_display_name(claude_json: &Path) -> Option<String> {
    let text = tokio::fs::read_to_string(claude_json).await.ok()?;
    let v = serde_json::from_str::<Value>(&text).ok()?;
    v.get("oauthAccount")?
        .get("planDisplayName")?
        .as_str()
        .map(str::to_string)
}

/// What Codex's account/read answers: a ChatGPT account with its email address and plan, a login with an API key, or none.
pub fn codex_state_of(answer: &Value) -> AccountState {
    match answer.get("account") {
        Some(Value::Null) => AccountState {
            status: AgentStatus::LoginRequired,
            email: None,
            plan: None,
        },
        Some(account @ Value::Object(_)) => AccountState {
            status: AgentStatus::Available,
            email: email_of(account.get("email").and_then(Value::as_str)),
            plan: plan_of(account.get("planType").and_then(Value::as_str)),
        },
        _ => AccountState::UNKNOWN,
    }
}

/// What `agy login --status` says of an account: "Signed in as <email> (Google OAuth)." and 0 when logged in, 1 when
/// not. It tells no plan.
pub fn agy_state_of(stdout: &str, code: Option<i32>) -> AccountState {
    match code {
        Some(0) => AccountState {
            status: AgentStatus::Available,
            email: email_of(stdout.lines().find_map(|l| {
                let rest = l.trim().strip_prefix("Signed in as ")?;
                Some(rest.split_whitespace().next().unwrap_or("").trim_end_matches('.'))
            })),
            plan: None,
        },
        Some(1) => AccountState {
            status: AgentStatus::LoginRequired,
            email: None,
            plan: None,
        },
        _ => AccountState::UNKNOWN,
    }
}

/// Picks the URL out of what a CLI wrote to its terminal: the first "https://…" of the text it shows, without its
/// escape sequences (Claude Code writes the URL as a hyperlink, OSC 8, and in colour).
pub fn url_in(output: &str) -> Option<String> {
    let text = without_escapes(output);
    let at = text.find("https://")?;
    let url: String = text[at..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !c.is_control())
        .collect();
    (url.len() > "https://".len() && url.len() <= 2048).then_some(url)
}

/// `text` without the terminal's escape sequences (CSI, OSC) and carriage returns.
pub fn without_escapes(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Makes `dir` hold a link to each entry of `home` but those of `own`, for those it does not have yet, and takes away
/// its links to entries of `home` that are gone.
pub fn link_shared(home: &Path, dir: &Path, own: &[&str]) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(home) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if own.iter().any(|o| name == *o) {
            continue;
        }
        let link = dir.join(&name);
        if std::fs::symlink_metadata(&link).is_ok() {
            continue;
        }
        gasho_os::fs::link(&entry.path(), &link)?;
    }
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        let Ok(target) = std::fs::read_link(&path) else {
            continue;
        };
        if target.starts_with(home) && std::fs::metadata(&path).is_err() {
            let _ = gasho_os::fs::remove_link(&path);
        }
    }
    Ok(())
}

/// Takes from `dir` all but the entries of `own`: what the CLI wrote there besides its login while logging in, which
/// would hide the entries of "home". Nothing when `dir` is not there.
pub fn keep_only(dir: &Path, own: &[&str]) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if own.iter().any(|o| name == *o) {
            continue;
        }
        let path = entry.path();
        match std::fs::symlink_metadata(&path) {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(&path)?,
            Ok(_) => std::fs::remove_file(&path)?,
            Err(_) => {}
        }
    }
    Ok(())
}

/// Adds to the .claude.json of an account's folder, `own`, the answers to Claude Code's first start (CLAUDE_FIRST_START)
/// that `home`, that of "home", has and it does not. What it has stays, and it is written only when an answer is added:
/// Claude Code may be running with it. Nothing is added when `home` is not there.
fn add_first_start_answers(home: &Path, own: &Path) -> Result<(), String> {
    let Some(mut answers) = json_object(home)? else {
        return Ok(());
    };
    let kept = json_object(own)?;
    let mut all = kept.unwrap_or_default();
    let before = all.len();
    for name in CLAUDE_FIRST_START {
        if !all.contains_key(name)
            && let Some(answer) = answers.remove(name)
        {
            all.insert(name.into(), answer);
        }
    }
    if all.len() == before {
        return Ok(());
    }
    write_json(own, all)
}

/// Writes the .claude.json `own` of an account's folder: beside it (0600), then put in its place, so that Claude Code
/// never reads half of it.
fn write_json(own: &Path, all: serde_json::Map<String, Value>) -> Result<(), String> {
    let tmp = own.with_file_name(format!(".claude.json.{}.tmp", random_uuid()));
    let text = format!("{}\n", Value::Object(all));
    crate::terminal::write_private(&tmp, &text)
        .and_then(|()| std::fs::rename(&tmp, own))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("cannot write {} {e}", own.display())
        })
}

/// The JSON object in `file`; None when it is not there. The error does not tell what the file holds.
fn json_object(file: &Path) -> Result<Option<serde_json::Map<String, Value>>, String> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read {} {e}", file.display())),
    };
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|_| format!("{} is not a JSON object", file.display()))
}

/// A login whose CLI has given the URL: Claude Code's or agy's CLI waiting for the code, or Codex's app-server and its
/// login.
enum Started {
    Pty(AccountLogin, Arc<PtyChild>),
    Codex(AccountLogin, Box<StdioRpc>, String),
    /// Over codex-acp (the setting codex-acp): its authenticate, waiting for the person.
    CodexAcp(AccountLogin, Box<codex_acp::Login>),
}

/// What ends Codex's login by itself, once it is listed.
enum CodexWait {
    AppServer(Box<StdioRpc>, String),
    Acp(Box<codex_acp::Login>),
}

/// A login under way.
struct Login {
    agent: Agent,
    shown: AccountLogin,
    /// The account's folder, to be saved once the login is over. None once it is another's to take away (keep_login).
    id: String,
    dir: Option<PathBuf>,
    /// Claude Code, Antigravity: its CLI, waiting for the code.
    claude: Option<Arc<PtyChild>>,
    /// Codex: what ends the wait for its app-server.
    cancel: Option<oneshot::Sender<()>>,
    /// The login ended (logged in, failed, given up): nothing more is sent to it.
    ended: bool,
}

pub struct AccountsOptions {
    pub state_dir: PathBuf,
    /// "home" of Claude Code (~/.claude, GASHO_CLAUDE_DIR).
    pub claude_home: PathBuf,
    /// The .claude.json of Claude Code's "home": ~/.claude.json, beside the home folder, as Claude Code keeps it
    /// without CLAUDE_CONFIG_DIR.
    pub claude_json: PathBuf,
    /// "home" of Codex: the CODEX_HOME gasho-daemon was given, if any (else ~/.codex, which Codex takes by itself).
    pub codex_home: Option<PathBuf>,
    /// "home" of Antigravity: the home folder, which holds ~/.gemini (the HOME gasho-daemon has).
    pub agy_home: PathBuf,
    pub claude_bin: String,
    pub codex_bin: String,
    pub agy_bin: String,
    /// codex-acp, which Codex's accounts are read and logged in with while the setting codex-acp is on and it is found
    /// (codex_acp.rs); else, and without it, Codex's app-server.
    pub codex_acp: Option<CodexAcpStart>,
    /// Called whenever what is told of the accounts changes.
    pub changed: Arc<dyn Fn() + Send + Sync>,
}

pub struct Accounts {
    o: AccountsOptions,
    saved: Mutex<Saved>,
    states: Mutex<HashMap<(Agent, String), AccountState>>,
    logins: Mutex<HashMap<Agent, Login>>,
    /// The API connection each conversation last ran with, by its session id, also once its session was removed: opened
    /// again, it goes on there and is not sent to the default account. Kept in accounts/api-conversations.json.
    api_conversations: Mutex<BTreeMap<String, String>>,
    /// One change of accounts.json at a time.
    saving: tokio::sync::Mutex<()>,
    /// The models Claude Code offers each account of it (model_catalog.rs).
    catalogs: Mutex<HashMap<String, Catalog>>,
    /// One reading of them at a time.
    catalog_reading: tokio::sync::Mutex<()>,
    /// The email address each account of Claude Code had when its models were last asked, also while its login is not
    /// known: another one is another person, whose models are to tell whether the account is in the Cyber Verification
    /// Program.
    catalog_people: Mutex<HashMap<String, Option<String>>>,
    /// The accounts of Claude Code logged in again (login_renewed), whose models are asked again at once.
    catalog_again: Mutex<HashSet<String>>,
    /// The rows that wait to be made one with another (merge.rs).
    waiting: Mutex<merge::Waiting>,
    /// One login kept, logout or merge of rows at a time.
    arranging: tokio::sync::Mutex<()>,
}

/// The login the models of an account were read for: its email address and plan.
type CatalogLogin = (Option<String>, Option<String>);

/// What was read of the models Claude Code offers an account.
#[derive(Clone, Debug)]
struct Catalog {
    /// When they were last asked (ms).
    at: i64,
    /// The login they were asked for (its email address and plan): another is asked again at once.
    login: CatalogLogin,
    /// What it answered; None when it could not be read, and nothing was read for that login before.
    models: Option<Vec<CatalogModel>>,
}

impl Accounts {
    /// The accounts kept in accounts.json, without the folders of accounts it does not list (a login gasho-daemon
    /// stopped during). Those there while it cannot be read stay, also once another list is saved over it
    /// (SavedAgent::spared).
    pub fn load(o: AccountsOptions) -> Arc<Accounts> {
        guard::narrow(&o.state_dir);
        let file = o.state_dir.join("accounts.json");
        let read = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str::<Saved>(&text).map_err(|e| json_error(&e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Saved::default()),
            Err(e) => Err(e.to_string()),
        };
        let (saved, unread) = match read {
            Ok(s) => (s.cleaned(), false),
            Err(e) => {
                log!("cannot read {}; only the accounts of home are used {e}", file.display());
                (Saved::default(), true)
            }
        };
        let conversations = std::fs::read_to_string(o.state_dir.join(API_CONVERSATIONS))
            .ok()
            .and_then(|text| {
                serde_json::from_str(&text)
                    .map_err(|e| log!("cannot read {API_CONVERSATIONS} {}", json_error(&e)))
                    .ok()
            });
        let me = Arc::new(Accounts {
            o,
            api_conversations: Mutex::new(conversations.unwrap_or_default()),
            saved: Mutex::new(saved),
            states: Mutex::new(HashMap::new()),
            logins: Mutex::new(HashMap::new()),
            saving: tokio::sync::Mutex::new(()),
            catalogs: Mutex::new(HashMap::new()),
            catalog_reading: tokio::sync::Mutex::new(()),
            catalog_people: Mutex::new(HashMap::new()),
            catalog_again: Mutex::new(HashSet::new()),
            waiting: Mutex::default(),
            arranging: tokio::sync::Mutex::new(()),
        });
        if unread {
            let mut saved = me.saved.lock().unwrap();
            for agent in Agent::ALL {
                saved.of_mut(agent).spared = ids_in(&me.root(agent));
            }
            saved.claude.spared.extend(ids_in(&me.keys_dir()));
        }
        for agent in Agent::ALL {
            let listed: Vec<String> = {
                let saved = me.saved.lock().unwrap();
                let a = saved.of(agent);
                let names = a.names.values().flatten();
                a.accounts.iter().chain(names).chain(&a.spared).cloned().collect()
            };
            let Ok(entries) = std::fs::read_dir(me.root(agent)) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if is_account_id(&name) && !listed.contains(&name) && (agent != Agent::Claude || me.clear_merged(&name))
                {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
        me.link_names();
        // The keys of API connections no longer saved.
        let keys: Vec<String> = {
            let saved = me.saved.lock().unwrap();
            saved.claude.api.keys().chain(&saved.claude.spared).cloned().collect()
        };
        if let Ok(entries) = std::fs::read_dir(me.keys_dir()) {
            for entry in entries.flatten() {
                if !keys.iter().any(|id| entry.file_name() == id.as_str()) {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        me
    }

    /// Where the keys of the API connections are kept, a file each.
    fn keys_dir(&self) -> PathBuf {
        self.o.state_dir.join("accounts").join("api-keys")
    }

    fn key_file(&self, id: &str) -> PathBuf {
        self.keys_dir().join(id)
    }

    /// The API connection `id` is, if it is one.
    pub fn api(&self, id: &str) -> Option<ApiConn> {
        self.saved.lock().unwrap().claude.api.get(id).cloned()
    }

    /// Whether `id` is an API connection saved here.
    pub fn is_api(&self, id: &str) -> bool {
        self.saved.lock().unwrap().claude.api.contains_key(id)
    }

    /// Whether `id` is an API connection, or was one that a session still has (see note_conversations).
    pub fn was_api(&self, id: &str) -> bool {
        self.is_api(id) || self.api_conversations.lock().unwrap().values().any(|a| a == id)
    }

    /// The API connection the conversation `session_id` last ran with, while that is saved.
    pub fn api_of_conversation(&self, session_id: &str) -> Option<String> {
        let id = self.api_conversations.lock().unwrap().get(session_id).cloned();
        id.filter(|id| self.is_api(id))
    }

    /// Remembers which of the conversations `ran` (session ids, each with its account) run with an API connection. One
    /// no longer saved is remembered while any of `ran` has it: nothing else tells it from an account logged out.
    pub fn note_conversations(&self, ran: Vec<(String, Option<String>)>) {
        let mut known = self.api_conversations.lock().unwrap();
        let before = known.clone();
        let mut had = HashSet::new();
        for (session_id, account) in ran {
            match account.filter(|a| self.is_api(a) || before.values().any(|b| b == a)) {
                Some(a) => {
                    had.insert(a.clone());
                    known.insert(session_id, a);
                }
                None => {
                    known.remove(&session_id);
                }
            }
        }
        known.retain(|_, a| self.is_api(a) || had.contains(a));
        if *known == before {
            return;
        }
        let file = self.o.state_dir.join(API_CONVERSATIONS);
        let tmp = file.with_extension("json.tmp");
        let written = crate::terminal::write_private(&tmp, &format!("{}\n", json!(*known)))
            .and_then(|()| std::fs::rename(&tmp, &file));
        if let Err(e) = written {
            log!("could not save {} {e}", file.display());
        }
    }

    fn root(&self, agent: Agent) -> PathBuf {
        self.o.state_dir.join("accounts").join(agent.name())
    }

    /// The folder of an account: that of "home", or its own.
    pub(crate) fn home_dir(&self, agent: Agent) -> PathBuf {
        match agent {
            Agent::Claude => self.o.claude_home.clone(),
            Agent::Codex => self
                .o
                .codex_home
                .clone()
                .unwrap_or_else(|| crate::util::home_dir().join(".codex")),
            Agent::Antigravity => self.o.agy_home.clone(),
        }
    }

    fn dir(&self, agent: Agent, id: &str) -> PathBuf {
        if id == HOME {
            self.home_dir(agent)
        } else {
            self.root(agent).join(id)
        }
    }

    /// What the agent's processes for an account run with besides gasho-daemon's own environment, cleaned.
    pub fn env(&self, agent: Agent, id: &str) -> Vec<(String, String)> {
        if id != HOME {
            let name = self.folder_names(agent, id).pop();
            let dir = self.dir(agent, name.as_deref().unwrap_or(id));
            let mut env = vec![(agent.variable().into(), dir.to_string_lossy().into_owned())];
            if agent == Agent::Antigravity {
                env.push((AGY_FILE_TOKEN.0.into(), AGY_FILE_TOKEN.1.into()));
            }
            if let Some(conn) = self.api(id).filter(|_| agent == Agent::Claude) {
                // Without its key, Claude Code asks for a login: it is never given another's.
                let key = api::read_key(&self.key_file(id)).unwrap_or_else(|| {
                    log!("cannot read the API key of {id}; its sessions start without one");
                    String::new()
                });
                env.extend(conn.env(&key).into_iter().filter(|(_, v)| !v.is_empty()));
            }
            return env;
        }
        match (agent, &self.o.codex_home) {
            (Agent::Codex, Some(home)) => vec![("CODEX_HOME".into(), home.to_string_lossy().into_owned())],
            _ => Vec::new(),
        }
    }

    pub fn default_id(&self, agent: Agent) -> String {
        self.saved.lock().unwrap().of(agent).default.clone()
    }

    /// `env` of the default account.
    pub fn default_env(&self, agent: Agent) -> Vec<(String, String)> {
        self.env(agent, &self.default_id(agent))
    }

    /// The account `id`, ready for a process of the agent to start with: `env`, with a link in its folder for each
    /// entry "home" has, and for Claude Code the answers to its first start (4rtofl/Gasho.Epic#1325). Every start of an agent's session goes through here, with the account the session runs with.
    pub fn prepare(&self, agent: Agent, id: &str) -> Vec<(String, String)> {
        if id != HOME {
            let dir = self.dir(agent, id);
            if agent == Agent::Claude {
                // Where Claude Code never ran with "home", it would make these in the account's folder instead of "home"'s.
                for name in CLAUDE_READ {
                    let shared = self.home_dir(agent).join(name);
                    if let Err(e) = gasho_os::fs::create_private_dir_all(&shared) {
                        log!("cannot make {} {e}", shared.display());
                    }
                }
            }
            if let Err(e) = self.link_home(agent, &dir) {
                log!(
                    "cannot link {} into {} {e}",
                    self.home_dir(agent).display(),
                    dir.display()
                );
            }
            if agent == Agent::Claude {
                self.answer_first_start(&dir);
            }
        }
        self.env(agent, id)
    }

    /// The memory folder to give a session of Claude Code's account `id` started in `cwd` with `env` (memory.rs). None
    /// for "home", whose sessions find theirs by themselves.
    pub fn claude_memory_dir(&self, id: &str, cwd: &Path, env: &IndexMap<String, String>) -> Option<String> {
        (id != HOME)
            .then(|| memory::memory_dir(&self.home_dir(Agent::Claude), cwd, env))
            .flatten()
    }

    /// Gives the folder `dir` of an account of Claude Code the answers "home" has to its first start. One that cannot be
    /// given them is used as it is.
    fn answer_first_start(&self, dir: &Path) {
        if let Err(e) = add_first_start_answers(&self.o.claude_json, &dir.join(".claude.json")) {
            log!("cannot copy the answers to Claude Code's first start {e}");
        }
    }

    /// Makes the folder `dir` of an account of `agent` hold a link to each entry of "home" but its own, at each level.
    fn link_home(&self, agent: Agent, dir: &Path) -> std::io::Result<()> {
        let home = self.home_dir(agent);
        for (level, own) in agent.levels() {
            let here = dir.join(level);
            gasho_os::fs::create_private_dir_all(&here)?;
            link_shared(&home.join(level), &here, own)?;
        }
        Ok(())
    }

    /// The .claude.json of Claude Code's account `id`, which names the claude.ai account it is signed in with and the
    /// name of its plan.
    pub fn claude_json(&self, id: &str) -> PathBuf {
        if id == HOME {
            self.o.claude_json.clone()
        } else {
            self.dir(Agent::Claude, id).join(".claude.json")
        }
    }

    /// The user's settings of Claude Code's account `id` (settings.json in its CLAUDE_CONFIG_DIR, in ~/.claude for
    /// "home"; an account's own folder links it to that of "home").
    pub fn claude_settings(&self, id: &str) -> PathBuf {
        self.dir(Agent::Claude, id).join("settings.json")
    }

    /// The user's settings of Antigravity's account `id` (`settings.json` under its HOME's `.gemini/antigravity-cli`;
    /// an account's own folder links entries to "home" unless it has one of its own).
    pub(crate) fn agy_settings(&self, id: &str) -> PathBuf {
        let home = if id == HOME {
            self.home_dir(Agent::Antigravity)
        } else {
            let name = self.folder_names(Agent::Antigravity, id).pop();
            self.dir(Agent::Antigravity, name.as_deref().unwrap_or(id))
        };
        home.join(AGY_DIR).join("settings.json")
    }

    /// Whether a process of `agent` can run with the account `id` now, and why not, for the person (without its
    /// folder or its key): an API connection whose key cannot be read, or an account the CLI last said is logged out.
    /// One whose state is not known yet is tried.
    pub fn usable(&self, agent: Agent, id: &str) -> Result<(), String> {
        if agent == Agent::Claude && self.is_api(id) {
            return match api::read_key(&self.key_file(id)) {
                Some(k) if !k.is_empty() => Ok(()),
                _ => Err(NO_KEY.into()),
            };
        }
        let status = self
            .states
            .lock()
            .unwrap()
            .get(&(agent, id.to_string()))
            .map(|s| s.status);
        if status == Some(AgentStatus::LoginRequired) {
            return Err(format!(
                "このセッションのアカウントは、{} にログインしていません。Gasho のアカウントの画面でログインし直してください。",
                agent.label()
            ));
        }
        Ok(())
    }

    /// Takes `status` as what the CLI said of the account `id` of `agent`: for the tests.
    #[cfg(test)]
    pub fn set_status_for_tests(&self, agent: Agent, id: &str, status: AgentStatus) {
        self.states.lock().unwrap().insert(
            (agent, id.into()),
            AccountState {
                status,
                ..AccountState::UNKNOWN
            },
        );
    }

    /// Takes `models` as what Claude Code offers the account `id` (None: it could not be read): for the tests.
    #[cfg(test)]
    pub fn set_catalog_for_tests(&self, id: &str, models: Option<Vec<CatalogModel>>) {
        let mut catalogs = self.catalogs.lock().unwrap();
        match models {
            Some(models) => {
                catalogs.insert(
                    id.into(),
                    Catalog {
                        at: now_ms(),
                        login: (None, None),
                        models: Some(models),
                    },
                );
            }
            None => {
                catalogs.remove(id);
            }
        }
    }

    /// The models Claude Code offers the account `id` of it, once read (model_catalog.rs).
    pub fn catalog(&self, id: &str) -> Option<Vec<CatalogModel>> {
        self.catalogs.lock().unwrap().get(id).and_then(|c| c.models.clone())
    }

    /// Reads the models Claude Code offers each of its accounts logged in (not the API connections, which run a model of
    /// their own) when they are not known, a day old, or were read for another login (an hour after a failed read), or the
    /// account was logged in again, as `refresh` last read the accounts. Those of an account no longer saved or logged in
    /// are forgotten.
    ///
    /// They tell whether the account is in the Cyber Verification Program (`cvp`): judged again each time they are read,
    /// kept as last judged when they cannot be, and forgotten once the account is logged out, or is another person's
    /// whose models cannot be read. Tells whether what is told of the models or of the program changed.
    pub async fn refresh_catalogs(&self, now: i64) -> bool {
        let _one = self.catalog_reading.lock().await;
        let states = self.states.lock().unwrap().clone();
        let logged_in: Vec<(String, CatalogLogin)> = self
            .ids(Agent::Claude)
            .into_iter()
            .filter(|id| !self.is_api(id))
            .filter_map(|id| {
                let st = states
                    .get(&(Agent::Claude, id.clone()))
                    .filter(|s| s.status == AgentStatus::Available)?;
                Some((id, (st.email.clone(), st.plan.clone())))
            })
            .collect();
        let mut changed = {
            let mut catalogs = self.catalogs.lock().unwrap();
            let told = |c: &HashMap<String, Catalog>| c.values().filter(|x| x.models.is_some()).count();
            let before = told(&catalogs);
            catalogs.retain(|id, _| logged_in.iter().any(|(i, _)| i == id));
            told(&catalogs) != before
        };
        for ((agent, id), st) in &states {
            // Not one whose login could not be read (Unknown).
            if *agent == Agent::Claude && st.status == AgentStatus::LoginRequired {
                changed |= self.judge_cvp(id, false).await;
            }
        }
        for (id, login) in logged_in {
            let kept = self.catalogs.lock().unwrap().get(&id).cloned();
            let again = self.catalog_again.lock().unwrap().remove(&id);
            let due = match &kept {
                None => true,
                Some(_) if again => true,
                Some(k) if k.login != login => true,
                Some(k) if k.models.is_none() => now - k.at >= CATALOG_RETRY_MS,
                Some(k) => now - k.at >= CATALOG_MAX_AGE_MS,
            };
            if !due {
                continue;
            }
            let person = self.catalog_people.lock().unwrap().insert(id.clone(), login.0.clone());
            let another_person = person.is_some_and(|p| p != login.0);
            let env = self.prepare(Agent::Claude, &id);
            let read = crate::model_catalog::read(&self.o.claude_bin, &env, &self.o.state_dir.join(CATALOG_DIR)).await;
            let kept_models = kept
                .as_ref()
                .filter(|k| k.login == login)
                .and_then(|k| k.models.clone());
            let (at, models) = match read {
                Ok(models) => {
                    changed |= self.judge_cvp(&id, crate::model_catalog::has_mythos(&models)).await;
                    (now, Some(models))
                }
                Err(e) => {
                    log!(
                        "could not read the models Claude Code offers the account {id} {e}",
                        e = aside(&e)
                    );
                    if another_person {
                        changed |= self.judge_cvp(&id, false).await;
                    }
                    // What was read for the same login stays, and is asked again in an hour.
                    match kept_models {
                        Some(m) => (now - CATALOG_MAX_AGE_MS + CATALOG_RETRY_MS, Some(m)),
                        None => (now, None),
                    }
                }
            };
            changed |= models != kept.as_ref().and_then(|k| k.models.clone());
            self.catalogs.lock().unwrap().insert(id, Catalog { at, login, models });
        }
        changed
    }

    /// The same person logged in again to Claude Code's account `id` (again.rs), as `email` now: the models are asked
    /// again at once, and until they are read, the account stays as it was last judged, also under another address.
    fn login_renewed(&self, id: &str, email: Option<String>) {
        self.catalog_people.lock().unwrap().insert(id.to_string(), email);
        self.catalog_again.lock().unwrap().insert(id.to_string());
    }

    /// Whether `id` is an account of `agent` saved here.
    pub fn has(&self, agent: Agent, id: &str) -> bool {
        self.ids(agent).iter().any(|i| i == id)
    }

    fn ids(&self, agent: Agent) -> Vec<String> {
        let s = self.saved.lock().unwrap();
        std::iter::once(HOME.to_string())
            .chain(s.of(agent).accounts.iter().cloned())
            .collect()
    }

    /// The accounts of `claude`, `codex` and `antigravity` (those installed, and Antigravity's while they are managed), as
    /// told to the Gasho server; the API connections without their URLs.
    pub fn machine(&self, claude: bool, codex: bool, antigravity: bool) -> MachineAccounts {
        let of = |agent: Agent| {
            let default = self.default_id(agent);
            let states = self.states.lock().unwrap();
            let accounts = self
                .ids(agent)
                .into_iter()
                .map(|id| {
                    if let Some(conn) = self.api(&id).filter(|_| agent == Agent::Claude) {
                        return AgentAccount {
                            api: Some(AgentAccountApi {
                                model: conn.model,
                                name: conn.name,
                            }),
                            cvp: None,
                            default: false,
                            email: None,
                            id,
                            model_catalog: None,
                            plan: None,
                            status: AgentStatus::Available,
                        };
                    }
                    let st = states
                        .get(&(agent, id.clone()))
                        .cloned()
                        .unwrap_or(AccountState::UNKNOWN);
                    let model_catalog = (agent == Agent::Claude).then(|| self.catalog(&id)).flatten();
                    AgentAccount {
                        api: None,
                        cvp: (agent == Agent::Claude).then(|| self.cvp(&id)),
                        default: id == default,
                        email: st.email,
                        id,
                        model_catalog,
                        plan: st.plan,
                        status: st.status,
                    }
                })
                .collect();
            let login = self.logins.lock().unwrap().get(&agent).map(|l| l.shown.clone());
            AgentAccounts { accounts, login }
        };
        MachineAccounts {
            claude: claude.then(|| of(Agent::Claude)),
            codex: codex.then(|| of(Agent::Codex)),
            antigravity: antigravity.then(|| of(Agent::Antigravity)),
        }
    }

    /// What the CLI says of an account.
    async fn read_state(&self, agent: Agent, id: &str) -> AccountState {
        let env = self.env(agent, id);
        match agent {
            Agent::Claude => {
                let mut st =
                    match command(&self.o.claude_bin, &["auth", "status", "--json"], &env, COMMAND_TIMEOUT).await {
                        Ok(out) => claude_state_of(&out),
                        Err(e) => claude_state_of(&e.stdout),
                    };
                if let Some(said) = st.plan.take() {
                    let shown = plan_display_name(&self.claude_json(id)).await;
                    st.plan = Some(claude_plan(&said, shown.as_deref()));
                }
                st
            }
            Agent::Codex => match self.codex_acp_state(id, &env).await {
                Some(st) => st,
                None => self.codex_server_state(id, &env).await,
            },
            Agent::Antigravity => match command(&self.o.agy_bin, &["login", "--status"], &env, COMMAND_TIMEOUT).await {
                Ok(out) => agy_state_of(&out, Some(0)),
                Err(e) => agy_state_of(&e.stdout, e.code),
            },
        }
    }

    /// What Codex's app-server says of an account (account/read).
    async fn codex_server_state(&self, id: &str, env: &[(String, String)]) -> AccountState {
        match codex_read(&self.o.codex_bin, env, "account/read", json!({})).await {
            Ok(answer) => codex_state_of(&answer),
            Err(e) => {
                log!("could not read Codex's account {id} {}", aside(redacted(&e)));
                AccountState::UNKNOWN
            }
        }
    }

    /// A process of codex-acp for the environment `env` of an account, initialized: None while it is not to be used
    /// (the setting codex-acp is off, codex-acp is not found) or could not start (logged).
    async fn codex_acp(&self, env: &[(String, String)]) -> Option<codex_acp::Conn> {
        let start = self.o.codex_acp.as_ref()?;
        match codex_acp::Conn::open(start, &codex_env(env), crate::daemon::DAEMON_VERSION).await? {
            Ok(conn) => Some(conn),
            Err(e) => {
                log!(
                    "could not start codex-acp for an account; Codex's app-server is used {}",
                    aside(redacted(&e))
                );
                None
            }
        }
    }

    /// What codex-acp says of an account (auth/status): None when it is not used, or tells nothing in time (Codex's
    /// app-server is read then).
    async fn codex_acp_state(&self, id: &str, env: &[(String, String)]) -> Option<AccountState> {
        let conn = self.codex_acp(env).await?;
        let st = conn.state(COMMAND_TIMEOUT).await;
        conn.close();
        match st {
            Ok(Some(st)) => Some(st),
            Ok(None) => {
                log!("codex-acp did not tell the login of Codex's account {id} in time; its app-server is read");
                None
            }
            Err(e) => {
                log!(
                    "could not read Codex's account {id} with codex-acp {}",
                    aside(redacted(&e))
                );
                None
            }
        }
    }

    /// The plan of an account of `agent` as it was last read.
    pub fn plan(&self, agent: Agent, id: &str) -> Option<String> {
        self.states
            .lock()
            .unwrap()
            .get(&(agent, id.to_string()))
            .and_then(|s| s.plan.clone())
    }

    /// The plan's usage limits of the account `id` of Codex read with codex-acp (quota/status, and the plan its
    /// auth/status names): None while codex-acp is not used. Ok(None): it tells none (a login with an API key).
    pub async fn read_codex_quota(&self, id: &str) -> Option<Result<Option<gasho_protocol::CodexLimits>, String>> {
        let env = self.env(Agent::Codex, id);
        let conn = self.codex_acp(&env).await?;
        let plan = match conn.state(COMMAND_TIMEOUT).await {
            Ok(Some(st)) => st.plan,
            _ => self.plan(Agent::Codex, id),
        };
        let quota = conn.rpc.request("quota/status", json!({}), Some(COMMAND_TIMEOUT)).await;
        conn.close();
        Some(
            quota
                .map(|q| crate::codex_limits::limits_of_quota(&q, plan.as_deref(), now_ms()))
                .map_err(|e| e.to_string()),
        )
    }

    /// Whether the account `id` of `agent` is logged in now, as its CLI says (not as it was last read). An API
    /// connection has no login: saved, it is.
    pub async fn logged_in(&self, agent: Agent, id: &str) -> bool {
        if agent == Agent::Claude && self.is_api(id) {
            return true;
        }
        self.read_state(agent, id).await.status == AgentStatus::Available
    }

    /// Codex's answer to account/rateLimits/read for the account `id`, from an app-server of its own on stdio. It takes
    /// no params, as the sessions' app-server is asked (codex_sessions.rs).
    pub async fn read_codex_limits(&self, id: &str) -> Result<Value, String> {
        let env = self.env(Agent::Codex, id);
        codex_read(&self.o.codex_bin, &env, "account/rateLimits/read", Value::Null).await
    }

    /// What `agy usage --json` printed for the account `id` of Antigravity, or why it printed nothing (agy is not there,
    /// or the account is not logged in: it then ends with 1).
    pub async fn read_agy_usage(&self, id: &str) -> Result<String, String> {
        let env = self.env(Agent::Antigravity, id);
        command(&self.o.agy_bin, &["usage", "--json"], &env, COMMAND_TIMEOUT)
            .await
            .map_err(|e| crate::js::trim(if e.stderr.is_empty() { &e.message } else { &e.stderr }).to_string())
    }

    /// Reads every account of `agent` again; tells whether what is told of them changed.
    pub async fn refresh(&self, agent: Agent) -> bool {
        // An API connection has no login to read.
        let ids = self.ids(agent).into_iter().filter(|id| !self.is_api(id));
        let mut read = Vec::new();
        for id in ids {
            let st = self.read_state(agent, &id).await;
            read.push((id, st));
        }
        let mut states = self.states.lock().unwrap();
        let before = states.clone();
        // One logged in meanwhile was not read here: what its login read of it stays.
        let listed = self.ids(agent);
        states.retain(|(a, id), _| *a != agent || listed.contains(id));
        for (id, st) in read {
            states.insert((agent, id), st);
        }
        *states != before
    }

    /// Forgets what was read of `agent`'s accounts (it is not installed).
    pub fn forget_states(&self, agent: Agent) {
        self.states.lock().unwrap().retain(|(a, _), _| *a != agent);
    }

    async fn save(&self, change: impl FnOnce(&mut Saved)) -> Result<(), String> {
        let _one = self.saving.lock().await;
        let text = {
            let mut s = self.saved.lock().unwrap();
            change(&mut s);
            serde_json::to_string_pretty(&*s).map_err(|e| e.to_string())?
        };
        let file = self.o.state_dir.join("accounts.json");
        let tmp = self.o.state_dir.join("accounts.json.tmp");
        let written = async {
            let mut f = tokio::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .private()
                .open(&tmp)
                .await?;
            f.write_all(format!("{text}\n").as_bytes()).await?;
            f.flush().await?;
            // One left by an older gasho-daemon keeps its mode when opened.
            gasho_os::fs::make_private(&tmp)
        };
        written
            .await
            .map_err(|e| format!("cannot write {} {e}", tmp.display()))?;
        tokio::fs::rename(&tmp, &file)
            .await
            .map_err(|e| format!("cannot write {} {e}", file.display()))
    }

    fn changed(&self) {
        (self.o.changed)();
    }

    /// Makes `id` the default of `agent`. Gives whether it changed.
    pub async fn set_default(&self, agent: Agent, id: &str) -> Result<bool, String> {
        // A screen may still have a row that goes.
        let kept = (agent == Agent::Claude).then(|| self.kept(id));
        let id = kept.as_deref().unwrap_or(id);
        if !self.ids(agent).iter().any(|i| i == id) {
            return Err(NO_ACCOUNT.into());
        }
        // What runs with the default (the plan's usage, Claude Code's state) needs a login of claude.ai.
        if self.is_api(id) {
            return Err("API 接続は、既定のアカウントにできません。".into());
        }
        if self.default_id(agent) == id {
            return Ok(false);
        }
        self.save(|s| s.of_mut(agent).default = id.to_string())
            .await
            .map_err(|e| {
                log!("{e}");
                NO_SAVE.to_string()
            })?;
        log!("the default account of {} is now {id}", agent.label());
        self.changed();
        Ok(true)
    }

    /// Whether Claude Code's account `id` is in the Cyber Verification Program, as last judged (refresh_catalogs).
    pub fn cvp(&self, id: &str) -> bool {
        self.saved.lock().unwrap().claude.cvp.contains(id)
    }

    /// Takes Claude Code's account `id` to be in the Cyber Verification Program or not, kept in accounts.json, which is
    /// written only when that changes. Gives whether it changed. Nothing for one that is not saved (logged out
    /// meanwhile), and for an API connection: it is not a claude.ai account.
    async fn judge_cvp(&self, id: &str, enabled: bool) -> bool {
        if self.cvp(id) == enabled || !self.has(Agent::Claude, id) || self.is_api(id) {
            return false;
        }
        let saved = self
            .save(|s| {
                if enabled {
                    s.claude.cvp.insert(id.to_string());
                } else {
                    s.claude.cvp.remove(id);
                }
            })
            .await;
        // It holds until gasho-daemon starts again all the same.
        if let Err(e) = saved {
            log!("{e}");
        }
        log!(
            "the account {id} of Claude Code is now taken to be {} the Cyber Verification Program",
            if enabled { "in" } else { "out of" }
        );
        true
    }

    /// Logs an account out with the agent's CLI. One added from Gasho is then forgotten, with its folder. Gives whether
    /// the default changed (to "home").
    pub async fn logout(&self, agent: Agent, id: &str) -> Result<bool, String> {
        let _arranging = self.arranging.lock().await;
        if !self.ids(agent).iter().any(|i| i == id) {
            return Err(NO_ACCOUNT.into());
        }
        // Forced, a logout would forget one that sessions use: `account remove` refuses that.
        if self.is_api(id) {
            return Err(format!(
                "API 接続はログアウトできません。working server で gasho-daemon account remove {id} を使って消してください。"
            ));
        }
        let env = self.env(agent, id);
        let (bin, args): (&str, &[&str]) = match agent {
            Agent::Claude => (&self.o.claude_bin, &["auth", "logout"]),
            Agent::Codex => (&self.o.codex_bin, &["logout"]),
            Agent::Antigravity => (&self.o.agy_bin, &["logout"]),
        };
        // Over codex-acp, its logout.
        let over_acp = match agent {
            Agent::Codex => self.codex_acp(&env).await,
            _ => None,
        };
        let mut done = match over_acp {
            Some(conn) => {
                let r = conn.rpc.request("logout", json!({}), Some(COMMAND_TIMEOUT)).await;
                conn.close();
                r.map(|_| String::new()).map_err(|e| crate::util::RunError {
                    message: e.to_string(),
                    ..Default::default()
                })
            }
            None => command(bin, args, &env, COMMAND_TIMEOUT).await,
        };
        // agy logs "home" out of the OS's keyring first, and fails where there is none even when its login is the file:
        // then the file's is taken away.
        if agent == Agent::Antigravity && id == HOME && done.is_err() {
            let file_env = [(AGY_FILE_TOKEN.0.to_string(), AGY_FILE_TOKEN.1.to_string())];
            if let Ok(out) = command(bin, args, &file_env, COMMAND_TIMEOUT).await {
                done = Ok(out);
            }
        }
        if let Err(e) = done {
            // A folder of Gasho's is taken away all the same: its login goes with it.
            if id == HOME {
                log!(
                    "could not log {} out {}",
                    agent.label(),
                    e.logged_as(redacted(&e.message))
                );
                return Err(format!("{} からログアウトできませんでした。", agent.label()));
            }
            log!(
                "{} did not log {id} out; its folder is taken away {}",
                agent.label(),
                e.logged_as(redacted(&e.message))
            );
        }
        // The logins it had under the other names of its folder: on macOS, each is an item of the Keychain.
        let names = self.folder_names(agent, id);
        for name in &names[..names.len() - 1] {
            let env = [(
                agent.variable().to_string(),
                self.dir(agent, name).to_string_lossy().into_owned(),
            )];
            if let Err(e) = command(bin, args, &env, COMMAND_TIMEOUT).await {
                log!(
                    "{} did not log {id} out of an older login {}",
                    agent.label(),
                    e.logged_as(redacted(&e.message))
                );
            }
        }
        let was_default = self.default_id(agent) == id;
        if id == HOME {
            self.states.lock().unwrap().insert(
                (agent, id.into()),
                AccountState {
                    status: AgentStatus::LoginRequired,
                    email: None,
                    plan: None,
                },
            );
            if agent == Agent::Claude {
                // Logged in again, also as the same person, its models are read again and tell of the program.
                self.catalogs.lock().unwrap().remove(id);
                self.judge_cvp(id, false).await;
            }
        } else {
            self.save(|s| {
                let a = s.of_mut(agent);
                a.accounts.retain(|i| i != id);
                a.cvp.remove(id);
                a.identities.remove(id);
                a.names.remove(id);
                if a.default == id {
                    a.default = HOME.into();
                }
            })
            .await
            .map_err(|e| {
                log!("{e}");
                "アカウントの設定を保存できませんでした。".to_string()
            })?;
            self.states.lock().unwrap().remove(&(agent, id.to_string()));
            for name in &names[1..] {
                let _ = std::fs::remove_file(self.dir(agent, name));
            }
            let dir = self.dir(agent, id);
            if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
                log!("cannot remove {} {e}", dir.display());
            }
        }
        log!("logged {} out of {id}", agent.label());
        self.changed();
        Ok(was_default && id != HOME)
    }

    /// Saves an API connection with its key: a folder of its own, given to its sessions as CLAUDE_CONFIG_DIR, that links
    /// to every entry of "home" but the login. Gives its id.
    pub async fn add_api(&self, conn: ApiConn, key: &str) -> Result<String, String> {
        if self.ids(Agent::Claude).len() >= MAX_ACCOUNTS {
            return Err(format!("保存できるアカウントは {MAX_ACCOUNTS} 個までです。"));
        }
        let id = random_uuid();
        let dir = self.dir(Agent::Claude, &id);
        let key_file = self.key_file(&id);
        let made = (|| {
            gasho_os::fs::create_private_dir_all(&dir)?;
            // Claude Code asks a folder without it to go through its first start (the theme, the login): also where
            // "home" never did.
            crate::terminal::write_private(&dir.join(".claude.json"), "{\"hasCompletedOnboarding\":true}\n")?;
            self.answer_first_start(&dir);
            link_shared(&self.home_dir(Agent::Claude), &dir, &CLAUDE_OWN)?;
            api::write_key(&key_file, key)
        })();
        if let Err(e) = made {
            log!("cannot make the folder {} of an API connection {e}", dir.display());
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::remove_file(&key_file);
            return Err("API 接続のフォルダーを用意できませんでした。".into());
        }
        let saved = self
            .save(|s| {
                s.claude.accounts.push(id.clone());
                s.claude.api.insert(id.clone(), conn);
            })
            .await;
        if let Err(e) = saved {
            log!("{e}");
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::remove_file(&key_file);
            return Err(NO_SAVE.into());
        }
        log!("saved an API connection of Claude Code ({id})");
        self.changed();
        Ok(id)
    }

    /// Forgets an API connection, with its folder and its key.
    pub async fn remove_api(&self, id: &str) -> Result<(), String> {
        if !self.is_api(id) {
            return Err("その API 接続は保存されていません。".into());
        }
        self.save(|s| {
            s.claude.accounts.retain(|i| i != id);
            s.claude.api.remove(id);
        })
        .await
        .map_err(|e| {
            log!("{e}");
            NO_SAVE.to_string()
        })?;
        let dir = self.dir(Agent::Claude, id);
        if let Err(e) = tokio::fs::remove_dir_all(&dir).await {
            log!("cannot remove {} {e}", dir.display());
        }
        let key_file = self.key_file(id);
        if let Err(e) = tokio::fs::remove_file(&key_file).await {
            log!("cannot remove {} {e}", key_file.display());
        }
        log!("removed the API connection {id}");
        self.changed();
        Ok(())
    }

    /// Starts logging a new account in: gives the login once the CLI has given the URL to open.
    pub async fn login_start(self: &Arc<Self>, agent: Agent) -> Result<AccountLogin, String> {
        if self.ids(agent).len() >= MAX_ACCOUNTS {
            return Err(format!("保存できるアカウントは {MAX_ACCOUNTS} 個までです。"));
        }
        // One login per agent: the one under way is given up.
        if let Some(old) = self.logins.lock().unwrap().remove(&agent) {
            self.end_login(old);
        }
        let id = random_uuid();
        let dir = self.dir(agent, &id);
        gasho_os::fs::create_private_dir_all(&dir).map_err(|e| {
            log!("cannot make {} {e}", dir.display());
            "アカウントのフォルダーを作れませんでした。".to_string()
        })?;
        let env = self.env(agent, &id);
        let login_id = random_uuid();
        let started = match agent {
            Agent::Claude => self.start_claude_login(&login_id, &env).await,
            Agent::Codex => self.start_codex_login(&login_id, &env).await,
            Agent::Antigravity => self.start_agy_login(&login_id, &env).await,
        };
        let (shown, claude, codex) = match started {
            Ok(Started::Pty(shown, child)) => (shown, Some(child), None),
            Ok(Started::Codex(shown, rpc, codex_login)) => (shown, None, Some(CodexWait::AppServer(rpc, codex_login))),
            Ok(Started::CodexAcp(shown, login)) => (shown, None, Some(CodexWait::Acp(login))),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        let (cancel, cancelled) = oneshot::channel();
        log!("logging a new account of {} in", agent.label());
        self.logins.lock().unwrap().insert(
            agent,
            Login {
                agent,
                shown: shown.clone(),
                id,
                dir: Some(dir),
                claude,
                cancel: Some(cancel),
                ended: false,
            },
        );
        // Codex's login ends by itself: waited for once it is listed, for its end to find it.
        let me = self.clone();
        let ours = login_id.clone();
        match codex {
            Some(CodexWait::AppServer(rpc, codex_login)) => {
                tokio::spawn(async move { me.wait_codex_login(rpc, codex_login, ours, cancelled).await });
            }
            Some(CodexWait::Acp(login)) => {
                tokio::spawn(async move { me.wait_codex_acp_login(*login, ours, cancelled).await });
            }
            None => {}
        }
        self.changed();
        // Given up when the person does not finish it.
        let me = self.clone();
        let login = login_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(LOGIN_TIMEOUT).await;
            if me.take_login(&login).is_some_and(|l| {
                me.end_login(l);
                true
            }) {
                log!("a login of {} was given up: it took too long", agent.label());
                me.changed();
            }
        });
        Ok(shown)
    }

    /// Takes the login `login_id` off the list.
    fn take_login(&self, login_id: &str) -> Option<Login> {
        let mut logins = self.logins.lock().unwrap();
        let agent = logins
            .iter()
            .find(|(_, l)| l.shown.login_id == login_id)
            .map(|(a, _)| *a)?;
        logins.remove(&agent)
    }

    /// Stops a login's CLI, and takes its folder away.
    fn end_login(&self, mut l: Login) {
        if let Some(c) = l.claude.take() {
            c.kill();
        }
        if let Some(c) = l.cancel.take() {
            let _ = c.send(());
        }
        if let Some(dir) = l.dir {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    pub fn login_cancel(&self, login_id: &str) -> Result<(), String> {
        let l = self.take_login(login_id).ok_or_else(|| NO_LOGIN.to_string())?;
        log!("a login of {} was given up", l.agent.label());
        self.end_login(l);
        self.changed();
        Ok(())
    }

    /// Saves the account a login logged in, with a link for each entry of "home"; or, when that account is listed
    /// already, renews its login (again.rs).
    async fn keep_login(&self, agent: Agent, login_id: &str) -> Result<(), String> {
        let _arranging = self.arranging.lock().await;
        let (id, dir) = {
            let mut logins = self.logins.lock().unwrap();
            let l = logins
                .get_mut(&agent)
                .filter(|l| l.shown.login_id == login_id)
                .ok_or_else(|| NO_LOGIN.to_string())?;
            l.ended = true;
            (l.id.clone(), l.dir.clone().ok_or_else(|| NO_LOGIN.to_string())?)
        };
        let st = self.read_state(agent, &id).await;
        if st.status != AgentStatus::Available {
            return Err(format!("{} にログインできませんでした。", agent.label()));
        }
        // Before the folder is linked to "home"'s entries: what is asked of the CLI is of the login alone.
        let identity = self.identity(agent, &id).await;
        let same = match &identity {
            Some(identity) => self.same_account(agent, identity).await,
            None => None,
        };
        if let (Some(same), Some(identity)) = (same, &identity)
            && (same == HOME || self.can_renew(agent, &dir))
        {
            // From here, the folder is no longer the login's: given up now, it would take the row's away.
            self.logins
                .lock()
                .unwrap()
                .get_mut(&agent)
                .filter(|l| l.shown.login_id == login_id)
                .and_then(|l| l.dir.take())
                .ok_or_else(|| NO_LOGIN.to_string())?;
            if same == HOME {
                if let Err(e) = std::fs::remove_dir_all(&dir) {
                    log!("cannot remove {} {e}", dir.display());
                }
            } else {
                if let Err(e) = self.renew(agent, &same, &dir, identity).await {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(e);
                }
                let email = st.email.clone();
                self.states.lock().unwrap().insert((agent, same.clone()), st);
                if agent == Agent::Claude {
                    self.login_renewed(&same, email);
                }
            }
            self.take_login(login_id);
            log!("logged {} in again to the account {same}: none is added", agent.label());
            self.changed();
            return Ok(());
        }
        agent
            .levels()
            .iter()
            .try_for_each(|(level, own)| keep_only(&dir.join(level), own))
            .and_then(|()| self.link_home(agent, &dir))
            .map_err(|e| {
                log!("cannot make the folder {} of the account {e}", dir.display());
                "アカウントのフォルダーを用意できませんでした。".to_string()
            })?;
        // Its CLI has ended: what the login wrote in .claude.json is there, and stays.
        if agent == Agent::Claude {
            self.answer_first_start(&dir);
        }
        let full = self.ids(agent).len() >= MAX_ACCOUNTS;
        if full {
            return Err(format!("保存できるアカウントは {MAX_ACCOUNTS} 個までです。"));
        }
        self.save(|s| {
            let a = s.of_mut(agent);
            a.accounts.push(id.clone());
            if let Some(identity) = identity {
                a.identities.insert(id.clone(), identity);
            }
        })
        .await
        .map_err(|e| {
            log!("{e}");
            "アカウントの設定を保存できませんでした。".to_string()
        })?;
        self.states.lock().unwrap().insert((agent, id.clone()), st);
        self.logins.lock().unwrap().remove(&agent);
        log!("saved a new account of {} ({id})", agent.label());
        self.changed();
        Ok(())
    }

    /// Marks a login failed: it stays listed with why, until it is given up or another starts.
    fn login_failed(&self, agent: Agent, login_id: &str, error: &str, ended: bool) {
        let mut logins = self.logins.lock().unwrap();
        if let Some(l) = logins.get_mut(&agent).filter(|l| l.shown.login_id == login_id) {
            l.shown.error = Some(error.to_string());
            if ended {
                l.ended = true;
                if let Some(c) = l.claude.take() {
                    c.kill();
                }
            }
        }
        drop(logins);
        self.changed();
    }

    async fn start_claude_login(&self, login_id: &str, env: &[(String, String)]) -> Result<Started, String> {
        let mut all: Vec<(String, String)> = own_clean_env().into_iter().collect();
        all.extend(env.iter().cloned());
        // The person opens the URL in their own browser, wherever that is.
        all.push(("BROWSER".into(), "true".into()));
        let child = PtyChild::spawn(
            &self.o.claude_bin,
            &["auth".into(), "login".into(), "--claudeai".into()],
            &all,
        )
        .map_err(|e| {
            log!("cannot start {} auth login {e}", self.o.claude_bin);
            "Claude Code のログインを始められませんでした。".to_string()
        })?;
        let child = Arc::new(child);
        let url = wait_for_url(&child, Agent::Claude).await;
        let Some(url) = url else {
            child.kill();
            log!("claude auth login gave no URL: {}", aside(said(&child.output(), None)));
            return Err("Claude Code がログインの URL を出しませんでした。".into());
        };
        Ok(Started::Pty(
            AccountLogin {
                error: None,
                login_id: login_id.into(),
                needs_code: true,
                started_at: Int(now_ms()),
                url,
                user_code: None,
            },
            child,
        ))
    }

    /// `agy login --no-browser`, in the account's HOME: it shows the URL, then waits for the code its page shows.
    async fn start_agy_login(&self, login_id: &str, env: &[(String, String)]) -> Result<Started, String> {
        let mut all: Vec<(String, String)> = own_clean_env().into_iter().collect();
        all.extend(env.iter().cloned());
        all.push(("BROWSER".into(), "true".into()));
        all.push(("NO_COLOR".into(), "1".into()));
        let child = PtyChild::spawn(&self.o.agy_bin, &["login".into(), "--no-browser".into()], &all).map_err(|e| {
            log!("cannot start {} login {e}", self.o.agy_bin);
            "Antigravity のログインを始められませんでした。".to_string()
        })?;
        let child = Arc::new(child);
        let Some(url) = wait_for_url(&child, Agent::Antigravity).await else {
            child.kill();
            log!("agy login gave no URL: {}", aside(said(&child.output(), None)));
            return Err("Antigravity がログインの URL を出しませんでした。".into());
        };
        Ok(Started::Pty(
            AccountLogin {
                error: None,
                login_id: login_id.into(),
                needs_code: true,
                started_at: Int(now_ms()),
                url,
                user_code: None,
            },
            child,
        ))
    }

    /// Types the code Claude Code's (Antigravity's) page showed into its CLI, and waits until the login ends, or the CLI
    /// asks again.
    pub async fn login_code(&self, login_id: &str, code: &str) -> Result<Agent, String> {
        let code = code.trim();
        if code.is_empty() || code.len() > 1000 || code.chars().any(char::is_control) {
            return Err("コードが正しくありません。".into());
        }
        let child = {
            let logins = self.logins.lock().unwrap();
            let l = logins
                .values()
                .find(|l| l.shown.login_id == login_id && !l.ended)
                .ok_or_else(|| NO_LOGIN.to_string())?;
            if l.agent == Agent::Codex {
                return Err("Codex のログインには、コードを送りません。".into());
            }
            (l.agent, l.claude.clone().ok_or_else(|| NO_LOGIN.to_string())?)
        };
        let (agent, child) = child;
        let asks = agent.asks();
        let asked = child.output().matches(asks).count();
        child
            .write(format!("{code}\r").as_bytes())
            .map_err(|_| NO_LOGIN.to_string())?;
        let outcome = tokio::time::timeout(CODE_WAIT, async {
            loop {
                if let Some(code) = child.exited() {
                    return Some(code);
                }
                if child.output().matches(asks).count() > asked {
                    return None;
                }
                child.wait_output().await;
            }
        })
        .await;
        match outcome {
            Ok(Some(0)) => match self.keep_login(agent, login_id).await {
                Ok(()) => Ok(agent),
                Err(e) => {
                    self.login_failed(agent, login_id, &e, true);
                    Err(e)
                }
            },
            Ok(Some(ended)) => {
                log!(
                    "the login of {} ended without logging in: {}{}",
                    agent.label(),
                    aside(said(&child.output(), Some(code))),
                    filed(format!(" (exit code {ended})"))
                );
                // agy does not ask again after a code it did not take: the login is over.
                let e = "ログインできませんでした。もう一度ログインを始めてください。";
                self.login_failed(agent, login_id, e, true);
                Err(e.into())
            }
            Ok(None) => {
                let e = "コードが通りませんでした。ページのコードをもう一度送ってください。";
                self.login_failed(agent, login_id, e, false);
                Err(e.into())
            }
            Err(_) => {
                let e = "時間内にログインが終わりませんでした。";
                self.login_failed(agent, login_id, e, false);
                Err(e.into())
            }
        }
    }

    async fn start_codex_login(&self, login_id: &str, env: &[(String, String)]) -> Result<Started, String> {
        if let Some(conn) = self.codex_acp(env).await {
            let (url, user_code, login) = codex_acp::start_login(conn, URL_WAIT, COMMAND_TIMEOUT).await?;
            return Ok(Started::CodexAcp(
                AccountLogin {
                    error: None,
                    login_id: login_id.into(),
                    needs_code: false,
                    started_at: Int(now_ms()),
                    url,
                    user_code: Some(user_code),
                },
                Box::new(login),
            ));
        }
        let rpc = StdioRpc::spawn(&self.o.codex_bin, &codex_env(env)).await.map_err(|e| {
            log!("cannot start Codex's app-server to log in {e}", e = aside(&e));
            "Codex のログインを始められませんでした。".to_string()
        })?;
        let answer = rpc
            .request("account/login/start", json!({ "type": "chatgptDeviceCode" }), URL_WAIT)
            .await
            .map_err(|e| {
                log!("Codex did not start the login {e}", e = aside(&e));
                "Codex がログインを始めませんでした。".to_string()
            })?;
        let s = |k: &str| answer.get(k).and_then(Value::as_str).map(str::to_string);
        let (Some(codex_login), Some(url), Some(user_code)) = (s("loginId"), s("verificationUrl"), s("userCode"))
        else {
            log!(
                "Codex's account/login/start gave no device code: {}",
                aside(redacted(&answer.to_string()))
            );
            return Err("Codex がログインの URL を出しませんでした。".into());
        };
        Ok(Started::Codex(
            AccountLogin {
                error: None,
                login_id: login_id.into(),
                needs_code: false,
                started_at: Int(now_ms()),
                url,
                user_code: Some(user_code),
            },
            Box::new(rpc),
            codex_login,
        ))
    }

    /// Waits for Codex to say that the device code was used (account/login/completed), then saves the account.
    async fn wait_codex_login(
        self: Arc<Self>,
        rpc: Box<StdioRpc>,
        codex_login: String,
        login_id: String,
        cancelled: oneshot::Receiver<()>,
    ) {
        let done = async {
            loop {
                let Some((method, params)) = rpc.notification().await else {
                    return Err("Codex のログインが途中で終わりました。".to_string());
                };
                if method != "account/login/completed" {
                    continue;
                }
                let theirs = params.get("loginId").and_then(Value::as_str);
                if theirs.is_some_and(|l| l != codex_login) {
                    continue;
                }
                if params.get("success").and_then(Value::as_bool) == Some(true) {
                    return Ok(());
                }
                let why = params.get("error").and_then(Value::as_str).unwrap_or("");
                log!("Codex's login failed {}", aside(redacted(why)));
                return Err("Codex にログインできませんでした。".to_string());
            }
        };
        let r = tokio::select! {
            r = done => r,
            _ = cancelled => {
                let _ = rpc
                    .request("account/login/cancel", json!({ "loginId": codex_login }), COMMAND_TIMEOUT)
                    .await;
                rpc.close().await;
                return;
            }
        };
        rpc.close().await;
        let r = match r {
            Ok(()) => self.keep_login(Agent::Codex, &login_id).await,
            Err(e) => Err(e),
        };
        if let Err(e) = r {
            self.login_failed(Agent::Codex, &login_id, &e, true);
        }
    }
}

impl Accounts {
    /// Waits for codex-acp's authenticate to be answered (the person used the code), then saves the account; given up,
    /// codex-acp is told ($/cancel_request), which ends Codex's login.
    async fn wait_codex_acp_login(
        self: Arc<Self>,
        login: codex_acp::Login,
        login_id: String,
        cancelled: oneshot::Receiver<()>,
    ) {
        let codex_acp::Login {
            conn,
            mut answered,
            cancel,
        } = login;
        let r = tokio::select! {
            r = &mut answered => r,
            Ok(()) = cancelled => {
                let _ = cancel.send(());
                // codex-acp answers the request given up (-32800) once it has cancelled Codex's login.
                let _ = answered.await;
                conn.close();
                return;
            }
        };
        conn.close();
        let r = match r {
            Ok(Ok(_)) => self.keep_login(Agent::Codex, &login_id).await,
            Ok(Err(e)) => {
                log!("Codex's login failed {}", e.logged_as(redacted(&e.to_string())));
                Err("Codex にログインできませんでした。".to_string())
            }
            Err(_) => Err("Codex のログインが途中で終わりました。".to_string()),
        };
        if let Err(e) = r {
            self.login_failed(Agent::Codex, &login_id, &e, true);
        }
    }
}

/// Waits for a login's CLI to show the URL to open and to ask for the code its page shows (`agent`'s words); the URL
/// it showed before it ended, if it ended.
async fn wait_for_url(child: &PtyChild, agent: Agent) -> Option<String> {
    tokio::time::timeout(URL_WAIT, async {
        loop {
            let seen = child.output();
            if let Some(url) = url_in(&seen)
                && seen.contains(agent.asks())
            {
                return Some(url);
            }
            if child.exited().is_some() {
                return url_in(&child.output());
            }
            child.wait_output().await;
        }
    })
    .await
    .ok()
    .flatten()
}

/// What a login's CLI said last, as it may be logged: its terminal echoes the code typed (`code`), which goes with the
/// URL's query and whatever looks like a code.
fn said(output: &str, code: Option<&str>) -> String {
    let text = without_escapes(output);
    let text = match code {
        Some(code) => text.replace(code, "…"),
        None => text,
    };
    redacted(&last_line(&text))
}

/// The last line with something on it.
fn last_line(text: &str) -> String {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .chars()
        .take(200)
        .collect()
}

/// gasho-daemon's own environment, cleaned, with `env`, as the agents' commands for accounts run with: the same as
/// the sessions', not gasho-daemon's own (which may hold another CLAUDE_CONFIG_DIR).
fn codex_env(env: &[(String, String)]) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = own_clean_env().into_iter().collect();
    all.extend(env.iter().cloned());
    all
}

/// Runs a command of an agent's CLI with `codex_env(env)` alone, in a group of its own.
pub async fn command(
    bin: &str,
    args: &[&str],
    env: &[(String, String)],
    timeout: Duration,
) -> Result<String, crate::util::RunError> {
    command_with(bin, args, env, timeout, None, None).await
}

/// `command`, in the folder `cwd` (else gasho-daemon's), with `stdin` written to its stdin.
pub async fn command_with(
    bin: &str,
    args: &[&str],
    env: &[(String, String)],
    timeout: Duration,
    cwd: Option<&Path>,
    stdin: Option<&[u8]>,
) -> Result<String, crate::util::RunError> {
    let mut all = codex_env(env);
    all.push(("NO_COLOR".into(), "1".into()));
    let env: Vec<(&str, &str)> = all.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let o = Run {
        cwd,
        timeout,
        max_buffer: 8 * 1024 * 1024,
        env: &env,
        own_group: true,
        clear_env: true,
        stdin,
    };
    run(bin, args, &o).await
}

/// A read of Codex's (account/read, account/rateLimits/read), from an app-server of its own on stdio for the account's
/// CODEX_HOME.
async fn codex_read(bin: &str, env: &[(String, String)], method: &str, params: Value) -> Result<Value, String> {
    let rpc = StdioRpc::spawn(bin, &codex_env(env)).await?;
    let r = rpc.request(method, params, COMMAND_TIMEOUT).await;
    rpc.close().await;
    r
}
