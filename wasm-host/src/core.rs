// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What every part's store holds, whatever host runs it: WASI, the table of the resources the host made, the memory
// limit. And those resources that are only data (types and ui-types of the WIT): a session, a worktree, a call, the
// place of a view, the app it shows in, and the screen (screens.rs) an event came from.
use std::sync::{Arc, OnceLock};

use serde_json::{Map, Value, json};
use wasmtime::Result;
use wasmtime::component::{HasData, Linker, Resource, ResourceTable};
use wasmtime_wasi::{WasiCtx, WasiCtxView};

use crate::bindings::import::types::{GithubRepo, PluginError, SessionRepo};
use crate::bindings::import::ui_types::{Attachment, NoticeTone};
use crate::bindings::import::{parts_2, types, ui_types};
use crate::bindings::ui_1::import::parts;
pub use crate::screens::Screen;
use crate::watch::Limits;

pub struct Core {
    pub wasi: WasiCtx,
    pub table: ResourceTable,
    pub limits: Limits,
}

impl Core {
    pub fn new(wasi: WasiCtx) -> Self {
        Self {
            wasi,
            table: ResourceTable::new(),
            limits: Limits::new(),
        }
    }

    /// For the store data's WasiView.
    pub fn wasi_view(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// What the interfaces of core.rs are given: the store data's Core.
pub struct CoreData;

impl HasData for CoreData {
    type Data<'a> = &'a mut Core;
}

/// Adds the interfaces of core.rs (types, ui-types, parts, parts-2) and WASI (wasi:cli/imports@0.3.0) to `linker`.
pub fn add_to_linker<T>(linker: &mut Linker<T>, core: fn(&mut T) -> &mut Core) -> Result<()>
where
    T: wasmtime_wasi::WasiView + Send + 'static,
{
    wasmtime_wasi::p3::add_to_linker(linker)?;
    types::add_to_linker::<T, CoreData>(linker, core)?;
    ui_types::add_to_linker::<T, CoreData>(linker, core)?;
    parts::add_to_linker::<T, CoreData>(linker, core)?;
    parts_2::add_to_linker::<T, CoreData>(linker, core)?;
    Ok(())
}

/// A repository of a session: its path, its folder, its GitHub repository (owner, name) and its branch.
pub type RepoOf = (String, String, Option<(String, String)>, Option<String>);

/// A session, as it stood when it was read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub id: String,
    pub machine: String,
    pub agent: String,
    pub cwd: String,
    pub name: Option<String>,
    pub managed: bool,
    pub profile: Option<String>,
    pub status: String,
    pub github: Option<(String, String)>,
    pub branch: Option<String>,
    /// path, dir, github (owner, name), branch.
    pub repos: Vec<RepoOf>,
    // Since plugin API 2.2.
    pub title: Option<String>,
    pub started_at: Option<u64>,
    pub last_activity_at: Option<u64>,
    pub pending_inputs: u32,
    /// How many tasks its agent runs in the background.
    pub background: u32,
    /// What it waits for before it goes on by itself.
    pub awaiting: Option<String>,
    pub previous_ids: Vec<String>,
    pub model: Option<String>,
}

/// A worktree, as it stood when it was read.
#[derive(Clone, Debug, Default)]
pub struct Worktree {
    pub machine: String,
    pub path: String,
    pub branch: Option<String>,
    pub repo: Option<String>,
    pub github: Option<(String, String)>,
    pub sessions: Vec<String>,
}

/// A working server, as the Gasho server knows it (daemons.working-server of world hub-plugin).
#[derive(Clone, Debug, Default)]
pub struct WorkingServer {
    pub id: String,
    pub name: String,
    pub online: bool,
    /// The version of the plugin enabled there.
    pub plugin_version: Option<String>,
    pub agents: Vec<Agent>,
    /// Those its sessions can be started with, besides none.
    pub profiles: Vec<String>,
}

/// An agent installed on a working server (daemons.agent).
#[derive(Clone, Debug, Default)]
pub struct Agent {
    pub id: String,
    pub status: String,
    pub can_launch: bool,
    pub operations: Vec<String>,
    pub models: Vec<AgentModel>,
}

/// A model of an agent (daemons.agent-model).
#[derive(Clone, Debug, Default)]
pub struct AgentModel {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
}

/// A call of methods.call.
#[derive(Clone, Debug, Default)]
pub struct CallContext {
    pub kind: String,
    pub caller: String,
    pub machine: Option<String>,
    pub session: Option<Session>,
}

/// The app a view shows in.
#[derive(Clone, Debug, Default)]
pub struct AppInfo {
    pub kind: String,
    pub revision: u32,
    pub narrow: bool,
    /// A JSON object.
    pub settings: String,
    /// In minutes.
    pub utc_offset: i32,
    /// The person cannot see it now.
    pub hidden: bool,
    /// What screen.keep kept there, by name.
    pub kept: Vec<(String, String)>,
}

/// Where a view shows, and for what.
#[derive(Clone, Debug, Default)]
pub struct ViewContext {
    pub slot: String,
    pub id: String,
    pub params: Vec<(String, String)>,
    pub session: Option<Session>,
    pub worktree: Option<Worktree>,
    pub selected_text: Option<String>,
    pub reply_text: Option<String>,
    pub text_before: Option<String>,
    pub text_after: Option<String>,
    pub file_path: Option<String>,
    /// name, url, media type.
    pub attachment: Option<(String, String, Option<String>)>,
    /// The keys of the fields that the device has a draft of.
    pub drafts: Vec<String>,
    pub app: AppInfo,
}

impl ViewContext {
    /// What the view shows for, to tell whether it changed (view.update): the same for the same session and worktree,
    /// however they stand, and in whatever order the params, the settings and what is kept come.
    pub fn key(&self) -> Value {
        let named = |v: &[(String, String)]| {
            let all: Map<String, Value> = v.iter().map(|(k, v)| (k.clone(), v.clone().into())).collect();
            Value::Object(all)
        };
        let settings = serde_json::from_str(&self.app.settings).unwrap_or_else(|_| json!(self.app.settings));
        json!({
            "slot": self.slot,
            "id": self.id,
            "params": named(&self.params),
            "session": self.session.as_ref().map(|s| [&s.machine, &s.id]),
            "worktree": self.worktree.as_ref().map(|w| [&w.machine, &w.path]),
            "selectedText": self.selected_text,
            "replyText": self.reply_text,
            "textBefore": self.text_before,
            "textAfter": self.text_after,
            "filePath": self.file_path,
            "attachment": self.attachment,
            "drafts": self.drafts,
            "app": {
                "kind": self.app.kind,
                "revision": self.app.revision,
                "narrow": self.app.narrow,
                "settings": settings,
                "utcOffset": self.app.utc_offset,
                "hidden": self.app.hidden,
                "kept": named(&self.app.kept),
            },
        })
    }
}

/// A message at the bottom of a screen (ui-types.notice-options).
#[derive(Clone, Debug, Default)]
pub struct NoticeOptions {
    pub tone: Option<NoticeTone>,
    pub detail: Option<String>,
    /// A button in it: its label, and its action.
    pub action: Option<(String, String)>,
}

/// How to call a daemon part (daemons.call-options).
#[derive(Clone, Debug, Default)]
pub struct CallOptions {
    pub summary: Option<String>,
    pub timeout_ms: Option<u32>,
}

/// What to switch a session to before a message (sessions.input-options).
#[derive(Clone, Debug, Default)]
pub struct InputOptions {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub ultracode: Option<bool>,
    pub agent_model: Option<String>,
    pub agent_effort: Option<String>,
}

/// How to start a session (sessions.launch-options).
#[derive(Clone, Debug, Default)]
pub struct LaunchOptions {
    pub cwd: String,
    pub name: Option<String>,
    pub trust: bool,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub profile: Option<String>,
    /// The agent is told that Gasho draws tables and charts in its answers.
    pub tables: bool,
}

/// What the person sent in a conversation, or what the agent answered (sessions.message).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Message {
    pub id: Option<String>,
    /// "user" or "assistant".
    pub role: String,
    pub text: String,
    /// ms since the epoch.
    pub at: Option<u64>,
}

/// How to ask a copy of a session (sessions.ask-options): what is not set is the host's to choose.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AskOptions {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub timeout_ms: Option<u32>,
}

/// A question put to a copy of a session (sessions.asked). Dropped (by the part, or with its store), its `stop` goes
/// with it, and whoever runs the copy stops it.
pub struct Asked {
    /// The copy runs while this is there.
    pub stop: tokio::sync::watch::Sender<bool>,
    /// The answer, once there is one.
    pub answer: tokio::sync::watch::Receiver<Option<Result<String, PluginError>>>,
}

/// An image attached on GitHub (github.attachment).
#[derive(Clone, Debug, PartialEq)]
pub struct GithubImage {
    /// "image/png", "image/jpeg", …
    pub media_type: String,
    pub data: Arc<Vec<u8>>,
    /// Of the data, once it was asked for.
    pub sha256: Arc<OnceLock<String>>,
}

/// A command a part started with process.spawn; the host that runs it fills it in (and stops it when it is dropped).
pub struct Child {
    pub stdin: Option<tokio::process::ChildStdin>,
    pub stdout: Option<tokio::process::ChildStdout>,
    pub stderr: Option<tokio::process::ChildStderr>,
    /// Its end once known: (exit code, signal).
    pub exit: tokio::sync::watch::Receiver<Option<(Option<i32>, Option<i32>)>>,
    /// SIGTERM to its process group, then SIGKILL 5 s later.
    pub kill: Arc<dyn Fn() + Send + Sync>,
}

impl Drop for Child {
    fn drop(&mut self) {
        if self.exit.borrow().is_none() {
            (self.kill)();
        }
    }
}

fn params(v: &[(String, String)]) -> Value {
    Value::Object(v.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect())
}

fn github(g: &Option<(String, String)>) -> Option<GithubRepo> {
    g.as_ref().map(|(owner, name)| GithubRepo {
        owner: owner.clone(),
        name: name.clone(),
    })
}

impl types::Host for Core {}

impl types::HostSession for Core {
    fn id(&mut self, s: Resource<Session>) -> Result<String> {
        Ok(self.table.get(&s)?.id.clone())
    }
    fn machine(&mut self, s: Resource<Session>) -> Result<String> {
        Ok(self.table.get(&s)?.machine.clone())
    }
    fn agent(&mut self, s: Resource<Session>) -> Result<String> {
        Ok(self.table.get(&s)?.agent.clone())
    }
    fn cwd(&mut self, s: Resource<Session>) -> Result<String> {
        Ok(self.table.get(&s)?.cwd.clone())
    }
    fn name(&mut self, s: Resource<Session>) -> Result<Option<String>> {
        Ok(self.table.get(&s)?.name.clone())
    }
    fn managed(&mut self, s: Resource<Session>) -> Result<bool> {
        Ok(self.table.get(&s)?.managed)
    }
    fn profile(&mut self, s: Resource<Session>) -> Result<Option<String>> {
        Ok(self.table.get(&s)?.profile.clone())
    }
    fn status(&mut self, s: Resource<Session>) -> Result<String> {
        Ok(self.table.get(&s)?.status.clone())
    }
    fn github(&mut self, s: Resource<Session>) -> Result<Option<GithubRepo>> {
        Ok(github(&self.table.get(&s)?.github))
    }
    fn branch(&mut self, s: Resource<Session>) -> Result<Option<String>> {
        Ok(self.table.get(&s)?.branch.clone())
    }
    fn repos(&mut self, s: Resource<Session>) -> Result<Vec<SessionRepo>> {
        Ok(self
            .table
            .get(&s)?
            .repos
            .iter()
            .map(|(path, dir, g, branch)| SessionRepo {
                path: path.clone(),
                dir: dir.clone(),
                github: github(g),
                branch: branch.clone(),
            })
            .collect())
    }
    fn title(&mut self, s: Resource<Session>) -> Result<Option<String>> {
        Ok(self.table.get(&s)?.title.clone())
    }
    fn started_at(&mut self, s: Resource<Session>) -> Result<Option<u64>> {
        Ok(self.table.get(&s)?.started_at)
    }
    fn last_activity_at(&mut self, s: Resource<Session>) -> Result<Option<u64>> {
        Ok(self.table.get(&s)?.last_activity_at)
    }
    fn pending_inputs(&mut self, s: Resource<Session>) -> Result<u32> {
        Ok(self.table.get(&s)?.pending_inputs)
    }
    fn background(&mut self, s: Resource<Session>) -> Result<u32> {
        Ok(self.table.get(&s)?.background)
    }
    fn awaiting(&mut self, s: Resource<Session>) -> Result<Option<String>> {
        Ok(self.table.get(&s)?.awaiting.clone())
    }
    fn previous_ids(&mut self, s: Resource<Session>) -> Result<Vec<String>> {
        Ok(self.table.get(&s)?.previous_ids.clone())
    }
    fn model(&mut self, s: Resource<Session>) -> Result<Option<String>> {
        Ok(self.table.get(&s)?.model.clone())
    }
    fn drop(&mut self, s: Resource<Session>) -> Result<()> {
        self.table.delete(s)?;
        Ok(())
    }
}

impl types::HostWorktree for Core {
    fn machine(&mut self, w: Resource<Worktree>) -> Result<String> {
        Ok(self.table.get(&w)?.machine.clone())
    }
    fn path(&mut self, w: Resource<Worktree>) -> Result<String> {
        Ok(self.table.get(&w)?.path.clone())
    }
    fn branch(&mut self, w: Resource<Worktree>) -> Result<Option<String>> {
        Ok(self.table.get(&w)?.branch.clone())
    }
    fn repo(&mut self, w: Resource<Worktree>) -> Result<Option<String>> {
        Ok(self.table.get(&w)?.repo.clone())
    }
    fn github(&mut self, w: Resource<Worktree>) -> Result<Option<GithubRepo>> {
        Ok(github(&self.table.get(&w)?.github))
    }
    fn sessions(&mut self, w: Resource<Worktree>) -> Result<Vec<String>> {
        Ok(self.table.get(&w)?.sessions.clone())
    }
    fn drop(&mut self, w: Resource<Worktree>) -> Result<()> {
        self.table.delete(w)?;
        Ok(())
    }
}

impl types::HostCallContext for Core {
    fn kind(&mut self, c: Resource<CallContext>) -> Result<String> {
        Ok(self.table.get(&c)?.kind.clone())
    }
    fn caller(&mut self, c: Resource<CallContext>) -> Result<String> {
        Ok(self.table.get(&c)?.caller.clone())
    }
    fn machine(&mut self, c: Resource<CallContext>) -> Result<Option<String>> {
        Ok(self.table.get(&c)?.machine.clone())
    }
    fn session(&mut self, c: Resource<CallContext>) -> Result<Option<Resource<Session>>> {
        let s = self.table.get(&c)?.session.clone();
        Ok(match s {
            Some(s) => Some(self.table.push(s)?),
            None => None,
        })
    }
    fn drop(&mut self, c: Resource<CallContext>) -> Result<()> {
        self.table.delete(c)?;
        Ok(())
    }
}

impl ui_types::Host for Core {}

impl ui_types::HostAppInfo for Core {
    fn kind(&mut self, a: Resource<AppInfo>) -> Result<String> {
        Ok(self.table.get(&a)?.kind.clone())
    }
    fn revision(&mut self, a: Resource<AppInfo>) -> Result<u32> {
        Ok(self.table.get(&a)?.revision)
    }
    fn narrow(&mut self, a: Resource<AppInfo>) -> Result<bool> {
        Ok(self.table.get(&a)?.narrow)
    }
    fn settings(&mut self, a: Resource<AppInfo>) -> Result<String> {
        Ok(self.table.get(&a)?.settings.clone())
    }
    fn utc_offset(&mut self, a: Resource<AppInfo>) -> Result<i32> {
        Ok(self.table.get(&a)?.utc_offset)
    }
    fn visible(&mut self, a: Resource<AppInfo>) -> Result<bool> {
        Ok(!self.table.get(&a)?.hidden)
    }
    fn kept(&mut self, a: Resource<AppInfo>, name: String) -> Result<Option<String>> {
        let kept = &self.table.get(&a)?.kept;
        Ok(kept.iter().find(|(n, _)| *n == name).map(|(_, v)| v.clone()))
    }
    fn drop(&mut self, a: Resource<AppInfo>) -> Result<()> {
        self.table.delete(a)?;
        Ok(())
    }
}

impl ui_types::HostViewContext for Core {
    fn slot(&mut self, v: Resource<ViewContext>) -> Result<String> {
        Ok(self.table.get(&v)?.slot.clone())
    }
    fn id(&mut self, v: Resource<ViewContext>) -> Result<String> {
        Ok(self.table.get(&v)?.id.clone())
    }
    fn params(&mut self, v: Resource<ViewContext>) -> Result<Vec<(String, String)>> {
        Ok(self.table.get(&v)?.params.clone())
    }
    fn session(&mut self, v: Resource<ViewContext>) -> Result<Option<Resource<Session>>> {
        let s = self.table.get(&v)?.session.clone();
        Ok(match s {
            Some(s) => Some(self.table.push(s)?),
            None => None,
        })
    }
    fn worktree(&mut self, v: Resource<ViewContext>) -> Result<Option<Resource<Worktree>>> {
        let w = self.table.get(&v)?.worktree.clone();
        Ok(match w {
            Some(w) => Some(self.table.push(w)?),
            None => None,
        })
    }
    fn selected_text(&mut self, v: Resource<ViewContext>) -> Result<Option<String>> {
        Ok(self.table.get(&v)?.selected_text.clone())
    }
    fn reply_text(&mut self, v: Resource<ViewContext>) -> Result<Option<String>> {
        Ok(self.table.get(&v)?.reply_text.clone())
    }
    fn text_before(&mut self, v: Resource<ViewContext>) -> Result<Option<String>> {
        Ok(self.table.get(&v)?.text_before.clone())
    }
    fn text_after(&mut self, v: Resource<ViewContext>) -> Result<Option<String>> {
        Ok(self.table.get(&v)?.text_after.clone())
    }
    fn file_path(&mut self, v: Resource<ViewContext>) -> Result<Option<String>> {
        Ok(self.table.get(&v)?.file_path.clone())
    }
    fn attachment(&mut self, v: Resource<ViewContext>) -> Result<Option<Attachment>> {
        Ok(self
            .table
            .get(&v)?
            .attachment
            .as_ref()
            .map(|(name, url, media_type)| Attachment {
                name: name.clone(),
                url: url.clone(),
                media_type: media_type.clone(),
            }))
    }
    fn app(&mut self, v: Resource<ViewContext>) -> Result<Resource<AppInfo>> {
        let a = self.table.get(&v)?.app.clone();
        Ok(self.table.push(a)?)
    }
    fn drafts(&mut self, v: Resource<ViewContext>) -> Result<Vec<String>> {
        Ok(self.table.get(&v)?.drafts.clone())
    }
    fn drop(&mut self, v: Resource<ViewContext>) -> Result<()> {
        self.table.delete(v)?;
        Ok(())
    }
}

impl ui_types::HostScreen for Core {
    fn open_page(&mut self, s: Resource<Screen>, page: String, p: Vec<(String, String)>) -> Result<()> {
        self.table
            .get(&s)?
            .push(json!({"type": "open-page", "page": page, "params": params(&p)}));
        Ok(())
    }
    fn open_panel(&mut self, s: Resource<Screen>, panel: String, p: Vec<(String, String)>) -> Result<()> {
        self.table
            .get(&s)?
            .push(json!({"type": "open-panel", "panel": panel, "params": params(&p)}));
        Ok(())
    }
    fn replace_panel(&mut self, s: Resource<Screen>, panel: String, p: Vec<(String, String)>) -> Result<()> {
        self.table
            .get(&s)?
            .push(json!({"type": "replace-panel", "panel": panel, "params": params(&p)}));
        Ok(())
    }
    fn close_panel(&mut self, s: Resource<Screen>) -> Result<()> {
        self.table.get(&s)?.push(json!({"type": "close-panel"}));
        Ok(())
    }
    fn open_session(&mut self, s: Resource<Screen>, machine: String, session_id: String) -> Result<()> {
        self.table
            .get(&s)?
            .push(json!({"type": "open-session", "machine": machine, "sessionId": session_id}));
        Ok(())
    }
    fn open_worktree_view(
        &mut self,
        s: Resource<Screen>,
        machine: String,
        path: String,
        view: String,
        p: Vec<(String, String)>,
    ) -> Result<()> {
        self.table.get(&s)?.push(json!({
            "type": "open-worktree-view", "machine": machine, "path": path, "view": view, "params": params(&p)
        }));
        Ok(())
    }
    fn open_url(&mut self, s: Resource<Screen>, url: String) -> Result<()> {
        // Only https links leave Gasho (the WIT's open-url); others are not asked of the screen.
        if url.starts_with("https://") {
            self.table.get(&s)?.push(json!({"type": "open-url", "url": url}));
        }
        Ok(())
    }
    fn toast(&mut self, s: Resource<Screen>, message: String) -> Result<()> {
        self.table.get(&s)?.push(json!({"type": "toast", "message": message}));
        Ok(())
    }
    fn copy_text(&mut self, s: Resource<Screen>, text: String) -> Result<()> {
        self.table.get(&s)?.push(json!({"type": "copy-text", "text": text}));
        Ok(())
    }
    fn open_session_panel(
        &mut self,
        s: Resource<Screen>,
        machine: String,
        session_id: String,
        panel: String,
        p: Vec<(String, String)>,
    ) -> Result<()> {
        self.table.get(&s)?.push(json!({
            "type": "open-session-panel", "machine": machine, "sessionId": session_id, "panel": panel,
            "params": params(&p),
        }));
        Ok(())
    }
    fn replace_page(&mut self, s: Resource<Screen>, page: String, p: Vec<(String, String)>) -> Result<()> {
        self.table
            .get(&s)?
            .push(json!({"type": "replace-page", "page": page, "params": params(&p)}));
        Ok(())
    }
    fn replace_worktree_view(
        &mut self,
        s: Resource<Screen>,
        machine: String,
        path: String,
        view: String,
        p: Vec<(String, String)>,
    ) -> Result<()> {
        self.table.get(&s)?.push(json!({
            "type": "replace-worktree-view", "machine": machine, "path": path, "view": view, "params": params(&p),
        }));
        Ok(())
    }
    fn open_gasho(&mut self, s: Resource<Screen>, name: String) -> Result<()> {
        self.table.get(&s)?.push(json!({"type": "open-gasho", "name": name}));
        Ok(())
    }
    fn keep(&mut self, s: Resource<Screen>, name: String, value: Option<String>) -> Result<()> {
        let mut action = json!({"type": "keep", "name": name});
        if let Some(v) = value {
            action["value"] = v.into();
        }
        self.table.get(&s)?.push(action);
        Ok(())
    }
    fn notify(&mut self, s: Resource<Screen>, message: String, options: Resource<NoticeOptions>) -> Result<()> {
        let o = self.table.delete(options)?;
        let tone = match o.tone {
            None | Some(NoticeTone::Info) => "info",
            Some(NoticeTone::Success) => "success",
            Some(NoticeTone::Warning) => "warning",
            Some(NoticeTone::Error) => "error",
        };
        let mut action = json!({"type": "notify", "message": message, "tone": tone});
        if let Some(d) = o.detail {
            action["detail"] = d.into();
        }
        if let Some((label, name)) = o.action {
            action["action"] = json!({"label": label, "action": name});
        }
        self.table.get(&s)?.push(action);
        Ok(())
    }
    fn end_terminal(
        &mut self,
        s: Resource<Screen>,
        machine: String,
        session_id: String,
    ) -> Result<Result<(), PluginError>> {
        let screen = self.table.get(&s)?;
        Ok(screen.permitted("terminal").map(|()| {
            screen.push(json!({"type": "end-terminal", "machine": machine, "sessionId": session_id}));
        }))
    }
    fn send_input(
        &mut self,
        s: Resource<Screen>,
        machine: String,
        session_id: String,
        text: String,
    ) -> Result<Result<(), PluginError>> {
        let screen = self.table.get(&s)?;
        Ok(screen.permitted("session.input").map(|()| {
            screen.push(json!({"type": "send-input", "machine": machine, "sessionId": session_id, "text": text}));
        }))
    }
    fn drop(&mut self, s: Resource<Screen>) -> Result<()> {
        self.table.delete(s)?;
        Ok(())
    }
}

impl ui_types::HostNoticeOptions for Core {
    fn new(&mut self) -> Result<Resource<NoticeOptions>> {
        Ok(self.table.push(NoticeOptions::default())?)
    }
    fn set_tone(&mut self, o: Resource<NoticeOptions>, tone: NoticeTone) -> Result<()> {
        self.table.get_mut(&o)?.tone = Some(tone);
        Ok(())
    }
    fn set_detail(&mut self, o: Resource<NoticeOptions>, detail: String) -> Result<()> {
        self.table.get_mut(&o)?.detail = Some(detail);
        Ok(())
    }
    fn set_action(&mut self, o: Resource<NoticeOptions>, label: String, action: String) -> Result<()> {
        self.table.get_mut(&o)?.action = Some((label, action));
        Ok(())
    }
    fn drop(&mut self, o: Resource<NoticeOptions>) -> Result<()> {
        self.table.delete(o)?;
        Ok(())
    }
}

impl parts::Host for Core {}

impl parts_2::Host for Core {}
