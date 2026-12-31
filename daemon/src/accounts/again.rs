// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Logging in to an account that is listed already (4rtofl/Gasho.Epic#1446): no row is added. The row added from Gasho
// gets the new login, under the id, the default and the settings it has; "home", the person's own login, is left as it
// is, and the new login is not used.
//
// Whose login an account has is told by ids, never read from the files that hold the logins (docs/accounts.md):
// - Claude Code: accountUuid and organizationUuid of the oauthAccount in its .claude.json. An email address may be in
//   several organizations, each with a login of its own.
// - Codex: userId and workspaceRouting.chatgptAccountId (the workspace) of its app-server's account/read (0.170.0). A
//   person may be in several workspaces, and a workspace has several persons.
// - Antigravity: the email address `agy login --status` tells, all that agy (1.6.2) tells of a login. It signs in with
//   Google only, where an address is one account's; its plan and project are chosen within the login, in cache/.
// They are kept in accounts.json when a login is saved: Codex and agy tell nothing of one that is over. An account whose
// ids are not known is no other's: its login is a new row.
//
// The new login was made in a folder of its own. Its file is moved over that of the row, unread, so that the row has
// the one login or the other at any time. On macOS, Claude Code keeps the login in the Keychain instead, in an item
// named after the text of CLAUDE_CONFIG_DIR (not after the folder it leads to): there, the new login's folder is made a
// link to the row's, which is given to its sessions from then on (SavedAgent::names). The sessions running go on with
// the name, and the login, they started with. The CLI is not asked to log the login that is not used out: whether that
// would end the account's other logins too is not known.
use super::*;

/// The ids of a login, in the order given above.
pub type Identity = Vec<String>;

const NO_RENEWAL: &str = "アカウントのログインを更新できませんでした。";

/// The ids that `values` hold; None when one is not there.
fn ids_of<'a>(values: impl IntoIterator<Item = Option<&'a Value>>) -> Option<Identity> {
    values
        .into_iter()
        .map(|v| v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string))
        .collect()
}

/// Gives the .claude.json `own` of a row the account that `new`, of a login of the same account, names, where it names
/// another or shows another plan. The rest of `own` stays.
fn take_account(new: &Path, own: &Path) -> Result<(), String> {
    let Some(account) = json_object(new)?.and_then(|mut new| new.remove("oauthAccount")) else {
        return Ok(());
    };
    let mut all = json_object(own)?.unwrap_or_default();
    let told = |account: Option<&Value>| {
        ["accountUuid", "organizationUuid", "planDisplayName"].map(|k| account.and_then(|a| a.get(k)).cloned())
    };
    if told(all.get("oauthAccount")) == told(Some(&account)) {
        return Ok(());
    }
    all.insert("oauthAccount".into(), account);
    write_json(own, all)
}

impl Accounts {
    /// Whose login Claude Code's account `id` has now, as its .claude.json names it.
    pub(super) fn claude_identity(&self, id: &str) -> Option<Identity> {
        let own = json_object(&self.claude_json(id)).ok()??;
        let account = own.get("oauthAccount")?;
        ids_of([account.get("accountUuid"), account.get("organizationUuid")])
    }

    /// Whose login the account `id` has now; None when that cannot be told.
    pub(super) async fn identity(&self, agent: Agent, id: &str) -> Option<Identity> {
        match agent {
            Agent::Claude => self.claude_identity(id),
            Agent::Codex => {
                let env = codex_env(&self.env(agent, id));
                // The workspace is told to clients of the experimental API only.
                let rpc = StdioRpc::spawn_with(&self.o.codex_bin, &env, json!({ "experimentalApi": true }))
                    .await
                    .ok()?;
                let answer = rpc.request("account/read", json!({}), COMMAND_TIMEOUT).await;
                rpc.close().await;
                let answer = answer.ok()?;
                ids_of([
                    answer.get("userId"),
                    answer.pointer("/workspaceRouting/chatgptAccountId"),
                ])
            }
            Agent::Antigravity => self
                .read_state(agent, id)
                .await
                .email
                .map(|email| vec![email.to_lowercase()]),
        }
    }

    /// The account listed that has a login of `new`: one added from Gasho first (of several, saved by an older
    /// gasho-daemon, one that is logged out, else the default), else "home" while it is logged in.
    pub(super) async fn same_account(&self, agent: Agent, new: &Identity) -> Option<String> {
        let (rows, known, default) = {
            let saved = self.saved.lock().unwrap();
            let a = saved.of(agent);
            let rows: Vec<String> = a
                .accounts
                .iter()
                .filter(|id| !a.api.contains_key(*id))
                .cloned()
                .collect();
            (rows, a.identities.clone(), a.default.clone())
        };
        let told = futures_util::future::join_all(rows.iter().map(|id| self.identity(agent, id))).await;
        let same: Vec<String> = rows
            .into_iter()
            .zip(told)
            .filter(|(id, told)| told.as_ref().or_else(|| known.get(id)) == Some(new))
            .map(|(id, _)| id)
            .collect();
        if same.len() > 1 {
            for id in &same {
                if !self.logged_in(agent, id).await {
                    return Some(id.clone());
                }
            }
            if same.contains(&default) {
                return Some(default);
            }
        }
        if let Some(id) = same.into_iter().next() {
            return Some(id);
        }
        let home = self.identity(agent, HOME).await.as_ref() == Some(new) && self.logged_in(agent, HOME).await;
        home.then(|| HOME.to_string())
    }

    /// Whether the login made in `dir` can be given to a row: it is in its file, or its CLI finds it by the folder's name.
    pub(super) fn can_renew(&self, agent: Agent, dir: &Path) -> bool {
        agent == Agent::Claude || dir.join(agent.login_file()).is_file()
    }

    /// Gives the account `id` the login of the same account made in `dir`, which is taken away (or made another name of
    /// the account's folder). When it fails, the account keeps the login it had, or has the new one.
    pub(super) async fn renew(&self, agent: Agent, id: &str, dir: &Path, identity: &Identity) -> Result<(), String> {
        let failed = |e: String| {
            log!("cannot renew the login of {id} {e}");
            NO_RENEWAL.to_string()
        };
        if !self.has(agent, id) {
            return Err(NO_ACCOUNT.into());
        }
        let own = self.dir(agent, id);
        let (from, to) = (dir.join(agent.login_file()), own.join(agent.login_file()));
        let in_file = from.is_file();
        if in_file {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(to.parent().unwrap_or(&own))
                .and_then(|()| std::fs::rename(&from, &to))
                .map_err(|e| failed(e.to_string()))?;
        }
        if agent == Agent::Claude
            && let Err(e) = take_account(&dir.join(".claude.json"), &own.join(".claude.json"))
        {
            log!("cannot copy the account of the login to {id} {e}");
        }
        if agent == Agent::Claude && (cfg!(target_os = "macos") || !in_file) {
            return self.name_folder(id, dir, identity).await.map_err(failed);
        }
        if let Err(e) = std::fs::remove_dir_all(dir) {
            log!("cannot remove {} {e}", dir.display());
        }
        let known = self.saved.lock().unwrap().of(agent).identities.get(id) == Some(identity);
        if !known
            && let Err(e) = self
                .save(|s| {
                    s.of_mut(agent).identities.insert(id.to_string(), identity.clone());
                })
                .await
        {
            // It has its login all the same.
            log!("{e}");
        }
        Ok(())
    }

    /// Makes `dir`, the folder a login of Claude Code's account `id` was made in, a link to the account's folder, and
    /// the name its sessions are given from now on.
    async fn name_folder(&self, id: &str, dir: &Path, identity: &Identity) -> Result<(), String> {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or("no name")?;
        std::fs::remove_dir_all(dir)
            .and_then(|()| std::os::unix::fs::symlink(id, dir))
            .map_err(|e| e.to_string())?;
        let saved = self
            .save(|s| {
                s.claude.names.entry(id.to_string()).or_default().push(name.clone());
                s.claude.identities.insert(id.to_string(), identity.clone());
            })
            .await;
        if saved.is_err() {
            // The account goes by the name it had, as accounts.json still says.
            let mut s = self.saved.lock().unwrap();
            if let Some(names) = s.claude.names.get_mut(id) {
                names.retain(|n| *n != name);
            }
            s.claude.names.retain(|_, names| !names.is_empty());
            let _ = std::fs::remove_file(dir);
        }
        saved
    }

    /// The names the folder of the account `id` is or was given to its sessions by, the one given now last.
    pub(super) fn folder_names(&self, agent: Agent, id: &str) -> Vec<String> {
        let saved = self.saved.lock().unwrap();
        let others = saved.of(agent).names.get(id).cloned().unwrap_or_default();
        std::iter::once(id.to_string()).chain(others).collect()
    }

    /// Makes the links that give Claude Code's accounts' folders their other names, where they are gone.
    pub(super) fn link_names(&self) {
        let names = self.saved.lock().unwrap().claude.names.clone();
        for (id, names) in names {
            for name in names {
                let link = self.dir(Agent::Claude, &name);
                if std::fs::symlink_metadata(&link).is_err()
                    && let Err(e) = std::os::unix::fs::symlink(&id, &link)
                {
                    log!("cannot link {} to {id} {e}", link.display());
                }
            }
        }
    }
}
