// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use gasho_protocol::Int;

use super::*;

fn mounted(all: &[(&str, &str, &str)]) -> Vec<String> {
    let all = all.iter().map(|(device, fs, mount)| {
        let disk = MonitorDisk {
            mount: mount.to_string(),
            fs: Some(fs.to_string()),
            total: Int(1000),
            used: Int(10),
        };
        (device.to_string(), disk)
    });
    once(all.collect()).into_iter().map(|d| d.mount).collect()
}

#[test]
fn the_volumes_of_an_apfs_container_are_one_disk_and_other_partitions_each_their_own() {
    let apfs = [
        ("/dev/disk3s1s1", "apfs", "/"),
        ("/dev/disk3s5", "apfs", "/System/Volumes/Data"),
        ("/dev/disk5s1", "apfs", "/Volumes/Backup"),
    ];
    assert_eq!(mounted(&apfs), ["/", "/Volumes/Backup"]);
    // Two of one external disk: each has a space of its own.
    let others = [
        ("/dev/disk4s1", "exfat", "/Volumes/A"),
        ("/dev/disk4s2", "exfat", "/Volumes/Photos"),
        ("/dev/disk4s3", "hfs", "/Volumes/Mac"),
        ("/dev/disk4s3", "hfs", "/Volumes/Mac/again"),
    ];
    assert_eq!(mounted(&others), ["/Volumes/A", "/Volumes/Photos", "/Volumes/Mac"]);
}

#[test]
fn a_container_is_the_disk_of_its_volumes() {
    assert_eq!(container("/dev/disk3s1s1"), "/dev/disk3");
    assert_eq!(container("/dev/disk12s2"), "/dev/disk12");
    assert_eq!(container("/dev/other"), "/dev/other");
}

/// The calls of IOKit and of the kernel, on the Mac that runs this.
#[test]
fn this_mac_is_read() {
    let disks = disks().expect("the disks");
    assert!(disks.iter().any(|d| d.mount == "/"), "{disks:?}");
    // A virtual Mac may have no GPU that tells, and a disk without counters: neither fails.
    for gpu in gpus().unwrap_or_default() {
        assert!(
            !gpu.id.is_empty() && (gpu.usage.is_some() != gpu.unreadable.is_some()),
            "{gpu:?}"
        );
    }
    if let (Some(before), Some(after)) = (disk_counters(), disk_counters()) {
        for (id, (read, written)) in after {
            let Some(old) = before.get(&id) else { continue };
            assert!(read >= old.0 && written >= old.1);
        }
    }
    let mut networks = None;
    net_counters(&mut networks);
}
