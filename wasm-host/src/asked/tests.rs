// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// 4rtofl/Gasho.Daemon#475, 12.
use super::*;

fn left(views: &AskedViews, connection: u64) -> Vec<String> {
    let mut left: Vec<String> = views.left(connection).into_iter().map(|(_, i)| i).collect();
    left.sort();
    left
}

#[test]
fn a_close_ends_what_was_asked_before_it_and_not_what_is_asked_after() {
    let views = AskedViews::default();
    let (first, again) = (views.ask("p", "v1"), views.ask("p", "v1"));
    let (other, of_another) = (views.ask("p", "v2"), views.ask("q", "v1"));
    views.close("p", "v1");
    let after = views.ask("p", "v1");
    assert!(first.closed() && again.closed());
    assert!(!other.closed() && !of_another.closed() && !after.closed());
    // One that nobody asked for, or that is closed already.
    views.close("p", "never");
    views.close("p", "v1");
    assert!(after.closed());
}

#[test]
fn what_is_left_was_asked_for_only_before_the_connection() {
    let views = AskedViews::default();
    for v in ["v1", "v2", "v3"] {
        views.ask("p", v);
    }
    let connection = views.connected();
    views.ask("p", "v1");
    views.ask("p", "v4");
    views.close("p", "v3");
    assert_eq!(left(&views, connection), ["v2"]);
    // Of a connection that another one followed, nothing is said: the wait of that one counts.
    let next = views.connected();
    assert!(left(&views, connection).is_empty());
    assert_eq!(left(&views, next), ["v1", "v2", "v4"]);
}
