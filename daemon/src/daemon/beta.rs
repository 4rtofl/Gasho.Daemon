// The Beta features (4rtofl/Gasho.Epic#262; Gasho.Hub's docs/beta-features.md). The Gasho server keeps their list and
// the On/Off the person chose, and decides which are enabled; gasho-daemon says the ids it knows (capabilities'
// betaFeatures) and is told the ids enabled for it (beta). Code of a Beta feature asks `Daemon::beta_enabled` whether
// its id is enabled, or waits for a change with `subscribe`.
//
// None is enabled until the Gasho server tells: an older Gasho server, which does not, leaves every one disabled.
// What it told belongs to its connection: at each welcome it is forgotten, and told again once gasho-daemon says its
// capabilities.
use std::collections::BTreeSet;
use std::sync::Arc;

use tokio::sync::watch;

use super::Daemon;
use crate::log;
use crate::session_args::{GashoMcp, Tools};

/// The ids of the Beta features this gasho-daemon knows. A feature that needs gasho-daemon (requires.daemon in the
/// list) is enabled only while every gasho-daemon connected says its id. The id of a feature that this version does
/// not run is not said: the Gasho server would take it as there. A Beta feature of gasho-daemon adds its id here, with
/// the code that runs it.
pub(crate) const KNOWN: [&str; 13] = [
    SESSION_PAGING,
    GITHUB_AUTOMATIONS,
    CLONE_PALETTE,
    KANBAN_PLUGIN_CHAT,
    ACCOUNT_USAGE,
    SESSION_ACCOUNTS,
    CODEX_ACCOUNT_SERVERS,
    ACTIVITY_WHILE_WORKING,
    JUST_CHAT_PICKERS,
    REPLY_VISUALS,
    WORK_STEPS,
    API_ACCOUNTS,
    REVIEW_REQUEST_AUTOMATIONS,
];

/// The session screen that shows a conversation a turn at a time (Gasho.Hub's docs/session-paging.md): the sessions
/// say the inputs waiting, a page of a transcript its turns, and a turn that ends gets a title.
pub(crate) const SESSION_PAGING: &str = "session-paging";

/// The automations that start sessions on GitHub's events (automations.rs; Gasho.Hub's docs/automations.md): they
/// read GitHub and start sessions, and their list and runs are told, only while it is enabled.
pub(crate) const GITHUB_AUTOMATIONS: &str = "github-automations";

/// The clone dialog that picks the repository, its place and its name in one box (4rtofl/Gasho.Epic#335): gasho-daemon
/// lists the GitHub repositories its gh can clone (repo.cloneable).
pub(crate) const CLONE_PALETTE: &str = "clone-palette";

/// The kanban's panel that makes its board plugins with Claude Code (4rtofl/Gasho.Epic#351): a session Gasho started
/// in the plugins' data folder (the board plugins' folder) is a session of Gasho's, listed and heard
/// (Daemon::runs_for_plugin).
pub(crate) const KANBAN_PLUGIN_CHAT: &str = "kanban-plugin-chat";

/// The usage limits of each saved account of Claude Code and Codex (4rtofl/Gasho.Epic#500): usage.get reads those of
/// the account it names, and the capabilities say canReadAccountUsage.
pub(crate) const ACCOUNT_USAGE: &str = "account-usage";

/// Choosing the account of each session of Claude Code (4rtofl/Gasho.Epic#498): session.launch, session.fork and
/// session.resume take an `account`, a session wakes and forks with the account it was started with, an account in use
/// is logged out only with `force`, and the capabilities say canPickAccount.
pub(crate) const SESSION_ACCOUNTS: &str = "session-accounts";

/// An app-server of Codex for each account in use, and choosing the account of each session of Codex
/// (4rtofl/Gasho.Epic#499): session.launch, session.fork and session.resume take an `account` for Codex too, switching
/// the default stops no turn, the app-servers stop with gasho-daemon, and the capabilities say canPickCodexAccount.
pub(crate) const CODEX_ACCOUNT_SERVERS: &str = "codex-account-servers";

/// The session screen that shows a turn at work as activity and a turn done as the reply (4rtofl/Gasho.Epic#548): the
/// sessions Gasho starts are told to run `gasho-daemon session wait` when they end a turn to go on later by
/// themselves, and the sessions say what they wait for (awaiting.rs).
pub(crate) const ACTIVITY_WHILE_WORKING: &str = "activity-while-working";

/// Choosing the model and the effort in a plugin's message box, and Antigravity's chats (4rtofl/Gasho.Epic#649):
/// session.launch starts a session of Antigravity as a chat (profile "chat", chat.rs), and Antigravity's operations
/// say `chat`, only while it is enabled.
pub(crate) const JUST_CHAT_PICKERS: &str = "just-chat-pickers";

/// The figures in a reply (4rtofl/Gasho.Epic#647; visuals.rs): the sessions Gasho starts are given its MCP server
/// (`gasho-daemon mcp`, with visual_guide and visual_check) and a paragraph of the rule on gasho-ui blocks. Read when a
/// session starts: one that runs keeps what it was started with.
pub(crate) const REPLY_VISUALS: &str = "reply-visuals";

/// The steps of a piece of work (4rtofl/Gasho.Epic#702; steps.rs): the sessions Gasho starts are given its MCP server
/// with set_steps, and a paragraph of the rule on writing the steps with it. Read when a session starts, as
/// reply-visuals is.
pub(crate) const WORK_STEPS: &str = "work-steps";

/// The API connections as accounts of Claude Code (4rtofl/Gasho.Epic#715; accounts/api.rs), only while
/// session-accounts is enabled too: the capabilities list them, and a session starts, wakes and forks with one. While it
/// is not, `gasho-daemon account` still adds, lists and removes them, and a session that runs with one keeps it.
pub(crate) const API_ACCOUNTS: &str = "api-accounts";

/// The automations that start on a review requested on a pull request (4rtofl/Gasho.Epic#730; automations.rs), only
/// while github-automations is enabled too: while it is not, they are kept and listed (automation.list's
/// reviewRequestActive is false) but read nothing and start nothing.
pub(crate) const REVIEW_REQUEST_AUTOMATIONS: &str = "review-request-automations";

/// The ids this gasho-daemon says it knows (KNOWN), and those enabled for it, as the Gasho server last told.
pub(crate) struct BetaFeatures {
    known: Vec<String>,
    enabled: watch::Sender<Arc<BTreeSet<String>>>,
}

impl Default for BetaFeatures {
    fn default() -> Self {
        Self::knowing(&KNOWN)
    }
}

impl BetaFeatures {
    /// Knowing these ids rather than KNOWN: for the tests, which say ids KNOWN does not have yet.
    fn knowing(ids: &[&str]) -> Self {
        Self {
            known: ids.iter().map(|id| (*id).to_string()).collect(),
            enabled: watch::Sender::new(Arc::default()),
        }
    }

    /// Whether the Beta feature of this id is enabled: false until the Gasho server tells.
    pub(crate) fn enabled(&self, id: &str) -> bool {
        self.enabled.borrow().contains(id)
    }

    /// The ids enabled, now and at each change: a Beta feature that has to start or stop waits on it.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn subscribe(&self) -> watch::Receiver<Arc<BTreeSet<String>>> {
        self.enabled.subscribe()
    }

    /// Takes what the Gasho server told; whether it changed.
    fn set(&self, ids: BTreeSet<String>) -> bool {
        self.enabled.send_if_modified(|now| {
            if **now == ids {
                return false;
            }
            *now = Arc::new(ids);
            true
        })
    }
}

impl Daemon {
    /// Whether the Beta feature of this id is enabled for this gasho-daemon (see BetaFeatures::enabled).
    pub(crate) fn beta_enabled(&self, id: &str) -> bool {
        self.beta.enabled(id)
    }

    /// The tools of Gasho's MCP server that a session started now is given: those of the Beta features enabled.
    pub(crate) fn mcp_tools(&self) -> Tools {
        Tools {
            visuals: self.beta_enabled(REPLY_VISUALS),
            steps: self.beta_enabled(WORK_STEPS),
        }
    }

    /// Gasho's MCP server, for a session that starts now: while reply-visuals or work-steps is enabled, with the tools
    /// of those enabled, and when the program that runs it is known.
    pub(crate) fn gasho_mcp(&self) -> Option<GashoMcp> {
        let tools = self.mcp_tools();
        if !tools.any() {
            return None;
        }
        let program = self.l().mcp_program.clone()?;
        Some(GashoMcp { program, tools })
    }

    /// The ids that the capabilities say.
    pub(super) fn beta_known(&self) -> Vec<String> {
        self.beta.known.clone()
    }

    /// The Gasho server's beta: the ids enabled now.
    pub(super) fn on_beta(&self, enabled: Vec<String>) {
        let ids: BTreeSet<String> = enabled.into_iter().collect();
        let said = ids.iter().cloned().collect::<Vec<_>>().join(", ");
        if self.beta.set(ids) {
            log!(
                "Beta features enabled: {}",
                if said.is_empty() { "none" } else { &said }
            );
            // What the sessions say depends on them (session-paging's inputs waiting).
            self.emit_sessions();
            // The list of automations is told while their feature is enabled.
            self.emit_automations();
            // So are some capabilities (canReadAccountUsage, canPickAccount).
            self.emit_capabilities();
        }
    }

    /// Connected again: what the Gasho server told before is not what it decides now.
    pub(super) fn beta_on_ready(&self) {
        if self.beta.set(BTreeSet::new()) {
            log!("Beta features enabled: none, until the Gasho server tells again");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gasho_protocol::HubToDaemon;
    use serde_json::json;

    use super::super::trial::tests::{last_of, make};
    use super::BetaFeatures;

    #[tokio::test]
    async fn gasho_daemon_says_in_its_capabilities_the_ids_of_the_beta_features_it_knows() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        d.emit_capabilities();
        assert_eq!(
            last_of(&mut sent, "capabilities")["betaFeatures"],
            json!([
                "session-paging",
                "github-automations",
                "clone-palette",
                "kanban-plugin-chat",
                "account-usage",
                "session-accounts",
                "codex-account-servers",
                "activity-while-working",
                "just-chat-pickers",
                "reply-visuals",
                "work-steps",
                "api-accounts",
                "review-request-automations"
            ])
        );

        // One that knows a Beta feature says its id, and says it again once connected again.
        let (d, mut sent) = make(dir.path());
        let d = Arc::into_inner(d).map(|mut d| {
            d.beta = BetaFeatures::knowing(&["test-feature"]);
            Arc::new(d)
        });
        let d = d.expect("the only Arc of the daemon");
        d.emit_capabilities();
        assert_eq!(
            last_of(&mut sent, "capabilities")["betaFeatures"],
            json!(["test-feature"])
        );
        d.on_ready();
        assert_eq!(
            last_of(&mut sent, "capabilities")["betaFeatures"],
            json!(["test-feature"])
        );
    }

    #[tokio::test]
    async fn gasho_daemon_says_the_beta_features_it_knows_and_reads_whether_each_is_enabled_as_the_gasho_server_tells()
    {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        let mut changes = d.beta.subscribe();

        // Connected, it says the ids it knows: [] when none, so that the Gasho server tells it what is enabled.
        d.emit_capabilities();
        let capabilities = last_of(&mut sent, "capabilities");
        assert_eq!(capabilities["betaFeatures"], json!(super::KNOWN));

        // Until the Gasho server tells (an older one never does), none is enabled.
        assert!(!d.beta_enabled("hello"));
        assert!(!d.beta_enabled("both"));

        // Enabled by the Gasho server, it reads enabled; disabled, disabled. Each change is told to who waits.
        d.on_hub_message(HubToDaemon::Beta {
            enabled: vec!["hello".into(), "both".into()],
        });
        assert!(d.beta_enabled("hello"));
        assert!(d.beta_enabled("both"));
        assert!(!d.beta_enabled("other"));
        assert!(changes.has_changed().unwrap());
        assert!(changes.borrow_and_update().contains("both"));

        d.on_hub_message(HubToDaemon::Beta {
            enabled: vec!["hello".into()],
        });
        assert!(d.beta_enabled("hello"));
        assert!(!d.beta_enabled("both"));
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();

        // The same again is no change.
        d.on_hub_message(HubToDaemon::Beta {
            enabled: vec!["hello".into()],
        });
        assert!(!changes.has_changed().unwrap());

        // Connected again (welcome), what was told is forgotten until the Gasho server tells again, after the
        // capabilities it is sent anew.
        d.on_ready();
        assert!(!d.beta_enabled("hello"));
        assert!(changes.has_changed().unwrap());
        assert!(last_of(&mut sent, "capabilities")["betaFeatures"].is_array());

        // Off for all (Stable, or turned Off): none.
        d.on_hub_message(HubToDaemon::Beta {
            enabled: vec!["hello".into()],
        });
        d.on_hub_message(HubToDaemon::Beta { enabled: vec![] });
        assert!(!d.beta_enabled("hello"));
    }

    #[tokio::test]
    async fn the_repositories_gh_can_clone_are_listed_only_while_clone_palette_is_enabled() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let gh = dir.path().join("gh");
        std::fs::write(
            &gh,
            r#"#!/bin/sh
echo '{"data":{"viewer":{"repositories":{"pageInfo":{"hasNextPage":false},"nodes":[{"name":"r","owner":{"login":"o"}}]}}}}'
"#,
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (d, mut sent) = make(dir.path());
        let mut d = Arc::into_inner(d).expect("the only Arc of the daemon");
        d.cfg.gh_bin = gh.to_string_lossy().into_owned();
        let d = Arc::new(d);
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canListCloneable"], json!(true));

        let mut answer = async || {
            d.on_hub_message(HubToDaemon::RepoCloneable { request_id: "r".into() });
            loop {
                let m: serde_json::Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
                if m["type"] == "command.result" && m["requestId"] == "r" {
                    return m["result"].clone();
                }
            }
        };
        // Off (Stable, or turned Off): refused, gh is not run.
        let off = answer().await;
        assert_eq!(off["ok"], json!(false));
        assert!(off["error"].as_str().unwrap().contains("Beta 機能"));
        assert!(off.get("cloneable").is_none());

        d.on_hub_message(HubToDaemon::Beta {
            enabled: vec![super::CLONE_PALETTE.into()],
        });
        let on = answer().await;
        assert_eq!(on["ok"], json!(true));
        assert_eq!(on["cloneable"], json!([{ "owner": "o", "name": "r" }]));
    }

    #[test]
    fn the_beta_of_the_gasho_server_is_read_as_it_sends_it() {
        let m: HubToDaemon = serde_json::from_str(r#"{"type":"beta","enabled":["hello"]}"#).unwrap();
        assert!(matches!(m, HubToDaemon::Beta { enabled } if enabled == ["hello"]));
        let m: HubToDaemon = serde_json::from_str(r#"{"type":"beta","enabled":[]}"#).unwrap();
        assert!(matches!(m, HubToDaemon::Beta { enabled } if enabled.is_empty()));
    }
}
