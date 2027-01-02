// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// A part that ends with an error of its own (a panic is a trap) says so in one line, and the log has where it was
// (4rtofl/Gasho.Daemon#476, 11). The words: wasm-host/tests/errors.rs. gasho-plugin-host's: plugin-host/tests/host.rs.
use super::*;

const TRAPPED: &str =
    "プラグインの中でエラーが起きたので、止まりました（wasm trap: wasm `unreachable` instruction executed）。";

/// Waits until the plugin `id` failed, and gives why.
async fn failed(h: &H, id: &str) -> Option<String> {
    crate::wasm_plugins::testing::until(|| h.state(id).0 == DaemonPluginStatusState::Failed).await;
    h.state(id).1
}

/// Waits until the log has `said` of the plugin `id`, with where in the part it was: a part that does not run has
/// failed a moment before its line is logged (`fail`).
async fn logged(id: &str, said: &str) {
    let start = format!("plugin {id}: {said}: error while executing at wasm backtrace:\n");
    crate::wasm_plugins::testing::until(|| crate::util::LOGGED.lock().unwrap().iter().any(|l| l.contains(&start)))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_panics_is_told_of_in_one_line() {
    let probes = [
        ("panics-2-0", probe_2_0()),
        ("panics-2-1", probe_2_1()),
        ("panics", probe()),
    ];
    for (id, bytes) in probes {
        let Some(bytes) = bytes else { continue };
        let h = harness(bytes);
        h.plugins.update(vec![entry(id, &h.sha, &[], &[])]);
        // In a view's handler: beside the button that was pressed.
        h.running(id).await;
        h.plugins.render(id, "v1".into(), h.view("ok")).await.unwrap();
        let event = json!({"action": "panic", "key": "k", "value": {"tag": "none"}});
        let r = h.plugins.event("r1", id, Some("v1".into()), None, &event).await;
        assert_eq!(r, Err(TRAPPED.into()));
        assert_eq!(failed(&h, id).await.as_deref(), Some(TRAPPED));
        logged(id, "its component stopped").await;
        // In a method.
        h.running(id).await;
        let e = h.call(id, "panic", json!({}), false).await.unwrap_err();
        assert_eq!(e, Fail::user(TRAPPED));
        assert_eq!(failed(&h, id).await.as_deref(), Some(TRAPPED));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_that_panics_in_init_is_told_of_in_one_line() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let probe = entry("probe", &h.sha, &[], &[]);
    let mut e = entry("panics-in-init", &h.sha, &[], &[]);
    e.settings.insert("initPanic".into(), json!(true));
    // The component is compiled once for both, which may take longer than `failed` waits.
    h.plugins.update(vec![probe.clone()]);
    h.running("probe").await;
    h.plugins.update(vec![probe, e]);
    assert_eq!(failed(&h, "panics-in-init").await.as_deref(), Some(TRAPPED));
    logged("panics-in-init", "its component does not run").await;
}

// 4rtofl/Gasho.Daemon#637
#[tokio::test(flavor = "multi_thread")]
async fn a_long_error_of_init_is_cut_on_stdout_where_it_was_before_and_is_not_kept_in_the_files_of_the_log() {
    let Some(bytes) = probe() else { return };
    let h = harness(bytes);
    let mut e = entry("says-much", &h.sha, &[], &[]);
    e.settings.insert("initErrorMb".into(), json!(1));
    // The component is compiled once for both, which may take longer than `failed` waits.
    let probe = entry("probe", &h.sha, &[], &[]);
    h.plugins.update(vec![probe.clone()]);
    h.running("probe").await;
    h.plugins.update(vec![probe, e]);
    let most = "x".repeat(2000);
    assert_eq!(failed(&h, "says-much").await, Some(most.clone()));
    let line = "plugin says-much: its component does not run: ";
    crate::wasm_plugins::testing::until(|| !crate::util::kept_with(line).is_empty()).await;
    assert_eq!(crate::util::shown_with(line)[0], format!("{line}{most}"));
    assert_eq!(crate::util::kept_with(line)[0], format!("{line}…"));
}
