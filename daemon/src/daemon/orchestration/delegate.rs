// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// orchestration_delegate: each subtask is given to a session of its own, in the folder of the session that gives it or
// in a new worktree of its repository, on the model asked for or the first of its role's that can be used. A call can
// name another folder only where its session goes without asking the person (Giver::leaves_its_folder), and nothing of it
// can take a subtask further than its session may go (orchestration/access.rs).
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gasho_protocol::{
    AgentKind, OrchestrationEffort, OrchestrationLimit, OrchestrationLimitKind, OrchestrationModel,
    OrchestrationRerouted, SessionParent,
};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::super::Daemon;
use super::reroute::{Given, passed};
use super::trust::{Waiting, waits_for};
use super::{Offer, candidates, model_of, own_effort, with_unread};
use crate::accounts::{AGY_DIR, Agent};
use crate::antigravity::SessionAccount;
use crate::launch::{InputFrom, MAX_INPUT, Switches, Trust};
use crate::log;
use crate::managed::random_hex;
use crate::mcp::StartOptions;
use crate::orchestration::access::{Access, Subtask, already_allowed, set_in_folder};
use crate::orchestration::limits::{called, local_time, reason_of};
use crate::orchestration::profiles::Guide;
use crate::orchestration::{Delegate, EFFORTS, Isolation, MAX_TASKS, MAX_WAIT_SECONDS, SHORT_WAIT_SECONDS, Task};
use crate::util::{aside, js_len};
use crate::wasm_plugins::messages::{TAIL_BYTES, read_tail};
use crate::worktrees::{add_worktree, carry_uncommitted, remove_worktree, uncommitted};

/// What is left of an input's length for a subtask's instructions, after what Gasho says before them.
const MAX_PROMPT: usize = MAX_INPUT - 1000;
/// The effort levels the agents have, lowest first: a subtask's is set as the nearest its model has.
const LEVELS: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
/// How often, and how many times, the screen of a Claude Code is read for its permission mode, which a frame being
/// drawn may not show.
const MODE_STEP: Duration = Duration::from_millis(200);
const MODE_TRIES: usize = 10;
/// What a subtask is told first in the worktree of the session that had it before.
const GOING_ON: &str = "この作業は、別のモデルが途中まで進め、利用枠の上限で止まりました。そこまでの変更は、コミットか、コミットしていない変更として、この worktree に残っています。消さずに、git log・git status・git diff で確かめてから、続きを進めてください。";

/// What the session that gives a subtask is told when its uncommitted changes are not in the worktree of it.
const NOT_INCLUDED: &str = "コミットしていない変更（notIncluded）は、このサブタスクの worktree に入っていません。この作業に要る変更なら、includeUncommitted を true にして任せ直すか、先にコミットしてください。";
/// The same of what was not included with the uncommitted changes that it asked for.
const NOT_CARRIED: &str = "次の変更（notIncluded）は、このサブタスクの worktree に持ち込めませんでした。サブモジュールや、フォルダーの中にある別のリポジトリの変更は入りません。";

/// The subtasks being started: those that take longer than orchestration_delegate waits are told of by
/// orchestration_collect.
#[derive(Default)]
pub(crate) struct Subtasks {
    unstarted: Mutex<Vec<Unstarted>>,
    /// git makes one worktree at a time: two at once can want the same lock.
    pub(super) worktrees: tokio::sync::Mutex<()>,
}

struct Unstarted {
    number: u64,
    /// The session that gave it.
    by: String,
    name: String,
    /// Why it did not start; none while it is starting.
    error: Option<String>,
}

impl Subtasks {
    pub(super) fn begin(&self, by: &str, name: &str) -> u64 {
        let mut all = self.unstarted.lock().unwrap();
        let number = all.iter().map(|u| u.number + 1).max().unwrap_or(0);
        all.push(Unstarted {
            number,
            by: by.into(),
            name: name.into(),
            error: None,
        });
        number
    }

    /// Gives the session that it is of now, which may not be the one that gave it any more (hand_on).
    pub(super) fn end(&self, number: u64, error: Option<&String>) -> Option<String> {
        let mut all = self.unstarted.lock().unwrap();
        let at = all.iter().position(|u| u.number == number)?;
        let by = all[at].by.clone();
        match error {
            None => {
                all.remove(at);
            }
            Some(e) => all[at].error = Some(e.clone()),
        }
        Some(by)
    }

    /// Those that `from` gave are `to`'s from now on.
    pub(super) fn hand_on(&self, from: &str, to: &str) {
        for u in self.unstarted.lock().unwrap().iter_mut().filter(|u| u.by == from) {
            u.by = to.into();
        }
    }

    /// Whether one that `by` gave is still starting.
    pub(super) fn starting(&self, by: &str) -> bool {
        let all = self.unstarted.lock().unwrap();
        all.iter().any(|u| u.by == by && u.error.is_none())
    }

    /// Whether one that `by` gave did not start, which is yet to be told (take_unstarted).
    pub(super) fn failed(&self, by: &str) -> bool {
        let all = self.unstarted.lock().unwrap();
        all.iter().any(|u| u.by == by && u.error.is_some())
    }

    /// Those that `by` gave without a session: the name of each, with why it did not start, which is told once (none:
    /// still starting).
    pub(super) fn take_unstarted(&self, by: &str) -> Vec<(String, Option<String>)> {
        let mut all = self.unstarted.lock().unwrap();
        let told = all.iter().filter(|u| u.by == by);
        let told = told.map(|u| (u.name.clone(), u.error.clone())).collect();
        all.retain(|u| u.by != by || u.error.is_none());
        told
    }
}

/// Why a subtask has no session.
#[derive(Debug)]
pub(super) enum NotStarted {
    /// The person has not trusted its folder, of which Claude Code points out this. Only with Trust::Ask and
    /// Trust::Shown, which are for when they can be asked.
    Untrusted(Vec<String>),
    For(String),
}

impl NotStarted {
    pub(super) fn why(self) -> String {
        match self {
            NotStarted::Untrusted(_) => "このフォルダーは、まだ Claude Code に信頼されていません。".into(),
            NotStarted::For(why) => why,
        }
    }
}

impl From<String> for NotStarted {
    fn from(why: String) -> Self {
        NotStarted::For(why)
    }
}

/// Minimum version of `agy` whose auto mode was verified with `agy acp` to allow work inside another git repository
/// without asking (changed in agy 1.5.14 and 1.5.16).
const AGY_MIN_VERSION: (u64, u64, u64) = (1, 6, 7);

/// Whether auto-mode Antigravity on this machine may delegate to folders inside another git repository.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AgyRepos {
    /// `agy` is 1.6.7 or newer, and `settings.json` has neither `toolPermission: "strict"` nor `ask`/`deny` rules.
    Allowed,
    /// `agy` is older than 1.6.7 or its version is unknown.
    OldOrUnknownVersion,
    /// `settings.json` sets `toolPermission` to `strict`.
    Strict,
    /// `settings.json` has `ask` or `deny` rules in `permissions`.
    AskOrDenyRules,
    /// `settings.json` could not be read or parsed.
    UnreadableSettings,
}

/// Whether `version` is a dot-separated numeric version at least `AGY_MIN_VERSION` (1.6.7).
pub(super) fn agy_version_ok(version: Option<&str>) -> bool {
    let Some(version) = version else { return false };
    let mut parts = version.split('.');
    let mut next = || parts.next()?.parse::<u64>().ok();
    let (Some(major), Some(minor), Some(patch)) = (next(), next(), next()) else {
        return false;
    };
    if !parts.all(|p| p.parse::<u64>().is_ok()) {
        return false;
    }
    (major, minor, patch) >= AGY_MIN_VERSION
}

/// Whether `agy` at `version` with user settings in `settings` lets auto mode work inside another git repository
/// without asking: an absent settings file means agy's defaults, while a broken symlink or one that cannot be read or
/// parsed is refused.
pub(super) fn agy_repos_of(version: Option<&str>, settings: &Path) -> AgyRepos {
    if !agy_version_ok(version) {
        return AgyRepos::OldOrUnknownVersion;
    }
    match std::fs::symlink_metadata(settings) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return AgyRepos::Allowed,
        Err(_) => return AgyRepos::UnreadableSettings,
    }
    let Ok(text) = std::fs::read(settings) else {
        return AgyRepos::UnreadableSettings;
    };
    let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&text) else {
        return AgyRepos::UnreadableSettings;
    };
    if let Some(tp) = map.get("toolPermission").filter(|v| !v.is_null()) {
        match tp.as_str() {
            Some("strict") => return AgyRepos::Strict,
            Some(_) => {}
            None => return AgyRepos::UnreadableSettings,
        }
    }
    if let Some(perms) = map.get("permissions").filter(|v| !v.is_null()) {
        let Some(perms) = perms.as_object() else {
            return AgyRepos::UnreadableSettings;
        };
        for key in ["ask", "deny"] {
            if let Some(rules) = perms.get(key).filter(|v| !v.is_null()) {
                match rules.as_array() {
                    Some(a) if !a.is_empty() => return AgyRepos::AskOrDenyRules,
                    Some(_) => {}
                    None => return AgyRepos::UnreadableSettings,
                }
            }
        }
    }
    AgyRepos::Allowed
}

/// The session that gives subtasks.
#[derive(Clone)]
pub(super) struct Giver {
    pub(super) at: SessionParent,
    pub(super) agent: AgentKind,
    pub(super) access: Access,
    /// It is kept itself to what a session of another agent could do (Subtask::foreign).
    pub(super) foreign: bool,
    /// The subtask works in another folder than it (Task::folder).
    pub(super) elsewhere: bool,
    /// For an Antigravity giver: whether this machine's agy version and settings allow work in another git repository.
    pub(super) agy_repos: AgyRepos,
}

impl Giver {
    /// What a subtask of it is kept to on `agent`, in a worktree made at `base` if it has one of its own.
    pub(super) fn keeps(&self, isolation: Isolation, agent: AgentKind, base: Option<String>) -> Subtask {
        Subtask {
            access: self.access,
            isolation,
            foreign: self.foreign || self.agent != agent || self.elsewhere,
            elsewhere: self.elsewhere,
            base,
            commander: false,
        }
    }

    /// Whether it works on what is outside of its folder without asking the person, and so may have a subtask do so.
    /// `in_repo`: the other folder is inside a git repository (not `.git` or outside a work tree). In auto mode, agy
    /// (verified on `agy acp` 1.6.7+; changed in 1.5.14 and 1.5.16) lets reads, edits, file creation and command writes
    /// inside a repository through without asking (leaving out protected paths such as `.git`), unless `settings.json`
    /// sets `toolPermission` to `strict`, has `ask`/`deny` rules, or cannot be read (`agy_repos`); outside a repository
    /// it still asks. `--restricted` holds the file tools of a foreign one to its folder.
    pub(super) fn leaves_its_folder(&self, in_repo: bool) -> bool {
        if self.access != Access::Auto || self.foreign {
            return false;
        }
        if self.agent == AgentKind::Antigravity {
            in_repo && self.agy_repos == AgyRepos::Allowed
        } else {
            true
        }
    }
}

/// Why a session that does not leave its folder gives no subtask in `folder`.
fn held_to_its_folder(giver: &Giver, folder: &str) -> String {
    let tail = "調べものやレビューなら、folder を渡さず、指示文にパスを書いて試せます（このセッションと任せた先の設定によっては、読めないことがあります）。";
    let ask_repo = "変更が要るなら、そのリポジトリでオーケストレーションを On にしたセッションを起動するよう、利用者に頼んでください。";
    if giver.agent == AgentKind::Antigravity && giver.access == Access::Auto && !giver.foreign {
        let why = match giver.agy_repos {
            AgyRepos::Allowed => {
                return format!(
                    "Antigravity の auto モードでは、git リポジトリの外（.git などの保護された場所も含む）を利用者の確認なしには触れないため、このフォルダーの作業は任せられません（{folder}）。変更が要るなら、そのフォルダーでオーケストレーションを On にしたセッションを起動するよう、利用者に頼んでください。{tail}"
                );
            }
            AgyRepos::OldOrUnknownVersion => {
                "Antigravity（agy）の版が 1.6.7 より古いか分からないため、フォルダーの外を利用者の確認なしに触れるか確かめられず"
            }
            AgyRepos::Strict => {
                "Antigravity の設定（settings.json の toolPermission が strict）により、フォルダーの外を利用者の確認なしには触れないため"
            }
            AgyRepos::AskOrDenyRules => {
                "Antigravity の設定（settings.json の permissions に ask または deny の規則がある）により、フォルダーの外を利用者の確認なしには触れないため"
            }
            AgyRepos::UnreadableSettings => {
                "Antigravity の設定（settings.json）を読めないため、フォルダーの外を利用者の確認なしに触れるか確かめられず"
            }
        };
        return format!("{why}、別のフォルダーの作業は任せられません（{folder}）。{ask_repo}{tail}");
    }
    format!(
        "このセッションの設定では、フォルダーの外を利用者の確認なしには触れないため、別のフォルダーの作業は任せられません（{folder}）。{ask_repo}{tail}"
    )
}

/// Whether `folder` is inside a git work tree and outside git's metadata (`.git`, submodule git dirs, bare repos).
pub(super) async fn in_git_worktree(folder: &Path) -> bool {
    let Ok(real) = gasho_os::fs::real_path_async(folder).await else {
        return false;
    };
    let Ok(out) = crate::git::git(&real, &["rev-parse", "--is-inside-work-tree", "--is-inside-git-dir"]).await else {
        return false;
    };
    let mut lines = out.lines().map(str::trim);
    lines.next() == Some("true") && lines.next() == Some("false")
}

/// The real path of `folder`, which a task of `giver` names; none when it is the giver's own.
pub(super) async fn other_folder(giver: &Giver, folder: &str) -> Result<Option<String>, String> {
    if !Path::new(folder).is_absolute() {
        return Err(format!("folder は、絶対パスで渡してください：{folder}"));
    }
    let real = gasho_os::fs::real_path_async(folder).await.ok();
    if real.is_some() && real == gasho_os::fs::real_path_async(&giver.at.cwd).await.ok() {
        return Ok(None);
    }
    if !giver.leaves_its_folder(true) {
        return Err(held_to_its_folder(giver, folder));
    }
    let Some(real) = real.filter(|r| r.is_dir()) else {
        return Err(format!("このフォルダーがありません：{folder}"));
    };
    if !giver.leaves_its_folder(false) {
        let in_repo = in_git_worktree(&real).await;
        if !giver.leaves_its_folder(in_repo) {
            return Err(held_to_its_folder(giver, folder));
        }
    }
    Ok(Some(real.to_string_lossy().into_owned()))
}

/// The model a subtask runs on, and the effort level it starts at (none: the model's own).
#[derive(Debug, PartialEq)]
pub(super) struct Pick {
    pub(super) offer: Offer,
    pub(super) effort: Option<String>,
    /// The level fixed for the role or its candidate, which `effort` is the nearest to.
    pub(super) fixed: Option<OrchestrationEffort>,
    /// The candidates of its role passed over for their usage limits, the best first.
    pub(super) rerouted: Vec<OrchestrationRerouted>,
    /// The usage limit that the model is near, which the task asked for itself.
    pub(super) limit: Option<OrchestrationLimit>,
}

/// The level of `levels` nearest to `effort`. "none" is what turns thinking off, and else the lowest: level_for gives
/// it for no other.
fn nearest(effort: &str, levels: &[String]) -> Option<String> {
    let level = |e: &str| crate::antigravity::level_for(&LEVELS, e, levels);
    level(effort).or_else(|| level("minimal"))
}

/// Why no candidate of `role` can be used: the usage limits they are all under, and which is reset first.
fn none_left(role: &str, limited: &[OrchestrationRerouted]) -> String {
    if limited.is_empty() {
        return format!(
            "役割「{role}」の候補に、いま使えるモデルがありません。orchestration_roster で選んで、agent と model を渡してください。"
        );
    }
    let resets = |r: &OrchestrationRerouted| r.limit.resets_at.map(|t| t.0);
    let first = limited.iter().filter(|r| resets(r).is_some()).min_by_key(|r| resets(r));
    let first = first.and_then(|r| Some(format!("{}（{}）", called(&r.from), local_time(resets(r)?)?)));
    let reasons: Vec<String> = limited
        .iter()
        .map(|r| format!("{}：{}", called(&r.from), reason_of(&r.limit)))
        .collect();
    format!(
        "役割「{role}」の候補は、利用枠のため、いまどれも使えません。いちばん早くリセットされるのは {} です。{}",
        first.unwrap_or_else(|| "分かりません".into()),
        reasons.join("。")
    )
}

/// The model for `task` among those `offered`: the one it names, else the first candidate of its role (of its agent's,
/// when it names one) that is not one of those `tried` nor under a usage limit (`limit_on`). Its effort level is the one
/// fixed for its role in `guide`, else the one it asks for, else the one recommended for its role, else the model's own
/// as far as it has to be asked for (Offer::default_effort).
pub(super) fn pick(
    task: &Task,
    guide: &Guide,
    offered: &[Offer],
    tried: &[OrchestrationModel],
    limit_on: &dyn Fn(&Offer) -> Option<OrchestrationLimit>,
) -> Result<Pick, String> {
    let known = |name: &String| {
        guide
            .role(name)
            .ok_or_else(|| format!("この役割はありません：{name}（orchestration_roster の role から選んでください）"))
    };
    let role = task.role.as_ref().map(known).transpose()?;
    let of_agent = |o: &&Offer| task.agent.is_none_or(|a| a == o.agent);
    let mut rerouted = Vec::new();
    let offer = if let Some(account) = &task.account {
        offered
            .iter()
            .filter(of_agent)
            .find(|o| o.account.as_ref() == Some(account))
            .ok_or_else(|| format!("この account のモデルは、いま使えません：{account}"))?
    } else if let Some(model) = &task.model {
        let Some(agent) = task.agent else {
            return Err("model は、agent と一緒に渡してください。".into());
        };
        offered
            .iter()
            .find(|o| o.agent == agent && o.model == *model && o.account.is_none())
            .ok_or_else(|| {
                format!(
                    "このモデルは、いま使えるモデルにありません：{model}（orchestration_roster で確かめてください）"
                )
            })?
    } else if let Some(role) = role {
        let mut limited = Vec::new();
        let mut free = None;
        for (o, limit) in candidates(role, offered, limit_on) {
            let from = model_of(o);
            match limit {
                _ if !of_agent(&o) => {}
                Some(limit) => limited.push(OrchestrationRerouted { from, limit }),
                None if tried.contains(&from) => {}
                None => {
                    free = Some(o);
                    break;
                }
            }
        }
        let free = free.ok_or_else(|| none_left(&role.name, &limited))?;
        limited.retain(|r| !tried.contains(&r.from));
        rerouted = limited;
        free
    } else {
        return Err("role か、agent と model を渡してください。".into());
    };
    if let Some(e) = &task.effort
        && !EFFORTS.contains(&e.as_str())
    {
        return Err(format!(
            "この effort はありません：{e}（{} のどれか）",
            EFFORTS.join("・")
        ));
    }
    let limit = match task.by_role() {
        Some(_) => None,
        None => limit_on(offer),
    };
    if let Some(l) = limit.as_ref().filter(|l| l.kind == OrchestrationLimitKind::Reached) {
        return Err(format!(
            "{}。モデルを指定した委譲なので、ほかのモデルには替えていません。リセットのあとに任せ直すか、ほかのモデルか役割を選んでください。",
            reason_of(l)
        ));
    }
    let fixed = role
        .map(|r| own_effort(r, offer).unwrap_or(r.effort))
        .filter(|e| *e != OrchestrationEffort::Recommended);
    let effort = fixed
        .map(|e| e.to_string())
        .or_else(|| task.effort.clone())
        .or_else(|| Some(role?.recommended.as_ref()?.effort.to_string()))
        .or_else(|| offer.default_effort.clone());
    Ok(Pick {
        offer: offer.clone(),
        effort: effort.and_then(|e| nearest(&e, &offer.efforts)),
        fixed,
        rerouted,
        limit,
    })
}

/// The name of a subtask's session: the one it was given, else the start of its instructions.
fn name_of(task: &Task) -> String {
    let first = task.prompt.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
    task.name
        .as_deref()
        .and_then(crate::dialogs::title_name)
        .or_else(|| crate::dialogs::title_name(&first.chars().take(40).collect::<String>()))
        .unwrap_or_else(|| "サブタスク".into())
}

/// The name of a subtask's worktree and of its branch: what of its name every file system and git take, and a few
/// letters that no other has.
pub(super) fn folder_name(name: &str) -> String {
    let words: Vec<String> = name
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let slug: String = words.join("-").chars().take(40).collect();
    let slug = if slug.is_empty() { "subtask" } else { &slug };
    format!("{}-{}", slug.trim_end_matches('-'), random_hex(3))
}

/// Where a subtask works.
#[derive(Clone, Copy, Debug)]
pub(super) enum Place<'a> {
    /// The folder of the session that gives it.
    Shared,
    /// Another folder.
    Other,
    /// A worktree of its own on `branch`. `commits`: a commit does not stop it to ask the person.
    Worktree { branch: &'a str, commits: bool },
}

/// The first message of a subtask's session. It never starts with "!" or "/", which an agent may take for a command.
pub(super) fn message(prompt: &str, place: Place) -> String {
    let place = match place {
        Place::Shared => "ファイルは変えないでください。ここは任せた側と同じフォルダーで、ほかの作業も並行して進んでいます。"
            .to_string(),
        Place::Other => "ファイルは変えないでください。ここは任せた側とは別のフォルダーで、ほかの作業が並行して進んでいることもあります。"
            .to_string(),
        Place::Worktree { branch, commits } => {
            let end = if commits {
                "終わったらコミットしてください"
            } else {
                "コミットはしないでください（ここでのコミットは、利用者の確認で止まることがあります）。変えたファイルは、そのまま残して終えてください"
            };
            format!(
                "ここは、このサブタスクのために作った worktree です（ブランチ {branch}）。変更はこの中だけで行い、{end}。別の worktree やセッションは作らないでください。"
            )
        }
    };
    format!(
        "Gasho の別のセッションから任されたサブタスクです。最後の返答がそのまま任せた側に渡るので、分かったこと・変えたこと・確かめたことを、最後の返答にまとめてください。{place}\n\n{prompt}"
    )
}

impl Daemon {
    /// The agent of the session `id`.
    fn agent_of(&self, id: &str) -> AgentKind {
        if self.codex.has(id) {
            AgentKind::Codex
        } else {
            self.acp_of(id).map_or(AgentKind::Claude, |a| a.flavor().kind)
        }
    }

    /// How far the session `id` goes without asking the person, now.
    async fn access_of(&self, id: &str) -> Access {
        if self.codex.has(id) {
            return self.codex.access(id);
        }
        if let Some(acp) = self.acp_of(id) {
            return acp.access(id);
        }
        let (terminal, now, left_in) = match self.managed().find(id) {
            None => return Access::Read,
            Some(m) => (
                m.terminal.clone(),
                m.session_id.clone(),
                m.hibernated.as_ref().map(|h| h.permission_mode.clone()),
            ),
        };
        if let Some(mode) = left_in {
            return Access::of_claude(mode.as_deref());
        }
        for _ in 0..MODE_TRIES {
            if let Ok(screen) = self.l().terminals.screen(&terminal).await
                && let Some(mode) = crate::screen::mode_shown(&screen.plain)
            {
                return Access::of_claude(Some(mode));
            }
            tokio::time::sleep(MODE_STEP).await;
        }
        // One that stopped at its usage limit may show that, or a list of what to do about it, in the place of its mode.
        let noted = match self.transcript_file(&now).await {
            None => None,
            Some(file) => tokio::task::spawn_blocking(move || read_tail(&file, TAIL_BYTES))
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(|text| Access::noted_by_claude(&text)),
        };
        let told = self.mode_in_hooks(&now).map(|m| Access::of_claude(Some(&m)));
        // The narrower: either may be from before its mode was changed.
        if let Some(access) = noted.into_iter().chain(told).min() {
            return access;
        }
        log!(
            "neither the screen, the transcript nor a hook of {id} tells its permission mode; it is taken for one that changes nothing"
        );
        Access::Read
    }

    /// The session `me`, as the one that gives a subtask now.
    pub(super) async fn giver(&self, me: &str) -> Result<Giver, String> {
        let at = self.parent_at(me).ok_or("このセッションのフォルダーが分かりません。")?;
        let agent = self.agent_of(me);
        let agy_repos = if agent == AgentKind::Antigravity {
            let account = match self.antigravity.session_account(me) {
                Some(SessionAccount::Running(id)) if self.accounts.has(Agent::Antigravity, &id) => Some(id),
                Some(SessionAccount::Hibernated(saved)) => Some(self.agy_account(saved.as_deref())),
                Some(SessionAccount::Running(_) | SessionAccount::UnknownRunning) | None => None,
            };
            match account {
                Some(id) => {
                    let version = self
                        .state
                        .lock()
                        .unwrap()
                        .antigravity
                        .as_ref()
                        .and_then(|a| a.version.clone());
                    let settings = self.accounts.agy_settings(&id);
                    let repos = agy_repos_of(version.as_deref(), &settings);
                    // Re-check after reading settings.json: Accounts::logout removes the id before removing its folder.
                    if self.accounts.has(Agent::Antigravity, &id) {
                        repos
                    } else {
                        AgyRepos::UnreadableSettings
                    }
                }
                None => AgyRepos::UnreadableSettings,
            }
        } else {
            AgyRepos::OldOrUnknownVersion
        };
        Ok(Giver {
            at,
            agent,
            access: self.access_of(me).await,
            foreign: self.kept_to(me).is_some_and(|k| k.foreign),
            elsewhere: false,
            agy_repos,
        })
    }

    /// The model for `task` now, which works in `cwd` (pick), and not one of those `tried`. In the place of one passed
    /// over, one that would go further than the giver is passed over too: it is then one of `tried`. So is, in another
    /// folder, the first of its role: which agents can work there is not the giver's to know.
    pub(super) async fn pick_now(
        &self,
        giver: &Giver,
        task: &Task,
        cwd: &Path,
        tried: &mut Vec<OrchestrationModel>,
    ) -> Result<Pick, String> {
        let (guide, offered) = (self.guide(), self.offered());
        let again = !tried.is_empty();
        let mut further = String::new();
        loop {
            let limit_on = |o: &Offer| self.limit_on(o, guide.limits.worker.0);
            let p = pick(task, &guide, &offered, tried, &limit_on).map_err(|e| format!("{e}{further}"))?;
            // Of the first of its role, or of the one it names, start_subtask_in tells it.
            if !again && p.rerouted.is_empty() && !(giver.elsewhere && task.by_role().is_some()) {
                return Ok(p);
            }
            let sub = giver.keeps(task.isolation, p.offer.agent, None);
            let Some(why) = self.kept_from(&sub, p.offer.agent, cwd).await else {
                return Ok(p);
            };
            let model = model_of(&p.offer);
            further += &format!(" {} には、{why}任せていません。", called(&model));
            tried.push(model);
        }
    }

    /// How long a call of the session `id` is answered in at the latest: codex-acp takes no other limit than Codex's
    /// default for a tool, a minute.
    pub(super) fn longest_wait(&self, id: &str) -> Duration {
        Duration::from_secs(if self.codex_acp.has(id) {
            SHORT_WAIT_SECONDS
        } else {
            MAX_WAIT_SECONDS
        })
    }

    /// Starts the subtasks of `call` for the session `me`, all at once, and says how each went. Those still starting
    /// when the call must be answered go on.
    pub(super) async fn delegate(self: &Arc<Self>, me: &str, call: Delegate) -> Result<Value, String> {
        let until = Instant::now() + self.longest_wait(me);
        if call.tasks.is_empty() || call.tasks.len() > MAX_TASKS {
            return Err(format!(
                "サブタスクは、1 回に 1 つから {MAX_TASKS} つまで渡してください。"
            ));
        }
        let giver = self.giver(me).await?;
        let unread = self.read_unknown_models().await;
        self.read_limits_for(&call.tasks).await;
        let starts: Vec<_> = call
            .tasks
            .into_iter()
            .map(|task| {
                let name = name_of(&task);
                let number = self.subtasks.begin(&giver.at.session_id, &name);
                let (d, giver, called) = (self.clone(), giver.clone(), name.clone());
                // Of its own: it goes on when the call is given up on.
                let start = tokio::spawn(async move {
                    let r = d.start_subtask(&giver, task, called).await;
                    let by = d.subtasks.end(number, r.as_ref().err());
                    // The work of the session that gave it was handed on meanwhile.
                    if let Some(by) = by.filter(|by| *by != giver.at.session_id)
                        && let Ok(started) = &r
                    {
                        match started["session"].as_str() {
                            Some(id) => d.give_to(&[id.to_string()], &by).await,
                            None => d.trusts.hand_on(&giver.at.session_id, &by),
                        }
                    }
                    if r.as_ref().is_ok_and(|t| t["status"] == "waiting") {
                        d.emit_sessions();
                    }
                    r
                });
                (name, number, start)
            })
            .collect();
        let mut tasks = Vec::new();
        for (name, number, start) in starts {
            let error = match tokio::time::timeout_at(until, start).await {
                Err(_) => {
                    tasks.push(json!({ "name": name, "status": "starting" }));
                    continue;
                }
                Ok(Ok(Ok(started))) => {
                    tasks.push(started);
                    continue;
                }
                Ok(Ok(Err(e))) => e,
                Ok(Err(e)) => e.to_string(),
            };
            log!("a subtask of {me} did not start: {error}", error = aside(&error));
            self.subtasks.end(number, None);
            tasks.push(json!({ "name": name, "status": "failed", "error": error }));
        }
        Ok(with_unread(json!({ "tasks": tasks }), unread))
    }

    /// Starts one subtask, and sends it its instructions. A worktree made for one that does not start is taken away, also
    /// when it waits for the person to trust its folder: it is made again then.
    async fn start_subtask(self: &Arc<Self>, giver: &Giver, mut task: Task, name: String) -> Result<Value, String> {
        if let Some(folder) = task.folder.take() {
            task.folder = other_folder(giver, &folder).await?;
        }
        let giver = &Giver {
            elsewhere: task.folder.is_some(),
            ..giver.clone()
        };
        let folder = task.folder.as_ref().unwrap_or(&giver.at.cwd);
        let p = self.pick_now(giver, &task, Path::new(folder), &mut Vec::new()).await?;
        if task.prompt.trim().is_empty() {
            return Err("prompt が空です。".into());
        }
        if js_len(&task.prompt) > MAX_PROMPT {
            return Err(format!(
                "prompt が長すぎます（{MAX_PROMPT} 文字まで）。長い材料は、ファイルのパスで渡してください。"
            ));
        }
        let (made, not_included) = match task.isolation {
            Isolation::Read if task.include_uncommitted => {
                return Err("includeUncommitted は、isolation が worktree のときだけ渡せます。read は同じフォルダーで動くので、渡さなくても、コミットしていない変更が見えます。".into());
            }
            Isolation::Read => (None, Ok(Vec::new())),
            Isolation::Worktree if giver.access == Access::Read => {
                return Err("このセッションは、ファイルを変えない設定（計画モードや読み取り専用のサンドボックス）で動いているため、worktree のサブタスクは任せられません。".into());
            }
            Isolation::Worktree => {
                let folder = Path::new(folder);
                let (at, left) = if task.include_uncommitted {
                    let carried = carry_uncommitted(folder)
                        .await
                        .map_err(|e| format!("コミットしていない変更を持ち込めなかったため、起動していません：{e}"))?;
                    (Some(carried.commit), Ok(carried.left))
                } else {
                    (None, uncommitted(folder).await)
                };
                let _one = self.subtasks.worktrees.lock().await;
                let made = add_worktree(folder, &folder_name(&name), at.as_deref()).await?;
                (Some(made), left)
            }
        };
        let cwd = made.as_ref().map(|m| m.cwd.to_string_lossy().into_owned());
        let on = model_of(&p.offer);
        let given = Given {
            name: name.clone(),
            cwd: cwd.unwrap_or_else(|| folder.clone()),
            branch: made.as_ref().and_then(|m| m.worktree.branch.clone()),
            base: made.as_ref().map(|m| m.base.clone()),
            tried: vec![on.clone()],
            on,
            rerouted: p.rerouted.clone(),
            before: Vec::new(),
            refused_at: None,
            outcome: None,
            task: task.clone(),
        };
        let trust = if self.can_ask_to_trust() { Trust::Ask } else { Trust::No };
        let started = self.start_subtask_in(giver, given.clone(), &p, trust, &|| Ok(())).await;
        let (id, warning) = match started {
            Ok(s) => s,
            Err(e) => {
                if let Some(m) = &made
                    && let Err(left) = remove_worktree(&m.worktree, true, true).await
                {
                    log!(
                        "left the worktree of a subtask that did not start: {left}",
                        left = aside(&left)
                    );
                }
                let warnings = match e {
                    NotStarted::For(why) => return Err(why),
                    NotStarted::Untrusted(warnings) => warnings,
                };
                log!(
                    "the subtask {} of {} waits for the person to trust {folder}",
                    aside(&name),
                    giver.at.session_id
                );
                let answer =
                    json!({ "name": name, "status": "waiting", "reason": waits_for(folder), "folder": folder });
                self.trusts.ask(Waiting::new(giver, given, p.effort, folder, warnings));
                return Ok(answer);
            }
        };
        log!("{} gave the subtask {id} ({})", giver.at.session_id, aside(&name));
        let Pick {
            offer,
            effort,
            fixed,
            rerouted,
            limit,
        } = p;
        let mut answer = json!({
            "name": name,
            "status": "started",
            "session": id,
            "agent": offer.agent,
            "model": offer.model,
            "isolation": task.isolation,
        });
        if let Some(e) = effort {
            // A model that no session has run on yet may lack the level: its agent took the nearest.
            let sessions = self.plugin_sessions();
            let set = sessions.into_iter().find(|s| s.session_id == id);
            answer["effort"] = json!(set.and_then(|s| s.agent_effort).unwrap_or(e));
        }
        if let Some(e) = fixed {
            answer["fixedEffort"] = json!(e);
        }
        if let Some(a) = &offer.account {
            answer["account"] = json!(a);
        }
        if !rerouted.is_empty() {
            answer["rerouted"] = passed(&rerouted);
        }
        if let Some(l) = limit {
            answer["limit"] = json!(reason_of(&l));
        }
        let mut warnings = Vec::from_iter(warning);
        match not_included {
            Ok(files) if files.is_empty() => {}
            Ok(files) => {
                let why = if task.include_uncommitted {
                    NOT_CARRIED
                } else {
                    NOT_INCLUDED
                };
                warnings.push(why.into());
                answer["notIncluded"] = json!(files);
            }
            Err(e) => warnings.push(format!(
                "コミットしていない変更があるかを調べられませんでした（{e}）。あっても、このサブタスクの worktree には入っていません。"
            )),
        }
        if !warnings.is_empty() {
            answer["warning"] = json!(warnings.join(" "));
        }
        if let Some(m) = made {
            answer["folder"] = json!(m.worktree.path);
            answer["branch"] = json!(m.worktree.branch);
            if task.include_uncommitted {
                answer["base"] = json!(m.base);
            }
        } else if let Some(folder) = &task.folder {
            answer["folder"] = json!(folder);
        }
        Ok(answer)
    }

    /// The session of a subtask, started with its instructions on the model of `p`: its id, and what was not as asked.
    /// `untrusted`: what Claude Code is told when it asks whether to trust another folder than the giver's. `go`: why it
    /// is not to work after all, looked at once more when it is ready to; it is removed then.
    pub(super) async fn start_subtask_in(
        self: &Arc<Self>,
        giver: &Giver,
        given: Given,
        p: &Pick,
        untrusted: Trust,
        go: &(dyn Fn() -> Result<(), String> + Sync),
    ) -> Result<(String, Option<String>), NotStarted> {
        let offer = &p.offer;
        let sub = giver.keeps(given.task.isolation, offer.agent, given.base.clone());
        if let Some(why) = self.kept_from(&sub, offer.agent, Path::new(&given.cwd)).await {
            return Err(
                format!("{why}、このエージェントには任せられません。別のエージェントを選んでください。").into(),
            );
        }
        // A session of Claude Code works in a folder that Claude Code trusts already; a worktree is that of a commit of
        // it, and with another agent's session the settings of the folder are not read (Subtask::claude_args). Of
        // another folder nothing is known: whether to trust it is the person's to say.
        let trust = if giver.elsewhere {
            untrusted
        } else if giver.agent == AgentKind::Claude || given.task.isolation == Isolation::Worktree {
            Trust::Unseen
        } else {
            Trust::No
        };
        let can_ask = matches!(trust, Trust::Ask | Trust::Shown(_));
        let started = self
            .launch_with_profile(
                &given.cwd,
                Some(&given.name),
                trust,
                Some(offer.agent),
                false,
                p.effort.as_deref(),
                // An API connection runs its own.
                offer.account.is_none().then_some(offer.model.as_str()),
                Some(&giver.at.session_id),
                None,
                offer.account.as_deref(),
                // Not the orchestration tools, so that a subtask gives none; nor the person's screen.
                StartOptions {
                    no_screen: true,
                    subtask: Some(sub),
                    ..StartOptions::default()
                },
                None,
            )
            .await;
        let Some(id) = started.session_id.filter(|_| started.ok) else {
            if let Some(warnings) = started.trust_warnings.filter(|_| can_ask) {
                return Err(NotStarted::Untrusted(warnings));
            }
            let mut why = started.error.unwrap_or_else(|| "起動できませんでした。".into());
            if let (Some(true), Some(folder)) = (started.needs_trust, &given.task.folder) {
                why += &format!("利用者が {folder} で Claude Code を一度起動し、信頼すると、任せられます。");
            }
            return Err(why.into());
        };
        let branch = given.branch.clone();
        // Only Claude Code in auto mode is known to commit without asking. The git folder of a worktree is outside of it:
        // Codex's sandbox keeps it read-only, agy's does not show it, and Qwen Code says nothing of it. By the mode it is
        // in: with a model that auto mode does not take, Claude Code starts in its manual one.
        let place = match &branch {
            None if giver.elsewhere => Place::Other,
            None => Place::Shared,
            Some(branch) => Place::Worktree {
                branch,
                commits: offer.agent == AgentKind::Claude && self.access_of(&id).await == Access::Auto,
            },
        };
        let prompt = if branch.is_some() && !given.before.is_empty() {
            format!("{GOING_ON}\n\n{}", given.task.prompt)
        } else {
            given.task.prompt.clone()
        };
        // Before it can stop at a usage limit.
        self.keep_given(&id, given);
        let drop_it = async |why: String| {
            self.remove(&id).await;
            self.reroutes.forget(&id);
            Err(NotStarted::For(why))
        };
        if let Err(why) = go() {
            return drop_it(why).await;
        }
        let sent = self
            .input_from(
                &format!("orchestration-{}", random_hex(8)),
                &id,
                &message(&prompt, place),
                Switches::default(),
                Vec::new(),
                InputFrom::Automation,
            )
            .await;
        if !sent.ok {
            return drop_it(format!("指示文を送れませんでした：{}", sent.error.unwrap_or_default())).await;
        }
        // The input can take a while to be typed.
        if let Err(why) = go() {
            return drop_it(why).await;
        }
        Ok((id, started.warning))
    }

    /// Why `agent` is not given what is kept to `sub`, in `cwd`, if it is not: the start of a sentence.
    pub(super) async fn kept_from(&self, sub: &Subtask, agent: AgentKind, cwd: &Path) -> Option<String> {
        if sub.elsewhere {
            self.goes_by_its_folder(agent, cwd).await
        } else if sub.confined() {
            let why = self.goes_further(agent, cwd).await?;
            Some(format!("{why}、このセッションの権限より広く動けてしまうので"))
        } else {
            None
        }
    }

    /// Why a subtask of `agent` in `cwd`, another folder than that of the session that gives it, would go by the
    /// settings there, if it may. Not Claude Code (Subtask::claude_args) nor Codex (Subtask::codex_params).
    async fn goes_by_its_folder(&self, agent: AgentKind, cwd: &Path) -> Option<String> {
        match agent {
            AgentKind::Codex if crate::settings::read(&self.cfg.state_dir).codex_acp => Some(
                "設定 codex-acp が入っていて、フォルダーを信頼していないものとして Codex を起動できないので".into(),
            ),
            // It has a list of the folders the person trusts (1.6.4). What `agy acp` does in others was not tried.
            AgentKind::Antigravity => {
                Some("Antigravity が、利用者の信頼していないフォルダーの設定をどう扱うか分かっていないので".into())
            }
            AgentKind::Qwen => {
                let (folder, top) = real_folders(cwd).await;
                let why = set_in_folder(agent, &crate::util::home_dir().join(".qwen"), &folder, &top)?;
                Some(format!("{why}、このセッションの権限より広く動けてしまうので"))
            }
            _ => None,
        }
    }

    /// Why a confined subtask of `agent` in `cwd` would go further than the session that gives it, if it would.
    pub(super) async fn goes_further(&self, agent: AgentKind, cwd: &Path) -> Option<String> {
        if agent == AgentKind::Codex && crate::settings::read(&self.cfg.state_dir).codex_acp {
            return Some(
                "設定 codex-acp が入っていて、Codex の MCP サーバーと確認の相手をセッションごとに変えられないため"
                    .into(),
            );
        }
        let home = match agent {
            AgentKind::Codex => self.accounts.home_dir(Agent::Codex),
            AgentKind::Antigravity => self.accounts.home_dir(Agent::Antigravity).join(AGY_DIR),
            AgentKind::Qwen => crate::util::home_dir().join(".qwen"),
            _ => return None,
        };
        let (folder, top) = real_folders(cwd).await;
        already_allowed(agent, &home, &folder, &top)
    }
}

/// `cwd` by its real path, as git names the top folder, and that of its repository (itself outside of one).
async fn real_folders(cwd: &Path) -> (PathBuf, PathBuf) {
    let folder = gasho_os::fs::real_path_async(cwd)
        .await
        .unwrap_or_else(|_| cwd.to_path_buf());
    let top = match crate::git::worktree_of(&folder).await {
        Some(w) => PathBuf::from(w.path),
        None => folder.clone(),
    };
    (folder, top)
}
