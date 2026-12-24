// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The limits of watch.rs, on a component written as text: code that never ends is stopped by the epoch, and memory past
// 512 MB stops the part that asked for it, and no other.
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gasho_wasm_host::engine::HostEngine;
use gasho_wasm_host::watch::{Limits, MEMORY_EXCEEDED, RENDER_LIMIT, Watch};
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
    let (store, instance) = part_of(engine, watch, PART).await;
    (store, instance.unwrap())
}

async fn part_of(
    engine: &HostEngine,
    watch: &Watch,
    text: &str,
) -> (Store<Data>, wasmtime::Result<wasmtime::component::Instance>) {
    let component = Component::new(engine.engine(), text).unwrap();
    let mut store = Store::new(engine.engine(), Data { limits: Limits::new() });
    watch.install(&mut store, |d| &mut d.limits);
    let linker = Linker::new(engine.engine());
    let instance = linker.instantiate_async(&mut store, &component).await;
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

/// A component of `count` instances of a module with a memory `memory`; the first two grow by the pages given.
fn with_memories(memory: &str, count: usize) -> String {
    let instances: String = (0..count)
        .map(|n| format!("(core instance $i{n} (instantiate $m))"))
        .collect();
    let exports: String = ["a", "b"]
        .iter()
        .take(count)
        .enumerate()
        .map(|(n, name)| {
            format!(
                r#"(func (export "grow-{name}") (param "pages" u32) (result s32) (canon lift (core func $i{n} "grow")))"#
            )
        })
        .collect();
    format!(
        r#"(component
  (core module $m
    (memory {memory})
    (func (export "grow") (param i32) (result i32) (memory.grow (local.get 0))))
  {instances}
  {exports}
)"#
    )
}

/// 300 MB, in pages of 64 KiB.
const PAGES_300_MB: u32 = 4800;

// 4rtofl/Gasho.Daemon#456, 5: the memories of a part are counted together.
#[tokio::test(flavor = "multi_thread")]
async fn memories_past_512_mb_together_stop_only_the_part_that_asks() {
    let engine = HostEngine::new().unwrap();
    let (watch, other_watch) = (Watch::new(), Watch::new());
    let text = with_memories("1", 2);
    let (mut store, instance) = part_of(&engine, &watch, &text).await;
    let instance = instance.unwrap();
    let (mut other, other_instance) = part_of(&engine, &other_watch, &text).await;
    let other_instance = other_instance.unwrap();
    let exceeded = store.data().limits.exceeded();

    let first = instance.get_typed_func::<(u32,), (i32,)>(&mut store, "grow-a").unwrap();
    let second = instance.get_typed_func::<(u32,), (i32,)>(&mut store, "grow-b").unwrap();
    assert_eq!(first.call_async(&mut store, (PAGES_300_MB,)).await.unwrap(), (1,));
    assert!(!exceeded.load(Ordering::Relaxed));
    let e = second.call_async(&mut store, (PAGES_300_MB,)).await.unwrap_err();
    assert!(format!("{e:#}").contains(MEMORY_EXCEEDED), "{e:#}");
    assert!(exceeded.load(Ordering::Relaxed));

    let grow = other_instance
        .get_typed_func::<(u32,), (i32,)>(&mut other, "grow-a")
        .unwrap();
    assert_eq!(grow.call_async(&mut other, (PAGES_300_MB,)).await.unwrap(), (1,));
}

// Growing past what the memory itself declares fails (-1), and counts for nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_memory_that_could_not_grow_is_not_counted() {
    let engine = HostEngine::new().unwrap();
    let watch = Watch::new();
    // 320 MB each at most.
    let (mut store, instance) = part_of(&engine, &watch, &with_memories("1 5120", 2)).await;
    let instance = instance.unwrap();
    let first = instance.get_typed_func::<(u32,), (i32,)>(&mut store, "grow-a").unwrap();
    let second = instance.get_typed_func::<(u32,), (i32,)>(&mut store, "grow-b").unwrap();
    for pages in [5120, 5120, 60_000] {
        assert_eq!(first.call_async(&mut store, (pages,)).await.unwrap(), (-1,));
    }
    assert_eq!(second.call_async(&mut store, (PAGES_300_MB,)).await.unwrap(), (1,));
    assert!(!store.data().limits.exceeded().load(Ordering::Relaxed));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_with_too_many_memories_does_not_start() {
    let engine = HostEngine::new().unwrap();
    let watch = Watch::new();
    assert!(part_of(&engine, &watch, &with_memories("1", 8)).await.1.is_ok());
    assert!(part_of(&engine, &watch, &with_memories("1", 9)).await.1.is_err());
}
