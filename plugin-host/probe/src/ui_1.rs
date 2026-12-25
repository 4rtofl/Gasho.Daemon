// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The probe's views as plugin API 2.0 and 2.1 have them (interface ui, with the parts of revision 1).
use std::cell::RefCell;
use std::sync::atomic::Ordering;

use crate::exports::gasho::plugin::ui;
use crate::gasho::plugin::daemons;
use crate::gasho::plugin::parts::{
    Align, Direction, Gap, Group, Node, Part, SessionRef, Stack, Text, TextStyle, Tone, Tree, UiEvent,
};
use crate::gasho::plugin::types::{PluginError, Session, Worktree};
use crate::gasho::plugin::ui_types::{Screen, ViewContext};
use crate::{DROPPED, GO, Probe, WAITING, user, wasi};

fn text(t: &str) -> Node {
    Node {
        part: Part::Text(Text {
            text: t.into(),
            style: TextStyle::Normal,
            tone: Tone::Neutral,
            max_lines: None,
            selectable: false,
        }),
        key: None,
    }
}

fn column(children: Vec<u32>) -> Node {
    Node {
        part: Part::Stack(Stack {
            direction: Direction::Column,
            gap: Gap::Small,
            align: Align::Stretch,
            spread: false,
            children,
        }),
        key: None,
    }
}

pub struct View {
    instance: String,
    id: String,
    slot: String,
    clicks: RefCell<u32>,
}

impl Drop for View {
    fn drop(&mut self) {
        DROPPED.lock().unwrap().push(self.instance.clone());
    }
}

impl ui::GuestView for View {
    fn new(instance: String, context: ViewContext) -> Self {
        View {
            instance,
            id: context.id(),
            slot: context.slot(),
            clicks: RefCell::new(0),
        }
    }

    fn render(&self) -> Tree {
        let nodes = match self.id.as_str() {
            "ahead" => vec![column(vec![1]), text("a")],
            _ => vec![
                text(&format!("instance {}", self.instance)),
                text(&format!("slot {}", self.slot)),
                text(&format!("clicks {}", self.clicks.borrow())),
                column(vec![0, 1, 2]),
            ],
        };
        Tree { nodes }
    }

    async fn handle(&self, event: UiEvent, screen: Screen) -> Result<(), PluginError> {
        *self.clicks.borrow_mut() += 1;
        match event.action.as_str() {
            "toast" => screen.toast(&format!("probe: {}", event.key.unwrap_or_default())),
            "fail" => return Err(user("probe: handle failed")),
            "panic" => panic!("probe: handle panics"),
            "wait" => {
                WAITING.fetch_add(1, Ordering::SeqCst);
                while !GO.load(Ordering::SeqCst) {
                    wasi::clocks::monotonic_clock::wait_for(10_000_000).await;
                }
                WAITING.fetch_sub(1, Ordering::SeqCst);
                // The view is still there, even when it was closed meanwhile.
                screen.toast(&format!("waited: {}", self.instance));
            }
            _ => {}
        }
        Ok(())
    }
}

impl ui::Guest for Probe {
    type View = View;

    fn contributions(place: String, _session: Option<Session>, _worktree: Option<Worktree>) -> Tree {
        match place.as_str() {
            "session-categories" => {
                let mut nodes: Vec<Node> = daemons::sessions()
                    .iter()
                    .map(|s| Node {
                        part: Part::SessionItem(SessionRef {
                            machine: s.machine(),
                            session_id: s.id(),
                        }),
                        key: None,
                    })
                    .collect();
                let items = (0..nodes.len() as u32).collect();
                nodes.push(Node {
                    part: Part::Group(Group {
                        id: "all".into(),
                        title: "all".into(),
                        icon: None,
                        collapsed: false,
                        children: items,
                        on_drop: None,
                    }),
                    key: None,
                });
                Tree { nodes }
            }
            _ => Tree { nodes: Vec::new() },
        }
    }

    async fn contribution_event(_place: String, event: UiEvent, screen: Screen) -> Result<(), PluginError> {
        screen.toast(&event.action);
        Ok(())
    }
}
