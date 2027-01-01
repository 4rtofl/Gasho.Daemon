// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The hardware monitor with the mocks on (4rtofl/Gasho.Daemon#639): values made up from how often they were read, the
// same on every machine, to look at the screen without the hardware. One GPU tells all there is to tell, and the other
// only its clock, as an Intel one does.
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use gasho_protocol::{
    Int, MonitorDisk, MonitorGpu, MonitorGpuUnreadable, MonitorGpuVendor, MonitorNet, MonitorSampleCpu,
    MonitorSampleDiskIo, MonitorSampleMemory, MonitorSampleNet,
};

use crate::monitor::{Answer, Load, Probe, Source};

const GIB: i64 = 1 << 30;
const CORES: u32 = 8;

pub fn source() -> Source {
    Source {
        probe: Arc::new(Mock::default()),
        smi: None,
    }
}

/// How often each was read.
#[derive(Default)]
struct Mock {
    loads: AtomicU32,
    disk_ios: AtomicU32,
    nets: AtomicU32,
    gpus: AtomicU32,
}

/// Goes from `low` to `high` and back, once in `period` reads.
fn wave(read: u32, period: u32, low: f64, high: f64) -> f64 {
    let at = f64::from(read % period) / f64::from(period);
    let up = 1.0 - (2.0 * at - 1.0).abs();
    ((low + (high - low) * up) * 10.0).round() / 10.0
}

fn bytes(n: f64) -> Int {
    Int(n.round() as i64)
}

fn load(n: u32) -> Load {
    let cores: Vec<f64> = (0..CORES).map(|c| wave(n + c * 3, 20 + c, 2.0, 96.0)).collect();
    let usage = (cores.iter().sum::<f64>() / f64::from(CORES) * 10.0).round() / 10.0;
    Load {
        cpu: Some(MonitorSampleCpu {
            usage,
            cores: Some(cores),
            load1: Some(wave(n, 60, 0.4, 6.0)),
        }),
        memory: Some(MonitorSampleMemory {
            total: Int(32 * GIB),
            used: bytes(wave(n, 40, 11.0, 19.0) * GIB as f64),
            swap_total: Some(Int(8 * GIB)),
            swap_used: Some(Int(GIB / 2)),
        }),
    }
}

fn disk_io(n: u32) -> MonitorSampleDiskIo {
    MonitorSampleDiskIo {
        read_bytes_per_sec: bytes(wave(n, 14, 0.0, 2.4e8)),
        write_bytes_per_sec: bytes(wave(n, 22, 1e5, 6e7)),
    }
}

fn net(n: u32) -> MonitorSampleNet {
    let (rx, tx) = (bytes(wave(n, 18, 2e4, 9e6)), bytes(wave(n, 24, 8e3, 1.2e6)));
    MonitorSampleNet {
        rx_bytes_per_sec: rx,
        tx_bytes_per_sec: tx,
        interfaces: Some(vec![
            MonitorNet {
                name: "enp5s0".into(),
                rx_bytes_per_sec: rx,
                tx_bytes_per_sec: tx,
            },
            MonitorNet {
                name: "wlp4s0".into(),
                rx_bytes_per_sec: Int(0),
                tx_bytes_per_sec: Int(0),
            },
        ]),
    }
}

fn gpus(n: u32) -> Vec<MonitorGpu> {
    vec![
        MonitorGpu {
            id: "0000:01:00.0".into(),
            name: Some("NVIDIA GeForce RTX 5090".into()),
            vendor: Some(MonitorGpuVendor::Nvidia),
            usage: Some(wave(n, 26, 3.0, 98.0)),
            memory_used: Some(bytes(wave(n, 52, 2.0, 21.0) * GIB as f64)),
            memory_total: Some(Int(32 * GIB)),
            clock_mhz: None,
            clock_max_mhz: None,
            unreadable: None,
        },
        MonitorGpu {
            id: "0000:0f:00.0".into(),
            name: Some("UHD Graphics 770".into()),
            vendor: Some(MonitorGpuVendor::Intel),
            usage: None,
            memory_used: None,
            memory_total: None,
            clock_mhz: Some(bytes(wave(n, 16, 300.0, 1550.0))),
            clock_max_mhz: Some(Int(1550)),
            unreadable: Some(MonitorGpuUnreadable::Permission),
        },
    ]
}

fn disks() -> Vec<MonitorDisk> {
    let disk = |mount: &str, fs: &str, total: i64, used: i64| MonitorDisk {
        mount: mount.into(),
        fs: Some(fs.into()),
        total: Int(total * GIB),
        used: Int(used * GIB),
    };
    vec![disk("/data", "xfs", 3726, 3391), disk("/", "ext4", 931, 402)]
}

fn answer<T: Send + 'static>(told: T) -> Answer<T> {
    Box::pin(std::future::ready(Some(told)))
}

impl Probe for Mock {
    fn load(&self, _: u64) -> Answer<Load> {
        answer(load(self.loads.fetch_add(1, Ordering::SeqCst)))
    }

    fn disk_io(&self, _: u64) -> Answer<MonitorSampleDiskIo> {
        answer(disk_io(self.disk_ios.fetch_add(1, Ordering::SeqCst)))
    }

    fn net(&self, _: u64) -> Answer<MonitorSampleNet> {
        answer(net(self.nets.fetch_add(1, Ordering::SeqCst)))
    }

    fn gpus(&self) -> Answer<Vec<MonitorGpu>> {
        answer(gpus(self.gpus.fetch_add(1, Ordering::SeqCst)))
    }

    fn disks(&self) -> Answer<Vec<MonitorDisk>> {
        answer(disks())
    }
}
