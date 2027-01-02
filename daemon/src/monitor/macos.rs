// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What macOS tells in its own way: the GPU, how full the disks are, and what they and the network did.
use std::ffi::{CStr, c_char, c_void};

use gasho_protocol::{MonitorDisk, MonitorGpu, MonitorGpuUnreadable, MonitorGpuVendor};
use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_io_kit::{
    IOIteratorNext, IOObjectRelease, IORegistryEntryCreateCFProperty, IORegistryEntryGetRegistryEntryID,
    IOServiceGetMatchingServices, IOServiceMatching,
};

use super::{Counters, MAX_GPUS, cut, int, percent, physical};

/// The main port that IOKit takes for its own (kIOMasterPortDefault).
const MAIN_PORT: libc::mach_port_t = 0;

/// The GPUs, as sysinfo reads them from IOKit. Apple silicon's has no memory of its own.
pub(super) fn gpus() -> Option<Vec<MonitorGpu>> {
    // Listed anew each time: one that is kept goes on with its last usage while that cannot be read.
    let gpus = sysinfo::Gpus::new_with_refreshed_list().ok()?;
    let told = gpus.iter().take(MAX_GPUS).map(|g| {
        let pci = g.pci();
        // The address sysinfo gives one that is not on PCI.
        let apple = pci.domain == u32::MAX;
        let vendor = g.vendor().unwrap_or_default().to_lowercase();
        let usage = g.usage().map(percent);
        MonitorGpu {
            id: if apple {
                "apple".into()
            } else {
                format!(
                    "{:04x}:{:02x}:{:02x}.{:x}",
                    pci.domain, pci.bus, pci.device, pci.function
                )
            },
            name: g.model().map(cut),
            vendor: Some(if apple {
                MonitorGpuVendor::Apple
            } else if vendor.contains("amd") || vendor.contains("advanced micro devices") {
                MonitorGpuVendor::Amd
            } else if vendor.contains("intel") {
                MonitorGpuVendor::Intel
            } else if vendor.contains("nvidia") {
                MonitorGpuVendor::Nvidia
            } else {
                MonitorGpuVendor::Other
            }),
            usage,
            memory_used: None,
            memory_total: None,
            clock_mhz: None,
            clock_max_mhz: None,
            unreadable: usage.is_none().then_some(MonitorGpuUnreadable::Unsupported),
        }
    });
    Some(told.collect())
}

/// The file systems of this Mac that Finder shows, each APFS container once: its volumes share its space.
pub(super) fn disks() -> Option<Vec<MonitorDisk>> {
    let size = std::mem::size_of::<libc::statfs>();
    // SAFETY: without a buffer, getfsstat only counts.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    let room = usize::try_from(count).ok()?;
    let mut all: Vec<libc::statfs> = Vec::with_capacity(room);
    // SAFETY: getfsstat writes at most the bytes it is given, whole entries, and returns how many entries it wrote.
    // With MNT_NOWAIT it asks no file system, and tells what the kernel last knew.
    unsafe {
        let bytes = libc::c_int::try_from(room * size).ok()?;
        let wrote = libc::getfsstat(all.as_mut_ptr(), bytes, libc::MNT_NOWAIT);
        all.set_len(usize::try_from(wrote).ok()?.min(room));
    }
    let mut found = Vec::new();
    for fs in &all {
        let flag = |flag: libc::c_int| fs.f_flags & flag as u32 != 0;
        let device = text(&fs.f_mntfromname);
        if !flag(libc::MNT_LOCAL) || flag(libc::MNT_DONTBROWSE) || !device.starts_with("/dev/") {
            continue;
        }
        let size = u64::from(fs.f_bsize);
        let disk = MonitorDisk {
            mount: cut(&text(&fs.f_mntonname)),
            fs: Some(cut(&text(&fs.f_fstypename))),
            total: int(fs.f_blocks.saturating_mul(size)),
            used: int(fs.f_blocks.saturating_sub(fs.f_bfree).saturating_mul(size)),
        };
        found.push((device, disk));
    }
    Some(once(found))
}

/// Each space once, by the device it is on: at its shortest place. That of an APFS volume is its container's; a
/// partition of another kind has its own, whatever is on the same disk.
fn once(all: Vec<(String, MonitorDisk)>) -> Vec<MonitorDisk> {
    let mut found: Vec<(String, MonitorDisk)> = Vec::new();
    for (device, disk) in all {
        let device = match disk.fs.as_deref() {
            Some("apfs") => container(&device).to_string(),
            _ => device,
        };
        match found.iter_mut().find(|(d, _)| *d == device) {
            Some((_, same)) if disk.mount.len() < same.mount.len() => *same = disk,
            Some(_) => {}
            None => found.push((device, disk)),
        }
    }
    found.into_iter().map(|(_, disk)| disk).collect()
}

/// "/dev/disk3" of "/dev/disk3s1s1": an APFS container is a disk of its own, and its volumes are its slices.
fn container(device: &str) -> &str {
    let digits = device
        .strip_prefix("/dev/disk")
        .map_or(0, |d| d.bytes().take_while(u8::is_ascii_digit).count());
    if digits == 0 {
        return device;
    }
    &device[.."/dev/disk".len() + digits]
}

fn text(chars: &[c_char]) -> String {
    // SAFETY: the kernel ends the names of a statfs with a 0, within the array.
    unsafe { CStr::from_ptr(chars.as_ptr()) }.to_string_lossy().into_owned()
}

/// What each interface that is told has received and sent since it is there, in bytes.
pub(super) fn net_counters(networks: &mut Option<sysinfo::Networks>) -> Counters {
    if networks.is_none() {
        *networks = sysinfo::Networks::new().ok();
    }
    let Some(networks) = networks else {
        return Counters::new();
    };
    networks.refresh(true);
    let names: Vec<String> = networks.keys().map(|n| n.to_string_lossy().into_owned()).collect();
    // en0, en1, …: the others are bridges, tunnels and Apple's own links.
    let physical = physical(&names, |name| {
        name.strip_prefix("en")
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    });
    networks
        .iter()
        .map(|(name, d)| (name.to_string_lossy(), d))
        .filter(|(name, _)| physical.iter().any(|p| p == name))
        .map(|(name, d)| (name.into_owned(), (d.total_received(), d.total_transmitted())))
        .collect()
}

/// What each physical disk has read and written since it is there, in bytes. None without one.
pub(super) fn disk_counters() -> Option<Counters> {
    let mut found = Counters::new();
    let mut drivers = 0;
    // SAFETY: the name ends with a 0. IOServiceGetMatchingServices takes the dictionary over, and writes an iterator
    // that is released below.
    unsafe {
        let matching = IOServiceMatching(c"IOBlockStorageDriver".as_ptr())?;
        let matching = CFRetained::<CFDictionary>::from(&matching);
        if IOServiceGetMatchingServices(MAIN_PORT, Some(matching), &mut drivers) != libc::KERN_SUCCESS {
            return None;
        }
    }
    if drivers == 0 {
        return None;
    }
    loop {
        let driver = IOIteratorNext(drivers);
        if driver == 0 {
            break;
        }
        let mut id = 0;
        // SAFETY: `driver` is there until it is released, and its id is written into `id`.
        let (known, statistics) = unsafe {
            (
                IORegistryEntryGetRegistryEntryID(driver, &mut id) == libc::KERN_SUCCESS,
                IORegistryEntryCreateCFProperty(driver, Some(&CFString::from_str("Statistics")), None, 0),
            )
        };
        IOObjectRelease(driver);
        let Some(statistics) = statistics.filter(|_| known) else {
            continue;
        };
        let Some(statistics) = statistics.downcast_ref::<CFDictionary>() else {
            continue;
        };
        if let (Some(read), Some(written)) = (bytes(statistics, "Bytes (Read)"), bytes(statistics, "Bytes (Write)")) {
            found.insert(id.to_string(), (read, written));
        }
    }
    IOObjectRelease(drivers);
    (!found.is_empty()).then_some(found)
}

/// The number at `key`.
fn bytes(statistics: &CFDictionary, key: &str) -> Option<u64> {
    let key = CFString::from_str(key);
    let key: *const CFString = &*key;
    let mut value: *const c_void = std::ptr::null();
    // SAFETY: the keys of this dictionary are strings and its values are objects, which stay as long as it does.
    let value = unsafe {
        if !statistics.value_if_present(key.cast(), &mut value) {
            return None;
        }
        value.cast::<CFType>().as_ref()?
    };
    u64::try_from(value.downcast_ref::<CFNumber>()?.as_i64()?).ok()
}

#[cfg(test)]
mod tests;
