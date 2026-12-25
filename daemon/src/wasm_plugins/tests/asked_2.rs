// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The views no screen shows any more are not kept (4rtofl/Gasho.Daemon#475, 12). From the Gasho server's messages:
// daemon/wasm_parts/tests.rs. gasho-plugin-host's: plugin-host/tests/host.rs.
use super::*;

const SECOND: Duration = Duration::from_secs(1);

/// The components of both kinds of views, each running as "probe" with the views v1 and v2.
async fn with_views() -> Vec<H> {
    let mut all = Vec::new();
    for bytes in [probe_2_1(), probe()].into_iter().flatten() {
        let h = harness(bytes);
        h.plugins.update(vec![entry("probe", &h.sha, &[], &[])]);
        h.running("probe").await;
        for v in ["v1", "v2"] {
            h.plugins.render("probe", v.into(), h.view("ok")).await.unwrap();
        }
        all.push(h);
    }
    all
}

impl H {
    /// Whether there is a view `instance`.
    async fn shows(&self, instance: &str) -> bool {
        match self.event(instance, "toast").await.unwrap() {
            Ok(_) => true,
            Err(e) => {
                assert_eq!(e, NO_VIEW);
                false
            }
        }
    }
}

// (a) A view that is not asked for again after a new connection is dropped, and one that is stays the view it was.
#[tokio::test]
async fn a_view_not_asked_for_again_after_a_new_connection_is_closed() {
    for h in with_views().await {
        // What came in the connection before does not count.
        h.plugins.render("probe", "v2".into(), h.view("ok")).await.unwrap();
        h.plugins.connected(|| true);
        h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap();
        time_passes(VIEW_WAIT - SECOND * 10).await;
        assert!(h.shows("v1").await && h.shows("v2").await);
        h.answers("dropped", json!([])).await;
        time_passes(SECOND * 11).await;
        h.answers("dropped", json!(["v2"])).await;
        assert!(h.shows("v1").await && !h.shows("v2").await);
        // Nor later.
        time_passes(VIEW_WAIT * 2).await;
        assert!(h.shows("v1").await);
        // It is made anew when it is asked for after all.
        h.plugins.render("probe", "v2".into(), h.view("ok")).await.unwrap();
        assert!(h.shows("v2").await);
        h.answers("dropped", json!(["v2"])).await;
    }
}

// (a) Lost again meanwhile, the time counts from the next connection.
#[tokio::test]
async fn the_wait_for_the_views_starts_anew_with_each_connection() {
    for h in with_views().await {
        // Lost, and not back when the time is over.
        h.plugins.connected(|| false);
        time_passes(VIEW_WAIT + SECOND).await;
        assert!(h.shows("v1").await && h.shows("v2").await);
        // Lost, and back before that.
        h.plugins.connected(|| true);
        time_passes(VIEW_WAIT - SECOND * 10).await;
        h.plugins.connected(|| true);
        h.plugins.render("probe", "v1".into(), h.view("ok")).await.unwrap();
        time_passes(VIEW_WAIT - SECOND * 10).await;
        assert!(h.shows("v1").await && h.shows("v2").await);
        time_passes(SECOND * 11).await;
        h.answers("dropped", json!(["v2"])).await;
        assert!(h.shows("v1").await);
    }
}

// (b) What was asked before the close makes no view after it; what is asked after it does.
#[tokio::test]
async fn a_view_closed_before_it_is_drawn_is_not_made() {
    for h in with_views().await {
        let asked = h.plugins.asked("probe", "v3".into());
        h.plugins.close("probe", "v3".into());
        assert_eq!(h.plugins.draw(asked, h.view("ok")).await, Err(CLOSED.into()));
        assert!(!h.shows("v3").await);

        // Also when the view is asked for again before the first one gets there.
        let before = h.plugins.asked("probe", "v3".into());
        h.plugins.close("probe", "v3".into());
        let after = h.plugins.asked("probe", "v3".into());
        assert!(h.plugins.draw(after, h.view("ok")).await.is_ok());
        assert_eq!(h.plugins.draw(before, h.view("ok")).await, Err(CLOSED.into()));
        assert!(h.shows("v3").await);
        h.answers("dropped", json!([])).await;
        h.plugins.close("probe", "v3".into());
        h.answers("dropped", json!(["v3"])).await;
    }
}

// (a) Nor does a view stay that was asked for before a new connection and gets to the part only after it.
#[tokio::test]
async fn a_view_asked_for_before_a_new_connection_and_not_after_is_not_made_later() {
    for h in with_views().await {
        let asked = h.plugins.asked("probe", "v3".into());
        h.plugins.connected(|| true);
        time_passes(VIEW_WAIT + SECOND).await;
        let closed = async {
            while !asked.closed() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(SECOND * 10, closed).await.unwrap();
        assert_eq!(h.plugins.draw(asked, h.view("ok")).await, Err(CLOSED.into()));
        assert!(!h.shows("v3").await);
    }
}
