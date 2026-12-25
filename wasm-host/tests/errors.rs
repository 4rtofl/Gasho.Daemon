// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Why a part stopped, or did not start (errors.rs), on components written as text (4rtofl/Gasho.Daemon#476, 11).
use gasho_wasm_host::engine::HostEngine;
use gasho_wasm_host::errors::Why;
use gasho_wasm_host::watch::{COPIED_TOO_MUCH, Limits, MEMORY_EXCEEDED, TIMED_OUT, Watch};
use wasmtime::component::{Component, Instance, Linker};
use wasmtime::{Error, Store, Trap};

const TRAPPED: &str =
    "プラグインの中でエラーが起きたので、止まりました（wasm trap: wasm `unreachable` instruction executed）。";
const BACKTRACE: &str = "error while executing at wasm backtrace:\n";

/// A component whose code meets `unreachable`: when "trap" is called, or as it is started.
fn trapping(at_start: bool) -> String {
    let start = if at_start { "(start $trap)" } else { "" };
    format!(
        r#"(component
  (core module $m
    (func $trap (export "trap") unreachable)
    {start})
  (core instance $i (instantiate $m))
  (func (export "trap") (canon lift (core func $i "trap"))))"#
    )
}

async fn started(text: &str) -> (Store<Limits>, wasmtime::Result<Instance>) {
    let engine = HostEngine::new().unwrap();
    let component = Component::new(engine.engine(), text).unwrap();
    let mut store = Store::new(engine.engine(), Limits::new());
    Watch::new().install(&mut store, |l| l);
    let instance = Linker::new(engine.engine())
        .instantiate_async(&mut store, &component)
        .await;
    (store, instance)
}

async fn trap() -> Error {
    let (mut store, instance) = started(&trapping(false)).await;
    let f = instance.unwrap().get_typed_func::<(), ()>(&mut store, "trap").unwrap();
    f.call_async(&mut store, ()).await.unwrap_err()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trap_is_told_in_one_line_and_logged_with_where_it_was() {
    let why = Why::ended(&trap().await, false, false);
    assert_eq!(why.said, TRAPPED);
    assert!(why.logged.starts_with(BACKTRACE), "{}", why.logged);
    assert!(
        why.logged.ends_with("wasm `unreachable` instruction executed"),
        "{}",
        why.logged
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_trap_as_the_part_starts_is_told_the_same() {
    let e = started(&trapping(true)).await.1.unwrap_err();
    let why = Why::not_started(&e, false, false);
    assert_eq!(why.said, TRAPPED);
    assert!(why.logged.contains(BACKTRACE), "{}", why.logged);
}

// What is not the part's code keeps its words: they say what is missing.
#[tokio::test(flavor = "multi_thread")]
async fn a_component_that_cannot_be_started_says_what_it_lacks() {
    let e = started(r#"(component (import "missing" (func)))"#).await.1.unwrap_err();
    let why = Why::not_started(&e, false, false);
    assert!(
        why.said.starts_with("component を始められませんでした："),
        "{}",
        why.said
    );
    assert!(why.said.contains("missing"), "{}", why.said);
    assert_eq!(why.logged, why.said);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_limits_keep_their_words() {
    let e = trap().await;
    assert_eq!(Why::ended(&e, true, false), MEMORY_EXCEEDED.into());
    assert_eq!(Why::ended(&e, false, true), TIMED_OUT.into());
    let copied = Error::from(Trap::HostcallFuelExhausted);
    assert_eq!(Why::ended(&copied, false, false), COPIED_TOO_MUCH.into());
    assert_eq!(Why::not_started(&e, true, false), MEMORY_EXCEEDED.into());
}

// The innermost cause, and its first line only.
#[test]
fn a_cause_of_several_lines_is_told_by_its_first() {
    let e = Error::msg("the cause\nmore of it").context("around it");
    let why = Why::ended(&e, false, false);
    assert_eq!(
        why.said,
        "プラグインの中でエラーが起きたので、止まりました（the cause）。"
    );
    assert_eq!(why.logged, "around it: the cause\nmore of it");
}
