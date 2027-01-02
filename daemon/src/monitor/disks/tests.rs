// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::path::Path;

use super::*;

fn at(mountinfo: &str) -> Vec<String> {
    mounts(mountinfo).into_iter().map(|m| m.at).collect()
}

#[test]
fn the_disks_are_those_of_this_machine() {
    let server = "\
27 31 0:5 / /dev rw,nosuid,relatime shared:2 - devtmpfs udev rw,size=11985116k,mode=755
29 31 0:26 / /run rw,nosuid,nodev shared:5 - tmpfs tmpfs rw,size=2425540k
30 25 0:27 / /sys/firmware/efi/efivars rw,nosuid shared:8 - efivarfs efivarfs rw
31 1 252:0 / / rw,relatime shared:1 - ext4 /dev/mapper/ubuntu--vg-ubuntu--lv rw
45 31 7:0 / /snap/core18/3084 ro,nodev,relatime shared:21 - squashfs /dev/loop0 ro
52 31 8:2 / /boot rw,relatime shared:36 - ext4 /dev/sda2 rw
54 52 8:1 / /boot/efi rw,relatime shared:58 - vfat /dev/sda1 rw
60 31 8:17 / /mnt/with\\040space rw,relatime - ext4 /dev/sdb1 rw
70 31 0:60 / /mnt/nas rw,relatime shared:60 - nfs4 nas:/export rw
71 31 0:61 / /mnt/share rw,relatime shared:61 - cifs //nas/share rw
72 31 0:62 / /mnt/far rw,relatime shared:62 - fuse.sshfs me@far:/ rw
73 31 0:63 / /tank rw,relatime shared:63 - zfs tank rw
74 31 0:64 / /tank/home rw,relatime shared:64 - zfs tank/home rw
268 31 0:49 / /var/lib/docker/rootfs/overlayfs/394e rw,relatime shared:24 - overlay overlay rw,lowerdir=/a
276 29 0:4 net:[4026532369] /run/docker/netns/e5a5 rw shared:272 - nsfs nsfs rw
";
    assert_eq!(at(server), ["/", "/boot", "/boot/efi", "/mnt/with space", "/tank"]);
    assert_eq!(mounts(server)[2].fs, "vfat");

    let wsl = "\
95 78 8:32 / / rw,relatime - ext4 /dev/sdc rw
101 95 0:40 / /usr/lib/wsl/drivers ro,nosuid - 9p drivers ro,dirsync
120 95 0:55 / /mnt/c rw,noatime - 9p C:\\134 rw,dirsync,aname=drvfs;path=C:\\;uid=1000
121 95 0:56 / /mnt/d rw,noatime - drvfs D:\\134 rw
";
    assert_eq!(at(wsl), ["/"]);

    // In a container the files that Docker mounts are of the host's disk.
    let container = "\
600 500 0:98 / / rw,relatime - overlay overlay rw,lowerdir=/a
610 600 252:0 /var/lib/docker/containers/1/resolv.conf /etc/resolv.conf rw - ext4 /dev/mapper/root rw
611 600 252:0 /var/lib/docker/containers/1/hostname /etc/hostname rw - ext4 /dev/mapper/root rw
612 600 252:0 /var/lib/docker/containers/1/hosts /etc/hosts rw - ext4 /dev/mapper/root rw
";
    assert_eq!(at(container), ["/"]);
}

/// By its kind, whatever it says it is mounted from: asking one of another machine how full it is may never end.
#[test]
fn what_is_in_memory_or_of_another_machine_is_not_told_whatever_its_source() {
    let kinds = [
        "tmpfs",
        "devtmpfs",
        "ramfs",
        "efivarfs",
        "nfs",
        "nfs4",
        "cifs",
        "smb3",
        "9p",
        "drvfs",
        "virtiofs",
        "ceph",
        "fuse.sshfs",
        "fuse.rclone",
    ];
    for kind in kinds {
        let line = format!("80 31 0:70 / /mnt/x rw,relatime shared:9 - {kind} /dev/shm rw\n");
        assert_eq!(at(&line), Vec::<String>::new(), "{kind}");
    }
    // NTFS, on a disk of this machine.
    assert_eq!(at("81 31 8:33 / /mnt/win rw - fuseblk /dev/sdc1 rw\n"), ["/mnt/win"]);
}

#[test]
fn a_disk_mounted_more_than_once_is_told_once_at_its_shortest_place() {
    let btrfs = "\
40 1 0:35 /@home /home rw,relatime shared:2 - btrfs /dev/nvme0n1p2 rw,subvol=/@home
41 1 0:35 /@ / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw,subvol=/@
42 1 8:1 / /srv/data rw,relatime shared:3 - ext4 /dev/sda1 rw
43 1 8:1 /x /bind/of/x rw,relatime shared:3 - ext4 /dev/sda1 rw
";
    assert_eq!(at(btrfs), ["/", "/srv/data"]);
}

#[test]
fn what_is_mounted_over_another_hides_it() {
    let over = "\
1 0 0:2 / / rw - rootfs rootfs rw
31 1 252:0 / / rw,relatime shared:1 - ext4 /dev/root rw
50 31 8:1 / /data rw,relatime - ext4 /dev/sda1 rw
51 50 0:70 / /data rw,relatime - nfs4 nas:/data rw
";
    assert_eq!(at(over), ["/"], "asking /data would ask the other machine");
    assert_eq!(at("not a line\n\n1 2 3 - \n"), Vec::<String>::new());
}

#[test]
fn the_8_largest_are_told_the_largest_first() {
    let sized = (0..10).map(|n| MonitorDisk {
        mount: format!("/d{n}"),
        fs: None,
        total: Int(n),
        used: Int(0),
    });
    let told: Vec<String> = largest(sized.collect()).into_iter().map(|d| d.mount).collect();
    // One of no size (d0) is none.
    assert_eq!(told, ["/d9", "/d8", "/d7", "/d6", "/d5", "/d4", "/d3", "/d2"]);
}

fn block(sys: &Path, name: &str, physical: bool, stat: &str) {
    let dir = sys.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    if physical {
        std::fs::create_dir_all(dir.join("device")).unwrap();
    }
    std::fs::write(dir.join("stat"), stat).unwrap();
}

#[test]
fn what_is_read_and_written_is_that_of_the_physical_disks() {
    let sys = tempfile::tempdir().unwrap();
    assert_eq!(counters(sys.path()), None, "no disk");
    let stat = "129099210 25388608 5870 576951724 105085791 137920456 1573 254419855 0 83147880 857439606\n";
    block(sys.path(), "sda", true, stat);
    block(sys.path(), "nvme0n1", true, " 1 0 10 0 1 0 20 0 0 0 0\n");
    // The same bytes again: the volume on sda, and a path to nvme0n1.
    block(sys.path(), "dm-0", false, stat);
    block(sys.path(), "nvme0c0n1", true, " 1 0 10 0 1 0 20 0 0 0 0\n");
    std::fs::write(sys.path().join("nvme0c0n1/hidden"), "1\n").unwrap();
    block(sys.path(), "loop0", false, stat);
    let found = counters(sys.path()).unwrap();
    let found: Vec<_> = found.iter().map(|(name, io)| (name.as_str(), *io)).collect();
    assert_eq!(
        found,
        [("nvme0n1", (10 * 512, 20 * 512)), ("sda", (5870 * 512, 1573 * 512))]
    );
}
