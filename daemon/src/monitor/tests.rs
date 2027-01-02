// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gasho_protocol::{Int, MonitorDisk, MonitorGpu, MonitorSample};

use super::*;

fn counted(all: &[(&str, u64, u64)]) -> Counters {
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

// Turned off and on while a read has not ended: what it compared with is not used by who looks now.
#[tokio::test]
async fn who_looks_anew_is_told_nothing_of_the_time_before() {
    let (go, wait) = mpsc::channel::<u64>();
    let mut kept = Since::<Meter>::default();
    let lane = Lane::new("test", move |number| {
        let received = wait.recv().unwrap();
        let rates = kept
            .of(number)
            .per_second(Instant::now(), counted(&[("eth0", received, 0)]));
        rates.map(|r| r[0].first)
    });
    let first = lane.ask(1);
    go.send(1000).unwrap();
    assert_eq!(first.await, Some(None), "nothing to compare with");

    let first = lane.ask(1);
    assert_eq!(lane.ask(2).await, None, "the one before is being read");
    go.send(2000).unwrap();
    assert!(first.await.unwrap().unwrap() > 0);

    // Much was received while nobody looked.
    let second = lane.ask(2);
    go.send(1_000_000_000_000).unwrap();
    assert_eq!(second.await, Some(None), "it begins anew, though it was refused before");
    let second = lane.ask(2);
    go.send(1_000_000_000_000).unwrap();
    assert_eq!(second.await, Some(Some(0)));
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
}

#[test]
fn counters_that_began_again_are_compared_anew() {
    let mut meter = Meter::default();
    let t = Instant::now();
    let mut read = |seconds, a, b| {
        let rates = meter.per_second(t + Duration::from_secs(seconds), counted(&[("a", a, 50), ("b", b, 50)]));
        let rates = rates.unwrap_or_default();
        rates.into_iter().map(|r| (r.name, r.first)).collect::<Vec<_>>()
    };
    assert!(read(0, 5000, 100).is_empty());
    // What a gained since it began again is not known.
    assert_eq!(read(1, 10, 400), [("b".to_string(), 300)]);
    assert_eq!(read(2, 30, 400), [("a".to_string(), 20), ("b".to_string(), 0)]);
    // All of them at once: no rate, and not one of 0.
    assert_eq!(
        meter.per_second(t + Duration::from_secs(3), counted(&[("a", 0, 0)])),
        None
    );
}

#[test]
fn rates_together_are_at_most_what_a_number_holds() {
    let mut meter = Meter::default();
    let t = Instant::now();
    meter.per_second(t, counted(&[("a", 0, 0), ("b", 0, 0)]));
    let all = (u64::MAX, u64::MAX);
    let rates = meter
        .per_second(
            t + Duration::from_nanos(1),
            counted(&[("a", all.0, all.1), ("b", all.0, all.1)]),
        )
        .unwrap();
    let io = disk_io_of(&rates);
    assert_eq!(
        (io.read_bytes_per_sec, io.write_bytes_per_sec),
        (Int(i64::MAX), Int(i64::MAX))
    );
    let net = net_of(rates);
    assert_eq!(
        (net.rx_bytes_per_sec, net.tx_bytes_per_sec),
        (Int(i64::MAX), Int(i64::MAX))
    );
}

fn interface(net: &Path, name: &str, physical: bool, received: &str) {
    let dir = net.join(name);
    std::fs::create_dir_all(dir.join("statistics")).unwrap();
    if physical {
        std::fs::create_dir_all(dir.join("device")).unwrap();
    }
    std::fs::write(dir.join("statistics/rx_bytes"), received).unwrap();
    std::fs::write(dir.join("statistics/tx_bytes"), "7\n").unwrap();
}

#[test]
fn an_interface_whose_counters_cannot_be_read_once_is_compared_anew() {
    let sys = tempfile::tempdir().unwrap();
    let net = sys.path();
    interface(net, "eth0", true, "1000000000000\n");
    interface(net, "wlan0", true, "100\n");
    interface(net, "docker0", false, "100\n");
    interface(net, "lo", false, "100\n");
    let mut meter = Meter::default();
    let t = Instant::now();
    let mut read = |seconds| {
        let rates = meter.per_second(t + Duration::from_secs(seconds), interfaces(net));
        let rates = rates.unwrap_or_default();
        rates.into_iter().map(|r| (r.name, r.first)).collect::<Vec<_>>()
    };
    assert!(read(0).is_empty());
    std::fs::remove_file(net.join("eth0/statistics/rx_bytes")).unwrap();
    assert_eq!(read(2), [("wlan0".to_string(), 0)], "not a 0 of eth0's");
    interface(net, "eth0", true, "1000000002000\n");
    assert_eq!(read(4), [("wlan0".to_string(), 0)], "not all that eth0 ever received");
    interface(net, "eth0", true, "1000000004000\n");
    assert_eq!(read(6), [("eth0".to_string(), 1000), ("wlan0".to_string(), 0)]);

    // While those of the physical ones cannot be read, the others are not told in their place.
    for name in ["eth0", "wlan0"] {
        interface(net, name, true, "");
    }
    assert!(read(8).is_empty());
    assert_eq!(interfaces(&net.join("none")), Counters::new());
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
    let first = reader.read();
    assert_eq!(first.cpu, None, "no share yet");
    assert!(first.memory.is_some());
    let mut net = NetReader::default();
    assert_eq!(net.read(), None, "no rate yet");
    std::thread::sleep(Duration::from_millis(300));
    let load = reader.read();
    // It may have no network, but what it has is told.
    if let Some(net) = net.read() {
        assert!(net.rx_bytes_per_sec >= Int(0) && !net.interfaces.unwrap().is_empty());
    }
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

    if cfg!(windows) {
        // Not read there yet: left out, and never said to be none.
        assert!(disks::read().is_none() && gpu::Gpus::default().read().is_none());
        return;
    }
    let disks = disks::read().expect("the disks");
    let root = disks.iter().find(|d| d.mount == "/").expect("/");
    assert!(
        root.total.0 > 0 && (0..=root.total.0).contains(&root.used.0),
        "{root:?}"
    );
    // It may have no GPU, but it does not fail.
    gpu::Gpus::default().read();
}
