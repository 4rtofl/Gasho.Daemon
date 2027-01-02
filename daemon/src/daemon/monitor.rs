// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The hardware monitor (4rtofl/Gasho.Epic#2234, docs/monitor.md): while the Gasho server says that someone looks
// (monitor.set), a loop reads this machine (../monitor.rs) every 2 s and sends what it read. Nobody looking, nothing is
// read: the loop ends as it is turned off, as the connection is lost, and as a new one begins, where the Gasho server
// says again whether someone looks. Once gasho-daemon ends, it does not begin again (`close`).
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use gasho_protocol::{DaemonToHub, HubToDaemon, Int, MonitorSample};
use tokio::time::MissedTickBehavior;

use super::{Daemon, spawn};
use crate::log;
use crate::monitor::{Answer, Source, fit, gpu, smi};
use crate::util::now_ms;

const PERIOD: Duration = Duration::from_secs(2);
/// The first sample comes this long after the read that it is compared with: a share of the CPU needs some time.
const FIRST: Duration = Duration::from_millis(300);
/// How long a part of a sample is waited for. The others are sent without it.
const READ_LIMIT: Duration = Duration::from_millis(1500);
/// In how many samples how full the disks are is read once.
const DISKS_EVERY: u32 = 5;
/// How long gasho-daemon waits for nvidia-smi to end before it ends itself. The driver may need some time to let it go.
const END_LIMIT: Duration = Duration::from_secs(3);

/// Whether someone looks. Each time that changes has a number of its own, by which a loop that still waits for a read
/// sees that it is no longer the one, and by which what is read and told for one is not taken for another's.
#[derive(Default)]
struct Watch {
    number: u64,
    on: bool,
    /// gasho-daemon ends: nobody looks any longer, whatever it is told.
    over: bool,
}

pub(crate) struct Monitor {
    watch: Mutex<Watch>,
    /// What is read, made as someone looks for the first time.
    source: OnceLock<Source>,
    /// The mock agents are on: the values are made up.
    mocked: bool,
}

impl Monitor {
    pub(super) fn new(mocked: bool) -> Monitor {
        Monitor {
            watch: Mutex::default(),
            source: OnceLock::new(),
            mocked,
        }
    }

    #[cfg(all(test, unix))]
    fn read_with(&self, source: Source) {
        assert!(self.source.set(source).is_ok(), "it has read already");
    }

    fn source(&self) -> &Source {
        self.source.get_or_init(|| {
            if self.mocked {
                crate::mock_agents::monitor::source()
            } else {
                Source::machine()
            }
        })
    }

    fn smi(&self) -> Option<&smi::Smi> {
        self.source.get()?.smi.as_ref()
    }

    /// The number of the loop to start; none when one runs already, or as gasho-daemon ends.
    fn begin(&self) -> Option<u64> {
        let mut watch = self.watch.lock().unwrap();
        if watch.on || watch.over {
            return None;
        }
        watch.on = true;
        watch.number += 1;
        Some(watch.number)
    }

    /// Whether the loop with this number is still the one that runs.
    fn watched(&self, number: u64) -> bool {
        let watch = self.watch.lock().unwrap();
        watch.on && watch.number == number
    }

    /// The loop with this number ends. Turned off and on again, another one runs by now.
    fn ended(&self, number: u64) {
        if self.watched(number) {
            self.stop();
        }
    }

    /// Nobody looks any longer.
    pub(super) fn stop(&self) {
        {
            let mut watch = self.watch.lock().unwrap();
            watch.on = false;
            watch.number += 1;
        }
        if let Some(smi) = self.smi() {
            smi.stop();
        }
    }

    /// Stops for good: gasho-daemon ends, and goes on with the messages that come until it has.
    pub(super) fn close(&self) {
        self.watch.lock().unwrap().over = true;
        self.stop();
        if let Some(smi) = self.smi() {
            smi.close();
        }
    }

    /// Stops for good, and waits a little for nvidia-smi to end.
    pub(super) async fn end(&self) {
        self.close();
        if let Some(smi) = self.smi()
            && tokio::time::timeout(END_LIMIT, smi.ended()).await.is_err()
        {
            // It was killed, and ends once the driver lets it go.
            log!("monitor: nvidia-smi has not ended yet");
        }
    }
}

/// What is read, unless it takes longer than READ_LIMIT.
async fn within<T>(answer: Answer<T>) -> Option<T> {
    tokio::time::timeout(READ_LIMIT, answer).await.ok().flatten()
}

impl Daemon {
    /// The messages of the hardware monitor; the rest is given back.
    pub(super) fn on_monitor_message(self: &Arc<Self>, m: HubToDaemon) -> Option<HubToDaemon> {
        match m {
            HubToDaemon::MonitorSet { on: true } => {
                // The Gasho server may say so again.
                if let Some(number) = self.monitor.begin() {
                    spawn(self, |d| async move { d.run_monitor(number).await });
                }
            }
            HubToDaemon::MonitorSet { on: false } => self.monitor.stop(),
            m => return Some(m),
        }
        None
    }

    async fn run_monitor(&self, number: u64) {
        let watched = || self.monitor.watched(number) && self.hub.connected();
        if !watched() {
            return self.monitor.ended(number);
        }
        let source = self.monitor.source();
        let mut smi = source.smi.as_ref().map(|smi| smi.run_for(number));
        // The GPUs that nvidia-smi told of, without their values.
        let mut known = Vec::new();
        let mut disks = None;
        // What the share of the CPU and the rates of the first sample are since.
        tokio::join!(
            within(source.probe.load(number)),
            within(source.probe.disk_io(number)),
            within(source.probe.net(number)),
        );
        tokio::time::sleep(FIRST).await;
        let mut tick = tokio::time::interval(PERIOD);
        tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
        for n in 0_u32.. {
            tick.tick().await;
            if !watched() {
                break;
            }
            let at = Int(now_ms());
            let read_disks = disks.is_none() || n.is_multiple_of(DISKS_EVERY);
            let (load, disk_io, net, mut gpus, read, told) = tokio::join!(
                within(source.probe.load(number)),
                within(source.probe.disk_io(number)),
                within(source.probe.net(number)),
                within(source.probe.gpus()),
                async {
                    if read_disks {
                        within(source.probe.disks()).await
                    } else {
                        None
                    }
                },
                async {
                    match &mut smi {
                        Some(smi) => Some(smi.next().await),
                        None => None,
                    }
                },
            );
            if read_disks {
                disks = read;
            }
            if let Some(told) = told {
                gpus = gpu::with_nvidia(gpus, &told, &mut known);
            }
            let load = load.unwrap_or_default();
            let sample = fit(MonitorSample {
                at,
                cpu: load.cpu,
                memory: load.memory,
                gpus,
                disks: disks.clone(),
                disk_io,
                net,
            });
            // It may have been turned off while it read.
            if !watched() {
                break;
            }
            self.hub.send(DaemonToHub::Monitor { sample });
        }
        // When the connection was lost, nobody turned it off.
        self.monitor.ended(number);
    }
}

// With the stand-ins of nvidia-smi, which are scripts of sh. tests/windows.rs has Windows'.
#[cfg(all(test, unix))]
mod tests;
