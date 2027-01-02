// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the hardware monitor reads of this machine (4rtofl/Gasho.Epic#2234, docs/monitor.md): the CPU, the memory, the
// GPUs (gpu.rs, and nvidia-smi: smi.rs), the disks (disks.rs) and the network. daemon/monitor.rs asks for it while
// someone looks, and sends it. Nothing here is read before that.
//
// A read may take long, or never end: statvfs of a disk that does not answer, a driver that hangs. Each kind is read
// on a thread of its own (Lane), which is asked for one read at a time: one that hangs takes one thread, and neither
// gasho-daemon nor the other kinds wait for it. What a disk or a network did is asked of its driver too, and is a kind
// of its own beside the CPU and the memory. No process is started on those threads (runtime() in main.rs).
pub mod disks;
pub mod gpu;
#[cfg(target_os = "macos")]
mod macos;
pub mod smi;
#[cfg(windows)]
mod windows;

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

/// What is read in one go: the numbers that the kernel has at hand, without asking a device.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Load {
    pub cpu: Option<MonitorSampleCpu>,
    pub memory: Option<MonitorSampleMemory>,
}

/// Reads a machine.
///
/// The share of the CPU and the rates are of the time since the read before for the same `number`, that of who looks
/// (daemon/monitor.rs). The first read for another number begins anew, whenever it comes to be read, and has none.
pub trait Probe: Send + Sync {
    fn load(&self, number: u64) -> Answer<Load>;
    fn disk_io(&self, number: u64) -> Answer<MonitorSampleDiskIo>;
    fn net(&self, number: u64) -> Answer<MonitorSampleNet>;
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

/// A machine whose parts are each read on a thread of their own.
pub struct Machine {
    load: Lane<u64, Load>,
    disk_io: Lane<u64, Option<MonitorSampleDiskIo>>,
    net: Lane<u64, Option<MonitorSampleNet>>,
    gpus: Lane<(), Option<Vec<MonitorGpu>>>,
    disks: Lane<(), Option<Vec<MonitorDisk>>>,
}

impl Machine {
    /// This one.
    fn new() -> Machine {
        let mut load = Since::<LoadReader>::default();
        let mut disk_io = Since::<Meter>::default();
        let mut net = Since::<NetReader>::default();
        let mut gpus = gpu::Gpus::default();
        Machine::of(
            move |number| load.of(number).read(),
            move |number| read_disk_io(disk_io.of(number)),
            move |number| net.of(number).read(),
            move || gpus.read(),
            disks::read,
        )
    }

    /// One whose parts are read so.
    pub fn of(
        load: impl FnMut(u64) -> Load + Send + 'static,
        disk_io: impl FnMut(u64) -> Option<MonitorSampleDiskIo> + Send + 'static,
        net: impl FnMut(u64) -> Option<MonitorSampleNet> + Send + 'static,
        mut gpus: impl FnMut() -> Option<Vec<MonitorGpu>> + Send + 'static,
        mut disks: impl FnMut() -> Option<Vec<MonitorDisk>> + Send + 'static,
    ) -> Machine {
        Machine {
            load: Lane::new("load", load),
            disk_io: Lane::new("disk-io", disk_io),
            net: Lane::new("net", net),
            gpus: Lane::new("gpus", move |()| gpus()),
            disks: Lane::new("disks", move |()| disks()),
        }
    }
}

/// What a lane read, when it could.
fn known<T: Send + 'static>(read: Answer<Option<T>>) -> Answer<T> {
    Box::pin(async move { read.await.flatten() })
}

impl Probe for Machine {
    fn load(&self, number: u64) -> Answer<Load> {
        self.load.ask(number)
    }

    fn disk_io(&self, number: u64) -> Answer<MonitorSampleDiskIo> {
        known(self.disk_io.ask(number))
    }

    fn net(&self, number: u64) -> Answer<MonitorSampleNet> {
        known(self.net.ask(number))
    }

    fn gpus(&self) -> Answer<Vec<MonitorGpu>> {
        known(self.gpus.ask(()))
    }

    fn disks(&self) -> Answer<Vec<MonitorDisk>> {
        known(self.disks.ask(()))
    }
}

/// What a reader keeps to compare with, for who looks with one number.
#[derive(Default)]
struct Since<R> {
    number: Option<u64>,
    kept: R,
}

impl<R: Default> Since<R> {
    /// What is kept for `number`: nothing yet, when the read before was for another.
    fn of(&mut self, number: u64) -> &mut R {
        if self.number != Some(number) {
            *self = Since {
                number: Some(number),
                kept: R::default(),
            };
        }
        &mut self.kept
    }
}

/// Reads the CPU and the memory.
#[derive(Default)]
struct LoadReader {
    system: Option<sysinfo::System>,
}

impl LoadReader {
    /// Without the CPU the first time: its share is of the time since the last one.
    fn read(&mut self) -> Load {
        let first = self.system.is_none();
        if first {
            // `System` keeps the cores that there were as it was made.
            self.system = sysinfo::System::new().ok();
        }
        let cpu = self.cpu();
        Load {
            cpu: cpu.filter(|_| !first),
            memory: self.memory(),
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
            // Windows has none: sysinfo would count one of its own, from now on.
            load1: cfg!(unix)
                .then(sysinfo::System::load_average)
                .and_then(Result::ok)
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
}

/// What the physical disks read and wrote. None the first time.
fn read_disk_io(meter: &mut Meter) -> Option<MonitorSampleDiskIo> {
    #[cfg(target_os = "macos")]
    let now = macos::disk_counters()?;
    #[cfg(windows)]
    let now = windows::disk_counters()?;
    #[cfg(not(any(target_os = "macos", windows)))]
    let now = disks::counters(Path::new("/sys/block"))?;
    Some(disk_io_of(&meter.per_second(Instant::now(), now)?))
}

fn disk_io_of(rates: &[Rate]) -> MonitorSampleDiskIo {
    MonitorSampleDiskIo {
        read_bytes_per_sec: total(rates, |r| r.first),
        write_bytes_per_sec: total(rates, |r| r.second),
    }
}

/// Reads the network.
#[derive(Default)]
struct NetReader {
    #[cfg(target_os = "macos")]
    networks: Option<sysinfo::Networks>,
    meter: Meter,
}

impl NetReader {
    /// None the first time.
    fn read(&mut self) -> Option<MonitorSampleNet> {
        #[cfg(target_os = "macos")]
        let now = macos::net_counters(&mut self.networks);
        #[cfg(windows)]
        let now = windows::net_counters()?;
        #[cfg(not(any(target_os = "macos", windows)))]
        let now = interfaces(Path::new("/sys/class/net"));
        Some(net_of(self.meter.per_second(Instant::now(), now)?))
    }
}

/// What each interface that is told has received and sent since it is there, in bytes, as `net` (/sys/class/net) tells.
/// Without one whose counters cannot be read this time: sysinfo has them as 0 then, and all that it ever received would
/// come as received at once the next time.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn interfaces(net: &Path) -> Counters {
    let names: Vec<String> = std::fs::read_dir(net)
        .into_iter()
        .flatten()
        .flatten()
        .map(|i| i.file_name().to_string_lossy().into_owned())
        .collect();
    let bytes = |name: &str, counter: &str| {
        let text = std::fs::read_to_string(net.join(name).join("statistics").join(counter)).ok()?;
        text.trim().parse::<u64>().ok()
    };
    physical(&names, |name| net.join(name).join("device").exists())
        .into_iter()
        .filter_map(|name| {
            let counted = (bytes(&name, "rx_bytes")?, bytes(&name, "tx_bytes")?);
            Some((name, counted))
        })
        .collect()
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
    let (rx, tx) = (total(&rates, |r| r.first), total(&rates, |r| r.second));
    rates.sort_by_key(|r| std::cmp::Reverse(r.so_far));
    rates.truncate(MAX_INTERFACES);
    rates.sort_by(|a, b| a.name.cmp(&b.name));
    MonitorSampleNet {
        rx_bytes_per_sec: rx,
        tx_bytes_per_sec: tx,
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

/// Those of all together, at most what a number holds.
fn total(rates: &[Rate], of: impl Fn(&Rate) -> i64) -> Int {
    Int(rates.iter().map(of).fold(0, i64::saturating_add))
}

/// Counters of bytes, which only grow, two for each name: received and sent, or read and written.
type Counters = BTreeMap<String, (u64, u64)>;

/// Turns counters into rates.
#[derive(Default)]
struct Meter {
    last: Option<(Instant, Counters)>,
}

impl Meter {
    /// What each gained since the last time; none when there is nothing to compare with. One that was not counted then
    /// is left out, and one that began again from 0 too: how much it gained is not known. Both are compared with what
    /// they have now the next time.
    fn per_second(&mut self, at: Instant, now: Counters) -> Option<Vec<Rate>> {
        let (before, old) = self.last.replace((at, now.clone()))?;
        let seconds = at.checked_duration_since(before)?.as_secs_f64();
        if seconds <= 0.0 {
            return None;
        }
        let rate = |now: u64, old: u64| Some((now.checked_sub(old)? as f64 / seconds).round() as i64);
        let rates: Vec<Rate> = now
            .into_iter()
            .filter_map(|(name, (first, second))| {
                let (old_first, old_second) = *old.get(&name)?;
                Some(Rate {
                    name,
                    first: rate(first, old_first)?,
                    second: rate(second, old_second)?,
                    so_far: first.saturating_add(second),
                })
            })
            .collect();
        (!rates.is_empty()).then_some(rates)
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
