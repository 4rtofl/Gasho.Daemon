// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The GPUs of this machine. On Linux, /sys/class/drm lists the cards, and the driver of AMD's and of Intel's tells
// there what it lets anyone read. The values of NVIDIA's come from nvidia-smi (smi.rs), which also tells of GPUs that
// have no card there (WSL). On macOS, IOKit tells (macos.rs). On Windows, nothing does yet (windows.rs).
//
// A value is told only when it was read this time. What could not be read has the reason in its place (`unreadable`).
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use gasho_protocol::{Int, MonitorGpu, MonitorGpuUnreadable as Unreadable, MonitorGpuVendor as Vendor};

use super::smi::Told;
use super::{MAX_GPUS, cut};

const AMD: u16 = 0x1002;
const NVIDIA: u16 = 0x10de;
const INTEL: u16 = 0x8086;

/// Reads the GPUs, and keeps the names that it looked up.
#[derive(Default)]
pub struct Gpus {
    names: HashMap<(u16, u16), Option<String>>,
}

impl Gpus {
    /// By address. None when they cannot be told; empty when there is none.
    pub fn read(&mut self) -> Option<Vec<MonitorGpu>> {
        #[cfg(target_os = "macos")]
        {
            super::macos::gpus()
        }
        #[cfg(windows)]
        {
            super::windows::gpus()
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            self.cards(
                Path::new("/sys/class/drm"),
                &["/usr/share/hwdata/pci.ids".into(), "/usr/share/misc/pci.ids".into()],
            )
        }
    }

    /// The cards in `drm` (/sys/class/drm), with their names of the first of `ids` that is there.
    fn cards(&mut self, drm: &Path, ids: &[PathBuf]) -> Option<Vec<MonitorGpu>> {
        let listed = match std::fs::read_dir(drm) {
            Ok(listed) => listed,
            // A kernel without graphics, as in many virtual machines.
            Err(e) if e.kind() == ErrorKind::NotFound => return Some(Vec::new()),
            Err(_) => return None,
        };
        let (mut gpus, mut others) = (Vec::new(), false);
        for card in listed.flatten() {
            // card0, and neither its outputs (card0-DP-1) nor the render nodes (renderD128).
            let name = card.file_name();
            let number = name.to_str().and_then(|n| n.strip_prefix("card")).unwrap_or_default();
            if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let device = std::fs::canonicalize(card.path().join("device")).ok();
            let address = device
                .as_ref()
                .and_then(|d| pci_address(&d.file_name()?.to_string_lossy()));
            match address {
                Some(id) => gpus.push(self.card(&card.path(), id, ids)),
                // Not on PCI, as that of a small ARM computer: its driver tells nothing that is read here.
                None => others = true,
            }
        }
        if gpus.is_empty() && others {
            return None;
        }
        gpus.sort_by(|a, b| a.id.cmp(&b.id));
        gpus.truncate(MAX_GPUS);
        Some(gpus)
    }

    fn card(&mut self, card: &Path, id: String, ids: &[PathBuf]) -> MonitorGpu {
        let device = card.join("device");
        let vendor = hex(&device.join("vendor"));
        let name = vendor
            .zip(hex(&device.join("device")))
            .and_then(|(vendor, device)| self.name(vendor, device, ids));
        let mut gpu = MonitorGpu {
            id,
            name,
            vendor: vendor.map(|v| match v {
                AMD => Vendor::Amd,
                NVIDIA => Vendor::Nvidia,
                INTEL => Vendor::Intel,
                _ => Vendor::Other,
            }),
            usage: None,
            memory_used: None,
            memory_total: None,
            clock_mhz: None,
            clock_max_mhz: None,
            unreadable: None,
        };
        match vendor {
            Some(AMD) => {
                match number(&device.join("gpu_busy_percent")) {
                    Ok(busy) => gpu.usage = Some(busy.clamp(0, 100) as f64),
                    Err(why) => gpu.unreadable = Some(why),
                }
                gpu.memory_used = number(&device.join("mem_info_vram_used")).ok().map(Int);
                gpu.memory_total = number(&device.join("mem_info_vram_total")).ok().map(Int);
            }
            Some(INTEL) => {
                // How busy it is, the driver tells through perf only, to an administrator. The clock, anyone may read:
                // of the driver i915, or of xe.
                let clock = |i915: &str, xe: &str| {
                    number(&card.join(i915))
                        .or_else(|_| number(&device.join("tile0/gt0/freq0").join(xe)))
                        .ok()
                        .map(Int)
                };
                gpu.clock_mhz = clock("gt_act_freq_mhz", "act_freq");
                gpu.clock_max_mhz = clock("gt_max_freq_mhz", "max_freq");
                gpu.unreadable = Some(match gpu.clock_mhz {
                    Some(_) => Unreadable::Permission,
                    None => Unreadable::Unsupported,
                });
            }
            // Until nvidia-smi tells (with_nvidia).
            Some(NVIDIA) => gpu.unreadable = Some(Unreadable::Driver),
            _ => gpu.unreadable = Some(Unreadable::Unsupported),
        }
        gpu
    }

    fn name(&mut self, vendor: u16, device: u16, ids: &[PathBuf]) -> Option<String> {
        self.names
            .entry((vendor, device))
            .or_insert_with(|| {
                let ids = ids.iter().find_map(|f| std::fs::read_to_string(f).ok())?;
                pci_name(&ids, vendor, device)
            })
            .clone()
    }
}

/// The name of a device in a pci.ids: the part in brackets, where there is one, is the one it is sold by.
fn pci_name(ids: &str, vendor: u16, device: u16) -> Option<String> {
    let (vendor, device) = (format!("{vendor:04x}  "), format!("{device:04x}  "));
    let mut lines = ids.lines().skip_while(|l| !l.starts_with(&vendor));
    lines.next()?;
    let name = lines
        .take_while(|l| l.is_empty() || l.starts_with(['\t', '#']))
        .find_map(|l| l.strip_prefix('\t')?.strip_prefix(&device))?
        .trim();
    let sold_by = name.strip_suffix(']').and_then(|n| n.rsplit_once('[')).map(|(_, n)| n);
    Some(cut(sold_by.unwrap_or(name)))
}

fn hex(file: &Path) -> Option<u16> {
    let text = std::fs::read_to_string(file).ok()?;
    u16::from_str_radix(text.trim().trim_start_matches("0x"), 16).ok()
}

/// The number in a file of /sys, or why there is none.
fn number(file: &Path) -> Result<i64, Unreadable> {
    let text = std::fs::read_to_string(file).map_err(|e| match e.kind() {
        ErrorKind::PermissionDenied => Unreadable::Permission,
        _ => Unreadable::Unsupported,
    })?;
    text.trim().parse().map_err(|_| Unreadable::Unsupported)
}

/// A PCI address as Linux writes it, in lowercase: nvidia-smi writes the domain with 8 digits. None for what is none.
fn pci_address(written: &str) -> Option<String> {
    let (rest, function) = written.rsplit_once('.')?;
    let hex = |s: &str| u32::from_str_radix(s, 16).ok();
    let parts: Vec<u32> = rest.split(':').map(hex).collect::<Option<_>>()?;
    let [domain, bus, device] = parts[..] else { return None };
    Some(format!("{domain:04x}:{bus:02x}:{device:02x}.{:x}", hex(function)?))
}

/// A line of nvidia-smi (smi.rs: QUERY); none for another, as an error.
pub fn row(line: &str) -> Option<MonitorGpu> {
    let parts: Vec<&str> = line.split(',').map(str::trim).collect();
    let [_, address, name @ .., usage, used, total] = &parts[..] else {
        return None;
    };
    let usage: Option<f64> = usage.parse().ok().filter(|u| (0.0..=100.0).contains(u));
    // "[N/A]" for what this GPU does not tell.
    let mib = |n: &str| Some(Int(n.parse::<i64>().ok()?.checked_mul(1024 * 1024)?));
    Some(MonitorGpu {
        id: pci_address(address)?,
        name: Some(cut(&name.join(", "))).filter(|n| !n.is_empty()),
        vendor: Some(Vendor::Nvidia),
        usage,
        memory_used: mib(used),
        memory_total: mib(total),
        clock_mhz: None,
        clock_max_mhz: None,
        unreadable: usage.is_none().then_some(Unreadable::Unsupported),
    })
}

/// The cards with what nvidia-smi told this time: those it told of that have no card are there too. `known` are those
/// it told of before, without their values: they stay listed when it told nothing this time.
pub fn with_nvidia(
    cards: Option<Vec<MonitorGpu>>,
    told: &Told,
    known: &mut Vec<MonitorGpu>,
) -> Option<Vec<MonitorGpu>> {
    let rows: Vec<MonitorGpu> = match told {
        Told::Rows(rows) => {
            *known = rows
                .iter()
                .map(|g| MonitorGpu {
                    usage: None,
                    memory_used: None,
                    memory_total: None,
                    unreadable: None,
                    ..g.clone()
                })
                .collect();
            rows.clone()
        }
        Told::Silent => known.clone(),
        Told::Failed => known
            .iter()
            .map(|g| MonitorGpu {
                unreadable: Some(Unreadable::Driver),
                ..g.clone()
            })
            .collect(),
    };
    if cards.is_none() && rows.is_empty() {
        return None;
    }
    let mut gpus = cards.unwrap_or_default();
    if rows.is_empty() && *told == Told::Silent {
        // It has only started: whether it will tell is not known.
        for gpu in gpus.iter_mut().filter(|g| g.vendor == Some(Vendor::Nvidia)) {
            gpu.unreadable = None;
        }
    }
    for row in rows {
        match gpus.iter_mut().find(|g| g.id == row.id) {
            Some(card) => {
                let name = row.name.clone().or(card.name.take());
                *card = MonitorGpu { name, ..row };
            }
            None => gpus.push(row),
        }
    }
    gpus.sort_by(|a, b| a.id.cmp(&b.id));
    gpus.truncate(MAX_GPUS);
    Some(gpus)
}

// The stand-ins of the cards are links and files nobody may read.
#[cfg(all(test, unix))]
mod tests;
