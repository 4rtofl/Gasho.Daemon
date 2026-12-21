// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The limits of watch.rs, on a component written as text: code that never ends is stopped by the epoch, and memory past
// 512 MB stops the part that asked for it, and no other.
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gasho_wasm_host::engine::HostEngine;
use gasho_wasm_host::watch::{Limits, RENDER_LIMIT, Watch};
use wasmtime::Store;
use wasmtime::component::{Component, Linker};

const PART: &str = r#"
(component
  (core module $m
    (memory 1)
    (func (export "spin") (loop $l (br $l)))
    ;; 1 GiB more (16384 pages of 64 KiB).
    (func (export "grow") (result i32) (memory.grow (i32.const 16384)))
    (func (export "small") (result i32) (memory.grow (i32.const 16)))
  )
  (core instance $i (instantiate $m))
  (func (export "spin") (canon lift (core func $i "spin")))
  (func (export "grow") (result s32) (canon lift (core func $i "grow")))
  (func (export "small") (result s32) (canon lift (core func $i "small")))
)
"#;

struct Data {
    limits: Limits,
}

async fn part(engine: &HostEngine, watch: &Watch) -> (Store<Data>, wasmtime::component::Instance) {
    let component = Component::new(engine.engine(), PART).unwrap();
    let mut store = Store::new(engine.engine(), Data { limits: Limits::new() });
    watch.install(&mut store, |d| &mut d.limits);
    let linker = Linker::new(engine.engine());
    let instance = linker.instantiate_async(&mut store, &component).await.unwrap();
    (store, instance)
}

// 完了の条件 7: a call that never ends is cut by the epoch, with an error, and the host goes on.
#[tokio::test(flavor = "multi_thread")]
async fn code_that_never_ends_is_stopped_by_the_epoch() {
    let engine = HostEngine::new().unwrap();
    let watch = Watch::new();
    let (mut store, instance) = part(&engine, &watch).await;
    let spin = instance.get_typed_func::<(), ()>(&mut store, "spin").unwrap();
    let at = Instant::now();
    let r = spin.call_async(&mut store, ()).await;
    assert!(r.is_err());
    assert!(watch.cut());
    assert!(at.elapsed() >= RENDER_LIMIT);
    assert!(
        at.elapsed() < RENDER_LIMIT + Duration::from_secs(5),
        "{:?}",
        at.elapsed()
    );
}

// A call that may take longer lets its code run longer at a time (a method's timeoutSeconds).
#[tokio::test(flavor = "multi_thread")]
async fn a_longer_call_lets_the_code_run_longer() {
    let engine = HostEngine::new().unwrap();
    let watch = Watch::new();
    let (mut store, instance) = part(&engine, &watch).await;
    let spin = instance.get_typed_func::<(), ()>(&mut store, "spin").unwrap();
    let _call = watch.begin(RENDER_LIMIT + Duration::from_secs(2));
    let at = Instant::now();
    assert!(spin.call_async(&mut store, ()).await.is_err());
    assert!(at.elapsed() >= RENDER_LIMIT + Duration::from_secs(2));
}

// 完了の条件 8: more than 512 MB stops that part; another part goes on.
#[tokio::test(flavor = "multi_thread")]
async fn memory_past_512_mb_stops_only_the_part_that_asks() {
    let engine = HostEngine::new().unwrap();
    let (watch, other_watch) = (Watch::new(), Watch::new());
    let (mut store, instance) = part(&engine, &watch).await;
    let (mut other, other_instance) = part(&engine, &other_watch).await;
    let exceeded = store.data().limits.exceeded();
    let grow = instance.get_typed_func::<(), (i32,)>(&mut store, "grow").unwrap();
    assert!(grow.call_async(&mut store, ()).await.is_err());
    assert!(exceeded.load(Ordering::Relaxed));
    let small = other_instance
        .get_typed_func::<(), (i32,)>(&mut other, "small")
        .unwrap();
    assert_eq!(small.call_async(&mut other, ()).await.unwrap(), (1,));
    assert!(!other.data().limits.exceeded().load(Ordering::Relaxed));
}
