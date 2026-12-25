// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The views the screens asked for and have not closed, as a host is told of them (plugin.view.render and
// plugin.view.close), in the order the messages come. A render gets to the part later than its message (its session is
// looked for first), and a close may overtake it: the view is then not made, as nothing would ever close it. A host that
// connects again finds here the views it is not asked for any more.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[cfg(test)]
mod tests;

/// The answer to a render whose view was closed before it was drawn.
pub const CLOSED: &str = "この view は閉じられました。";

/// A plugin.view.render that came (`AskedViews::ask`), until it is drawn.
#[derive(Debug)]
pub struct AskedView {
    pub plugin: String,
    pub instance: String,
    closed: Arc<AtomicBool>,
}

impl AskedView {
    /// Whether the view was closed since. To be asked where the view is made, right before it: a close is told here
    /// first and to the part after, so that one of the two always sees the other.
    pub fn closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

#[derive(Default)]
struct Known {
    closed: Arc<AtomicBool>,
    /// The connection in which it was last asked for.
    connection: u64,
}

#[derive(Default)]
struct Inner {
    /// By plugin and instance.
    views: HashMap<(String, String), Known>,
    connection: u64,
}

#[derive(Default)]
pub struct AskedViews {
    inner: Mutex<Inner>,
}

impl AskedViews {
    /// plugin.view.render: to be called as the message comes, before anything is waited for.
    pub fn ask(&self, plugin: &str, instance: &str) -> AskedView {
        let mut inner = self.inner.lock().unwrap();
        let connection = inner.connection;
        let known = inner.views.entry((plugin.into(), instance.into())).or_default();
        known.connection = connection;
        AskedView {
            plugin: plugin.into(),
            instance: instance.into(),
            closed: known.closed.clone(),
        }
    }

    /// plugin.view.close: what was asked for the view until now makes it no more. The part is told after this.
    pub fn close(&self, plugin: &str, instance: &str) {
        let known = self
            .inner
            .lock()
            .unwrap()
            .views
            .remove(&(plugin.into(), instance.into()));
        if let Some(k) = known {
            k.closed.store(true, Ordering::SeqCst);
        }
    }

    /// The host is connected again: the number of this connection, for `left`.
    pub fn connected(&self) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        inner.connection += 1;
        inner.connection
    }

    /// The views (plugin, instance) asked for before `connection` and not since; none once another one followed it.
    pub fn left(&self, connection: u64) -> Vec<(String, String)> {
        let inner = self.inner.lock().unwrap();
        if inner.connection != connection {
            return Vec::new();
        }
        let left = inner.views.iter().filter(|(_, k)| k.connection < connection);
        left.map(|(view, _)| view.clone()).collect()
    }
}
