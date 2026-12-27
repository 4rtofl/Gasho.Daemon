// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The views and the contributions of a part, whichever parts it draws with: those of revision 2 (a part of plugin API
// 2.2, which exports ui-2), or of revision 1 (of 2.0 and 2.1: ui). A view is made at its first render, told of what
// changed before the next ones (ui-2 only: view.update), and dropped once it is closed and no call into it is under way.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use serde_json::Value;
use wasmtime::component::{
    Accessor, ComponentNamedList, Instance, InstancePre, Lower, Resource, ResourceAny, TypedFunc,
};
use wasmtime::{Result, Store};

use crate::bindings::import::types::PluginError;
use crate::bindings::{export, import, ui_1};
use crate::core::{AppInfo, Core, Session, ViewContext, Worktree};
use crate::groups::{Groups, Write};
use crate::screens::Screen;
use crate::watch::HANDLE_LIMIT;
use crate::{tree, tree_2};

/// In place of a tree that the app cannot draw.
pub const OLD_APP: &str = "このプラグインの画面を出すには、Gasho を新しいバージョンに更新してください。";

/// The same in Gasho.Web, whose last version stays with the parts of revision 1: updating it would not help.
pub const NOT_ON_WEB: &str = "このプラグインの画面は、Gasho.Web では出せません。Gasho Canary で開いてください。";

/// Whether `app` draws the parts of the revision `parts` (it draws those up to app-info.revision); what the person is
/// told when not.
pub fn drawn_by(app: &AppInfo, parts: u32) -> Result<(), String> {
    if app.revision >= parts {
        return Ok(());
    }
    Err(if app.kind == "web" { NOT_ON_WEB } else { OLD_APP }.into())
}

/// A tree, as the part gave it.
pub enum Tree {
    One(ui_1::import::parts::Tree),
    Two(Box<import::parts_2::Tree>),
}

/// A tree for a screen (plugin.view.tree).
#[derive(Clone, Debug, PartialEq)]
pub struct Drawn {
    pub revision: u32,
    /// The protocol's PluginTree, or PluginTree2.
    pub tree: Value,
}

impl Tree {
    /// The tree of a view, checked.
    pub fn of_view(&self) -> Result<Drawn, String> {
        self.check(false)
    }

    /// The tree of the contributions, checked: with no node where the plugin adds nothing.
    pub fn of_contributions(&self) -> Result<Drawn, String> {
        self.check(true)
    }

    fn check(&self, empty: bool) -> Result<Drawn, String> {
        Ok(match self {
            Tree::One(t) => Drawn {
                revision: tree::REVISION,
                tree: tree::check(t, empty)?,
            },
            Tree::Two(t) => Drawn {
                revision: tree_2::REVISION,
                tree: tree_2::check(t)?,
            },
        })
    }
}

/// What the person did, for the parts of a revision.
pub enum Event {
    One(ui_1::import::parts::UiEvent),
    Two(import::parts_2::UiEvent),
}

impl Event {
    /// Reads the protocol's PluginUiEvent for a part that draws with the parts of `revision` (Ui::revision).
    pub fn read(revision: u32, event: &Value) -> Result<Self, String> {
        Ok(if revision == tree::REVISION {
            Event::One(tree::event_from_json(event)?)
        } else {
            Event::Two(tree_2::event_from_json(event)?)
        })
    }
}

/// A view: its resource, once its first render made it, and what it was last told it shows for (ViewContext::key).
#[derive(Default)]
struct View {
    resource: OnceLock<ResourceAny>,
    shows: tokio::sync::Mutex<Value>,
}

/// The views a part has drawn, by instance. The list and each call into a view hold it, and the last to let go of it
/// drops its resource (`let_go`).
#[derive(Default)]
pub struct Views {
    all: Mutex<HashMap<String, Arc<View>>>,
}

impl Views {
    /// Whether an app shows the view `instance`.
    pub fn has(&self, instance: &str) -> bool {
        self.all.lock().unwrap().contains_key(instance)
    }

    /// The views there are now.
    pub fn instances(&self) -> Vec<String> {
        self.all.lock().unwrap().keys().cloned().collect()
    }

    fn of(&self, instance: &str) -> Arc<View> {
        self.all.lock().unwrap().entry(instance.into()).or_default().clone()
    }
}

/// Lets go of a view that was closed, or whose call has ended. Its resource cannot be dropped while a call into it is
/// under way: wasmtime answers with an error, and the part would end.
async fn let_go<T: Send + 'static>(a: &Accessor<T>, view: Arc<View>) -> Result<()> {
    match Arc::into_inner(view).and_then(|v| v.resource.into_inner()) {
        Some(r) => r.resource_drop_concurrent(a).await,
        None => Ok(()),
    }
}

enum Guest {
    One(ui_1::export::ui::Guest),
    Two(export::ui_2::Guest, Handlers),
}

type Handled = (Result<(), PluginError>,);
type Event2 = import::parts_2::UiEvent;

/// The handlers of ui-2, called directly: their task groups are marked when they may write to GitHub (groups.rs).
#[derive(Clone, Copy)]
struct Handlers {
    handle: TypedFunc<(ResourceAny, Event2, Resource<Screen>), Handled>,
    contribution_event: TypedFunc<(String, Event2, Resource<Screen>), Handled>,
}

impl Handlers {
    fn load<T>(store: &mut Store<T>, instance: &Instance) -> Result<Self> {
        let name = format!("gasho:plugin/ui-2@{}.0", crate::API);
        let ui = instance.get_export_index(&mut *store, None, &name);
        let mut index = |f: &str| {
            let i = ui
                .as_ref()
                .and_then(|ui| instance.get_export_index(&mut *store, Some(ui), f));
            i.ok_or_else(|| wasmtime::Error::msg(format!("no {f} in {name}")))
        };
        let (handle, contribution_event) = (index("[method]view.handle")?, index("contribution-event")?);
        Ok(Handlers {
            handle: instance.get_typed_func(&mut *store, handle)?,
            contribution_event: instance.get_typed_func(&mut *store, contribution_event)?,
        })
    }
}

/// Calls a handler, which may write to GitHub until it has answered (or its time has passed) when `write` says so.
async fn call_handler<T, P>(
    a: &Accessor<T>,
    f: TypedFunc<P, Handled>,
    params: P,
    write: Option<(&Groups, Write)>,
) -> Result<Result<(), PluginError>>
where
    T: Send + 'static,
    P: ComponentNamedList + Lower + 'static,
{
    let call = a.with(|s| f.start_call_concurrent(s, params))?;
    let may_write = write.map(|(groups, w)| groups.allow_write(call.group(), Instant::now() + HANDLE_LIMIT, w));
    let r = f.finish_call_concurrent(a, call).await;
    // The tasks it leaves behind are of its group, and go on.
    drop(may_write);
    Ok(r?.0)
}

/// The views and the contributions of an instance (its export ui-2 or ui).
pub struct Ui<T: 'static> {
    guest: Guest,
    core: fn(&mut T) -> &mut Core,
    views: Arc<Views>,
}

impl<T: Send + 'static> Ui<T> {
    pub fn load(
        store: &mut Store<T>,
        pre: &InstancePre<T>,
        instance: &Instance,
        core: fn(&mut T) -> &mut Core,
        views: Arc<Views>,
    ) -> Result<Self> {
        let guest = match (
            export::ui_2::GuestIndices::new(pre),
            ui_1::export::ui::GuestIndices::new(pre),
        ) {
            (Ok(i), _) => Guest::Two(i.load(&mut *store, instance)?, Handlers::load(store, instance)?),
            (Err(_), Ok(i)) => Guest::One(i.load(&mut *store, instance)?),
            (Err(e), Err(_)) => return Err(e),
        };
        Ok(Self { guest, core, views })
    }

    /// The revision of the parts it draws with.
    pub fn revision(&self) -> u32 {
        match self.guest {
            Guest::One(_) => tree::REVISION,
            Guest::Two(..) => tree_2::REVISION,
        }
    }

    /// Gives the part a resource.
    fn give<R: Send + 'static>(&self, a: &Accessor<T>, r: R) -> Result<Resource<R>> {
        Ok(a.with(|mut s| (self.core)(s.get()).table.push(r))?)
    }

    /// view.render of the view `instance`, made first when there is none; of ui-2, told first (view.update) when `context`
    /// is not what it was last told.
    pub async fn render(&self, a: &Accessor<T>, instance: String, context: ViewContext) -> Result<Tree> {
        let view = self.views.of(&instance);
        let tree = self.draw(a, &view, instance, context).await?;
        let_go(a, view).await?;
        Ok(tree)
    }

    async fn draw(&self, a: &Accessor<T>, view: &View, instance: String, context: ViewContext) -> Result<Tree> {
        let made = {
            // Held until it was made, or told: of two renders at once, the second one finds what the first one told.
            let mut shows = view.shows.lock().await;
            let key = context.key();
            match (view.resource.get().copied(), &self.guest) {
                (None, guest) => {
                    let context = self.give(a, context)?;
                    let made = match guest {
                        Guest::One(g) => g.view().call_constructor(a, instance, context).await?,
                        Guest::Two(g, _) => g.view().call_constructor(a, instance, context).await?,
                    };
                    let _ = view.resource.set(made);
                    *shows = key;
                    made
                }
                (Some(made), Guest::Two(g, _)) if *shows != key => {
                    let context = self.give(a, context)?;
                    g.view().call_update(a, made, context).await?;
                    *shows = key;
                    made
                }
                (Some(made), _) => made,
            }
        };
        Ok(match &self.guest {
            Guest::One(g) => Tree::One(g.view().call_render(a, made).await?),
            Guest::Two(g, _) => Tree::Two(Box::new(g.view().call_render(a, made).await?)),
        })
    }

    /// ui.contributions.
    pub async fn contributions(
        &self,
        a: &Accessor<T>,
        place: String,
        session: Option<Session>,
        worktree: Option<Worktree>,
    ) -> Result<Tree> {
        let session = session.map(|s| self.give(a, s)).transpose()?;
        let worktree = worktree.map(|w| self.give(a, w)).transpose()?;
        Ok(match &self.guest {
            Guest::One(g) => Tree::One(g.call_contributions(a, place, session, worktree).await?),
            Guest::Two(g, _) => Tree::Two(Box::new(g.call_contributions(a, place, session, worktree).await?)),
        })
    }

    /// view.handle of the view `instance`; none when there is no such view. `write`: that of ui-2 may write to GitHub.
    pub async fn handle(
        &self,
        a: &Accessor<T>,
        instance: &str,
        event: Event,
        screen: Screen,
        write: Option<(&Groups, Write)>,
    ) -> Result<Option<Result<(), PluginError>>> {
        let view = self.views.all.lock().unwrap().get(instance).cloned();
        let Some((view, made)) = view.and_then(|v| {
            let made = v.resource.get().copied()?;
            Some((v, made))
        }) else {
            return Ok(None);
        };
        let screen = self.give(a, screen)?;
        let r = match (&self.guest, event) {
            (Guest::One(g), Event::One(e)) => g.view().call_handle(a, made, e, screen).await?,
            (Guest::Two(_, h), Event::Two(e)) => call_handler(a, h.handle, (made, e, screen), write).await?,
            _ => return Err(other_revision()),
        };
        let_go(a, view).await?;
        Ok(Some(r))
    }

    /// ui.contribution-event. `write`: as handle's.
    pub async fn contribution_event(
        &self,
        a: &Accessor<T>,
        place: String,
        event: Event,
        screen: Screen,
        write: Option<(&Groups, Write)>,
    ) -> Result<Result<(), PluginError>> {
        let screen = self.give(a, screen)?;
        match (&self.guest, event) {
            (Guest::One(g), Event::One(e)) => g.call_contribution_event(a, place, e, screen).await,
            (Guest::Two(_, h), Event::Two(e)) => call_handler(a, h.contribution_event, (place, e, screen), write).await,
            _ => Err(other_revision()),
        }
    }

    /// The app shows the view no more.
    pub async fn close(&self, a: &Accessor<T>, instance: &str) -> Result<()> {
        let view = self.views.all.lock().unwrap().remove(instance);
        match view {
            Some(v) => let_go(a, v).await,
            None => Ok(()),
        }
    }
}

/// An event read for the parts of another revision than the part's own: a mistake of the host.
fn other_revision() -> wasmtime::Error {
    wasmtime::Error::msg("the event is not of the part's revision")
}
