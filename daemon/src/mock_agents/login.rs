// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The logins of the mock agents (4rtofl/Gasho.Daemon#232): what the mocks of claude, codex and agy say of an account,
// and how they log one in and out, as the real CLIs do, so that gasho-daemon's own code for accounts (accounts.rs)
// runs as with them.
//
// An account is a folder: the one gasho-daemon gives the CLI (CLAUDE_CONFIG_DIR, CODEX_HOME, agy's HOME) when it is
// one of the mocks' own (under GASHO_MOCK_HOME, where gasho-daemon keeps the mocks' accounts), else the mocks' "home".
// A folder elsewhere is never read nor written: it may be a real CLI's (~/.claude, ~/.codex, ~/.gemini).
//
// An account added from Gasho is logged in by a file the mock writes in its folder, where the real CLI keeps its
// login (Claude Code's .credentials.json, Codex's auth.json, agy's antigravity-oauth-token), with a made-up email
// address (example.com) and plan; gasho-daemon keeps only that file of what the CLI wrote while logging in. "home" is
// always logged in as mock@example.com, until it is logged out: that is kept beside, in logged-out/, and forgotten at
// each start of gasho-daemon (mock_agents::prepare).
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::util::{iso_time, now_ms};

/// The email address of "home".
pub const HOME_EMAIL: &str = "mock@example.com";
/// The shortest code a page of the mocks' logins takes: a shorter one is wrong, as a code cut short is.
pub const MIN_CODE: usize = 6;
/// The page the mocks' logins give to open. It is no real page of a login: the mock takes any code of MIN_CODE or
/// more characters.
pub const LOGIN_PAGE: &str = "https://example.com/gasho-mock-login";
/// Where the mocks' agy keeps its login under its HOME, as agy does.
pub const AGY_TOKEN: &str = ".gemini/antigravity-cli/antigravity-oauth-token";
/// The folder of the mocks' folder that stands for agy's home folder ("home" of Antigravity).
pub const AGY_HOME: &str = "agy-home";
/// Where the logouts of "home" are kept, in the mocks' folder.
pub const LOGGED_OUT: &str = "logged-out";
/// The numbers given to the accounts logged in, in the mocks' folder.
const COUNTER: &str = "logins.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cli {
    Claude,
    Codex,
    Agy,
}

impl Cli {
    fn name(self) -> &'static str {
        match self {
            Cli::Claude => "claude",
            Cli::Codex => "codex",
            Cli::Agy => "agy",
        }
    }

    /// The variable gasho-daemon gives an account's folder in.
    fn variable(self) -> &'static str {
        match self {
            Cli::Claude => "CLAUDE_CONFIG_DIR",
            Cli::Codex => "CODEX_HOME",
            Cli::Agy => "HOME",
        }
    }

    /// The folder of "home", in the mocks' folder `mocks`.
    fn home_of(self, mocks: &Path) -> PathBuf {
        match self {
            Cli::Claude => mocks.join("claude"),
            Cli::Codex => mocks.join("codex"),
            Cli::Agy => mocks.join(AGY_HOME),
        }
    }

    /// The file of a login, in an account's folder.
    fn login_file(self) -> &'static str {
        match self {
            Cli::Claude => ".credentials.json",
            Cli::Codex => "auth.json",
            Cli::Agy => AGY_TOKEN,
        }
    }

    /// The plans the accounts logged in get, in turn. agy tells none.
    fn plans(self) -> &'static [&'static str] {
        match self {
            Cli::Claude => &["pro", "team", "max"],
            Cli::Codex => &["pro", "team", "plus"],
            Cli::Agy => &[],
        }
    }

    pub fn home_plan(self) -> Option<&'static str> {
        match self {
            Cli::Claude => Some("max"),
            Cli::Codex => Some("plus"),
            Cli::Agy => None,
        }
    }
}

/// Who an account is logged in as: what the mock's login file holds.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct Identity {
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// Its number among the accounts logged in (0 for "home"), which its usage is made from.
    #[serde(default)]
    pub n: u64,
}

impl Identity {
    /// The share (%) of the 5 hours' and the week's limits used, made up from its number.
    pub fn used(&self) -> (u64, u64) {
        ((12 + 29 * self.n) % 95, (40 + 17 * self.n) % 95)
    }
}

/// The account a mock runs for.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    cli: Cli,
    mocks: PathBuf,
    /// Its folder: None for "home".
    dir: Option<PathBuf>,
}

impl Account {
    /// The account of `cli` that `given` (the value of its variable) names, among the mocks' accounts in `mocks`.
    pub fn of(cli: Cli, mocks: &Path, given: Option<&Path>) -> Account {
        let real = |p: &Path| gasho_os::fs::real_path(p).unwrap_or_else(|_| p.to_path_buf());
        let (root, home) = (real(mocks), real(&cli.home_of(mocks)));
        let dir = given
            .filter(|g| !g.as_os_str().is_empty())
            .map(real)
            .filter(|d| d.starts_with(&root) && *d != root && *d != home);
        Account {
            cli,
            mocks: mocks.to_path_buf(),
            dir,
        }
    }

    /// The account the mock `cli` runs for now, from its environment; None without the mocks' folder.
    pub fn current(cli: Cli) -> Option<Account> {
        let mocks = super::mock_home()?;
        let given = std::env::var_os(cli.variable()).map(PathBuf::from);
        Some(Account::of(cli, &mocks, given.as_deref()))
    }

    /// Its folder: that of "home" in the mocks' folder, or its own.
    pub fn folder(&self) -> PathBuf {
        self.dir.clone().unwrap_or_else(|| self.cli.home_of(&self.mocks))
    }

    #[cfg(test)]
    pub fn is_home(&self) -> bool {
        self.dir.is_none()
    }

    fn marker(&self) -> PathBuf {
        self.mocks.join(LOGGED_OUT).join(self.cli.name())
    }

    /// Who it is logged in as, if it is.
    pub fn identity(&self) -> Option<Identity> {
        match &self.dir {
            None => (!self.marker().exists()).then(|| home_identity(self.cli)),
            Some(dir) => {
                let text = std::fs::read_to_string(dir.join(self.cli.login_file())).ok()?;
                serde_json::from_str(&text).ok()
            }
        }
    }

    /// Logs it in as the next account of the mock: writes its login file, as the real CLI does. "home" is logged in
    /// again.
    pub fn log_in(&self) -> Result<Identity, String> {
        let Some(dir) = &self.dir else {
            let _ = std::fs::remove_file(self.marker());
            return self.identity().ok_or_else(|| "cannot log home in".to_string());
        };
        let n = self.next_number();
        let plans = self.cli.plans();
        let id = Identity {
            email: format!("{}-{n}@example.com", self.cli.name()),
            plan: (!plans.is_empty()).then(|| plans[(n as usize - 1) % plans.len()].to_string()),
            n,
        };
        let file = dir.join(self.cli.login_file());
        let text = serde_json::to_string(&serde_json::json!({
            "mock": true, "email": id.email, "plan": id.plan, "n": id.n, "loggedInAt": iso_time(now_ms()),
        }))
        .map_err(|e| e.to_string())?;
        super::write_file(&file, &text)?;
        Ok(id)
    }

    /// Logs it out: takes its login file away ("home"'s logout is kept until gasho-daemon starts again).
    pub fn log_out(&self) -> Result<(), String> {
        match &self.dir {
            None => super::write_file(&self.marker(), ""),
            Some(dir) => match std::fs::remove_file(dir.join(self.cli.login_file())) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            },
        }
    }

    /// The number of the next account logged in of the mock (from 1), kept in the mocks' folder.
    fn next_number(&self) -> u64 {
        let file = self.mocks.join(COUNTER);
        let mut counts: serde_json::Map<String, serde_json::Value> = std::fs::read_to_string(&file)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let n = counts
            .get(self.cli.name())
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            + 1;
        counts.insert(self.cli.name().into(), n.into());
        let _ = super::write_file(&file, &serde_json::Value::Object(counts).to_string());
        n
    }
}

/// Who "home" of `cli` is, logged in.
pub fn home_identity(cli: Cli) -> Identity {
    Identity {
        email: HOME_EMAIL.into(),
        plan: cli.home_plan().map(str::to_string),
        n: 0,
    }
}

/// Whether a code pasted from the page is one the mock takes.
pub fn code_taken(code: &str) -> bool {
    code.trim().chars().count() >= MIN_CODE
}

/// The page a login of `cli` gives to open.
pub fn login_page(cli: Cli) -> String {
    format!("{LOGIN_PAGE}?agent={}", cli.name())
}

/// Makes "home" of each mock logged in again, and the folder of agy's "home": at each start of gasho-daemon.
pub fn reset(mocks: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(mocks.join(LOGGED_OUT)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
        _ => {}
    }
    let agy = mocks.join(AGY_HOME).join(".gemini/antigravity-cli");
    std::fs::create_dir_all(&agy).map_err(|e| format!("{}: {e}", agy.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_outside_the_mocks_folder_is_home_and_one_inside_is_an_account() {
        let t = tempfile::tempdir().unwrap();
        let mocks = t.path().join("mock-agents");
        let account = mocks.join("accounts/claude/0f8fad5b-d9cb-469f-a165-70867728950e");
        std::fs::create_dir_all(&account).unwrap();
        std::fs::create_dir_all(mocks.join("claude")).unwrap();
        let real = t.path().join(".claude");
        std::fs::create_dir_all(&real).unwrap();
        assert!(Account::of(Cli::Claude, &mocks, None).is_home());
        assert!(Account::of(Cli::Claude, &mocks, Some(&real)).is_home());
        assert!(Account::of(Cli::Claude, &mocks, Some(&mocks.join("claude"))).is_home());
        assert!(Account::of(Cli::Claude, &mocks, Some(&mocks)).is_home());
        // Through "..", it is still outside.
        assert!(Account::of(Cli::Claude, &mocks, Some(&mocks.join("../.claude"))).is_home());
        assert!(!Account::of(Cli::Claude, &mocks, Some(&account)).is_home());
    }

    #[test]
    fn home_is_logged_in_until_it_logs_out_and_again_once_reset() {
        let t = tempfile::tempdir().unwrap();
        let mocks = t.path();
        let home = Account::of(Cli::Codex, mocks, None);
        let me = home.identity().unwrap();
        assert_eq!(
            (me.email.as_str(), me.plan.as_deref(), me.n),
            (HOME_EMAIL, Some("plus"), 0)
        );
        home.log_out().unwrap();
        assert_eq!(home.identity(), None);
        // Another mock's home is not logged out.
        assert!(Account::of(Cli::Claude, mocks, None).identity().is_some());
        reset(mocks).unwrap();
        assert!(home.identity().is_some());
        assert!(mocks.join(AGY_HOME).join(".gemini/antigravity-cli").is_dir());
    }

    #[test]
    fn each_account_logged_in_gets_an_address_and_a_plan_of_its_own_in_its_login_file() {
        let t = tempfile::tempdir().unwrap();
        let mocks = t.path();
        let dir = |id: &str| {
            let d = mocks.join("accounts/claude").join(id);
            std::fs::create_dir_all(&d).unwrap();
            d
        };
        let (a, b) = (dir("a"), dir("b"));
        let first = Account::of(Cli::Claude, mocks, Some(&a));
        assert_eq!(first.identity(), None);
        let one = first.log_in().unwrap();
        let two = Account::of(Cli::Claude, mocks, Some(&b)).log_in().unwrap();
        assert_eq!(
            (one.email.as_str(), one.plan.as_deref()),
            ("claude-1@example.com", Some("pro"))
        );
        assert_eq!(
            (two.email.as_str(), two.plan.as_deref()),
            ("claude-2@example.com", Some("team"))
        );
        assert_ne!(one.used(), two.used());
        assert_eq!(first.identity(), Some(one));
        assert!(a.join(".credentials.json").is_file());
        first.log_out().unwrap();
        assert_eq!(first.identity(), None);
        // agy's login is under its HOME, and tells no plan.
        let g = mocks.join("accounts/antigravity/g");
        std::fs::create_dir_all(&g).unwrap();
        let agy = Account::of(Cli::Agy, mocks, Some(&g)).log_in().unwrap();
        assert_eq!(
            (agy.email.as_str(), agy.plan),
            ("agy-1@example.com".to_string().as_str(), None)
        );
        assert!(g.join(AGY_TOKEN).is_file());
    }

    #[test]
    fn a_code_shorter_than_the_pages_is_wrong() {
        assert!(!code_taken(""));
        assert!(!code_taken(" abc  "));
        assert!(code_taken("abcdef"));
        assert!(code_taken("認可コードです"));
    }
}
