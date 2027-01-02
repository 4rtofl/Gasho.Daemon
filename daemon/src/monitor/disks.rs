// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The disks of this machine: how full each file system is, and what the physical disks read and wrote. Which file
// systems are told is decided before any of them is asked how full it is, as one over the network may not answer.
// Linux's are here; macos.rs has macOS's, and windows.rs Windows'.
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

#[cfg(unix)]
use std::ffi::CString;
use std::path::Path;

use gasho_protocol::{Int, MonitorDisk};

use super::{Counters, MAX_DISKS};

/// The bytes of a sector in /sys/block/*/stat, whatever the disk's own are.
const SECTOR: u64 = 512;

/// On a device, and yet no disk to fill: images that are read only (snap's, a CD).
const IMAGES: [&str; 4] = ["squashfs", "erofs", "iso9660", "udf"];
/// In memory, of the firmware, or of another machine, whatever they say they are mounted from; those of a program
/// (`fuse.`, as sshfs) are not told either. NTFS, on a disk, is `fuseblk`.
const ELSEWHERE: [&str; 14] = [
    "tmpfs", "devtmpfs", "ramfs", "efivarfs", "nfs", "nfs4", "cifs", "smb3", "9p", "drvfs", "virtiofs", "ceph", "afs",
    "ncpfs",
];
/// The files that Docker mounts into a container: they are on a disk of the host.
const FILES_OF_CONTAINERS: [&str; 3] = ["/etc/hosts", "/etc/hostname", "/etc/resolv.conf"];

/// The file systems, the largest first. None when they cannot be listed.
pub fn read() -> Option<Vec<MonitorDisk>> {
    #[cfg(target_os = "macos")]
    let disks = super::macos::disks()?;
    #[cfg(windows)]
    let disks = super::windows::disks()?;
    #[cfg(not(any(target_os = "macos", windows)))]
    let disks = {
        let mountinfo = std::fs::read("/proc/self/mountinfo").ok()?;
        mounts(&String::from_utf8_lossy(&mountinfo))
            .into_iter()
            .filter_map(|m| {
                let (total, used) = space(&m.at)?;
                Some(MonitorDisk {
                    mount: super::cut(&m.at),
                    fs: Some(super::cut(&m.fs)),
                    total: super::int(total),
                    used: super::int(used),
                })
            })
            .collect()
    };
    Some(largest(disks))
}

pub(super) fn largest(mut disks: Vec<MonitorDisk>) -> Vec<MonitorDisk> {
    disks.retain(|d| d.total > Int(0));
    disks.sort_by_key(|d| std::cmp::Reverse(d.total));
    disks.truncate(MAX_DISKS);
    disks
}

/// A file system in /proc/self/mountinfo.
#[derive(Debug, PartialEq)]
struct Mount {
    at: String,
    fs: String,
    /// The same for two mounts of one disk.
    device: String,
}

/// The file systems that are told, each once: those on a device of this machine (neither those in memory nor those over
/// the network have one), ZFS's, and the root of a container.
fn mounts(mountinfo: &str) -> Vec<Mount> {
    let mut seen: Vec<(Mount, bool)> = Vec::new();
    for line in mountinfo.lines() {
        // 31 1 252:0 / / rw,relatime shared:1 - ext4 /dev/sda1 rw
        let Some((mount, fs)) = line.split_once(" - ") else {
            continue;
        };
        let (mount, fs): (Vec<&str>, Vec<&str>) = (mount.split(' ').collect(), fs.split(' ').collect());
        let ([_, _, device, _, at, ..], [fs, source, ..]) = (&mount[..], &fs[..]) else {
            continue;
        };
        let at = unescape(at);
        let told =
            (source.starts_with("/dev/") && !IMAGES.contains(fs)) || *fs == "zfs" || (at == "/" && *fs == "overlay");
        let told =
            told && !ELSEWHERE.contains(fs) && !fs.starts_with("fuse.") && !FILES_OF_CONTAINERS.contains(&at.as_str());
        // What is mounted over another hides it, also when it is not told itself.
        seen.retain(|(m, _)| m.at != at);
        seen.push((
            Mount {
                // The data sets of a pool share its space.
                device: match source.split('/').next() {
                    Some(pool) if *fs == "zfs" => pool.to_string(),
                    _ => device.to_string(),
                },
                at,
                fs: fs.to_string(),
            },
            told,
        ));
    }
    let mut found: Vec<Mount> = Vec::new();
    for (mount, _) in seen.into_iter().filter(|(_, told)| *told) {
        match found.iter_mut().find(|m| m.device == mount.device) {
            Some(same) if mount.at.len() < same.at.len() => *same = mount,
            Some(_) => {}
            None => found.push(mount),
        }
    }
    found
}

/// A path as mountinfo writes it: a space is `\040`.
fn unescape(path: &str) -> String {
    let (mut out, mut rest) = (String::new(), path);
    while let Some((before, after)) = rest.split_once('\\') {
        out.push_str(before);
        match after.get(..3).and_then(|n| u8::from_str_radix(n, 8).ok()) {
            Some(byte) => {
                out.push(char::from(byte));
                rest = &after[3..];
            }
            None => {
                out.push('\\');
                rest = after;
            }
        }
    }
    out + rest
}

/// How large the file system at `path` is and how much of it is used, in bytes.
#[cfg(unix)]
fn space(path: &str) -> Option<(u64, u64)> {
    let path = CString::new(path).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` ends with a 0, and statvfs writes a whole statvfs when it returns 0.
    let stat = unsafe {
        if libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return None;
        }
        stat.assume_init()
    };
    let (size, blocks, free) = (wide(stat.f_frsize), wide(stat.f_blocks), wide(stat.f_bfree));
    Some((
        blocks.saturating_mul(size),
        blocks.saturating_sub(free).saturating_mul(size),
    ))
}

/// The types of statvfs are not the same on every system.
#[cfg(unix)]
fn wide(n: impl TryInto<u64>) -> u64 {
    n.try_into().unwrap_or(0)
}

/// What each physical disk has read and written since it is there, in bytes, as `block` (/sys/block) tells. None
/// without one. A volume (LVM, RAID, an image) is on them, and would count the same bytes again.
pub(super) fn counters(block: &Path) -> Option<Counters> {
    let mut found = Counters::new();
    for disk in std::fs::read_dir(block).ok()?.flatten() {
        let dir = disk.path();
        // A hidden one is a path to another (NVMe's multipath).
        let hidden = std::fs::read_to_string(dir.join("hidden")).is_ok_and(|h| h.trim() == "1");
        if hidden || !dir.join("device").exists() {
            continue;
        }
        let Ok(stat) = std::fs::read_to_string(dir.join("stat")) else {
            continue;
        };
        let sectors = |n: usize| stat.split_whitespace().nth(n)?.parse::<u64>().ok();
        if let (Some(read), Some(written)) = (sectors(2), sectors(6)) {
            let bytes = (read.saturating_mul(SECTOR), written.saturating_mul(SECTOR));
            found.insert(disk.file_name().to_string_lossy().into_owned(), bytes);
        }
    }
    (!found.is_empty()).then_some(found)
}

#[cfg(test)]
mod tests;
