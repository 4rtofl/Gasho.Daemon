// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the hardware monitor reads of this machine (4rtofl/Gasho.Epic#2234, docs/monitor.md): the CPU, the memory, the
// GPUs (gpu.rs, and nvidia-smi: smi.rs), the disks (disks.rs) and the network. daemon/monitor.rs asks for it while
// someone looks, and sends it. Nothing here is read before that.
//
// A read may take long, or never end: statvfs of a disk that does not answer, a driver that hangs. Each kind is read
// on a thread of its own (Lane), which is asked for one read at a time: one that hangs takes one thread, and neither
// gasho-daemon nor the other kinds wait for it. No process is started on those threads (runtime() in main.rs).
pub mod disks;
pub mod gpu;
#[cfg(target_os = "macos")]
mod macos;
pub mod smi;

use std::collections::BTreeMap;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gasho_protocol::{
    Int, MonitorDisk, MonitorGpu, MonitorNet, MonitorSample, MonitorSampleCpu, MonitorSampleDiskIo,
    MonitorSampleMemory, MonitorSampleNet,
};
use tokio::sync::oneshot;

use crate::log;

/// How many of each a sample has at most (protocol.ts).
pub const MAX_CORES: usize = 256;
pub const MAX_GPUS: usize = 16;
pub const MAX_DISKS: usize = 8;
pub const MAX_INTERFACES: usize = 8;
/// The characters of a name at most.
pub const MAX_NAME: usize = 100;
/// The bytes of a sample as JSON at most. The Gasho server drops one of more than 16 KB.
pub const MAX_SAMPLE: usize = 8 * 1024;

/// What is read, once it is; none when it could not be, or when the last read has not ended.
pub type Answer<T> = Pin<Box<dyn Future<Output = Option<T>> + Send>>;

/// What is read in one go: the numbers that the system has at hand.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Load {
    pub cpu: Option<MonitorSampleCpu>,
    pub memory: Option<MonitorSampleMemory>,
    pub disk_io: Option<MonitorSampleDiskIo>,
    pub net: Option<MonitorSampleNet>,
}

/// Reads a machine.
pub trait Probe: Send + Sync {
    /// The shares and the rates are of the time since the last read; with `first`, they begin anew, and what is
    /// answered is not to be told.
    fn load(&self, first: bool) -> Answer<Load>;
    /// Without the values of NVIDIA's (smi.rs).
    fn gpus(&self) -> Answer<Vec<MonitorGpu>>;
    fn disks(&self) -> Answer<Vec<MonitorDisk>>;
}

/// Where a sample comes from.
pub struct Source {
    pub probe: Arc<dyn Probe>,
    /// What tells of NVIDIA's GPUs; none where there is no nvidia-smi to look for.
    pub smi: Option<smi::Smi>,
}

impl Source {
    /// This machine.
    pub fn machine() -> Source {
        Source {
            probe: Arc::new(Machine::new()),
            smi: cfg!(target_os = "linux").then(|| smi::Smi::new(smi::find)),
        }
    }
}

/// A thread that reads one kind of thing, asked for one read at a time.
pub struct Lane<I, T> {
    asks: std::sync::mpsc::Sender<(I, oneshot::Sender<T>)>,
    /// A read has not ended.
    reading: Arc<AtomicBool>,
}

impl<I: Send + 'static, T: Send + 'static> Lane<I, T> {
    pub fn new(name: &str, mut read: impl FnMut(I) -> T + Send + 'static) -> Lane<I, T> {
        let (asks, asked) = std::sync::mpsc::channel::<(I, oneshot::Sender<T>)>();
        let reading = Arc::new(AtomicBool::new(false));
        let ended = reading.clone();
        let started = std::thread::Builder::new()
            .name(format!("monitor-{name}"))
            .spawn(move || {
                for (what, answer) in asked {
                    let read = read(what);
                    ended.store(false, Ordering::SeqCst);
                    // Nobody may wait for it any longer.
                    let _ = answer.send(read);
                }
            });
        if let Err(e) = started {
            log!("monitor: no thread to read the {name}: {e}");
        }
        Lane { asks, reading }
    }

    /// None at once while the read before has not ended, or without the thread.
    pub fn ask(&self, what: I) -> Answer<T> {
        if self.reading.swap(true, Ordering::SeqCst) {
            return Box::pin(std::future::ready(None));
        }
        let (answer, answered) = oneshot::channel();
        // Without the thread it is not sent, and `answered` ends with it.
        let _ = self.asks.send((what, answer));
        Box::pin(async move { answered.await.ok() })
    }
}

/// This machine, read on three threads.
struct Machine {
    load: Lane<bool, Load>,
    gpus: Lane<(), Option<Vec<MonitorGpu>>>,
    disks: Lane<(), Option<Vec<MonitorDisk>>>,
}

impl Machine {
    fn new() -> Machine {
        let (mut load, mut gpus) = (LoadReader::default(), gpu::Gpus::default());
        Machine {
            load: Lane::new("load", move |first| load.read(first)),
            gpus: Lane::new("gpus", move |()| gpus.read()),
            disks: Lane::new("disks", |()| disks::read()),
        }
    }
}

impl Probe for Machine {
    fn load(&self, first: bool) -> Answer<Load> {
        self.load.ask(first)
    }

    fn gpus(&self) -> Answer<Vec<MonitorGpu>> {
        let gpus = self.gpus.ask(());
        Box::pin(async move { gpus.await.flatten() })
    }

    fn disks(&self) -> Answer<Vec<MonitorDisk>> {
        let disks = self.disks.ask(());
        Box::pin(async move { disks.await.flatten() })
    }
}

/// Reads the load, with what the shares and the rates are compared with.
#[derive(Default)]
struct LoadReader {
    system: Option<sysinfo::System>,
    networks: Option<sysinfo::Networks>,
    net: Meter,
    disks: Meter,
}

impl LoadReader {
    fn read(&mut self, first: bool) -> Load {
        if first {
            // `System` keeps the cores that there were as it was made.
            *self = LoadReader {
                system: sysinfo::System::new().ok(),
                networks: sysinfo::Networks::new().ok(),
                ..LoadReader::default()
            };
        }
        Load {
            cpu: self.cpu(),
            memory: self.memory(),
            disk_io: self.disk_io(),
            net: self.net(),
        }
    }

    fn cpu(&mut self) -> Option<MonitorSampleCpu> {
        let system = self.system.as_mut()?;
        system.refresh_cpu_usage();
        let cores: Vec<f64> = system
            .cpus()
            .iter()
            .take(MAX_CORES)
            .map(|c| percent(c.usage()))
            .collect();
        if cores.is_empty() {
            return None;
        }
        Some(MonitorSampleCpu {
            usage: percent(system.global_cpu_usage()),
            cores: Some(cores),
            load1: sysinfo::System::load_average()
                .ok()
                .map(|l| (l.one * 100.0).round() / 100.0)
                .filter(|l| l.is_finite()),
        })
    }

    /// `used` is as the memory told every 15 s (machine.rs) has it: on Linux what is not available, on macOS the apps'
    /// memory, wired memory and what the compressor holds.
    fn memory(&mut self) -> Option<MonitorSampleMemory> {
        let system = self.system.as_mut()?;
        system.refresh_memory();
        let (total, swap) = (system.total_memory(), system.total_swap());
        (total > 0).then(|| MonitorSampleMemory {
            total: int(total),
            used: int(system.used_memory().min(total)),
            swap_total: Some(int(swap)),
            swap_used: Some(int(system.used_swap().min(swap))),
        })
    }

    fn disk_io(&mut self) -> Option<MonitorSampleDiskIo> {
        #[cfg(target_os = "macos")]
        let now = macos::disk_counters()?;
        #[cfg(not(target_os = "macos"))]
        let now = disks::counters(Path::new("/sys/block"))?;
        let rates = self.disks.per_second(Instant::now(), now)?;
        Some(MonitorSampleDiskIo {
            read_bytes_per_sec: Int(rates.iter().map(|r| r.first).sum()),
            write_bytes_per_sec: Int(rates.iter().map(|r| r.second).sum()),
        })
    }

    fn net(&mut self) -> Option<MonitorSampleNet> {
        let networks = self.networks.as_mut()?;
        networks.refresh(true);
        let names: Vec<String> = networks.keys().map(|n| n.to_string_lossy().into_owned()).collect();
        let physical = physical(&names, |name| {
            if cfg!(target_os = "macos") {
                // en0, en1, …: the others are bridges, tunnels and Apple's own links.
                name.strip_prefix("en")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            } else {
                Path::new("/sys/class/net").join(name).join("device").exists()
            }
        });
        let now: Counters = networks
            .iter()
            .map(|(name, d)| (name.to_string_lossy(), d))
            .filter(|(name, _)| physical.iter().any(|p| p == name))
            .map(|(name, d)| (name.into_owned(), (d.total_received(), d.total_transmitted())))
            .collect();
        if now.is_empty() {
            return None;
        }
        Some(net_of(self.net.per_second(Instant::now(), now)?))
    }
}

/// The interfaces that are told: the physical ones, as what goes through a tunnel, a bridge or a container's goes
/// through one of them too. Where none is, as in a container, all but the loopback.
fn physical(names: &[String], is: impl Fn(&str) -> bool) -> Vec<String> {
    let mut found: Vec<String> = names.iter().filter(|n| is(n)).cloned().collect();
    if found.is_empty() {
        found = names.iter().filter(|n| *n != "lo" && *n != "lo0").cloned().collect();
    }
    found
}

/// All of them together, and the busiest up to now each.
fn net_of(mut rates: Vec<Rate>) -> MonitorSampleNet {
    let rx = rates.iter().map(|r| r.first).sum();
    let tx = rates.iter().map(|r| r.second).sum();
    rates.sort_by_key(|r| std::cmp::Reverse(r.so_far));
    rates.truncate(MAX_INTERFACES);
    rates.sort_by(|a, b| a.name.cmp(&b.name));
    MonitorSampleNet {
        rx_bytes_per_sec: Int(rx),
        tx_bytes_per_sec: Int(tx),
        interfaces: Some(
            rates
                .into_iter()
                .map(|r| MonitorNet {
                    name: cut(&r.name),
                    rx_bytes_per_sec: Int(r.first),
                    tx_bytes_per_sec: Int(r.second),
                })
                .collect(),
        ),
    }
}

/// What one of the things counted gained per second: of its two counters (received and sent, or read and written).
#[derive(Clone, Debug, PartialEq)]
struct Rate {
    name: String,
    first: i64,
    second: i64,
    /// Both counters together.
    so_far: u64,
}

/// Counters of bytes, which only grow, two for each name: received and sent, or read and written.
type Counters = BTreeMap<String, (u64, u64)>;

/// Turns counters into rates.
#[derive(Default)]
struct Meter {
    last: Option<(Instant, Counters)>,
}

impl Meter {
    /// What each gained since the last time; none the first time. One that was not there then is left out, and one that
    /// began again from 0 gained nothing.
    fn per_second(&mut self, at: Instant, now: Counters) -> Option<Vec<Rate>> {
        let (before, old) = self.last.replace((at, now.clone()))?;
        let seconds = at.checked_duration_since(before)?.as_secs_f64();
        if seconds <= 0.0 {
            return None;
        }
        let rate = |now: u64, old: u64| (now.saturating_sub(old) as f64 / seconds).round() as i64;
        Some(
            now.into_iter()
                .filter_map(|(name, (first, second))| {
                    let (old_first, old_second) = *old.get(&name)?;
                    Some(Rate {
                        name,
                        first: rate(first, old_first),
                        second: rate(second, old_second),
                        so_far: first.saturating_add(second),
                    })
                })
                .collect(),
        )
    }
}

/// A share of 0 to 100, with one digit after the point.
fn percent(share: f32) -> f64 {
    if share.is_nan() {
        return 0.0;
    }
    (f64::from(share).clamp(0.0, 100.0) * 10.0).round() / 10.0
}

fn int(n: u64) -> Int {
    Int(i64::try_from(n).unwrap_or(i64::MAX))
}

/// A name of MAX_NAME characters at most.
fn cut(name: &str) -> String {
    name.chars().take(MAX_NAME).collect()
}

/// Leaves out what says least for its length, until the sample is of MAX_SAMPLE at most.
pub fn fit(mut sample: MonitorSample) -> MonitorSample {
    let without: [fn(&mut MonitorSample); 4] = [
        |s| {
            if let Some(net) = &mut s.net {
                net.interfaces = None;
            }
        },
        |s| {
            if let Some(cpu) = &mut s.cpu {
                cpu.cores = None;
            }
        },
        |s| {
            for gpu in s.gpus.iter_mut().flatten() {
                gpu.name = None;
            }
        },
        |s| s.disks = None,
    ];
    for leave_out in without {
        if serde_json::to_string(&sample).is_ok_and(|text| text.len() <= MAX_SAMPLE) {
            break;
        }
        leave_out(&mut sample);
    }
    sample
}

#[cfg(test)]
mod tests;
