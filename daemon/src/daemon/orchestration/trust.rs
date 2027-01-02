// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A subtask of Claude Code in a folder that the person has not trusted (4rtofl/Gasho.Daemon#611): they are asked
// (SessionInfo.trustRequests), and it starts once their answer (session.trustFolder) comes over the Gasho server.
// Nothing else trusts the folder: neither an argument of the orchestration tools nor the control socket, which the
// session that gives the subtask could call. What waits is kept in a file.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gasho_protocol::{AppFeature, CommandResult, Int, SessionInfo, TrustRequest};
use serde::{Deserialize, Serialize};

use super::super::Daemon;
use super::collect::State;
use super::delegate::{Giver, NotStarted, Pick, other_folder};
use super::handoff::rename_in;
use super::reroute::Given;
use crate::launch::{Trust, error, result};
use crate::log;
use crate::managed::random_hex;
use crate::terminal::replace_private;
use crate::util::{aside, json_error, now_ms};
use crate::worktrees::{add_worktree, remove_worktree};

const FILE: &str = "trusts.json";
const REFUSED: &str = "利用者が、このフォルダーを信頼しないと答えたので、起動していません。フォルダーは未信頼のままです。同じ作業を任せ直さず、どう進めるかを利用者に確かめてください。";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
enum Stage {
    Asked,
    /// The person trusts the folder, and it is being started.
    Starting,
    /// Why, until the session that gave it is told.
    NotStarted(String),
}

/// A subtask that the person is asked about, or was.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Waiting {
    /// The session that gave it, by the id it had then.
    by: String,
    asked: TrustRequest,
    stage: Stage,
    given: Given,
    effort: Option<String>,
}

impl Waiting {
    /// `warnings`: what Claude Code points out of `folder`.
    pub(super) fn new(
        giver: &Giver,
        given: Given,
        effort: Option<String>,
        folder: &str,
        warnings: Vec<String>,
    ) -> Self {
        Waiting {
            by: giver.at.session_id.clone(),
            asked: TrustRequest {
                id: new_id(),
                name: given.name.clone(),
                folder: folder.into(),
                warnings,
                at: Int(now_ms()),
            },
            stage: Stage::Asked,
            given,
            effort,
        }
    }
}

fn new_id() -> String {
    format!("trust-{}", random_hex(8))
}

/// What the session that gave the subtask is told while the person is asked.
pub(super) fn waits_for(folder: &str) -> String {
    format!(
        "利用者が、このフォルダーを Claude Code でまだ信頼していません（{folder}）。利用者が Gasho の画面で「信頼して始める」を選ぶと、起動します"
    )
}

pub(crate) struct Trusts {
    file: PathBuf,
    /// The oldest first.
    kept: Mutex<Vec<Waiting>>,
    /// An app that shows what is asked is connected to the Gasho server.
    shown: AtomicBool,
}

impl Trusts {
    pub(crate) fn new(state_dir: &Path) -> Self {
        let file = state_dir.join(FILE);
        let mut kept: Vec<Waiting> = match std::fs::read(&file) {
            Ok(b) => serde_json::from_slice(&b).unwrap_or_else(|e| {
                log!(
                    "could not read {}; its subtasks do not start {}",
                    file.display(),
                    json_error(&e)
                );
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        // gasho-daemon ended before it had started.
        for w in kept.iter_mut().filter(|w| w.stage == Stage::Starting) {
            w.stage = Stage::Asked;
        }
        Self {
            file,
            kept: Mutex::new(kept),
            shown: AtomicBool::default(),
        }
    }

    fn change<T>(&self, how: impl FnOnce(&mut Vec<Waiting>) -> T) -> T {
        let mut kept = self.kept.lock().unwrap();
        let r = how(&mut kept);
        let text = serde_json::to_string(&*kept).unwrap_or_default();
        if let Err(e) = replace_private(&self.file, &text) {
            log!("could not save {} {e}", self.file.display());
        }
        r
    }

    fn all(&self) -> Vec<Waiting> {
        self.kept.lock().unwrap().clone()
    }

    pub(super) fn ask(&self, w: Waiting) {
        self.change(|all| all.push(w));
    }

    /// Takes the person's answer to `request`: the subtask, unless they answered it before.
    fn answer(&self, request: &str, trust: bool) -> Option<Waiting> {
        self.change(|all| {
            let mut open = all.iter_mut().filter(|w| w.stage == Stage::Asked);
            let w = open.find(|w| w.asked.id == request)?;
            w.stage = if trust {
                Stage::Starting
            } else {
                Stage::NotStarted(REFUSED.into())
            };
            Some(w.clone())
        })
    }

    /// The subtask of `request` started. Gives the session that it is of now, which may not be the one that gave it any
    /// more (hand_on).
    fn started(&self, request: &str) -> Option<String> {
        self.change(|all| {
            let at = all.iter().position(|w| w.asked.id == request)?;
            Some(all.remove(at).by)
        })
    }

    /// The subtask of `request` did not start: the person is asked anew when Claude Code points out something else.
    fn not_started(&self, request: &str, why: &NotStarted) {
        self.change(|all| {
            let Some(w) = all.iter_mut().find(|w| w.asked.id == request) else {
                return;
            };
            match why {
                NotStarted::Untrusted(warnings) => {
                    w.asked.id = new_id();
                    w.asked.warnings = warnings.clone();
                    w.stage = Stage::Asked;
                }
                NotStarted::For(why) => w.stage = Stage::NotStarted(why.clone()),
            }
        });
    }

    /// The account `gone` of Claude Code is `into` now.
    pub(in crate::daemon) fn rename_account(&self, gone: &str, into: &str) {
        let of_it = |w: &Waiting| {
            let mut limits = w.given.rerouted.iter().map(|r| &r.limit);
            limits.any(|l| l.account.as_deref() == Some(gone))
        };
        if !self.all().iter().any(of_it) {
            return;
        }
        self.change(|all| {
            for r in all.iter_mut().flat_map(|w| &mut w.given.rerouted) {
                rename_in(&mut r.limit, gone, into);
            }
        });
    }

    /// Those kept under `from` (Waiting::by) are `to`'s from now on.
    pub(super) fn hand_on(&self, from: &str, to: &str) {
        self.change(|all| {
            for w in all.iter_mut().filter(|w| w.by == from) {
                w.by = to.into();
            }
        });
    }
}

impl Daemon {
    /// What the apps connected to the Gasho server take (app.features).
    pub(crate) fn apps_take(&self, features: &[AppFeature]) {
        let shown = features.contains(&AppFeature::SessionTrustFolder);
        self.trusts.shown.store(shown, Ordering::SeqCst);
    }

    /// Whether the person can be asked now: an app that shows it is open.
    pub(super) fn can_ask_to_trust(&self) -> bool {
        self.hub.connected() && self.trusts.shown.load(Ordering::SeqCst)
    }

    /// The id that the session `id` has now, which /clear changes; none once it is gone.
    fn id_now(&self, id: &str) -> Option<String> {
        let own = self.managed().find(id).map(|m| m.session_id.clone());
        own.or_else(|| self.is_known(id).then(|| id.into()))
    }

    /// What the person is asked about the sessions, as they are sent.
    pub(in crate::daemon) fn with_trust_requests(&self, sessions: &mut [SessionInfo]) {
        let mut asked: HashMap<String, Vec<TrustRequest>> = HashMap::new();
        for w in self.trusts.all().into_iter().filter(|w| w.stage == Stage::Asked) {
            if let Some(by) = self.id_now(&w.by) {
                asked.entry(by).or_default().push(w.asked);
            }
        }
        for i in sessions.iter_mut() {
            i.trust_requests = asked.remove(&i.session_id);
        }
    }

    /// Lets go of what the sessions that are gone gave: it does not start any more. Only once all the sessions kept from
    /// before are loaded, which they are at the first refresh.
    pub(in crate::daemon) fn forget_trusts(&self) {
        let all = self.trusts.all();
        let gone: Vec<&String> = all
            .iter()
            .map(|w| &w.by)
            .filter(|by| self.id_now(by).is_none())
            .collect();
        if !gone.is_empty() {
            self.trusts.change(|all| all.retain(|w| !gone.contains(&&w.by)));
        }
    }

    /// Those that the session `from` gave are `to`'s from now on.
    pub(super) fn hand_on_trusts(&self, from: &str, to: &str) {
        for w in self.trusts.all() {
            if self.id_now(&w.by).as_deref() == Some(from) {
                self.trusts.hand_on(&w.by, to);
            }
        }
    }

    /// The subtasks without a session that wait, or waited, for the person to trust their folder, of those that the
    /// session `me` gave or the one whose work it is being sent: the name of each, and how it goes. `tell`: why one did
    /// not start is told now, which it is once.
    pub(super) fn trusts_of(&self, me: &str, tell: bool) -> Vec<(String, State)> {
        let before = self.handoffs.sending(me);
        let mut all = self.trusts.all();
        all.retain(|w| before.as_ref() == Some(&w.by) || self.id_now(&w.by).as_deref() == Some(me));
        let state = |w: &Waiting| match &w.stage {
            Stage::Asked => State::Waiting(waits_for(&w.asked.folder)),
            Stage::Starting => State::Working,
            Stage::NotStarted(why) => State::Failed(why.clone()),
        };
        let states = all.iter().map(|w| (w.given.name.clone(), state(w))).collect();
        all.retain(|w| matches!(w.stage, Stage::NotStarted(_)));
        if tell && !all.is_empty() {
            let told = |w: &Waiting| all.iter().any(|t| t.asked.id == w.asked.id);
            self.trusts.change(|kept| kept.retain(|w| !told(w)));
        }
        states
    }

    /// session.trustFolder: the person's answer to `request`, which they are asked about the session `id`.
    pub(crate) async fn answer_trust_request(self: &Arc<Self>, id: &str, request: &str, trust: bool) -> CommandResult {
        const OVER: &str = "この確認は、もう終わっています。";
        let by = self.trusts.all().into_iter().find(|w| w.asked.id == request);
        let by = by.and_then(|w| self.id_now(&w.by));
        if by.is_none() || by != self.id_now(id) {
            return error(OVER);
        }
        let Some(w) = self.trusts.answer(request, trust) else {
            return error(OVER);
        };
        self.emit_sessions();
        let (name, folder) = (aside(&w.given.name), &w.asked.folder);
        if !trust {
            log!(
                "the person did not trust {folder}; the subtask {name} of {} does not start",
                w.by
            );
            return result(true);
        }
        log!("the person trusts {folder}, for the subtask {name} of {}", w.by);
        let r = match self.start_trusted(&w).await {
            Ok((giver, new, warning)) => {
                // The work of the session that gave it was handed on meanwhile.
                if let Some(by) = self.trusts.started(request).filter(|by| *by != w.by) {
                    self.give_to(std::slice::from_ref(&new), &by).await;
                }
                log!("{giver} gave the subtask {new} ({name})");
                CommandResult {
                    session_id: Some(new),
                    warning,
                    ..result(true)
                }
            }
            Err(why) => {
                self.trusts.not_started(request, &why);
                let why = match why {
                    NotStarted::Untrusted(_) => "Claude Code がこのフォルダーについて示す注意書きが、確かめたときから変わったので、信頼していません。新しい注意書きを確かめて、もう一度答えてください。".into(),
                    NotStarted::For(why) => why,
                };
                log!("the subtask {name} of {} did not start: {}", w.by, aside(&why));
                error(why)
            }
        };
        self.emit_sessions();
        r
    }

    /// Starts `w`, whose folder the person trusts, as it was given: the session that gives it, that of the subtask, and
    /// what was not as asked. The session that gives it must still go there without asking the person (other_folder): it
    /// did as it gave it, in the widest Access, so that the subtask is kept to the same.
    async fn start_trusted(self: &Arc<Self>, w: &Waiting) -> Result<(String, String, Option<String>), NotStarted> {
        const CHANGED: &str = "確かめたフォルダーが、別の場所に変わっています。もう一度任せてください。";
        let go = || {
            let here = self.trusts.all().into_iter().find(|o| o.asked.id == w.asked.id);
            here.and_then(|o| self.id_now(&o.by))
                .ok_or_else(|| "任せたセッションが終わったので、起動していません。".to_string())
        };
        let giver = self.giver(&go()?).await?;
        let folder = &w.asked.folder;
        if other_folder(&giver, folder).await?.as_ref() != Some(folder) {
            return Err(CHANGED.to_string().into());
        }
        let giver = Giver {
            elsewhere: true,
            ..giver
        };
        let given = &w.given;
        let made = match (&given.branch, &given.base) {
            (Some(name), Some(base)) => {
                let _one = self.subtasks.worktrees.lock().await;
                Some(add_worktree(Path::new(folder), name, Some(base)).await?)
            }
            _ => None,
        };
        let p = Pick {
            offer: self.offer_for(&given.on),
            effort: w.effort.clone(),
            fixed: None,
            rerouted: Vec::new(),
            limit: None,
        };
        let started = if made.as_ref().is_none_or(|m| m.cwd == Path::new(&given.cwd)) {
            let trust = Trust::Shown(w.asked.warnings.clone());
            self.start_subtask_in(&giver, given.clone(), &p, trust, &|| go().map(|_| ()))
                .await
        } else {
            Err(CHANGED.to_string().into())
        };
        if started.is_err()
            && let Some(m) = &made
            && let Err(left) = remove_worktree(&m.worktree, true, true).await
        {
            log!(
                "left the worktree of a subtask that did not start: {left}",
                left = aside(&left)
            );
        }
        let (new, warning) = started?;
        Ok((giver.at.session_id, new, warning))
    }
}

#[cfg(test)]
mod tests;
