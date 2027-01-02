// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// session.switchAccount (4rtofl/Gasho.Epic#994): a running session of Claude
// Code started from Gasho goes on with another account. It is hibernated and brought back with that account, as
// session.resume's `account` wakes a hibernated one: every account's folder links to the conversations of "home", so the
// same conversation goes on. Nothing of the accounts' logins is read or copied (docs/accounts.md).
use std::sync::Arc;

use gasho_protocol::CommandResult;

use super::asleep_result;
use crate::accounts::Agent;
use crate::daemon::Daemon;
use crate::hibernate::{HibernateFacts, SWITCH_IN_TURN, SWITCH_NO_MODE, switch_refused};
use crate::launch::{NO_TERMINAL, error};
use crate::log;
use crate::screen::permission_mode_shown;

pub(super) const NOT_CLAUDE: &str = "アカウントを切り替えられるのは、Claude Code のセッションだけです。";
pub(super) const NOT_GASHOS: &str = "アカウントを切り替えられるのは、Gasho から起動したセッションだけです。";
pub(super) const SAME_ACCOUNT: &str = "このセッションは、すでにそのアカウントで動いています。";
/// The rule of claude_account_of: what runs for a conversation of an API connection never sends it elsewhere.
pub(super) const API_STAYS: &str =
    "API 接続で動いている会話は、ほかのアカウントへ切り替えられません（会話の中身を、別の接続先へ送らないため）。";
pub(super) const NOT_LOGGED_IN: &str = "そのアカウントはログインしていません。ログインしてから切り替えてください。";
pub(super) const NOT_HIBERNATED: &str = "セッションを休止できなかったため、アカウントを切り替えていません。";
/// After why the account picked did not start.
const OWN_GONE: &str = " 元のアカウントはログアウトされているため、セッションは休止したままです。もう一度、アカウントを選んで切り替えてください。";
pub(super) const NOT_SWITCHED: &str = "アカウントを切り替えられなかったため、元のアカウントで再開しました。";

impl Daemon {
    /// session.switchAccount: what is refused is refused before the session is touched; once it is hibernated, it comes
    /// back with `account`, or with the account it had if it cannot (it stays hibernated when that was logged out).
    pub(crate) async fn switch_account(self: &Arc<Self>, session_id: &str, account: &str) -> CommandResult {
        if self.codex.has(session_id) || self.acp_has(session_id) {
            return error(NOT_CLAUDE);
        }
        // Also by an id it had before /clear.
        let Some((id, had, asleep)) = self
            .managed()
            .find(session_id)
            .map(|m| (m.session_id.clone(), m.account.clone(), m.hibernated.is_some()))
        else {
            return error(NOT_GASHOS);
        };
        // Its own is no longer saved (logged out): claude_account_of would give the default, which it does not run with.
        let gone = had.as_deref().filter(|a| !self.accounts.has(Agent::Claude, a));
        let from = self.claude_account_of(&id).filter(|_| gone.is_none());
        if from.as_deref() == Some(account) {
            return error(SAME_ACCOUNT);
        }
        if gone.or(from.as_deref()).is_some_and(|a| self.accounts.was_api(a)) {
            return error(API_STAYS);
        }
        let account = match self.account_to_start(None, Some(account), None) {
            Ok(a) => a,
            Err(e) => return error(e),
        };
        let account = account.as_str();
        // One that a screen still lists, and that went to the session's own.
        if from.as_deref() == Some(account) {
            return error(SAME_ACCOUNT);
        }
        if !self.accounts.logged_in(Agent::Claude, account).await {
            return error(NOT_LOGGED_IN);
        }
        // Coming back already, it comes back with the account it read.
        if self.is_waking(&id) || self.asleep().hibernating.lock().unwrap().contains_key(&id) {
            return error(SWITCH_IN_TURN);
        }
        // Hibernated, it takes the account, and wakes with it the next time.
        if asleep {
            self.set_account(&id, Some(account.to_string())).await;
            log!(
                "{} ({id}) goes on with another account when it wakes",
                self.session_label(&id)
            );
            return asleep_result(&id);
        }
        let mode = match self.ready_to_switch(&id, switch_refused).await {
            Ok(mode) => mode,
            Err(why) => return error(why),
        };
        // Between the two, it would show as one that sleeps.
        let cwd = self.managed().get(&id).map(|m| m.cwd.clone());
        let _starting = cwd.map(|c| self.launched.starting.begin(&c));
        self.hibernate(&id, mode).await;
        if self.managed().get(&id).is_none_or(|m| m.hibernated.is_none()) {
            return error(NOT_HIBERNATED);
        }
        self.set_account(&id, Some(account.to_string())).await;
        let woken = self.wake(&id).await;
        if woken.ok {
            log!("{} ({id}) goes on with another account", self.session_label(&id));
            return woken;
        }
        let why = woken.error.unwrap_or_default();
        log!(
            "{} ({id}) could not go on with another account: {why}",
            self.session_label(&id)
        );
        let gone = gone.is_some();
        self.did_not_go(&id, had.as_deref(), account);
        self.set_account(&id, had).await;
        // Nothing to go back to: it stays hibernated, and shows why the one picked did not start.
        if gone {
            return error(format!("アカウントを切り替えられませんでした。{why}{OWN_GONE}"));
        }
        let back = self.wake(&id).await;
        if back.ok {
            return error(format!("{NOT_SWITCHED}{why}"));
        }
        let again = back.error.unwrap_or_default();
        error(format!(
            "アカウントを切り替えられませんでした。{why} 元のアカウントでも再開できませんでした：{again}"
        ))
    }

    /// The permission mode to bring the session back in, or why it cannot be hibernated now (`refused`: switch_refused,
    /// or as it says).
    pub(super) async fn ready_to_switch(
        &self,
        id: &str,
        refused: impl Fn(&HibernateFacts) -> Option<&'static str>,
    ) -> Result<&'static str, &'static str> {
        if !self.state.lock().unwrap().can_launch {
            return Err(NO_TERMINAL);
        }
        let b = self.facts_base(id).await.ok_or(SWITCH_IN_TURN)?;
        // Checked before the terminal is asked, with a mode that passes: the terminal says the session's own.
        if let Some(why) = refused(&self.hibernate_facts(id, &b, None, false, Some("auto"))) {
            return Err(why);
        }
        if self.current_status(b.pid).await != Some(gasho_protocol::SessionStatus::Idle) {
            return Err(SWITCH_IN_TURN);
        }
        let screen = self
            .launched
            .terminals
            .screen(&b.terminal)
            .await
            .map_err(|_| SWITCH_IN_TURN)?;
        // Read again: an input may have come in meanwhile.
        let mode = permission_mode_shown(&screen.plain);
        match refused(&self.hibernate_facts(id, &b, None, false, mode)) {
            Some(why) => Err(why),
            None => mode.ok_or(SWITCH_NO_MODE),
        }
    }

    /// The account a session started from Gasho runs with from now on, saved: hibernating, waking, forking and opening
    /// it again go on with it.
    async fn set_account(&self, id: &str, account: Option<String>) {
        self.give_account(id, account);
        self.save_managed().await;
        self.emit_sessions();
    }
}
