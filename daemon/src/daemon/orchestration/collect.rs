// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// orchestration_collect: how the subtasks a session gave go, and what they answered. They are found by the sessions'
// own records (who launched each, and what it is kept to as a subtask), so a call after gasho-daemon started again goes
// on where the one before it ended.
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use gasho_protocol::{AgentKind, PermissionRequestInfo, SessionInfo, SessionStatus};
use gasho_wasm_host::core::Message;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::super::Daemon;
use super::reroute::passed;
use crate::js;
use crate::managed::is_alive;
use crate::orchestration::access::Subtask;
use crate::orchestration::{COLLECT, Collect, WaitFor};
use crate::sessions::{read_registry, session_status};
use crate::util::{clip, now_ms};
use crate::wasm_plugins::messages::joined;
use crate::worktrees::changes_since;

/// How often the sessions are looked at while a call waits.
pub(super) const LOOK_EVERY: Duration = Duration::from_secs(1);
/// How much of the replies one answer has, in characters: an agent cuts a tool's answer that is longer than what it
/// takes (Codex at some 10,000 tokens). They share it, but each has at least the second.
const REPLIES: usize = 12_000;
const REPLY_AT_LEAST: usize = 1_500;
/// One that has not answered is taken to have stopped once nothing has happened in it for this long: its turn may be
/// about to start.
const SILENT_MS: i64 = 30_000;
/// Whether the person stopped it is not told: Codex marks a turn that stopped with its app-server alike.
const CUT: &str = "ターンが途中で中断され、作業は終わっていません。利用者が止めた場合もあるので、やり直す前に、利用者に確かめてください。reply があれば、中断するまでの途中の返答です。";
const REFUSED: &str = "利用者が許可（または質問への答え）を断り、そのあとの返答がないまま止まりました。作業は終わっていません。やり直す前に、利用者に確かめてください。reply があれば、断られるまでの途中の返答です。";
/// How much of the error that a turn ended with is told: it may be a whole page that a server answered with.
pub(super) const MAX_ERROR: usize = 500;

/// How a subtask goes.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum State {
    Working,
    /// It goes on once the person has answered this.
    Waiting(String),
    /// Its turn ended, with this reply.
    Done(String),
    /// Its turn was cut before its end, for this reason, with this reply until then.
    Cut(String, Option<String>),
    Failed(String),
}

/// What the person is asked, in short.
fn asked(r: &PermissionRequestInfo) -> String {
    let summary = r.summary.as_deref().unwrap_or_default();
    match &r.questions {
        Some(q) => {
            let all: Vec<&str> = q.iter().map(|q| q.question.as_str()).collect();
            format!("質問：{}", all.join(" / "))
        }
        None if r.plan.is_some() => "計画の承認を求めています".into(),
        None if summary.is_empty() => format!("{} を使う許可を求めています", r.tool_name),
        None => format!("{} を使う許可を求めています：{summary}", r.tool_name),
    }
}

/// How the session goes, as far as its status says; none when its turn ended, or has not begun.
pub(super) fn state_of(info: &SessionInfo) -> Option<State> {
    if let Some(r) = info.permission_requests.as_ref().and_then(|r| r.first()) {
        return Some(State::Waiting(asked(r)));
    }
    match info.status {
        SessionStatus::Waiting => Some(State::Waiting(
            info.waiting_for
                .clone()
                .unwrap_or_else(|| "利用者の答えを待っています".into()),
        )),
        // `gasho-daemon session wait`: it goes on by itself.
        SessionStatus::Idle if info.awaiting.is_none() && info.pending_inputs.is_none_or(|n| n.0 == 0) => None,
        _ => Some(State::Working),
    }
}

/// How a session whose status says nothing goes, by what was said in it, each message as it was said: its reply is the
/// last one, without what the agent said on the way to it.
pub(super) fn state_by(said: &[Message], last_activity_at: i64, now: i64) -> State {
    let mut said = said.iter().map(|m| (m.role.as_str(), js::trim(&m.text)));
    match said.rfind(|(_, text)| !text.is_empty()) {
        Some(("assistant", reply)) => State::Done(reply.into()),
        _ if now - last_activity_at < SILENT_MS => State::Working,
        _ => State::Failed(
            "返答がないまま止まっています。Gasho の画面で、このセッションの様子を確かめてください。".into(),
        ),
    }
}

/// Whether the agent said nothing from `at` (ms) on. What it said before it asked for what was refused is no answer.
fn is_silent_since(said: &[Message], at: i64) -> bool {
    !said
        .iter()
        .any(|m| m.role == "assistant" && m.at.is_some_and(|t| t as i64 >= at))
}

/// What is told at once of a reply of the session `id`, `max` characters of it, and how the rest of it is read, if it is
/// longer: its beginning and its end, or what comes after its first `from` characters.
fn part_of(reply: &str, from: Option<usize>, max: usize, id: &str) -> (String, Option<String>) {
    let all = reply.chars().count();
    let part = |from: usize, max: usize| -> String { reply.chars().skip(from).take(max).collect() };
    let read_on = |from: usize| {
        let call = json!({ "sessions": [id], "replyFrom": from });
        format!("続きは、{COLLECT} に {call} を渡すと読めます。")
    };
    match from {
        None if all <= max => (reply.into(), None),
        None => {
            let (begins, ends, left) = (max / 2, max - max / 2, all - max);
            let told = format!(
                "{}\n\n（…ここで {left} 文字を省いています…）\n\n{}",
                part(0, begins),
                part(all - ends, ends)
            );
            let cut = format!(
                "長いので、全 {all} 文字のうち、途中の {left} 文字を省いています。{}",
                read_on(begins)
            );
            (told, Some(cut))
        }
        Some(from) => {
            let to = from.saturating_add(max);
            let cut = (to < all).then(|| format!("全 {all} 文字のうち、{to} 文字目までです。{}", read_on(to)));
            (part(from, max), cut)
        }
    }
}

impl Daemon {
    /// What the session `id` is kept to, as a subtask that another session gave or as one that went on with another's
    /// work.
    pub(super) fn kept_to(&self, id: &str) -> Option<Subtask> {
        let own = self.managed().get(id).and_then(|m| m.subtask.clone());
        own.or_else(|| self.codex.subtask(id))
            .or_else(|| self.acp_of(id).and_then(|a| a.subtask(id)))
    }

    /// What the session `id` is kept to, as a subtask that another session gave.
    pub(super) fn subtask_of(&self, id: &str) -> Option<Subtask> {
        self.kept_to(id).filter(|k| !k.commander)
    }

    /// The subtasks that the session `me` gave, oldest first, with what each is kept to. Of one that went on in another
    /// session after a usage limit, that one.
    pub(super) fn subtasks_of(&self, me: &str) -> Vec<(SessionInfo, Subtask)> {
        let mut found = self.given_by(me);
        found.retain(|(i, _)| self.reroutes.now(&i.session_id) == i.session_id);
        found.sort_by_key(|(i, _)| i.started_at.map_or(0, |t| t.0));
        found
    }

    /// The sessions of all the subtasks that the session `me` gave, or the one whose work it is being sent, with what
    /// each is kept to.
    pub(super) fn given_by(&self, me: &str) -> Vec<(SessionInfo, Subtask)> {
        let before = self.handoffs.sending(me);
        let gave = |by: &str| {
            by == me
                || before.as_deref() == Some(by)
                // It had another id before /clear.
                || self.managed().find(by).is_some_and(|m| m.session_id == me)
        };
        self.plugin_sessions()
            .into_iter()
            .filter(|i| i.launched_by.as_ref().is_some_and(|p| gave(&p.session_id)))
            .filter_map(|i| {
                let kept = self.subtask_of(&i.session_id)?;
                Some((i, kept))
            })
            .collect()
    }

    /// Whether the session `id`, whose turn ended, said nothing more once the person had refused what it asked for. Also
    /// when what was said in it cannot be read: the person is asked then.
    pub(super) async fn was_refused(self: &Arc<Self>, id: &str) -> bool {
        let Some(at) = self.reroutes.given(id).and_then(|g| g.refused_at) else {
            return false;
        };
        is_silent_since(&self.said_in(id, REPLIES).await.unwrap_or_default(), at)
    }

    /// Whether the session `id` of Claude Code has yet to end the turn of the input sent to it last. Its status, as last
    /// read, is that from before the turn while the input is typed and for a moment after: what was said last is then the
    /// reply of the turn before, or something said on the way (4rtofl/Gasho.Daemon#622).
    async fn is_yet_to_end(self: &Arc<Self>, id: &str) -> bool {
        let (pid, sent_at) = {
            let m = self.managed();
            if m.is_typing(id) {
                return true;
            }
            let (Some(s), Some(at)) = (m.get(id), m.sent_at(id)) else {
                return false;
            };
            (s.pid, at)
        };
        if !is_alive(pid.0) {
            return false;
        }
        let Some(reg) = read_registry(&self.cfg.claude_dir, pid).await else {
            return false;
        };
        match session_status(None, Some(&reg)) {
            SessionStatus::Busy | SessionStatus::Waiting => true,
            // Not for longer: some begin no turn, such as /rename.
            _ => reg.status_at.is_some_and(|at| (at as i64) < sent_at) && now_ms() - sent_at < SILENT_MS,
        }
    }

    /// How the session goes whose status says nothing (state_of): how its last turn ended, or that it goes on after a
    /// usage limit or has yet to begin.
    pub(super) async fn state_at_end(self: &Arc<Self>, info: &SessionInfo) -> State {
        let id = &info.session_id;
        if self.is_yet_to_end(id).await {
            return State::Working;
        }
        if let Some(s) = self.after_limit(id).await {
            return s;
        }
        let said = match self.each_said_in(id, REPLIES).await {
            Ok(said) => said,
            Err(e) => return State::Failed(e),
        };
        let until_then = || {
            let last = joined(said.iter().cloned()).pop();
            last.filter(|m| m.role == "assistant").map(|m| m.text)
        };
        if self.was_refused(id).await {
            return State::Cut(REFUSED.into(), until_then());
        }
        if self.was_turn_cut(id).await {
            return State::Cut(CUT.into(), until_then());
        }
        if let Some(error) = self.turn_error(id).await {
            let why = format!(
                "ターンがエラーで終わり、作業は終わっていません（エラー：{}）。reply があれば、エラーになるまでの途中の返答です。",
                clip(&error, MAX_ERROR)
            );
            // Claude Code has the error as the last of what it said.
            let own = |t: String| t.strip_suffix(error.trim()).unwrap_or(&t).trim_end().to_string();
            return State::Cut(why, until_then().map(own).filter(|t| !t.is_empty()));
        }
        let since = info.last_activity_at.or(info.started_at).map_or(0, |t| t.0);
        state_by(&said, since, now_ms())
    }

    /// Waits until each of the subtasks asked for has ended (or one, by Collect::wait_for), one waits for the person, or
    /// the time is up, and says how each goes.
    pub(super) async fn collect(self: &Arc<Self>, me: &str, call: Collect) -> Result<Value, String> {
        if call.reply_from.is_some() && call.sessions.as_ref().is_none_or(|ids| ids.len() != 1) {
            return Err("replyFrom は、sessions に ID を 1 つだけ渡したときに使えます。".into());
        }
        let longest = self.longest_wait(me);
        let wait = call
            .wait_seconds
            .map_or(longest, |s| longest.min(Duration::from_secs(s)));
        let until = Instant::now() + wait;
        let me = self.parent_at(me).map_or_else(|| me.to_string(), |p| p.session_id);
        // What each that has ended answered: read once.
        let mut ended: HashMap<String, State> = HashMap::new();
        // Those that did not start, and those still starting, have no session to ask for.
        let all = call.sessions.is_none();
        let givers = [Some(me.clone()), self.handoffs.sending(&me)];
        let givers = || givers.iter().flatten();
        loop {
            // Before the sessions: one that starts meanwhile is looked for once more.
            let starting = all && givers().any(|by| self.subtasks.starting(by));
            let trusts = if all { self.trusts_of(&me, false) } else { Vec::new() };
            let mut found = self.subtasks_of(&me);
            if let Some(ids) = &call.sessions {
                let ids: Vec<String> = ids.iter().map(|id| self.reroutes.now(id)).collect();
                let given = |id: &String| found.iter().any(|(i, _)| i.session_id == *id);
                if let Some(other) = ids.iter().find(|id| !given(id)) {
                    return Err(format!("このセッションが任せたサブタスクではありません：{other}"));
                }
                found.retain(|(i, _)| ids.contains(&i.session_id));
            }
            let mut states = Vec::new();
            for (info, _) in &found {
                let id = &info.session_id;
                let state = match (state_of(info), ended.get(id).cloned()) {
                    (Some(s), _) => {
                        ended.remove(id);
                        s
                    }
                    (None, Some(s)) => s,
                    (None, None) => {
                        let s = self.state_at_end(info).await;
                        if s != State::Working {
                            ended.insert(id.clone(), s.clone());
                        }
                        s
                    }
                };
                states.push(state);
            }
            let failed = all && givers().any(|by| self.subtasks.failed(by));
            let every = || states.iter().chain(trusts.iter().map(|(_, s)| s));
            let waits = every().any(|s| matches!(s, State::Waiting(_)));
            let working = starting || every().any(|s| *s == State::Working);
            let one_ended = failed || every().any(|s| *s != State::Working);
            let over = !working || (call.wait_for == WaitFor::Any && one_ended);
            if waits || over || Instant::now() >= until {
                let mut unstarted = Vec::new();
                if all {
                    for (name, error) in givers().flat_map(|by| self.subtasks.take_unstarted(by)) {
                        unstarted.push((name, error.map_or(State::Working, State::Failed)));
                    }
                    unstarted.extend(self.trusts_of(&me, true));
                }
                return Ok(told(&found, states, unstarted, call.reply_from).await);
            }
            tokio::time::sleep_until(until.min(Instant::now() + LOOK_EVERY)).await;
        }
    }
}

/// orchestration_collect's answer. `unstarted`: the subtasks without a session, which are never State::Done nor
/// State::Cut. `from`: how much of the reply was read before (Collect::reply_from).
async fn told(
    found: &[(SessionInfo, Subtask)],
    states: Vec<State>,
    unstarted: Vec<(String, State)>,
    from: Option<usize>,
) -> Value {
    let replies = states
        .iter()
        .filter(|s| matches!(s, State::Done(_) | State::Cut(_, Some(_))))
        .count();
    let each = REPLY_AT_LEAST.max(REPLIES / replies.max(1));
    let mut all = states.iter().chain(unstarted.iter().map(|(_, s)| s));
    let waits = all.any(|s| matches!(s, State::Waiting(_)));
    let one = async |(info, kept): &(SessionInfo, Subtask), state: State| {
        let mut o = json!({
            "session": info.session_id,
            "name": info.name,
            "agent": info.agent.unwrap_or(AgentKind::Claude),
            "model": info.model,
        });
        if let Some(r) = &info.rerouted {
            o["rerouted"] = passed(r);
        }
        let ended = matches!(state, State::Done(_));
        let mut reply = None;
        match state {
            State::Working => o["status"] = json!("working"),
            State::Waiting(reason) => {
                o["status"] = json!("waiting");
                o["reason"] = json!(reason);
            }
            State::Failed(error) => {
                o["status"] = json!("failed");
                o["error"] = json!(error);
            }
            State::Cut(why, until_then) => {
                o["status"] = json!("failed");
                o["error"] = json!(why);
                reply = until_then;
            }
            State::Done(all) => {
                o["status"] = json!("done");
                reply = Some(all);
            }
        }
        if let Some(reply) = reply {
            let (reply, cut) = part_of(&reply, from, each, &info.session_id);
            o["reply"] = json!(reply);
            if let Some(cut) = cut {
                o["replyCut"] = json!(cut);
            }
        }
        if let Some(base) = kept.base.as_deref().filter(|_| ended) {
            match changes_since(Path::new(&info.cwd), base).await {
                Ok(c) => o["changes"] = json!(c),
                Err(e) => o["changesError"] = json!(e),
            }
        }
        o
    };
    let mut subtasks: Vec<Value> = join_all(found.iter().zip(states).map(|(f, s)| one(f, s))).await;
    subtasks.extend(unstarted.into_iter().map(|(name, state)| match state {
        State::Waiting(reason) => json!({ "name": name, "status": "waiting", "reason": reason }),
        State::Failed(e) => json!({ "name": name, "status": "failed", "error": e }),
        _ => json!({ "name": name, "status": "working" }),
    }));
    let mut answer = json!({ "subtasks": subtasks });
    if waits {
        answer["note"] = json!(
            "確認待ちのものは、利用者が Gasho の画面で答えるまで進みません。利用者に伝えてください。ほかのサブタスクを待つなら、sessions にその ID だけを渡してください。"
        );
    }
    answer
}
