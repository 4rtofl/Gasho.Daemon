// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The numbers of the tests are those of the conditions of 4rtofl/Gasho.Daemon#639.
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use gasho_protocol::{
    Int, MonitorDisk, MonitorGpu, MonitorGpuUnreadable, MonitorGpuVendor, MonitorNet, MonitorSampleCpu,
    MonitorSampleDiskIo, MonitorSampleMemory, MonitorSampleNet,
};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, sleep, sleep_until};

use super::super::trial::tests::{last_of, make, make_with};
use super::*;
use crate::monitor::smi::Smi;
use crate::monitor::smi::tests::{ROWS, pids, program, there, until};
use crate::monitor::{Answer, Load, Machine, Probe};

fn gpu(id: &str, usage: Option<f64>, unreadable: Option<MonitorGpuUnreadable>) -> MonitorGpu {
    MonitorGpu {
        id: id.into(),
        name: None,
        vendor: Some(MonitorGpuVendor::Amd),
        usage,
        memory_used: None,
        memory_total: None,
        clock_mhz: None,
        clock_max_mhz: None,
        unreadable,
    }
}

fn load() -> Load {
    Load {
        cpu: Some(MonitorSampleCpu {
            usage: 12.5,
            cores: Some(vec![20.0, 5.0]),
            load1: Some(0.5),
        }),
        memory: Some(MonitorSampleMemory {
            total: Int(1000),
            used: Int(400),
            swap_total: Some(Int(0)),
            swap_used: Some(Int(0)),
        }),
    }
}

fn disk_io() -> MonitorSampleDiskIo {
    MonitorSampleDiskIo {
        read_bytes_per_sec: Int(10),
        write_bytes_per_sec: Int(20),
    }
}

fn net() -> MonitorSampleNet {
    MonitorSampleNet {
        rx_bytes_per_sec: Int(1),
        tx_bytes_per_sec: Int(2),
        interfaces: Some(vec![MonitorNet {
            name: "eth0".into(),
            rx_bytes_per_sec: Int(1),
            tx_bytes_per_sec: Int(2),
        }]),
    }
}

fn disks() -> Vec<MonitorDisk> {
    vec![MonitorDisk {
        mount: "/".into(),
        fs: Some("ext4".into()),
        total: Int(500),
        used: Int(100),
    }]
}

/// A machine that counts how often each part of it is read.
struct Fake {
    loads: AtomicUsize,
    /// What the disks and the network did.
    flows: AtomicUsize,
    gpus: AtomicUsize,
    disks: AtomicUsize,
    /// How long a read of the load takes.
    takes: Duration,
    /// Its GPUs; none when they cannot be told.
    has: Mutex<Option<Vec<MonitorGpu>>>,
}

impl Fake {
    fn reads(&self) -> usize {
        [&self.loads, &self.flows, &self.gpus, &self.disks]
            .iter()
            .map(|n| n.load(Ordering::SeqCst))
            .sum()
    }
}

impl Probe for Fake {
    fn load(&self, _: u64) -> Answer<Load> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        let takes = self.takes;
        Box::pin(async move {
            sleep(takes).await;
            Some(load())
        })
    }

    fn disk_io(&self, _: u64) -> Answer<MonitorSampleDiskIo> {
        self.flows.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::ready(Some(disk_io())))
    }

    fn net(&self, _: u64) -> Answer<MonitorSampleNet> {
        self.flows.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::ready(Some(net())))
    }

    fn gpus(&self) -> Answer<Vec<MonitorGpu>> {
        self.gpus.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::ready(self.has.lock().unwrap().clone()))
    }

    fn disks(&self) -> Answer<Vec<MonitorDisk>> {
        self.disks.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::ready(Some(disks())))
    }
}

struct Trial {
    d: Arc<Daemon>,
    sent: UnboundedReceiver<String>,
    fake: Arc<Fake>,
    _dir: tempfile::TempDir,
}

impl Trial {
    fn new() -> Trial {
        Trial::taking(Duration::ZERO)
    }

    /// One whose reads of the load take `takes`.
    fn taking(takes: Duration) -> Trial {
        Trial::with(takes, None)
    }

    /// One with this nvidia-smi.
    fn with_smi(smi: Smi) -> Trial {
        Trial::with(Duration::ZERO, Some(smi))
    }

    fn with(takes: Duration, smi: Option<Smi>) -> Trial {
        let dir = tempfile::tempdir().unwrap();
        let (d, sent) = make(dir.path());
        let fake = Arc::new(Fake {
            loads: AtomicUsize::new(0),
            flows: AtomicUsize::new(0),
            gpus: AtomicUsize::new(0),
            disks: AtomicUsize::new(0),
            takes,
            has: Mutex::new(Some(vec![gpu("0000:03:00.0", Some(31.0), None)])),
        });
        d.monitor.read_with(Source {
            probe: fake.clone(),
            smi,
        });
        Trial {
            d,
            sent,
            fake,
            _dir: dir,
        }
    }

    fn set(&self, on: bool) {
        self.d.on_hub_message(HubToDaemon::MonitorSet { on });
    }

    /// The samples sent since the last time.
    fn samples(&mut self) -> Vec<Value> {
        let mut samples = Vec::new();
        while let Ok(m) = self.sent.try_recv() {
            let m: Value = serde_json::from_str(&m).unwrap();
            if m["type"] == "monitor" {
                samples.push(m["sample"].clone());
            }
        }
        samples
    }
}

/// The next message of `kind`.
async fn next(sent: &mut UnboundedReceiver<String>, kind: &str) -> Value {
    let found = async {
        loop {
            let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
            if m["type"] == kind {
                return m;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), found)
        .await
        .unwrap_or_else(|_| panic!("no {kind}"))
}

// 1.
#[tokio::test(start_paused = true)]
async fn turned_on_it_sends_a_sample_at_once_and_then_one_every_2_s() {
    let mut t = Trial::new();
    let began = Instant::now();
    t.set(true);
    let mut at = Vec::new();
    for _ in 0..4 {
        let m = next(&mut t.sent, "monitor").await;
        at.push((began.elapsed().as_millis() + 50) / 100 * 100);
        let sample = &m["sample"];
        assert!(sample["at"].as_i64().unwrap() > 0);
        assert_eq!(
            sample["cpu"],
            json!({ "usage": 12.5, "cores": [20.0, 5.0], "load1": 0.5 })
        );
        assert_eq!(
            sample["memory"],
            json!({ "total": 1000, "used": 400, "swapTotal": 0, "swapUsed": 0 })
        );
        assert_eq!(
            sample["disks"],
            json!([{ "mount": "/", "fs": "ext4", "total": 500, "used": 100 }])
        );
        assert_eq!(
            sample["diskIo"],
            json!({ "readBytesPerSec": 10, "writeBytesPerSec": 20 })
        );
        assert_eq!(
            sample["net"],
            json!({ "rxBytesPerSec": 1, "txBytesPerSec": 2,
                    "interfaces": [{ "name": "eth0", "rxBytesPerSec": 1, "txBytesPerSec": 2 }] })
        );
    }
    assert_eq!(at, [300, 2300, 4300, 6300]);
}

/// How full the disks are changes slowly: it is read every 10 s, and is in every sample.
#[tokio::test(start_paused = true)]
async fn how_full_the_disks_are_is_read_every_10_s() {
    let mut t = Trial::new();
    t.set(true);
    sleep(Duration::from_secs(21)).await;
    let samples = t.samples();
    assert_eq!(samples.len(), 11);
    assert!(samples.iter().all(|s| s["disks"][0]["mount"] == "/"), "{samples:?}");
    assert_eq!(t.fake.disks.load(Ordering::SeqCst), 3);
}

// 2.
#[tokio::test(start_paused = true)]
async fn nothing_is_read_before_it_is_turned_on_nor_after_it_is_turned_off() {
    let mut t = Trial::new();
    sleep(Duration::from_secs(60)).await;
    t.set(false);
    sleep(Duration::from_secs(60)).await;
    assert_eq!(t.fake.reads(), 0);

    t.set(true);
    sleep(Duration::from_secs(5)).await;
    assert_eq!(t.samples().len(), 3);
    t.set(false);
    let reads = t.fake.reads();
    sleep(Duration::from_secs(60)).await;
    assert_eq!(t.fake.reads(), reads);
    assert_eq!(t.samples(), Vec::<Value>::new());

    // And again.
    t.set(true);
    sleep(Duration::from_secs(1)).await;
    assert_eq!(t.samples().len(), 1);
}

// 2.
#[tokio::test(start_paused = true)]
async fn turned_on_again_it_still_runs_once() {
    let mut t = Trial::new();
    t.set(true);
    t.set(true);
    sleep(Duration::from_secs(3)).await;
    t.set(true);
    sleep(Duration::from_secs(6)).await;
    // At 0.3, 2.3, 4.3, 6.3 and 8.3 s.
    assert_eq!(t.samples().len(), 5);

    // Off and on at once: the one before ends, and only the new one reads.
    t.set(false);
    t.set(true);
    let loads = t.fake.loads.load(Ordering::SeqCst);
    sleep(Duration::from_secs(9)).await;
    assert_eq!(t.samples().len(), 5);
    assert_eq!(
        t.fake.loads.load(Ordering::SeqCst) - loads,
        6,
        "one before the first sample"
    );
}

// 2.
#[tokio::test(start_paused = true)]
async fn what_was_being_read_as_it_is_turned_off_is_not_sent() {
    let mut t = Trial::taking(Duration::from_secs(1));
    t.set(true);
    // The first read ends at 1 s, and the second is from 1.3 s to 2.3 s.
    sleep(Duration::from_millis(1800)).await;
    t.set(false);
    sleep(Duration::from_secs(10)).await;
    assert_eq!(t.fake.loads.load(Ordering::SeqCst), 2);
    assert_eq!(t.samples(), Vec::<Value>::new());
}

// 3.
#[tokio::test(start_paused = true)]
async fn a_lost_connection_ends_it() {
    let mut t = Trial::new();
    t.set(true);
    sleep(Duration::from_secs(5)).await;
    t.d.hub.set_connected_for_tests(None);
    let reads = t.fake.reads();
    sleep(Duration::from_secs(60)).await;
    assert_eq!(t.fake.reads(), reads);

    // Connected again, nobody looks until the Gasho server says so.
    t.d.hub.set_connected_for_tests(Some(Duration::ZERO));
    t.d.on_ready();
    t.samples();
    sleep(Duration::from_secs(60)).await;
    assert_eq!(t.fake.reads(), reads);
    assert_eq!(t.samples(), Vec::<Value>::new());
    t.set(true);
    sleep(Duration::from_secs(1)).await;
    assert_eq!(t.samples().len(), 1);
}

// 3.
#[tokio::test(start_paused = true)]
async fn a_new_connection_ends_what_the_one_before_asked_for() {
    let mut t = Trial::new();
    t.set(true);
    sleep(Duration::from_secs(5)).await;
    // So short that the loop did not see it.
    t.d.on_ready();
    t.samples();
    let reads = t.fake.reads();
    sleep(Duration::from_secs(60)).await;
    assert_eq!(t.fake.reads(), reads);
    assert_eq!(t.samples(), Vec::<Value>::new());
}

// 4.
#[tokio::test(start_paused = true)]
async fn without_the_gpus_the_other_parts_are_sent() {
    let mut t = Trial::new();
    *t.fake.has.lock().unwrap() = None;
    t.set(true);
    sleep(Duration::from_secs(1)).await;
    let sample = t.samples().remove(0);
    assert_eq!(sample.get("gpus"), None);
    for part in ["cpu", "memory", "disks", "diskIo", "net"] {
        assert!(sample.get(part).is_some(), "{part} in {sample}");
    }
    // One whose usage cannot be read says why.
    *t.fake.has.lock().unwrap() = Some(vec![gpu("0000:03:00.0", None, Some(MonitorGpuUnreadable::Permission))]);
    sleep(Duration::from_secs(2)).await;
    let sample = t.samples().remove(0);
    assert_eq!(
        sample["gpus"],
        json!([{ "id": "0000:03:00.0", "vendor": "amd", "unreadable": "permission" }])
    );
    assert!(sample.get("cpu").is_some());
}

// 5.
#[tokio::test(start_paused = true)]
async fn each_gpu_is_sent_with_its_values() {
    let mut t = Trial::new();
    *t.fake.has.lock().unwrap() = Some(vec![
        gpu("0000:03:00.0", Some(31.0), None),
        gpu("0000:0a:00.0", Some(0.0), None),
    ]);
    t.set(true);
    sleep(Duration::from_secs(1)).await;
    assert_eq!(
        t.samples()[0]["gpus"],
        json!([
            { "id": "0000:03:00.0", "vendor": "amd", "usage": 31.0 },
            { "id": "0000:0a:00.0", "vendor": "amd", "usage": 0.0 }
        ])
    );
}

/// A daemon that reads with `probe`.
fn reading(probe: Machine) -> (Arc<Daemon>, UnboundedReceiver<String>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (d, sent) = make(dir.path());
    d.monitor.read_with(Source {
        probe: Arc::new(probe),
        smi: None,
    });
    (d, sent, dir)
}

/// Asks for a conversation, which is answered with transcript.page.
fn ask_another(d: &Arc<Daemon>) {
    d.state.lock().unwrap().refreshed = true;
    d.on_hub_message(HubToDaemon::TranscriptGet {
        request_id: "r1".into(),
        session_id: "s1".into(),
        before: None,
        limit: Int(80),
        turns: None,
    });
}

// 7.
#[tokio::test]
async fn a_read_that_hangs_holds_back_neither_the_messages_nor_the_other_parts() {
    let (release, held) = mpsc::channel::<()>();
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = asked.clone();
    let (d, mut sent, _dir) = reading(Machine::of(
        |_| load(),
        |_| Some(disk_io()),
        |_| Some(net()),
        move || {
            counted.fetch_add(1, Ordering::SeqCst);
            held.recv().ok();
            Some(vec![])
        },
        || Some(disks()),
    ));
    d.on_hub_message(HubToDaemon::MonitorSet { on: true });
    until("the GPUs to be read", || asked.load(Ordering::SeqCst) > 0).await;

    // While it hangs, another message is answered before the sample is.
    ask_another(&d);
    let first: Value = loop {
        let m: Value = serde_json::from_str(&sent.recv().await.unwrap()).unwrap();
        if m["type"] == "transcript.page" || m["type"] == "monitor" {
            break m;
        }
    };
    assert_eq!(first["type"], "transcript.page");

    for _ in 0..2 {
        let sample = next(&mut sent, "monitor").await["sample"].clone();
        assert_eq!(sample.get("gpus"), None);
        assert!(sample.get("cpu").is_some() && sample.get("disks").is_some(), "{sample}");
    }
    assert_eq!(
        asked.load(Ordering::SeqCst),
        1,
        "it is not asked again until it answers"
    );

    // Once it ends, the GPUs are there again.
    drop(release);
    for _ in 0..3 {
        if next(&mut sent, "monitor").await["sample"]["gpus"] == json!([]) {
            return;
        }
    }
    panic!("the GPUs did not come back");
}

/// What the disks (or, without `disks`, the network) did is read without end.
async fn a_flow_that_hangs_holds_back_only_itself(disks_hang: bool) {
    let ((release_disks, held_disks), (release_net, held_net)) = (mpsc::channel::<()>(), mpsc::channel::<()>());
    // Without who would release it, a read does not wait.
    let _held = if disks_hang {
        drop(release_net);
        release_disks
    } else {
        drop(release_disks);
        release_net
    };
    let (d, mut sent, _dir) = reading(Machine::of(
        |_| load(),
        move |_| {
            held_disks.recv().ok();
            Some(disk_io())
        },
        move |_| {
            held_net.recv().ok();
            Some(net())
        },
        || Some(vec![]),
        || Some(disks()),
    ));
    d.on_hub_message(HubToDaemon::MonitorSet { on: true });
    let (gone, stays) = if disks_hang {
        ("diskIo", "net")
    } else {
        ("net", "diskIo")
    };
    for _ in 0..2 {
        let sample = next(&mut sent, "monitor").await["sample"].clone();
        assert_eq!(sample.get(gone), None, "{sample}");
        for part in ["cpu", "memory", "gpus", "disks", stays] {
            assert!(sample.get(part).is_some(), "{part} in {sample}");
        }
    }
}

// 7.
#[tokio::test]
async fn disks_or_a_network_that_hang_hold_back_neither_the_cpu_nor_the_memory() {
    tokio::join!(
        a_flow_that_hangs_holds_back_only_itself(true),
        a_flow_that_hangs_holds_back_only_itself(false),
    );
}

// 7.
#[tokio::test]
async fn a_path_that_hangs_as_nvidia_smi_is_looked_for_holds_back_nothing() {
    let (release, held) = mpsc::channel::<()>();
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = asked.clone();
    let mut t = Trial::with_smi(Smi::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        held.recv().ok();
        None
    }));
    t.set(true);
    until("it to be looked for", || asked.load(Ordering::SeqCst) > 0).await;
    ask_another(&t.d);
    next(&mut t.sent, "transcript.page").await;
    for _ in 0..2 {
        let sample = next(&mut t.sent, "monitor").await["sample"].clone();
        for part in ["cpu", "memory", "gpus", "disks", "diskIo", "net"] {
            assert!(sample.get(part).is_some(), "{part} in {sample}");
        }
        t.set(false);
        t.set(true);
    }
    assert_eq!(asked.load(Ordering::SeqCst), 1, "one at a time");
    drop(release);
}

// 2. What a read before it was turned off is compared with is not for who looks now (monitor/tests.rs).
#[tokio::test]
async fn off_and_on_while_it_reads_what_is_read_is_of_who_looks_now() {
    let (reads, mut asked) = tokio::sync::mpsc::unbounded_channel();
    let (go, held) = mpsc::channel::<()>();
    let (d, mut sent, _dir) = reading(Machine::of(
        move |number| {
            reads.send(number).ok();
            held.recv().ok();
            load()
        },
        |_| Some(disk_io()),
        |_| Some(net()),
        || Some(vec![]),
        || Some(disks()),
    ));
    d.on_hub_message(HubToDaemon::MonitorSet { on: true });
    let first = asked.recv().await.unwrap();
    d.on_hub_message(HubToDaemon::MonitorSet { on: false });
    d.on_hub_message(HubToDaemon::MonitorSet { on: true });
    let sample = next(&mut sent, "monitor").await["sample"].clone();
    assert_eq!(sample.get("cpu"), None, "the read before has not ended");
    go.send(()).unwrap();
    let second = asked.recv().await.unwrap();
    assert_ne!(first, second);
    drop(go);
    assert_eq!(asked.recv().await.unwrap(), second);
}

/// A program that tells of two GPUs until it is ended, in `dir`.
fn nvidia_smi(dir: &std::path::Path) -> Smi {
    let bin = program(dir, ROWS);
    Smi::new(move || Some(bin.clone()))
}

// 3.
#[tokio::test]
async fn a_lost_connection_ends_nvidia_smi_too() {
    let dir = tempfile::tempdir().unwrap();
    let t = Trial::with_smi(nvidia_smi(dir.path()));
    t.set(true);
    until("nvidia-smi to start", || !pids(dir.path()).is_empty()).await;
    t.d.hub.set_connected_for_tests(None);
    until("it to end", || !there(pids(dir.path())[0])).await;
    assert_eq!(pids(dir.path()).len(), 1);
}

// 3. The messages that come while gasho-daemon ends, until the process is gone, turn nothing on.
#[tokio::test]
async fn it_is_not_turned_on_again_once_gasho_daemon_ends() {
    let dir = tempfile::tempdir().unwrap();
    let t = Trial::with_smi(nvidia_smi(dir.path()));
    t.set(true);
    until("nvidia-smi to start", || !pids(dir.path()).is_empty()).await;
    {
        let ends = t.d.exit();
        tokio::pin!(ends);
        loop {
            tokio::select! {
                biased;
                () = &mut ends => break,
                () = tokio::task::yield_now() => t.set(true),
            }
        }
    }
    assert!(!there(pids(dir.path())[0]), "it was ended, and waited for");
    let reads = t.fake.reads();
    t.set(true);
    t.d.on_ready();
    t.set(true);
    sleep(Duration::from_millis(500)).await;
    assert_eq!(t.fake.reads(), reads);
    assert_eq!(pids(dir.path()).len(), 1);
}

// 8.
#[tokio::test]
async fn the_memory_told_is_as_before() {
    let mut t = Trial::new();
    t.d.emit_memory().await;
    let m = last_of(&mut t.sent, "memory");
    let keys: Vec<&String> = m["memory"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["total", "used"]);
    assert_eq!(t.fake.reads(), 0, "it does not read what the monitor reads");
}

/// Waits for `it` with the paused clock held, for what runs a program: that clock goes on by itself while the program
/// runs, and is then ahead of it by any amount. What blocks holds it; 20 s of the real time at most.
async fn with_the_clock_held<T>(it: impl Future<Output = T>) -> T {
    let (done, held) = mpsc::channel::<()>();
    let hold = tokio::task::spawn_blocking(move || held.recv_timeout(Duration::from_secs(20)).is_ok());
    let found = it.await;
    drop(done);
    hold.await.unwrap();
    found
}

// 8. One by one: on macOS a program is run to read it.
#[tokio::test(start_paused = true)]
async fn the_memory_is_told_every_15_s_whether_someone_looks_or_not() {
    let mut t = Trial::new();
    let second = Duration::from_secs(1);
    // As start does.
    t.d.tell_memory();
    let mut due = Instant::now();
    for looks in [None, Some(true), Some(false)] {
        if let Some(on) = looks {
            t.set(on);
        }
        for _ in 0..3 {
            due += Duration::from_secs(15);
            sleep_until(due - second).await;
            while let Ok(m) = t.sent.try_recv() {
                let m: Value = serde_json::from_str(&m).unwrap();
                assert_ne!(m["type"], "memory", "before it is due, looked at: {looks:?}");
            }
            sleep_until(due + second).await;
            with_the_clock_held(next(&mut t.sent, "memory")).await;
            assert!(
                Instant::now() < due + 2 * second,
                "not told as it is due, looked at: {looks:?}"
            );
        }
    }
}

#[tokio::test]
async fn gasho_daemon_says_that_it_can_monitor() {
    let mut t = Trial::new();
    t.d.emit_capabilities();
    assert_eq!(last_of(&mut t.sent, "capabilities")["canMonitor"], true);
}

/// With the mock agents on, the values are those of the mock, the same on every machine.
#[tokio::test(start_paused = true)]
async fn with_the_mocks_on_the_values_are_made_up() {
    let dir = tempfile::tempdir().unwrap();
    let (d, mut sent) = make_with(dir.path(), |cfg| cfg.mock_home = Some(dir.path().join("mock-agents")));
    d.on_hub_message(HubToDaemon::MonitorSet { on: true });
    let first = next(&mut sent, "monitor").await["sample"].clone();
    let second = next(&mut sent, "monitor").await["sample"].clone();
    for part in ["cpu", "memory", "gpus", "disks", "diskIo", "net"] {
        assert!(first.get(part).is_some(), "{part} in {first}");
    }
    assert_ne!(first["cpu"], second["cpu"], "the lines move");
    let gpus = first["gpus"].as_array().unwrap();
    assert_eq!(gpus.len(), 2);
    assert!(gpus[0]["usage"].is_number() && gpus[0].get("unreadable").is_none());
    assert!(gpus[1].get("usage").is_none() && gpus[1]["unreadable"] == "permission" && gpus[1]["clockMhz"].is_number());
}
