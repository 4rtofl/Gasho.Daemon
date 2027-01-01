// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gasho_protocol::{Int, MonitorDisk, MonitorGpu, MonitorSample};

use super::*;

fn counted(all: &[(&str, u64, u64)]) -> BTreeMap<String, (u64, u64)> {
    all.iter().map(|(name, a, b)| (name.to_string(), (*a, *b))).collect()
}

// 4rtofl/Gasho.Daemon#639, condition 7.
#[tokio::test]
async fn a_read_that_has_not_ended_is_not_asked_for_again() {
    let (go, wait) = mpsc::channel::<()>();
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = reads.clone();
    let lane = Lane::new("test", move |n: usize| {
        counted.fetch_add(1, Ordering::SeqCst);
        wait.recv().ok();
        n
    });
    let first = lane.ask(1);
    assert_eq!(lane.ask(2).await, None, "the first is being read");
    assert_eq!(lane.ask(3).await, None);
    go.send(()).unwrap();
    assert_eq!(first.await, Some(1));
    go.send(()).unwrap();
    assert_eq!(lane.ask(4).await, Some(4));
    assert_eq!(
        reads.load(Ordering::SeqCst),
        2,
        "those refused were not read later either"
    );
}

#[tokio::test]
async fn an_answer_nobody_waits_for_does_not_stop_the_next() {
    let (go, wait) = mpsc::channel::<()>();
    let lane = Lane::new("test", move |n: usize| {
        wait.recv().ok();
        n
    });
    drop(lane.ask(1));
    go.send(()).unwrap();
    go.send(()).unwrap();
    let again = async {
        loop {
            if let Some(n) = lane.ask(2).await {
                return n;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    assert_eq!(tokio::time::timeout(Duration::from_secs(10), again).await.unwrap(), 2);
}

#[test]
fn a_rate_is_what_was_gained_since_the_last_time_per_second() {
    let mut meter = Meter::default();
    let t = Instant::now();
    assert_eq!(
        meter.per_second(t, counted(&[("a", 1000, 50)])),
        None,
        "nothing to compare with"
    );
    let rates = meter
        .per_second(
            t + Duration::from_secs(2),
            // c came since.
            counted(&[("a", 5000, 51), ("c", 9_000_000, 9_000_000)]),
        )
        .unwrap();
    assert_eq!(
        rates,
        [Rate {
            name: "a".into(),
            first: 2000,
            second: 1,
            so_far: 5051
        }]
    );
    let rates = meter
        .per_second(
            t + Duration::from_secs(3),
            counted(&[("a", 10, 51), ("c", 9_000_300, 9_000_000)]),
        )
        .unwrap();
    assert_eq!((rates[0].first, rates[0].second), (0, 0), "a counter that began again");
    assert_eq!((rates[1].first, rates[1].second), (300, 0));
}

#[test]
fn the_network_is_that_of_the_physical_interfaces() {
    let names = ["lo", "enp1s0", "docker0", "br-1", "veth1", "tailscale0", "wlan0"].map(String::from);
    let linux = |n: &str| matches!(n, "enp1s0" | "wlan0");
    assert_eq!(physical(&names, linux), ["enp1s0", "wlan0"]);
    // In a container, none is.
    let names = ["lo", "eth0"].map(String::from);
    assert_eq!(physical(&names, |_| false), ["eth0"]);
}

#[test]
fn the_network_tells_all_together_and_the_8_busiest() {
    let rates: Vec<Rate> = (0..10)
        .map(|n| Rate {
            name: format!("eth{n}"),
            first: 10,
            second: 1,
            so_far: if n < 2 { 0 } else { 100 },
        })
        .collect();
    let net = net_of(rates);
    assert_eq!((net.rx_bytes_per_sec, net.tx_bytes_per_sec), (Int(100), Int(10)));
    let names: Vec<String> = net.interfaces.unwrap().into_iter().map(|i| i.name).collect();
    assert_eq!(names, ["eth2", "eth3", "eth4", "eth5", "eth6", "eth7", "eth8", "eth9"]);
}

#[test]
fn a_share_is_a_number_between_0_and_100() {
    assert_eq!(percent(12.3456), 12.3);
    assert_eq!(percent(100.4), 100.0);
    assert_eq!(percent(-1.0), 0.0);
    assert_eq!(percent(f32::NAN), 0.0);
}

/// The largest sample there is: 256 cores, 16 GPUs and 8 disks with long names.
#[test]
fn the_largest_sample_fits() {
    let long = "長".repeat(MAX_NAME);
    let gpus = (0..MAX_GPUS)
        .map(|n| MonitorGpu {
            id: format!("0000:{n:02x}:00.0"),
            name: Some(long.clone()),
            vendor: Some(gasho_protocol::MonitorGpuVendor::Nvidia),
            usage: Some(99.9),
            memory_used: Some(Int(i64::MAX)),
            memory_total: Some(Int(i64::MAX)),
            clock_mhz: None,
            clock_max_mhz: None,
            unreadable: None,
        })
        .collect();
    let disks = (0..MAX_DISKS)
        .map(|_| MonitorDisk {
            mount: long.clone(),
            fs: Some("ext4".into()),
            total: Int(i64::MAX),
            used: Int(i64::MAX),
        })
        .collect();
    let sample = MonitorSample {
        at: Int(1_800_000_000_000),
        cpu: Some(MonitorSampleCpu {
            usage: 99.9,
            cores: Some(vec![99.9; MAX_CORES]),
            load1: Some(256.25),
        }),
        memory: None,
        gpus: Some(gpus),
        disks: Some(disks),
        disk_io: None,
        net: None,
    };
    let size = |s: &MonitorSample| serde_json::to_string(s).unwrap().len();
    assert!(size(&sample) > MAX_SAMPLE);
    let fitted = fit(sample.clone());
    assert!(size(&fitted) <= MAX_SAMPLE, "{}", size(&fitted));
    assert_eq!(fitted.cpu.as_ref().unwrap().usage, 99.9);
    assert_eq!(
        fitted.gpus.as_ref().unwrap().len(),
        MAX_GPUS,
        "every GPU is still there"
    );

    // A usual one is left as it is.
    let usual = MonitorSample {
        gpus: Some(vec![]),
        disks: None,
        ..sample
    };
    assert_eq!(fit(usual.clone()), usual);
}

#[test]
fn this_machine_is_read() {
    let mut reader = LoadReader::default();
    assert_eq!(reader.read(true).net, None, "no rate yet");
    std::thread::sleep(Duration::from_millis(300));
    let load = reader.read(false);
    let cpu = load.cpu.expect("the CPU");
    assert!((0.0..=100.0).contains(&cpu.usage), "{cpu:?}");
    let cores = cpu.cores.unwrap();
    assert!(
        !cores.is_empty() && cores.iter().all(|c| (0.0..=100.0).contains(c)),
        "{cores:?}"
    );
    let memory = load.memory.expect("the memory");
    assert!(
        memory.total.0 > 0 && (0..=memory.total.0).contains(&memory.used.0),
        "{memory:?}"
    );

    let disks = disks::read().expect("the disks");
    let root = disks.iter().find(|d| d.mount == "/").expect("/");
    assert!(
        root.total.0 > 0 && (0..=root.total.0).contains(&root.used.0),
        "{root:?}"
    );
    // It may have no GPU, but it does not fail.
    gpu::Gpus::default().read();
}
