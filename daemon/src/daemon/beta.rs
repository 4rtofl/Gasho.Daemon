// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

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
/// the code that runs it. Those it had before are features of all (4rtofl/Gasho.Epic#750).
pub(crate) const KNOWN: [&str; 15] = [
    UNIFIED_ACCOUNTS,
    super::antigravity::QWEN_FEATURE,
    SESSION_TAB_PIN,
    REACTIONS,
    super::screen::SENJU,
    REPLY_DATA_TABLE,
    ANTIGRAVITY_USAGE,
    CHAT_ATTACHMENTS,
    PLUGIN_SESSION_RUN,
    SCHEDULED_MESSAGES,
    SESSION_ACCOUNT_SWITCH,
    CVP_MODEL_LABEL,
    MODEL_CATALOG,
    GITHUB_REF_CARDS,
    WASM_PLUGINS,
];

/// The daemon parts of plugins of plugin API 2, as WebAssembly components (4rtofl/Gasho.Epic#1175; wasm_plugins.rs):
/// while it is enabled, a plugin with one runs it in place of its daemon.js, and plugin.status says wasmApi.
pub(crate) const WASM_PLUGINS: &str = "wasm-plugins";

/// The accounts of Antigravity, and API connections added from Gasho (4rtofl/Gasho.Epic#777; daemon/accounts.rs).
pub(crate) const UNIFIED_ACCOUNTS: &str = "unified-accounts";

/// Pinning a session's tab for every screen (4rtofl/Gasho.Epic#800; daemon/pins.rs).
pub(crate) const SESSION_TAB_PIN: &str = "session-tab-pin";

/// The Reactions (4rtofl/Gasho.Epic#823; daemon/reactions.rs). Said only: what it added to the automations is answered
/// always, whether it is enabled or not, so that no code here asks for it.
pub(crate) const REACTIONS: &str = "reactions";

/// The usage limits of Antigravity's accounts (4rtofl/Gasho.Epic#1053; agy_usage.rs): usage.get with agent antigravity,
/// and the capabilities' canReadAntigravityUsage.
pub(crate) const ANTIGRAVITY_USAGE: &str = "antigravity-usage";

/// The tables of a reply (4rtofl/Gasho.Epic#851): data-table in visual_guide and visual_check, and the rule's
/// paragraph telling the agents to write a table with it rather than in Markdown (Tools::table).
pub(crate) const REPLY_DATA_TABLE: &str = "reply-data-table";

/// Files attached in a plugin's Chat (4rtofl/Gasho.Epic#1002): a chat of Claude Code started while it is enabled may
/// read those attached to it (chat.rs).
pub(crate) const CHAT_ATTACHMENTS: &str = "chat-attachments";

/// A plugin's daemon part runs the agent of a session with the session's account and connection (ctx.session.run,
/// plugin API 1.31; 4rtofl/Gasho.Epic#1043, daemon/session_run.rs).
pub(crate) const PLUGIN_SESSION_RUN: &str = "plugin-session-run";

/// Messages sent to a session at a time (4rtofl/Gasho.Epic#849; daemon/scheduled.rs).
pub(crate) const SCHEDULED_MESSAGES: &str = "scheduled-messages";

/// Going on with a running session of Claude Code with another account (4rtofl/Gasho.Epic#994; session.switchAccount,
/// asleep/switch.rs).
pub(crate) const SESSION_ACCOUNT_SWITCH: &str = "session-account-switch";

/// "CVP" after the model's name of a session whose account is in the Cyber Verification Program (4rtofl/Gasho.Epic#1069;
/// account.cvp.set, Daemon::session_cvp), for the sessions of Opus, Sonnet and Mythos only: the screens decide it.
/// Said only: the screens show it while it is enabled, and what it added
/// (AgentAccount.cvp, SessionInfo.cvp, account.cvp.set) is answered always, so that no code here asks for it.
pub(crate) const CVP_MODEL_LABEL: &str = "cvp-model-label";

/// The models Claude Code offers each account, read from its initialize reply and told with the capabilities, and
/// sessions started with or switched to any of them (4rtofl/Gasho.Epic#1159; model_catalog.rs, Accounts::refresh_catalogs).
pub(crate) const MODEL_CATALOG: &str = "model-catalog";

/// The cards of the issues' and pull requests' numbers in a reply (4rtofl/Gasho.Epic#1156): github.refs, read with the
/// working server's gh (github_refs.rs), and the capabilities' canReadGitHubRefs.
pub(crate) const GITHUB_REF_CARDS: &str = "github-ref-cards";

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
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn beta_enabled(&self, id: &str) -> bool {
        self.beta.enabled(id)
    }

    /// The tools of Gasho's MCP server that a session started now is given: the figures' and the steps', the tables
    /// while the Beta feature reply-data-table is enabled, and the screen tools while the Beta feature senju is enabled
    /// and there is a Senju (screen_ready).
    pub(crate) fn mcp_tools(&self) -> Tools {
        Tools {
            screen: self.screen_ready(),
            table: self.beta.enabled(REPLY_DATA_TABLE),
            ..Tools::ALL
        }
    }

    /// Gasho's MCP server, for a session that starts now, when the program that runs it is known.
    pub(crate) fn gasho_mcp(&self) -> Option<GashoMcp> {
        let program = self.l().mcp_program.clone()?;
        Some(GashoMcp {
            program,
            tools: self.mcp_tools(),
            screen: None,
        })
    }

    /// The ids that the capabilities say.
    pub(super) fn beta_known(&self) -> Vec<String> {
        self.beta.known.clone()
    }

    /// The Gasho server's beta: the ids enabled now.
    pub(super) fn on_beta(self: &Arc<Self>, enabled: Vec<String>) {
        let ids: BTreeSet<String> = enabled.into_iter().collect();
        let said = ids.iter().cloned().collect::<Vec<_>>().join(", ");
        let accounts_before = self.beta.enabled(UNIFIED_ACCOUNTS);
        let catalog_before = self.beta.enabled(MODEL_CATALOG);
        let senju_before = self.beta.enabled(super::screen::SENJU);
        let wasm_before = self.beta.enabled(WASM_PLUGINS);
        if self.beta.set(ids) {
            // What runs of the plugins is chosen again: their components, or their daemon.js.
            if self.beta.enabled(WASM_PLUGINS) != wasm_before {
                self.plugins.wasm_changed();
                self.plugins.status(false);
            }
            // Off: nothing of the screen tools is kept (their grants, questions and the Senjus).
            if senju_before && !self.beta.enabled(super::screen::SENJU) {
                self.screen_off();
            }
            // The accounts of Antigravity are read once they are managed (and the default's login, as it is then).
            if self.beta.enabled(UNIFIED_ACCOUNTS) != accounts_before {
                super::spawn(self, |d| async move { d.refresh_antigravity(true).await });
            }
            // The models Claude Code offers the accounts are read once enabled, and forgotten once not.
            if self.beta.enabled(MODEL_CATALOG) != catalog_before {
                super::spawn(self, |d| async move { d.refresh_model_catalogs().await });
            }
            log!(
                "Beta features enabled: {}",
                if said.is_empty() { "none" } else { &said }
            );
            // What the sessions say and the capabilities may depend on them. Qwen Code is looked for only while its
            // feature is enabled.
            self.emit_sessions();
            self.emit_capabilities();
            self.emit_scheduled();
            super::spawn(self, |d| async move { d.refresh_qwen().await });
        }
    }

    /// Enables these Beta features as the Gasho server would, without what follows a change (on_beta): for the tests.
    #[cfg(test)]
    pub(crate) fn enable_beta(&self, ids: &[&str]) {
        self.beta.set(ids.iter().map(|id| (*id).to_string()).collect());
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
        // Those it had before are features of all (4rtofl/Gasho.Epic#750); unified-accounts is one now, and Qwen
        // Code's sessions, session-tab-pin, reactions, senju, reply-data-table, antigravity-usage,
        // chat-attachments, plugin-session-run, scheduled-messages, session-account-switch, cvp-model-label,
        // model-catalog, github-ref-cards and wasm-plugins.
        let capabilities = last_of(&mut sent, "capabilities");
        assert_eq!(
            capabilities["betaFeatures"],
            json!([
                "unified-accounts",
                "qwen-code",
                "session-tab-pin",
                "reactions",
                "senju",
                "reply-data-table",
                "antigravity-usage",
                "chat-attachments",
                "plugin-session-run",
                "scheduled-messages",
                "session-account-switch",
                "cvp-model-label",
                "model-catalog",
                "github-ref-cards",
                "wasm-plugins"
            ])
        );
        // What those said: always.
        for can in [
            "canPickAccount",
            "canPickCodexAccount",
            "canReadAccountUsage",
            "canPinSessions",
        ] {
            assert_eq!(capabilities[can], json!(true), "{can}");
        }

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

    // 4rtofl/Gasho.Epic#1159
    #[tokio::test]
    async fn the_models_the_default_account_offers_are_told_while_the_beta_feature_model_catalog_is_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let (d, mut sent) = make(dir.path());
        let catalog = crate::model_catalog::tests::catalog_2_1_353();
        d.accounts
            .set_catalog_for_tests(crate::accounts::HOME, Some(catalog.clone()));
        // Off: not told (and not read: refresh_model_catalogs forgets what was).
        d.emit_capabilities();
        assert!(last_of(&mut sent, "capabilities").get("modelCatalog").is_none());
        d.enable_beta(&[super::MODEL_CATALOG]);
        d.emit_capabilities();
        let told = last_of(&mut sent, "capabilities");
        assert_eq!(told["modelCatalog"], serde_json::to_value(&catalog).unwrap());
        let mythos = told["modelCatalog"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["value"] == "claude-mythos-5-2")
            .unwrap()
            .clone();
        assert_eq!(
            mythos,
            json!({
                "value": "claude-mythos-5-2",
                "resolvedModel": "claude-mythos-5-2",
                "displayName": "Mythos 5.2",
                "overflow": true,
                "effortLevels": ["low", "medium", "high", "xhigh", "max"],
                "fast": true,
            })
        );
        // Read none (it could not be): not told, and the five of the /model picker go on as before.
        d.accounts.set_catalog_for_tests(crate::accounts::HOME, None);
        d.emit_capabilities();
        assert!(last_of(&mut sent, "capabilities").get("modelCatalog").is_none());
        // Turned off: what was read is forgotten.
        d.accounts.set_catalog_for_tests(crate::accounts::HOME, Some(catalog));
        d.enable_beta(&[]);
        d.refresh_model_catalogs().await;
        assert_eq!(d.accounts.catalog(crate::accounts::HOME), None);
    }

    // 4rtofl/Gasho.Epic#851: the tables of a reply are given to the sessions started while the feature is enabled.
    #[tokio::test]
    async fn the_sessions_are_given_the_tables_of_a_reply_while_the_beta_feature_is_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let (d, _sent) = make(dir.path());
        let off = d.mcp_tools();
        assert!(off.visuals && !off.table);
        assert!(!off.rule().contains("data-table"));
        d.enable_beta(&[super::REPLY_DATA_TABLE]);
        let on = d.mcp_tools();
        assert!(on.visuals && on.table);
        assert!(on.words().split(',').any(|w| w == "table"));
        assert!(on.rule().contains(crate::visuals::TABLE_RULE_TEXT));
        // A session started before, opened again now, is given them as they are now; and not once it is disabled.
        assert!(off.again(on).table);
        d.enable_beta(&[]);
        assert!(!on.again(d.mcp_tools()).table);
    }

    #[tokio::test]
    async fn the_repositories_gh_can_clone_are_listed() {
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
        // Also before the Gasho server tells any Beta feature (Stable).
        let on = answer().await;
        assert_eq!(on["ok"], json!(true));
        assert_eq!(on["cloneable"], json!([{ "owner": "o", "name": "r" }]));
    }

    // 4rtofl/Gasho.Epic#1156: github.refs, and canReadGitHubRefs only while the Beta feature github-ref-cards is enabled.
    #[tokio::test]
    async fn github_s_issues_and_pull_requests_are_read_only_while_the_beta_feature_is_enabled() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let gh = dir.path().join("gh");
        let log = dir.path().join("gh.log");
        std::fs::write(
            &gh,
            format!(
                r#"#!/bin/sh
echo run >> '{}'
echo '{{"data":{{"r0":{{"n7":{{"__typename":"Issue","title":"t","url":"https://github.com/o/r/issues/7","issueState":"OPEN","createdAt":"2026-12-20T00:00:00Z","author":null,"labels":{{"nodes":[]}},"comments":{{"totalCount":0}},"subIssuesSummary":{{"total":0,"completed":0}}}}}}}}}}'
"#,
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (d, mut sent) = make(dir.path());
        let mut d = Arc::into_inner(d).expect("the only Arc of the daemon");
        d.cfg.gh_bin = gh.to_string_lossy().into_owned();
        let d = Arc::new(d);

        async fn answer(
            d: &Arc<super::super::Daemon>,
            sent: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
        ) -> serde_json::Value {
            d.on_hub_message(HubToDaemon::GithubRefs {
                request_id: "g".into(),
                refs: vec![gasho_protocol::GitHubRefKey {
                    owner: "o".into(),
                    repo: "r".into(),
                    number: gasho_protocol::Int(7),
                }],
            });
            loop {
                let m: serde_json::Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
                if m["type"] == "command.result" && m["requestId"] == "g" {
                    return m["result"].clone();
                }
            }
        }

        // Off (also before the Gasho server tells): no capability, and refused without running gh.
        d.emit_capabilities();
        let off = last_of(&mut sent, "capabilities");
        assert!(off.get("canReadGitHubRefs").is_none(), "{off}");
        let refused = answer(&d, &mut sent).await;
        assert_eq!(refused["ok"], json!(false), "{refused}");
        assert!(refused.get("githubRefs").is_none(), "{refused}");
        assert!(!log.exists());

        // On: said, and answered.
        d.enable_beta(&[super::GITHUB_REF_CARDS]);
        d.emit_capabilities();
        assert_eq!(last_of(&mut sent, "capabilities")["canReadGitHubRefs"], json!(true));
        let on = answer(&d, &mut sent).await;
        assert_eq!(on["ok"], json!(true), "{on}");
        assert_eq!(on["githubRefs"][0]["number"], json!(7), "{on}");
        assert_eq!(on["githubRefs"][0]["item"]["kind"], json!("issue"), "{on}");
        assert_eq!(on["githubRefs"][0]["item"]["state"], json!("open"), "{on}");
        assert_eq!(on["githubRefs"][0]["item"]["author"], json!(null), "{on}");
        assert_eq!(
            on["githubRefs"][0]["item"]["subIssues"],
            json!({ "completed": 0, "total": 0 }),
            "{on}"
        );
    }

    #[test]
    fn the_beta_of_the_gasho_server_is_read_as_it_sends_it() {
        let m: HubToDaemon = serde_json::from_str(r#"{"type":"beta","enabled":["hello"]}"#).unwrap();
        assert!(matches!(m, HubToDaemon::Beta { enabled } if enabled == ["hello"]));
        let m: HubToDaemon = serde_json::from_str(r#"{"type":"beta","enabled":[]}"#).unwrap();
        assert!(matches!(m, HubToDaemon::Beta { enabled } if enabled.is_empty()));
    }
}
