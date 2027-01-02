// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Where two rows of Claude Code's accounts are one account, the sessions of the one that goes move to the one that is
// kept, and the row is taken away once nothing uses it (4rtofl/Gasho.Epic#2156; accounts/merge.rs has the rows and their
// folders). It is looked at once gasho-daemon has started and each time the accounts are read again.
//
// The account is the same, so nothing is gained by ending a Claude Code for it, and its prompt cache would be lost: a
// session moves while it is hibernated, as it is when nobody used it for long, and comes back with the one kept. Only
// where sessions never hibernate is one brought back for it, once, when it was left alone for longer than the cache is
// kept. What starts meanwhile starts with the one kept (Accounts::kept), so that the row is not used for ever.
//
// The sessions are saved with the one kept before the row is taken off the list: wherever gasho-daemon stops, the account
// of each session is a saved one.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use crate::accounts::Agent;
use crate::daemon::Daemon;
use crate::hibernate::MIN_HIBERNATE_MINUTES;
use crate::log;
use crate::managed::is_alive;
use crate::sessions::read_registry;

/// How long a session was left alone before it is ended for this (ms), where none hibernates: Claude Code's prompt cache
/// is gone by then.
const LEFT_ALONE_MS: i64 = MIN_HIBERNATE_MINUTES as i64 * 60_000;

impl Daemon {
    /// gasho-daemon has started, and no other runs with its state folder: the rows can be made one from now on.
    pub(crate) fn start_merging(self: &Arc<Self>) {
        self.asleep().merge_ready.store(true, Ordering::SeqCst);
        let d = self.clone();
        tokio::spawn(async move { d.merge_accounts_now_read().await });
    }

    /// The accounts of Claude Code were read again. Not while this version is on trial: the one before, which it may go
    /// back to, does not know of rows made one.
    pub(crate) async fn merge_accounts_now_read(self: &Arc<Self>) {
        if self.asleep().merge_ready.load(Ordering::SeqCst) && !self.is_on_trial() {
            self.merge_same_accounts().await;
        }
    }

    /// Makes the rows of Claude Code's accounts that are one account one, as far as their sessions let it.
    pub(crate) async fn merge_same_accounts(self: &Arc<Self>) {
        if self.asleep().merging.swap(true, Ordering::SeqCst) {
            return;
        }
        // What was left when gasho-daemon stopped just after a row was gone.
        for (gone, into) in self.accounts.merged() {
            self.move_sessions(&gone, &into).await;
            self.account_renamed(&gone, &into);
        }
        for (row, keep) in self.accounts.same_claude_accounts().await {
            if self.accounts.default_id(Agent::Claude) == row {
                if let Err(e) = self.accounts.set_default(Agent::Claude, &keep).await {
                    log!("{row} stays the default account of Claude Code {e}");
                    continue;
                }
                self.refresh_claude_cli().await;
            }
            self.move_sessions(&row, &keep).await;
            // Nothing starts with it from here on.
            self.accounts.close(&row, true);
            if self.is_unused(&row).await {
                match self.accounts.finish_merge(&row, &keep).await {
                    Ok(()) => {
                        self.account_renamed(&row, &keep);
                        self.emit_sessions();
                    }
                    Err(e) => log!("the account {row} of Claude Code stays {e}"),
                }
            }
            self.accounts.close(&row, false);
        }
        self.asleep().merging.store(false, Ordering::SeqCst);
    }

    /// Gives the sessions of `row` that can go now to `keep`.
    async fn move_sessions(self: &Arc<Self>, row: &str, keep: &str) {
        let mut moved = false;
        for id in self.sessions_with_account(row) {
            if self.stays(&id) {
                continue;
            }
            if self.move_asleep(&id, row, keep).await {
                moved = true;
            } else if self.cfg.hibernate_after_ms.is_none()
                && self.ready_to_hibernate(&id, LEFT_ALONE_MS).await.is_some()
                && let Some(e) = self.switch_account(&id, keep).await.error
            {
                log!("{} ({id}) stays with the account {row} {e}", self.session_label(&id));
            }
        }
        if moved {
            self.save_managed().await;
            self.emit_sessions();
        }
    }

    /// Gives the hibernated session `id` of `row` to `keep`, to come back with; whether it did. Not while it is coming
    /// back or ending, nor while a Claude Code that a restart cut off may still run with it.
    async fn move_asleep(&self, id: &str, row: &str, keep: &str) -> bool {
        let Some(m) = self.managed().get(id).cloned() else {
            return false;
        };
        let still_open = is_alive(m.pid.0)
            && read_registry(&self.cfg.claude_dir, m.pid)
                .await
                .is_some_and(|r| r.session_id.as_deref() == Some(id));
        let ending = self.asleep().hibernating.lock().unwrap().contains_key(id);
        let cut_off = self.asleep().interrupted.lock().unwrap().contains_key(id);
        if still_open || ending || cut_off {
            return false;
        }
        let trusted = self.trusted_before(row, keep, &m.cwd);
        // In this order, as elsewhere: one that is woken from here on reads the account once it is given.
        let mut mg = self.managed();
        let waking = self.is_waking(id);
        let Some(m) = mg.get_mut(id).filter(|m| {
            let asleep = m.hibernated.as_ref().is_some_and(|h| h.resuming_in.is_none());
            !waking && asleep && m.account.as_deref() == Some(row)
        }) else {
            return false;
        };
        m.account = Some(keep.into());
        m.trusted = trusted;
        true
    }

    /// Whether Claude Code's question about trusting `cwd` is answered with "Yes" as a session of the account `from`
    /// first starts with `to`. Claude Code keeps whom a person trusts by account: where the two are one account, and the
    /// person trusted that folder with `from`, they are not asked again (nor can they be: a session that comes back asks
    /// nothing). Nothing else answers it for them: without this, the session says why it does not come back.
    pub(crate) fn trusted_before(&self, from: &str, to: &str, cwd: &str) -> bool {
        from != to && self.accounts.kept(from) == to && self.accounts.trusted_folder(from, Path::new(cwd))
    }

    /// The session `id` goes on with `account` from now on.
    pub(super) fn give_account(&self, id: &str, account: Option<String>) {
        let Some((had, cwd)) = self.managed().get(id).map(|m| (m.account.clone(), m.cwd.clone())) else {
            return;
        };
        if had == account {
            return;
        }
        let trusted = match (&had, &account) {
            (Some(from), Some(to)) => self.trusted_before(from, to, &cwd),
            _ => false,
        };
        if let Some(m) = self.managed().get_mut(id) {
            m.account = account;
            m.trusted = trusted;
        }
    }

    /// A session of `had` did not come back with `account`: where that is the one kept of the two, it is not tried again
    /// until gasho-daemon starts again.
    pub(super) fn did_not_go(&self, id: &str, had: Option<&str>, account: &str) {
        if had.is_some_and(|h| self.accounts.kept(h) == account) {
            self.asleep().stays.lock().unwrap().insert(id.to_string());
        }
    }

    /// The account a session of `account` comes back with: the one kept, unless it did not come back with that.
    pub(super) fn account_to_wake(&self, id: &str, account: &str) -> String {
        if self.stays(id) {
            account.to_string()
        } else {
            self.accounts.kept(account)
        }
    }

    fn stays(&self, id: &str) -> bool {
        self.asleep().stays.lock().unwrap().contains(id)
    }

    /// Whether nothing uses the row `row`, with every session saved as it is now.
    async fn is_unused(&self, row: &str) -> bool {
        // One that is starting may have been given it before it was closed.
        if self.launched.starting.any() || !self.copies_idle() {
            return false;
        }
        // One started before gasho-daemon kept the account may run with any.
        let used = |d: &Daemon| {
            d.managed().all().any(|m| match &m.account {
                Some(a) => a == row,
                None => m.hibernated.is_none(),
            })
        };
        if used(self) || self.accounts.folder_in_use(row).await {
            return false;
        }
        if let Err(e) = self.try_save_managed().await {
            log!("could not save the sessions; the account {row} of Claude Code stays {e}");
            return false;
        }
        !used(self)
    }
}
