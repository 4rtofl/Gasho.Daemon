// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Whether a session's screen tool may use a Senju (the Beta feature senju, 4rtofl/Gasho.Epic#782): decided here, in
// one place, for every agent. `Access::decide` looks, in this order, at
//   1. the Senju: stopped, waiting for the person, or not connected -> refused;
//   2. its policy "off" -> refused;
//   3. its policy lets the call go without asking ("operate", or "view" for viewing) -> it goes;
//   4. the session's grant has the level -> it goes;
//   5. the person refused that level in this session -> refused, not asked again;
//   6. else the person is asked (a question with `screen`); a question already open for the same is waited on.
// The grants are kept in memory only (SessionInfo.screenGrants tells them), and only the person's operations that the
// Gasho server relays make them (an answer to a question, screen.grant) or take them away (screen.revoke). Nothing of
// the control socket does: it only calls the tools. They go when the session ends, at screen.revoke, when another
// session is given the Senju to operate (senju's `operator`), when the Senju stops (or is off, or taken away), and
// when gasho-daemon restarts. The Gasho server checks every call again against what it recorded itself
// (Gasho.Hub's docs/senju.md), and refuses it with "notAllowed" when it has no record: after gasho-daemon connected
// again, it has none, and the session's grant is dropped and the person asked again (forget_device).
use std::collections::{BTreeMap, HashMap, HashSet};

use gasho_protocol::{
    Int, PermissionDecision, PermissionRequestInfo, ScreenAsk, ScreenCommand, ScreenGrant, ScreenLevel, ScreenRefusal,
    ScreenRefusalKind, ScreenSession, SenjuInfo, SenjuPolicy,
};
use tokio::sync::oneshot;

use crate::managed::random_uuid;

/// How the id of a question asked here starts: an answer to it (permission.answer) is this module's.
pub const QUESTION_PREFIX: &str = "screen-";

/// The tool name the questions show.
pub const QUESTION_TOOL: &str = "Gasho の画面の道具";

/// The level a command needs: screenshot and zoom view, the rest operate.
pub fn level_of(c: &ScreenCommand) -> ScreenLevel {
    match c {
        ScreenCommand::Screenshot { .. } | ScreenCommand::Zoom { .. } => ScreenLevel::View,
        _ => ScreenLevel::Operate,
    }
}

/// The level in Gasho's words: 見る, 操作する.
pub fn level_words(level: ScreenLevel) -> &'static str {
    match level {
        ScreenLevel::View => "見る",
        ScreenLevel::Operate | ScreenLevel::Unrecognized => "操作する",
    }
}

/// What "always" gives, in Gasho's words (PermissionRequestInfo.always).
fn always_words(level: ScreenLevel, holder: bool) -> String {
    if holder {
        "このセッションのあいだ、画面を操作する（ほかのセッションから移す）".into()
    } else {
        format!("このセッションのあいだ、画面を{}", level_words(level))
    }
}

pub fn refusal(kind: ScreenRefusalKind, reason: impl Into<String>) -> ScreenRefusal {
    ScreenRefusal {
        kind,
        reason: reason.into(),
    }
}

/// What a call is told while the person has not answered yet.
pub fn waiting_reason(device: &str, level: ScreenLevel) -> String {
    format!(
        "Gasho のアプリで、{device}の画面を{}かを利用者に聞いています。まだ答えがありません。答えが来たら Gasho がこのセッションに知らせるので、それまでほかの作業を進めるか、待ってからもう一度呼んでください。",
        level_words(level)
    )
}

/// How the person answered a question, as a call waiting on it is told.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    /// This call only: the question's id goes with it (screen.request's permissionId).
    Once(String),
    /// From now on in this session (the grant is made).
    Always,
    /// Refused, with what the person wrote.
    Denied(Option<String>),
    /// The question went without an answer (the session ended, the Senju stopped, …): why.
    Gone(ScreenRefusal),
}

/// A question asked of the person.
struct Asked {
    info: PermissionRequestInfo,
    session_id: String,
    device: String,
    level: ScreenLevel,
    holder: bool,
    waiting: Vec<oneshot::Sender<Answer>>,
}

/// What decide says of a call.
#[derive(Debug)]
pub enum Decision {
    Refused(ScreenRefusal),
    /// It goes, with the id of a question answered "allow" for it, when it goes on that.
    Go(Option<String>),
    /// The person is asked (question `id`; `new`: just now): the answer comes on `answer`.
    Ask {
        id: String,
        new: bool,
        answer: oneshot::Receiver<Answer>,
    },
}

/// The Senjus as the Gasho server last told, the sessions' grants, what the person refused, and the questions open.
#[derive(Default)]
pub struct Access {
    devices: Vec<SenjuInfo>,
    /// session -> Senju -> the level granted, with the Senju's name then.
    grants: HashMap<String, BTreeMap<String, (ScreenLevel, String)>>,
    /// (session, Senju, level) the person refused in this session.
    denied: HashSet<(String, String, ScreenLevel)>,
    /// The questions open, by id, in the order they were asked.
    asked: indexmap::IndexMap<String, Asked>,
    /// (session, Senju, level): the id of a question answered "allow" after its call stopped waiting, for the next
    /// call to go on it once.
    spare: HashMap<(String, String, ScreenLevel), String>,
}

/// What a change of the Senjus took away: the sessions whose grants or questions changed.
#[derive(Debug, Default, PartialEq)]
pub struct Changed {
    pub sessions: Vec<String>,
}

impl Access {
    pub fn devices(&self) -> &[SenjuInfo] {
        &self.devices
    }

    pub fn device(&self, id: &str) -> Option<&SenjuInfo> {
        self.devices.iter().find(|d| d.id == id)
    }

    /// The Senju a call names, or the only one there is.
    pub fn pick(&self, device: Option<&str>) -> Result<&SenjuInfo, String> {
        match device.filter(|d| !d.is_empty()) {
            Some(id) => self
                .devices
                .iter()
                .find(|d| d.id == id || d.name == id)
                .ok_or_else(|| format!("端末「{id}」は Gasho に登録されていません。screen_devices で一覧を見て、id を device に渡します。")),
            None => match self.devices.as_slice() {
                [] => Err("Gasho に登録された Senju（画面を見せる端末）がありません。利用者に、Gasho.Senju を入れた機械を Gasho の端末として登録してもらいます。".into()),
                [one] => Ok(one),
                _ => Err("Senju が 2 つ以上あります。screen_devices で一覧を見て、使う端末の id を device に渡します。".into()),
            },
        }
    }

    /// The level this session was granted on this Senju.
    pub fn granted(&self, session_id: &str, device: &str) -> Option<ScreenLevel> {
        self.grants.get(session_id)?.get(device).map(|(l, _)| *l)
    }

    /// The session's grants, as SessionInfo.screenGrants tells them.
    pub fn grants_of(&self, session_id: &str) -> Option<Vec<ScreenGrant>> {
        let g = self.grants.get(session_id).filter(|g| !g.is_empty())?;
        Some(
            g.iter()
                .map(|(device, (level, name))| ScreenGrant {
                    device: device.clone(),
                    device_name: name.clone(),
                    level: *level,
                })
                .collect(),
        )
    }

    /// The questions open for the session, as its permissionRequests show them.
    pub fn questions_of(&self, session_id: &str) -> Vec<PermissionRequestInfo> {
        self.asked
            .values()
            .filter(|a| a.session_id == session_id)
            .map(|a| a.info.clone())
            .collect()
    }

    /// The sessions with grants or questions (to find those that ended).
    pub fn sessions(&self) -> HashSet<String> {
        self.grants
            .keys()
            .cloned()
            .chain(self.asked.values().map(|a| a.session_id.clone()))
            .chain(self.denied.iter().map(|(s, _, _)| s.clone()))
            .collect()
    }

    /// Decides a call of `session` (`me`: as the Gasho server names it) on `device` at `level` (see the top).
    pub fn decide(&mut self, me: &ScreenSession, device: &str, level: ScreenLevel, now: i64) -> Decision {
        let Some(d) = self.device(device).cloned() else {
            return Decision::Refused(refusal(
                ScreenRefusalKind::Offline,
                "この端末は Gasho に登録されていません。screen_devices で一覧を見ます。",
            ));
        };
        // 1. The Senju itself.
        if d.stopped == Some(true) {
            return Decision::Refused(refusal(
                ScreenRefusalKind::Stopped,
                format!(
                    "{}の Senju は、止めるスイッチで止められています。利用者が戻すまで、画面は使えません。もう一度呼ばずに、利用者に伝えます。",
                    d.name
                ),
            ));
        }
        if let Some(what) = d.needs_human.as_deref() {
            return Decision::Refused(refusal(
                ScreenRefusalKind::NeedsHuman,
                format!(
                    "{}は、人の操作を待っています（{what}）。自分ではやり直さず、利用者にこの操作を頼みます。",
                    d.name
                ),
            ));
        }
        if !d.connected {
            return Decision::Refused(refusal(
                ScreenRefusalKind::Offline,
                format!(
                    "{}の Senju が Gasho につながっていません。利用者に、その機械で Senju が動いているかを確かめてもらいます。",
                    d.name
                ),
            ));
        }
        // 2, 3. Its policy.
        match d.policy {
            SenjuPolicy::Off => {
                return Decision::Refused(refusal(
                    ScreenRefusalKind::Policy,
                    format!(
                        "{}は、Gasho の端末の設定で「使わせない」になっています。使うには、利用者に設定を変えてもらいます。",
                        d.name
                    ),
                ));
            }
            SenjuPolicy::Operate => return Decision::Go(None),
            SenjuPolicy::View if level == ScreenLevel::View => return Decision::Go(None),
            _ => {}
        }
        // 4. The session's grant.
        if self.granted(&me.session_id, device).is_some_and(|g| g >= level) {
            return Decision::Go(None);
        }
        // 5. Refused in this session: operating includes viewing, so a refusal to view refuses operating too.
        let refused = |l: ScreenLevel| self.denied.contains(&(me.session_id.clone(), device.to_string(), l));
        if refused(level) || (level == ScreenLevel::Operate && refused(ScreenLevel::View)) {
            return Decision::Refused(refusal(
                ScreenRefusalKind::Denied,
                format!(
                    "このセッションでは、利用者が{}の画面を{}ことを断りました。もう一度聞くことはしないので、画面を使わずに進めるか、利用者に頼みます。",
                    d.name,
                    level_words(level)
                ),
            ));
        }
        // An "allow" that came after its call stopped waiting: this call goes on it.
        if let Some(id) = self.spare.remove(&(me.session_id.clone(), device.to_string(), level)) {
            return Decision::Go(Some(id));
        }
        // 6. Ask, or wait on the same question.
        let (tx, rx) = oneshot::channel();
        if let Some((id, a)) = self
            .asked
            .iter_mut()
            .find(|(_, a)| a.session_id == me.session_id && a.device == device && a.level == level)
        {
            a.waiting.push(tx);
            return Decision::Ask {
                id: id.clone(),
                new: false,
                answer: rx,
            };
        }
        // Operating: another session may operate it now; the question is whether to move it here.
        let holder = d
            .operator
            .clone()
            .filter(|o| level == ScreenLevel::Operate && !(o.session_id == me.session_id && o.machine == me.machine));
        let id = format!("{QUESTION_PREFIX}{}", random_uuid());
        let summary = match &holder {
            Some(h) => format!(
                "{}の画面を操作する（いまは「{}」が操作できます）",
                d.name,
                h.name.as_deref().unwrap_or(&h.session_id)
            ),
            None => format!("{}の画面を{}", d.name, level_words(level)),
        };
        let info = PermissionRequestInfo {
            always: Some(always_words(level, holder.is_some())),
            answer_as_message: None,
            at: Int(now),
            id: id.clone(),
            input: String::new(),
            plan: None,
            questions: None,
            screen: Some(ScreenAsk {
                device: device.to_string(),
                device_name: d.name.clone(),
                holder: holder.clone(),
                level,
            }),
            summary: Some(summary),
            tool_name: QUESTION_TOOL.into(),
            unanswerable: None,
        };
        self.asked.insert(
            id.clone(),
            Asked {
                info,
                session_id: me.session_id.clone(),
                device: device.to_string(),
                level,
                holder: holder.is_some(),
                waiting: vec![tx],
            },
        );
        Decision::Ask {
            id,
            new: true,
            answer: rx,
        }
    }

    /// Whether `id` is a question asked here, and of which session.
    pub fn question(&self, id: &str) -> Option<(&str, &str, ScreenLevel)> {
        self.asked
            .get(id)
            .map(|a| (a.session_id.as_str(), a.device.as_str(), a.level))
    }

    /// The person's answer to a question (permission.answer, relayed by the Gasho server). Its calls that still wait
    /// are told; when none does any more, an "allow" is kept for the next call (spare). Err: why it cannot be taken.
    /// Ok: whether a call still waited on it.
    pub fn answer(
        &mut self,
        session_id: &str,
        id: &str,
        decision: PermissionDecision,
        message: Option<String>,
    ) -> Result<bool, String> {
        let Some(a) = self.asked.get(id) else {
            return Err("この確認には、すでに答えられています。".into());
        };
        if a.session_id != session_id {
            return Err("この確認は、このセッションのものではありません。".into());
        }
        if decision == PermissionDecision::Allow && a.holder {
            return Err(
                "ほかのセッションが操作している端末なので、この 1 回だけは許せません。「このセッションのあいだ」で移すか、断ります。"
                    .into(),
            );
        }
        if decision == PermissionDecision::Unrecognized {
            return Err("この答え方は、この版の gasho-daemon には分かりません。".into());
        }
        let a = self.asked.shift_remove(id).expect("found above");
        let answer = match decision {
            PermissionDecision::Allow => Answer::Once(id.to_string()),
            PermissionDecision::Always => {
                self.grant(&a.session_id, &a.device, a.level);
                Answer::Always
            }
            PermissionDecision::Deny | PermissionDecision::Unrecognized => {
                self.denied.insert((a.session_id.clone(), a.device.clone(), a.level));
                Answer::Denied(message.filter(|m| !m.trim().is_empty()))
            }
        };
        let mut waited = false;
        for w in a.waiting {
            waited |= w.send(answer.clone()).is_ok();
        }
        if !waited && let Answer::Once(id) = &answer {
            self.spare
                .insert((a.session_id.clone(), a.device.clone(), a.level), id.clone());
        }
        Ok(waited)
    }

    /// Lets the session use the Senju at `level` (an answer "always", screen.grant): a grant only rises (operate has
    /// view in it). A refusal of it in this session is forgotten.
    pub fn grant(&mut self, session_id: &str, device: &str, level: ScreenLevel) {
        let name = self.device(device).map(|d| d.name.clone()).unwrap_or_default();
        let g = self.grants.entry(session_id.to_string()).or_default();
        let e = g.entry(device.to_string()).or_insert((level, name.clone()));
        if level > e.0 {
            *e = (level, name);
        }
        self.denied
            .retain(|(s, d, l)| !(s == session_id && d == device && *l <= level));
        // The questions it answers: their calls go.
        let answered: Vec<String> = self
            .asked
            .iter()
            .filter(|(_, a)| a.session_id == session_id && a.device == device && a.level <= level)
            .map(|(id, _)| id.clone())
            .collect();
        for id in answered {
            if let Some(a) = self.asked.shift_remove(&id) {
                for w in a.waiting {
                    let _ = w.send(Answer::Always);
                }
            }
        }
    }

    /// Takes the session's grant of the Senju back (screen.revoke), and what it may still use of an "allow": its next
    /// call is asked for again. What the person refused stays refused.
    pub fn revoke(&mut self, session_id: &str, device: &str) -> bool {
        let had = self
            .grants
            .get_mut(session_id)
            .is_some_and(|g| g.remove(device).is_some());
        self.grants.retain(|_, g| !g.is_empty());
        self.spare.retain(|(s, d, _), _| !(s == session_id && d == device));
        had
    }

    /// The Gasho server has no record of the person's leave for this session's calls on the Senju ("notAllowed": it
    /// connected again, or forgot it): gasho-daemon forgets it too, and asks again.
    pub fn forget_device(&mut self, session_id: &str, device: &str) {
        self.revoke(session_id, device);
    }

    /// The session ended: its grants, refusals and questions go (the calls waiting are told why).
    pub fn end_session(&mut self, session_id: &str) -> bool {
        let mut changed = self.grants.remove(session_id).is_some();
        let before = self.denied.len();
        self.denied.retain(|(s, _, _)| s != session_id);
        changed |= before != self.denied.len();
        self.spare.retain(|(s, _, _), _| s != session_id);
        changed |= self.drop_questions(
            |a| a.session_id == session_id,
            &refusal(ScreenRefusalKind::Failed, "セッションが終わりました。"),
        );
        changed
    }

    fn drop_questions(&mut self, which: impl Fn(&Asked) -> bool, why: &ScreenRefusal) -> bool {
        let ids: Vec<String> = self
            .asked
            .iter()
            .filter(|(_, a)| which(a))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            if let Some(a) = self.asked.shift_remove(id) {
                for w in a.waiting {
                    let _ = w.send(Answer::Gone(why.clone()));
                }
            }
        }
        !ids.is_empty()
    }

    /// The Senjus as the Gasho server tells them now (senju). Every grant of a Senju that stopped, is "off" or is no
    /// longer registered goes, and its questions with it. A grant to operate a Senju that another session operates now
    /// (its operator) becomes one to view, as the Gasho server's record does. `machine`: this gasho-daemon's id.
    pub fn set_devices(&mut self, devices: Vec<SenjuInfo>, machine: &str) -> Changed {
        let gone: HashSet<String> = self
            .devices
            .iter()
            .map(|d| d.id.clone())
            .chain(self.grants.values().flat_map(|g| g.keys().cloned()))
            .filter(|id| {
                devices
                    .iter()
                    .find(|d| &d.id == id)
                    .is_none_or(|d| d.stopped == Some(true) || d.policy == SenjuPolicy::Off)
            })
            .collect();
        self.devices = devices;
        let mut changed = HashSet::new();
        for (session, g) in self.grants.iter_mut() {
            let before = g.clone();
            g.retain(|device, _| !gone.contains(device));
            for (device, (level, _)) in g.iter_mut() {
                let held_elsewhere = self
                    .devices
                    .iter()
                    .find(|d| &d.id == device)
                    .and_then(|d| d.operator.as_ref())
                    .is_some_and(|o| !(o.machine == machine && &o.session_id == session));
                if *level == ScreenLevel::Operate && held_elsewhere {
                    *level = ScreenLevel::View;
                }
            }
            if *g != before {
                changed.insert(session.clone());
            }
        }
        self.grants.retain(|_, g| !g.is_empty());
        self.spare.retain(|(_, d, _), _| !gone.contains(d));
        let asked_gone: Vec<String> = self
            .asked
            .values()
            .filter(|a| gone.contains(&a.device))
            .map(|a| a.session_id.clone())
            .collect();
        let why = refusal(
            ScreenRefusalKind::Stopped,
            "端末が止められたか、使わせない設定になったか、登録を外されたため、確認を取り下げました。",
        );
        self.drop_questions(|a| gone.contains(&a.device), &why);
        changed.extend(asked_gone);
        let mut sessions: Vec<String> = changed.into_iter().collect();
        sessions.sort();
        Changed { sessions }
    }

    /// The questions of a session whose calls stopped waiting: their sessions are told when they are answered.
    pub fn open_questions(&self) -> usize {
        self.asked.len()
    }
}

#[cfg(test)]
mod tests;
