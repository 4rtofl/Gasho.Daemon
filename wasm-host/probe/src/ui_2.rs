// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The probe's views as plugin API 2.2 has them (interface ui-2, with the parts of revision 2): the daemon probe's, and
// the hub probe's (../../../plugin-host/probe), which has this file too. What the views draw and do: lib.rs says.
use std::cell::RefCell;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};

use crate::exports::gasho::plugin::ui_2;
use crate::gasho::plugin::parts_2::{
    Align, Button, ButtonStyle, Card, Direction, EventValue, Gap, Node, Part, Press, Stack, Text, TextStyle, Tone,
    Tree, UiEvent, ViewHeader, WorktreeTab,
};
use crate::gasho::plugin::types::{PluginError, Session, Worktree};
use crate::gasho::plugin::ui_host;
use crate::gasho::plugin::ui_types::{NoticeOptions, NoticeTone, Screen, ViewContext};
use crate::{DROPPED, GO, Probe, WAITING, spin, user, wasi};

/// What was called of the views, in order: {"new": context}, {"update": context}, {"render": instance}, {"gone": instance}.
static SEEN: Mutex<Vec<Value>> = Mutex::new(Vec::new());

/// What plugin API 2.2 added to a session.
pub fn session_json(s: &Session) -> Value {
    json!({
        "id": s.id(), "status": s.status(), "title": s.title(), "startedAt": s.started_at(),
        "lastActivityAt": s.last_activity_at(), "pendingInputs": s.pending_inputs(), "background": s.background(),
        "awaiting": s.awaiting(), "previousIds": s.previous_ids(), "model": s.model(),
    })
}

/// The probe's methods for plugin API 2.2; none for one it does not have.
pub fn call(method: &str, p: &Value) -> Option<Value> {
    let instance = p.get("instance").and_then(Value::as_str).unwrap_or_default();
    Some(match method {
        "seen" => Value::Array(SEEN.lock().unwrap().clone()),
        "screen-of" => {
            let screen = ui_host::screen_of(instance);
            let there = screen.is_some();
            if let Some(s) = screen {
                for n in 0..p.get("times").and_then(Value::as_u64).unwrap_or(1) {
                    s.toast(&format!("{n}"));
                }
            }
            json!(there)
        }
        _ => return None,
    })
}

fn node(part: Part) -> Node {
    Node {
        part,
        key: None,
        hints: Vec::new(),
    }
}

fn text(t: &str) -> Node {
    node(Part::Text(Text {
        text: t.into(),
        style: TextStyle::Mono,
        tone: Tone::Merged,
        max_lines: None,
        selectable: false,
    }))
}

fn column(children: Vec<u32>) -> Node {
    node(Part::Stack(Stack {
        direction: Direction::Column,
        gap: Gap::Small,
        align: Align::Stretch,
        spread: false,
        children,
    }))
}

fn button(label: &str) -> Node {
    node(Part::Button(Button {
        label: label.into(),
        press: Press::Action(label.into()),
        style: ButtonStyle::Primary,
        icon: None,
        tooltip: None,
        badge: None,
        pressed: None,
        busy: false,
        disabled: false,
        confirm: None,
        shortcut: None,
    }))
}

/// A card whose menu is the node `menu`.
fn card(menu: u32) -> Node {
    node(Part::Card(Card {
        tone: Tone::Neutral,
        press: None,
        menu: Some(menu),
        selected: false,
        tooltip: None,
        children: Vec::new(),
    }))
}

fn header(actions: Vec<u32>) -> Option<ViewHeader> {
    Some(ViewHeader {
        title: "probe".into(),
        subtitle: None,
        icon: None,
        back: None,
        actions,
    })
}

fn context_json(c: &ViewContext) -> Value {
    let app = c.app();
    json!({
        "params": c.params().into_iter().collect::<std::collections::BTreeMap<_, _>>(),
        "session": c.session().map(|s| s.id()),
        "worktree": c.worktree().map(|w| w.path()),
        "drafts": c.drafts(),
        "narrow": app.narrow(),
        "utcOffset": app.utc_offset(),
        "visible": app.visible(),
        "kept": app.kept("sort"),
    })
}

fn value_json(v: &EventValue) -> Value {
    match v {
        EventValue::Texts(t) => json!({"texts": t}),
        EventValue::Task(t) => json!({"task": [t.index, t.checked]}),
        EventValue::Text(t) => json!({"text": t}),
        EventValue::Flag(b) => json!({"flag": b}),
        _ => Value::Null,
    }
}

pub struct View {
    instance: String,
    id: String,
    clicks: RefCell<u32>,
}

impl Drop for View {
    fn drop(&mut self) {
        DROPPED.lock().unwrap().push(self.instance.clone());
    }
}

impl ui_2::GuestView for View {
    fn new(instance: String, context: ViewContext) -> Self {
        SEEN.lock().unwrap().push(json!({"new": context_json(&context)}));
        View {
            instance,
            id: context.id(),
            clicks: RefCell::new(0),
        }
    }

    fn update(&self, context: ViewContext) {
        SEEN.lock().unwrap().push(json!({"update": context_json(&context)}));
    }

    fn render(&self) -> Tree {
        SEEN.lock().unwrap().push(json!({"render": self.instance}));
        let (nodes, header) = match self.id.as_str() {
            "ahead" => (vec![column(vec![1]), text("a")], None),
            "twice" => (vec![text("a"), column(vec![0]), column(vec![0, 1])], None),
            "header-twice" => (vec![button("a"), column(vec![0])], header(vec![0])),
            "wrong-menu" => (vec![text("a"), card(0)], None),
            "many" => ((0..10_001).map(|_| text("a")).collect(), None),
            "large" => (vec![text(&"a".repeat(5 << 20))], None),
            "large-ok" => (vec![text(&"a".repeat(3 << 20))], None),
            "none" => (Vec::new(), None),
            "writes" => {
                crate::gh_write_now("render");
                (Vec::new(), None)
            }
            "spin" => {
                spin();
                (Vec::new(), None)
            }
            _ => (
                vec![
                    button("a"),
                    text(&format!("instance {}", self.instance)),
                    text(&format!("clicks {}", self.clicks.borrow())),
                    column(vec![1, 2]),
                ],
                header(vec![0]),
            ),
        };
        Tree {
            nodes,
            header,
            fill: false,
        }
    }

    async fn handle(&self, event: UiEvent, screen: Screen) -> Result<(), PluginError> {
        *self.clicks.borrow_mut() += 1;
        match event.action.as_str() {
            "toast" => screen.toast(&format!("probe: {}", event.key.unwrap_or_default())),
            "echo" => screen.toast(&value_json(&event.value).to_string()),
            "fail" => return Err(user("probe: handle failed")),
            "panic" => panic!("probe: handle panics"),
            "asks" => {
                let p = [("a".to_string(), "b".to_string())];
                screen.open_session_panel("m1", "s1", "panel", &p);
                screen.replace_page("page", &p);
                screen.replace_worktree_view("m1", "/w", "view", &p);
                screen.open_gasho("home");
                screen.keep("sort", Some("new"));
                screen.keep("sort", None);
                let notice = NoticeOptions::new();
                notice.set_tone(NoticeTone::Error);
                notice.set_detail("detail");
                notice.set_action("元に戻す", "undo");
                screen.notify("message", notice);
                screen.notify("plain", NoticeOptions::new());
                screen.end_terminal("m1", "s1")?;
                screen.send_input("m1", "s1", "text")?;
            }
            "write" => crate::gh_write("handle").await,
            "write-noted" => crate::gh_write_noted("#17 のラベルを変える", "handle").await,
            "write-fails" => crate::gh_write_noted("失敗する", "fail").await,
            // Goes on after it answered: writes once "go" was called.
            "write-later" => {
                wit_bindgen::spawn_local(async {
                    while !GO.load(Ordering::SeqCst) {
                        wasi::clocks::monotonic_clock::wait_for(10_000_000).await;
                    }
                    crate::gh_write("later").await;
                });
            }
            "change-all" => crate::change_all().await,
            // Goes on after it answered, once "go" was called.
            "change-later" => {
                wit_bindgen::spawn_local(async {
                    while !GO.load(Ordering::SeqCst) {
                        wasi::clocks::monotonic_clock::wait_for(10_000_000).await;
                    }
                    crate::change_all().await;
                });
            }
            "end-terminal" => screen.end_terminal("m1", "s1")?,
            "send-input" => screen.send_input("m1", "s1", "text")?,
            // Goes on after it answered: asks the view's screen once "go" was called.
            "later" => {
                let instance = self.instance.clone();
                WAITING.fetch_add(1, Ordering::SeqCst);
                wit_bindgen::spawn_local(async move {
                    while !GO.load(Ordering::SeqCst) {
                        wasi::clocks::monotonic_clock::wait_for(10_000_000).await;
                    }
                    match ui_host::screen_of(&instance) {
                        Some(s) => s.toast(&format!("later: {instance}")),
                        None => SEEN.lock().unwrap().push(json!({"gone": instance})),
                    }
                    WAITING.fetch_sub(1, Ordering::SeqCst);
                });
            }
            "wait" => {
                WAITING.fetch_add(1, Ordering::SeqCst);
                while !GO.load(Ordering::SeqCst) {
                    wasi::clocks::monotonic_clock::wait_for(10_000_000).await;
                }
                WAITING.fetch_sub(1, Ordering::SeqCst);
                screen.toast(&format!("waited: {}", self.instance));
            }
            _ => {}
        }
        Ok(())
    }
}

impl ui_2::Guest for Probe {
    type View = View;

    fn contributions(place: String, _session: Option<Session>, worktree: Option<Worktree>) -> Tree {
        let nodes = match place.as_str() {
            "worktree-tabs" => vec![
                node(Part::WorktreeTab(WorktreeTab {
                    view: "pr".into(),
                    params: vec![("n".into(), "17".into())],
                    label: worktree.map(|w| w.path()).unwrap_or_default(),
                    icon: None,
                    badge: None,
                    tooltip: None,
                })),
                node(Part::Rows(vec![0])),
            ],
            "writes" => {
                crate::gh_write_now("contributions");
                Vec::new()
            }
            _ => Vec::new(),
        };
        Tree {
            nodes,
            header: None,
            fill: false,
        }
    }

    async fn contribution_event(_place: String, event: UiEvent, screen: Screen) -> Result<(), PluginError> {
        if event.action == "write" {
            crate::gh_write("contribution-event").await;
        }
        screen.toast(&event.action);
        Ok(())
    }
}
