// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The screens a part asks something of (ui-types.screen). What a handler asks of the screen its event came from is kept
// for its answer (plugin.view.result). What is asked after that (ui-host.screen-of) is gathered for GATHER, view by view,
// and told then (plugin.view.screen). Either holds MAX_ACTIONS and MAX_BYTES at most: what goes past that is left out.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use crate::bindings::import::types::PluginError;

/// The most that is asked of a screen in one message.
pub const MAX_ACTIONS: usize = 100;
/// The same, in bytes of JSON.
pub const MAX_BYTES: usize = 256 << 10;
/// How long what is asked after a handler answered is gathered, as the redraws are.
pub const GATHER: Duration = Duration::from_millis(30);

/// A permission of gasho-plugin.json that the plugin has not (its name comes after).
pub const NO_PERMISSION: &str = "gasho-plugin.json の permissions に、この操作の権限がありません：";

/// What was asked, as the protocol's PluginScreenAction, in order.
#[derive(Debug, Default)]
struct Asked {
    actions: Vec<Value>,
    bytes: usize,
}

impl Asked {
    fn push(&mut self, action: Value) {
        // Its comma, or its bracket, counts too.
        let bytes = self.bytes + action.to_string().len() + 1;
        if self.actions.len() < MAX_ACTIONS && bytes < MAX_BYTES {
            self.actions.push(action);
            self.bytes = bytes;
        }
    }
}

type Tell = Arc<dyn Fn(String, Vec<Value>) + Send + Sync>;

/// What a part asks of its views' screens once their handlers have answered.
pub struct Later {
    /// Tells the screen of the view `.0` what to do.
    tell: Tell,
    /// By the view's instance.
    asked: Arc<Mutex<HashMap<String, Asked>>>,
}

impl Later {
    pub fn new(tell: Tell) -> Arc<Self> {
        Arc::new(Self {
            tell,
            asked: Arc::default(),
        })
    }

    fn push(&self, instance: &str, action: Value) {
        {
            let mut all = self.asked.lock().unwrap();
            if let Some(a) = all.get_mut(instance) {
                a.push(action);
                return;
            }
            all.entry(instance.into()).or_default().push(action);
        }
        let (tell, asked, instance) = (self.tell.clone(), self.asked.clone(), instance.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(GATHER).await;
            // Taken before it is told: what is asked from here on is gathered anew.
            let told = asked.lock().unwrap().remove(&instance);
            if let Some(a) = told.filter(|a| !a.actions.is_empty()) {
                tell(instance, a.actions);
            }
        });
    }
}

/// A screen, as a part has it (the resource ui-types.screen).
#[derive(Clone)]
pub struct Screen {
    to: To,
    /// Those of gasho-plugin.json.
    permissions: Arc<[String]>,
}

#[derive(Clone)]
enum To {
    Answer(Arc<Mutex<Asked>>),
    Later(Arc<Later>, String),
}

impl Screen {
    /// The screen an event came from: what is asked of it goes with the answer (`taken`).
    pub fn of_event(permissions: Arc<[String]>) -> Self {
        Self {
            to: To::Answer(Arc::default()),
            permissions,
        }
    }

    /// The screen of the view `instance`, whenever.
    pub fn of_view(instance: String, later: Arc<Later>, permissions: Arc<[String]>) -> Self {
        Self {
            to: To::Later(later, instance),
            permissions,
        }
    }

    pub(crate) fn push(&self, action: Value) {
        match &self.to {
            To::Answer(a) => a.lock().unwrap().push(action),
            To::Later(later, instance) => later.push(instance, action),
        }
    }

    pub(crate) fn permitted(&self, permission: &str) -> Result<(), PluginError> {
        if self.permissions.iter().any(|p| p == permission) {
            return Ok(());
        }
        Err(PluginError::User(format!("{NO_PERMISSION}{permission}")))
    }

    /// What was asked of the screen of an event so far.
    pub fn taken(&self) -> Vec<Value> {
        match &self.to {
            To::Answer(a) => a.lock().unwrap().actions.clone(),
            To::Later(..) => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio::sync::mpsc;

    use super::*;

    fn none() -> Arc<[String]> {
        Arc::from([])
    }

    #[test]
    fn a_handler_that_asks_without_end_is_answered_with_the_first_of_it() {
        let s = Screen::of_event(none());
        for n in 0..1000 {
            s.push(json!(n));
        }
        assert_eq!(s.taken(), (0..100).map(|n| json!(n)).collect::<Vec<_>>());

        let s = Screen::of_event(none());
        let large = json!("a".repeat(100 << 10));
        for _ in 0..10 {
            s.push(large.clone());
        }
        // One that is still in the limit is taken.
        s.push(json!("small"));
        assert_eq!(s.taken(), [large.clone(), large, json!("small")]);
        assert!(Value::Array(s.taken()).to_string().len() <= MAX_BYTES);
    }

    // 4rtofl/Gasho.Daemon#474, 7
    #[tokio::test(start_paused = true)]
    async fn what_is_asked_later_is_told_once_by_view() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let later = Later::new(Arc::new(move |i, a| {
            let _ = tx.send((i, a));
        }));
        let of = |i: &str| Screen::of_view(i.into(), later.clone(), none());
        of("a").push(json!(1));
        of("b").push(json!(2));
        of("a").push(json!(3));
        assert!(rx.try_recv().is_err());
        tokio::time::sleep(GATHER * 2).await;
        let mut told: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        told.sort_by(|x, y| x.0.cmp(&y.0));
        assert_eq!(
            told,
            [("a".into(), vec![json!(1), json!(3)]), ("b".into(), vec![json!(2)])]
        );
        // What comes after is told anew, and what was told is not told again.
        of("a").push(json!(4));
        tokio::time::sleep(GATHER * 10).await;
        assert_eq!(rx.try_recv().unwrap(), ("a".into(), vec![json!(4)]));
        assert!(rx.try_recv().is_err());
    }
}
