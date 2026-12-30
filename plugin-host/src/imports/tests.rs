// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The options of daemons.call-with, which leave the host's table with the call (4rtofl/Gasho.Daemon#475, 15). What a
// part sees of its imports: tests/host.rs.
use gasho_wasm_host::wasmtime::{Engine, Store};
use serde_json::json;

use super::*;

fn data(s: &mut PartState) -> &mut PartState {
    s
}

#[tokio::test]
async fn the_options_a_part_gives_a_call_do_not_stay_in_the_hosts_table() {
    let dir = tempfile::tempdir().unwrap();
    let parts = HubParts::new(dir.path().join("cache"), Arc::new(|_| {}));
    // gasho-hub, which answers every call.
    let answers = parts.clone();
    let send: Arc<dyn Fn(PluginHostToHub) + Send + Sync> = Arc::new(move |m| {
        if let PluginHostToHub::DaemonsCall { request_id, .. } = m {
            answers.daemons_result(&request_id, Some(json!(1)), None);
        }
    });
    let ctx = Arc::new(PartCtx {
        id: "p".into(),
        version: Mutex::new("1.0.0".into()),
        settings: Mutex::default(),
        shared: Mutex::default(),
        redraws: redraws("p".into(), send.clone()),
        data_dir: dir.path().to_path_buf(),
        permissions: Mutex::new(Arc::from(Vec::new())),
        views: Arc::default(),
        screens: Later::new(Arc::new(|_, _| {})),
        world: parts.world.clone(),
        send,
        parts: Arc::downgrade(&parts),
    });
    let wasi = gasho_wasm_host::sandbox::wasi(dir.path(), Arc::new(|_, _| {})).unwrap();
    let engine = Engine::new(&gasho_wasm_host::engine::config()).unwrap();
    let core = Core::new(wasi);
    let mut store = Store::new(&engine, PartState { core, ctx });
    let calls = async |a: &Accessor<PartState>| {
        let a = a.with_getter::<PartData>(data);
        let left = || a.with(|mut a| a.get().core.table.len());
        let too_much = json!("n".repeat(GIVEN_LIMIT)).to_string();
        for (params, answer) in [("{}".into(), Some("1")), ("{".into(), None), (too_much, None)] {
            let o = CallOptions {
                summary: Some("#17 のラベルを変える".into()),
                timeout_ms: None,
            };
            let o = a.with(|mut a| a.get().core.table.push(o).unwrap());
            assert_eq!(left(), 1);
            let (machine, method) = ("m1".to_string(), "relabel".to_string());
            let r = <PartData as daemons::HostWithStore<PartState>>::call_with(&a, machine, method, params, o).await;
            assert_eq!((r.unwrap().ok().as_deref(), left()), (answer, 0));
        }
    };
    store.run_concurrent(calls).await.unwrap();
}
