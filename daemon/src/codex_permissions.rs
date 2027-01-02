// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The permissions of a thread of Codex's app-server (4rtofl/Gasho.Epic#1842): what the person can change them to
// (session.setPermissions), as its `thread/settings/update` takes it, and which of them a thread has, as Codex tells it.
// Those of a session over codex-acp are that agent's own modes (codex_acp.rs).
use std::path::{Component, Path};

use gasho_protocol::{Int, PermissionOption, SessionPermissions};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::orchestration::access::Access;

/// Why the permissions of a session of Codex are not changed.
pub const OF_CHAT: &str = "チャットの権限は変えられません。";
pub const OF_SUBTASK: &str =
    "このセッションの権限は、仕事を渡したセッションより広がらないように決めてあるため、変えられません。";
pub const NOT_CODEX: &str = "権限を変えられるのは、Codex のセッションだけです。";
pub const NOT_OFFERED: &str = "このセッションでは選べない権限です。画面を読み込み直して、もう一度選んでください。";
/// What is said of an input that is not sent because the permissions were to be narrowed first, before why they were
/// not.
pub const NOT_NARROWED: &str =
    "権限を狭める変更を Codex が受け付けないため、発言を送りませんでした。権限を選び直してください";
/// What is said of an input that is not sent because permissions chosen before it, which do not narrow the session, were
/// not taken, before why they were not. They are not asked for again.
pub const NOT_GIVEN: &str = "選ばれていた権限を Codex が受け付けないため、発言を送りませんでした。今の権限のまま続けるときは、もう一度送ってください";
/// What is said of a change that holds now but could not be written to the file.
pub const NOT_KEPT: &str =
    "権限は変わりましたが、保存できませんでした。Gasho が再起動したあとは、前の権限に戻ることがあります";

const WORKSPACE_WRITE: &str = "workspaceWrite";
const FULL_ACCESS: &str = "dangerFullAccess";
/// The reviewer that is the person.
const PERSON: &str = "user";

/// The permissions a thread can be changed to, the narrowest first.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Preset {
    ReadOnly,
    Ask,
    WorkspaceWrite,
    FullAccessAsk,
    FullAccess,
}

impl Preset {
    pub const ALL: [Preset; 5] = [
        Preset::ReadOnly,
        Preset::Ask,
        Preset::WorkspaceWrite,
        Preset::FullAccessAsk,
        Preset::FullAccess,
    ];

    /// PermissionOption.id, which is also what codex-threads.json has.
    pub fn id(self) -> &'static str {
        match self {
            Preset::ReadOnly => "read-only",
            Preset::Ask => "ask",
            Preset::WorkspaceWrite => "workspace-write",
            Preset::FullAccessAsk => "full-access-ask",
            Preset::FullAccess => "full-access",
        }
    }

    pub fn find(id: &str) -> Option<Preset> {
        Preset::ALL.into_iter().find(|p| p.id() == id)
    }

    fn rank(self) -> Int {
        Int(self as i64)
    }

    fn access(self) -> Access {
        match self {
            Preset::ReadOnly => Access::Read,
            Preset::Ask => Access::Ask,
            Preset::WorkspaceWrite => Access::Edit,
            Preset::FullAccessAsk | Preset::FullAccess => Access::Auto,
        }
    }

    /// The `type` of its sandbox policy.
    fn sandbox(self) -> &'static str {
        match self {
            Preset::ReadOnly => "readOnly",
            Preset::Ask | Preset::WorkspaceWrite => WORKSPACE_WRITE,
            Preset::FullAccessAsk | Preset::FullAccess => FULL_ACCESS,
        }
    }

    fn approval(self) -> &'static str {
        match self {
            Preset::Ask => "untrusted",
            Preset::ReadOnly | Preset::WorkspaceWrite | Preset::FullAccessAsk => "on-request",
            Preset::FullAccess => "never",
        }
    }

    fn option(self) -> PermissionOption {
        PermissionOption {
            access: self.access().into(),
            approval: Some(self.approval().into()),
            id: self.id().into(),
            label: None,
            rank: Some(self.rank()),
            sandbox: Some(self.sandbox().into()),
        }
    }
}

/// What a thread runs with: its sandbox policy, when Codex asks the person, and who answers it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// With what Codex takes for the fields it leaves out (with_defaults).
    #[serde(skip_serializing_if = "Option::is_none")]
    sandbox: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    approval: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reviewer: Option<String>,
    /// It runs with one of Codex's permission profiles, of which the sandbox policy does not tell everything.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    profile: bool,
}

impl Settings {
    /// Of the answer to thread/start, thread/resume or thread/fork (`sandbox`), or the `threadSettings` of
    /// thread/settings/updated (`sandboxPolicy`).
    pub fn of(told: &Value) -> Settings {
        let known = |key: &str| told.get(key).filter(|v| !v.is_null());
        Settings {
            sandbox: known("sandbox").or_else(|| known("sandboxPolicy")).map(with_defaults),
            approval: known("approvalPolicy").cloned(),
            reviewer: known("approvalsReviewer").and_then(Value::as_str).map(String::from),
            profile: known("activePermissionProfile").is_some(),
        }
    }

    pub fn access(&self) -> Access {
        Access::of_codex(&json!({ "sandbox": self.sandbox, "approvalPolicy": self.approval }))
    }

    fn sandbox_type(&self) -> Option<&str> {
        self.sandbox.as_ref()?.get("type")?.as_str()
    }

    /// Its sandbox policy, when that is a workspaceWrite one.
    fn workspace_write(&self) -> Option<&Value> {
        self.sandbox
            .as_ref()
            .filter(|_| self.sandbox_type() == Some(WORKSPACE_WRITE))
    }

    /// Whether it goes less far than `chosen`, or is a permission profile of which that cannot be told: what the person
    /// set elsewhere, which `chosen` is not to undo.
    fn is_narrower(&self, chosen: Preset) -> bool {
        match self.preset() {
            Some(preset) => preset < chosen,
            // Nothing goes less far than reading.
            None if self.profile && chosen > Preset::ReadOnly => self.access() <= chosen.access(),
            // Full access runs everything unasked: under any other approval policy, also one that is none of Gasho's
            // ("on-failure", "granular"), a thread goes less far, which its access does not tell.
            None if chosen == Preset::FullAccess && self.approval_word() != Some(chosen.approval()) => true,
            None => self.access() < chosen.access(),
        }
    }

    /// Codex's word for its approval policy; "granular" for the one that says it of each kind of request.
    fn approval_word(&self) -> Option<&str> {
        match self.approval.as_ref()? {
            Value::String(word) => Some(word),
            Value::Object(o) => o.keys().next().map(String::as_str),
            _ => None,
        }
    }

    /// The preset it is; None of anything else, which no preset is to be taken for.
    pub fn preset(&self) -> Option<Preset> {
        let (sandbox, approval) = (self.sandbox_type()?, self.approval.as_ref()?.as_str()?);
        let online = self.sandbox.as_ref()?.get("networkAccess") == Some(&Value::Bool(true));
        if self.profile || (sandbox == Preset::ReadOnly.sandbox() && online) {
            return None;
        }
        let of_it = |p: &Preset| p.sandbox() == sandbox && p.approval() == approval;
        // What `ask` asks, the person answers: not Codex's own reviewer.
        let asks_them = self.reviewer.as_deref().is_none_or(|r| r == PERSON);
        let found = Preset::ALL.into_iter().find(of_it)?;
        (found != Preset::Ask || asks_them).then_some(found)
    }

    /// Whether it is what `wanted` is. Who answers is not compared when `wanted` does not know it.
    fn is(&self, wanted: &Settings) -> bool {
        self.sandbox == wanted.sandbox
            && self.approval == wanted.approval
            && self.profile == wanted.profile
            && (wanted.reviewer.is_none() || self.reviewer == wanted.reviewer)
    }
}

/// A sandbox policy with what Codex takes for the fields it leaves out: it always tells them, and need not be told them.
pub fn with_defaults(policy: &Value) -> Value {
    let mut policy = policy.clone();
    let defaults = match policy.get("type").and_then(Value::as_str) {
        Some("readOnly") => json!({ "networkAccess": false }),
        Some(WORKSPACE_WRITE) => json!({
            "writableRoots": [], "networkAccess": false, "excludeTmpdirEnvVar": false, "excludeSlashTmp": false,
        }),
        _ => Value::Null,
    };
    if let (Some(policy), Value::Object(defaults)) = (policy.as_object_mut(), defaults) {
        for (key, value) in defaults {
            policy.entry(key).or_insert(value);
        }
    }
    policy
}

/// What both of two workspaceWrite policies let a thread do; what else they say, as `told` does.
fn common(own: &Value, told: &Value) -> Value {
    let on = |policy: &Value, key: &str| policy.get(key) == Some(&Value::Bool(true));
    let roots = |policy: &Value| -> Vec<String> {
        let all = policy.get("writableRoots").and_then(Value::as_array);
        all.into_iter()
            .flatten()
            .filter_map(|r| r.as_str().map(String::from))
            .collect()
    };
    let (ours, theirs) = (roots(own), roots(told));
    let within = |root: &String, of: &[String]| of.iter().any(|o| is_within(root, o));
    let mut both: Vec<&String> = ours.iter().filter(|r| within(r, &theirs)).collect();
    both.extend(theirs.iter().filter(|r| !ours.contains(r) && within(r, &ours)));
    let mut policy = told.clone();
    policy["writableRoots"] = json!(both);
    policy["networkAccess"] = json!(on(own, "networkAccess") && on(told, "networkAccess"));
    for key in ["excludeTmpdirEnvVar", "excludeSlashTmp"] {
        policy[key] = json!(on(own, key) || on(told, key));
    }
    policy
}

/// Whether the folder `path` is `of` or one in it, as they are written.
fn is_within(path: &str, of: &str) -> bool {
    let (path, of) = (Path::new(path), Path::new(of));
    let plain = |p: &Path| !p.components().any(|c| c == Component::ParentDir);
    path == of || (plain(path) && plain(of) && path.starts_with(of))
}

/// The permissions of a thread, as codex-threads.json keeps them.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Permission {
    /// What the person chose last (session.setPermissions); None until they do. The thread is given it again when it is
    /// loaded again, and so are its forks.
    #[serde(skip_serializing_if = "Option::is_none")]
    chosen: Option<Preset>,
    /// The thread's own workspaceWrite policy (its `writableRoots` and `networkAccess`), which the presets that write in
    /// its folder keep, less what another client took from it since. None of a thread that never had one.
    #[serde(skip_serializing_if = "Option::is_none")]
    workspace_write_policy: Option<Value>,
    /// Who answers what the thread asks by itself ("user", "auto_review"), which every preset but `ask` keeps.
    #[serde(skip_serializing_if = "Option::is_none")]
    base_approvals_reviewer: Option<String>,
    /// What the thread has now, as last told.
    #[serde(skip_serializing_if = "Settings::is_unknown")]
    now: Settings,
    /// `chosen` narrows the thread, and Codex did not take it: nothing is sent to the thread before it has.
    #[serde(skip)]
    unsettled: bool,
}

impl Settings {
    fn is_unknown(&self) -> bool {
        *self == Settings::default()
    }
}

impl Permission {
    pub fn is_unknown(&self) -> bool {
        *self == Permission::default()
    }

    pub fn chosen(&self) -> Option<Preset> {
        self.chosen
    }

    /// What is to be given to the thread before anything else is sent to it: only what narrows what it has now, which
    /// another client may have changed since.
    pub fn unsettled(&self) -> Option<Preset> {
        self.chosen.filter(|p| self.unsettled && self.is_narrowed_by(*p))
    }

    /// Whether `preset` is known to go less far than what the thread has.
    fn is_narrowed_by(&self, preset: Preset) -> bool {
        self.now.preset().is_some_and(|now| preset < now)
    }

    pub fn access(&self) -> Access {
        self.now.access()
    }

    /// What Codex says the thread has. Until the person has chosen, what the presets keep is taken from it.
    pub fn told(&mut self, now: Settings) {
        let own = self.chosen.is_none();
        if (own || self.workspace_write_policy.is_none())
            && let Some(policy) = now.workspace_write()
        {
            self.workspace_write_policy = Some(policy.clone());
        }
        // `ask` may be told before its answer comes: who answers is then the preset's, not the thread's.
        let asks = now.preset() == Some(Preset::Ask);
        if self.base_approvals_reviewer.is_none() || (own && !asks && now.reviewer.is_some()) {
            self.base_approvals_reviewer.clone_from(&now.reviewer);
        }
        self.now = now;
    }

    /// `told`, of a thread that goes on. Narrowed elsewhere (in another client of its app-server), the thread is not
    /// widened again when it is loaded again, nor is a fork of it: neither to what was chosen here, nor to the folders,
    /// the network or the reviewer that it had then. What was widened elsewhere is not taken. What Codex tells of a
    /// change made here is what the thread was given, which takes nothing from it.
    pub fn told_since(&mut self, now: Settings) {
        let before = self.chosen;
        if before.is_some_and(|chosen| now.is_narrower(chosen)) {
            self.chosen = now.preset();
            self.unsettled = false;
        }
        // Without a choice, all of it is taken (told).
        if let (Some(before), Some(chosen)) = (before, self.chosen) {
            if let Some(told) = now.workspace_write() {
                let kept = match &self.workspace_write_policy {
                    // It could write anywhere: what it writes to now is less, whatever it is.
                    Some(own) if before.sandbox() != FULL_ACCESS => common(own, told),
                    _ => told.clone(),
                };
                self.workspace_write_policy = Some(kept);
            }
            // In `ask` the person answers because of that.
            let asks = chosen == Preset::Ask || now.preset() == Some(Preset::Ask);
            if !asks && now.reviewer.as_deref() == Some(PERSON) {
                self.base_approvals_reviewer.clone_from(&now.reviewer);
            }
        }
        self.told(now);
    }

    /// The sandbox policy of `preset`, for this thread.
    fn policy(&self, preset: Preset) -> Value {
        match &self.workspace_write_policy {
            Some(own) if preset.sandbox() == WORKSPACE_WRITE => own.clone(),
            _ => json!({ "type": preset.sandbox() }),
        }
    }

    fn reviewer(&self, preset: Preset) -> Option<&str> {
        match preset {
            Preset::Ask => Some(PERSON),
            _ => self.base_approvals_reviewer.as_deref(),
        }
    }

    /// The params of thread/settings/update that give the thread `id` `preset`.
    pub fn params(&self, id: &str, preset: Preset) -> Value {
        let mut params = json!({
            "threadId": id,
            "sandboxPolicy": self.policy(preset),
            "approvalPolicy": preset.approval(),
        });
        // Said of every preset: after `ask`, the thread's own is not the one it has.
        if let Some(reviewer) = self.reviewer(preset) {
            params["approvalsReviewer"] = json!(reviewer);
        }
        params
    }

    /// What the thread has once Codex has taken `params`.
    fn settings(&self, preset: Preset) -> Settings {
        Settings {
            sandbox: Some(with_defaults(&self.policy(preset))),
            approval: Some(json!(preset.approval())),
            reviewer: self.reviewer(preset).map(String::from),
            profile: false,
        }
    }

    /// What the person chose, when a thread that has `now` is to be given it: it has something else, or something more.
    pub fn due(&self, now: &Settings) -> Option<Preset> {
        self.chosen.filter(|p| !now.is(&self.settings(*p)))
    }

    /// `due`, of what the thread has now.
    pub fn due_now(&self) -> Option<Preset> {
        self.due(&self.now)
    }

    /// The person chose `preset`, and the thread has it.
    pub fn chose(&mut self, preset: Preset) {
        self.now = self.settings(preset);
        self.chosen = Some(preset);
        self.unsettled = false;
    }

    /// The person chose `preset`, and Codex did not take it. When it is known to go less far than what the thread has,
    /// the thread is to have it before it goes on; any other is not asked for again.
    pub fn refused(&mut self, preset: Preset) {
        if self.is_narrowed_by(preset) {
            self.chosen = Some(preset);
            self.unsettled = true;
        }
    }

    /// The thread has what was chosen: nothing is to be given to it any more.
    pub fn settled(&mut self) {
        self.unsettled = false;
    }

    /// What a fork takes over: not what the thread has, which the fork is told itself.
    pub fn copied(&self) -> Permission {
        Permission {
            now: Settings::default(),
            unsettled: false,
            ..self.clone()
        }
    }

    /// SessionInfo.permissions, with what it can be changed to when `changeable`.
    pub fn shown(&self, changeable: bool) -> SessionPermissions {
        let preset = self.now.preset();
        SessionPermissions {
            access: self.now.access().into(),
            approval: self.now.approval_word().map(String::from),
            current: preset.map(|p| p.id().into()),
            label: None,
            options: changeable.then(|| Preset::ALL.into_iter().map(Preset::option).collect()),
            rank: preset.map(Preset::rank),
            sandbox: self.now.sandbox_type().map(String::from),
        }
    }
}

#[cfg(test)]
mod tests;
