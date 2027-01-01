// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

use gasho_protocol::{Int, MonitorGpu, MonitorGpuUnreadable as Unreadable, MonitorGpuVendor as Vendor};

use super::*;
use crate::monitor::smi::Told;

/// A part of a pci.ids.
const IDS: &str = "#\n#\tList of PCI ID's\n\n\
1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\
\t744c  Navi 31 [Radeon RX 7900 XT/7900 XTX/7900 GRE/7900M]\n\
\t\t1002 0e3b  RX 7900 GRE [Reference]\n\
10de  NVIDIA Corporation\n\
\t2684  AD102 [GeForce RTX 4090]\n\
8086  Intel Corporation\n\
\t0412  Xeon E3-1200 v3/4th Gen Core Processor Integrated Graphics Controller\n\
\t\t1028 05d7  Alienware X51 R2\n\
C 00  Unclassified device\n";

/// A card as /sys/class/drm has it: `files` are of its device, `own` of the card.
fn card(sys: &Path, name: &str, address: &str, files: &[(&str, &str)], own: &[(&str, &str)]) {
    let (device, dir) = (sys.join("devices").join(address), sys.join("drm").join(name));
    for (at, files) in [(&device, files), (&dir, own)] {
        std::fs::create_dir_all(at).unwrap();
        for (file, text) in files {
            let file = at.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, format!("{text}\n")).unwrap();
        }
    }
    symlink(&device, dir.join("device")).unwrap();
}

fn read(sys: &Path) -> Option<Vec<MonitorGpu>> {
    std::fs::write(sys.join("pci.ids"), IDS).unwrap();
    Gpus::default().cards(&sys.join("drm"), &[sys.join("none"), sys.join("pci.ids")])
}

const RTX: (&str, &[(&str, &str)]) = ("0000:01:00.0", &[("vendor", "0x10de"), ("device", "0x2684")]);

// 4rtofl/Gasho.Daemon#639, condition 5.
#[test]
fn every_gpu_is_told_with_its_own_values() {
    let sys = tempfile::tempdir().unwrap();
    card(
        sys.path(),
        "card2",
        "0000:03:00.0",
        &[
            ("vendor", "0x1002"),
            ("device", "0x744c"),
            ("gpu_busy_percent", "37"),
            ("mem_info_vram_used", "1073741824"),
            ("mem_info_vram_total", "17163091968"),
        ],
        &[],
    );
    card(sys.path(), "card0", RTX.0, RTX.1, &[]);
    // Neither an output nor a render node is a card.
    std::fs::create_dir_all(sys.path().join("drm/card2-DP-1")).unwrap();
    std::fs::create_dir_all(sys.path().join("drm/renderD128")).unwrap();
    std::fs::write(sys.path().join("drm/version"), "drm 1.1.0 20060810\n").unwrap();

    let cards = read(sys.path());
    let rows = vec![
        row("0, 00000000:01:00.0, NVIDIA GeForce RTX 4090, 62, 2048, 24564").unwrap(),
        // One without a card, as where the module for the screens is not loaded.
        row("1, 00000000:0A:00.0, NVIDIA GeForce RTX 3060, 5, 100, 12288").unwrap(),
    ];
    let gpus = with_nvidia(cards, &Told::Rows(rows), &mut Vec::new()).unwrap();
    let mib = 1024 * 1024;
    let told: Vec<_> = gpus
        .iter()
        .map(|g| {
            (
                g.id.as_str(),
                g.name.as_deref().unwrap(),
                g.vendor.unwrap(),
                g.usage,
                g.memory_used,
                g.memory_total,
            )
        })
        .collect();
    assert_eq!(
        told,
        [
            (
                "0000:01:00.0",
                "NVIDIA GeForce RTX 4090",
                Vendor::Nvidia,
                Some(62.0),
                Some(Int(2048 * mib)),
                Some(Int(24564 * mib))
            ),
            (
                "0000:03:00.0",
                "Radeon RX 7900 XT/7900 XTX/7900 GRE/7900M",
                Vendor::Amd,
                Some(37.0),
                Some(Int(1073741824)),
                Some(Int(17163091968))
            ),
            (
                "0000:0a:00.0",
                "NVIDIA GeForce RTX 3060",
                Vendor::Nvidia,
                Some(5.0),
                Some(Int(100 * mib)),
                Some(Int(12288 * mib))
            ),
        ]
    );
    assert!(gpus.iter().all(|g| g.unreadable.is_none()), "{gpus:?}");
}

// 4rtofl/Gasho.Daemon#639, condition 6.
#[test]
fn an_intel_gpu_tells_its_clock_and_why_there_is_no_usage() {
    let sys = tempfile::tempdir().unwrap();
    card(
        sys.path(),
        "card1",
        "0000:00:02.0",
        &[("vendor", "0x8086"), ("device", "0x0412")],
        &[("gt_act_freq_mhz", "350"), ("gt_max_freq_mhz", "1200")],
    );
    let gpus = read(sys.path()).unwrap();
    assert_eq!(
        gpus,
        [MonitorGpu {
            id: "0000:00:02.0".into(),
            name: Some("Xeon E3-1200 v3/4th Gen Core Processor Integrated Graphics Controller".into()),
            vendor: Some(Vendor::Intel),
            usage: None,
            memory_used: None,
            memory_total: None,
            clock_mhz: Some(Int(350)),
            clock_max_mhz: Some(Int(1200)),
            unreadable: Some(Unreadable::Permission),
        }]
    );
}

#[test]
fn an_intel_gpu_of_the_driver_xe_tells_its_clock_too() {
    let sys = tempfile::tempdir().unwrap();
    card(
        sys.path(),
        "card0",
        "0000:00:02.0",
        &[
            ("vendor", "0x8086"),
            ("device", "0x64a0"),
            ("tile0/gt0/freq0/act_freq", "0"),
            ("tile0/gt0/freq0/max_freq", "1950"),
        ],
        &[],
    );
    let gpus = read(sys.path()).unwrap();
    assert_eq!(
        (gpus[0].clock_mhz, gpus[0].clock_max_mhz),
        (Some(Int(0)), Some(Int(1950)))
    );
    assert_eq!(gpus[0].name, None, "not in pci.ids");
}

// 4rtofl/Gasho.Daemon#639, condition 4.
#[test]
fn a_gpu_whose_usage_cannot_be_read_tells_why() {
    let sys = tempfile::tempdir().unwrap();
    let amd = [("vendor", "0x1002"), ("device", "0x744c")];
    card(sys.path(), "card0", "0000:03:00.0", &amd, &[]);
    card(sys.path(), "card1", RTX.0, RTX.1, &[]);
    card(sys.path(), "card2", "0000:02:00.0", &[("vendor", "0x1a03")], &[]);
    card(sys.path(), "card3", "0000:00:02.0", &[("vendor", "0x8086")], &[]);
    let why: Vec<_> = read(sys.path())
        .unwrap()
        .into_iter()
        .map(|g| (g.vendor.unwrap(), g.usage, g.unreadable))
        .collect();
    assert_eq!(
        why,
        [
            (Vendor::Intel, None, Some(Unreadable::Unsupported)),
            (Vendor::Nvidia, None, Some(Unreadable::Driver)),
            (Vendor::Other, None, Some(Unreadable::Unsupported)),
            (Vendor::Amd, None, Some(Unreadable::Unsupported)),
        ]
    );

    // SAFETY: geteuid only reads.
    if unsafe { libc::geteuid() } != 0 {
        let busy = sys.path().join("devices/0000:03:00.0/gpu_busy_percent");
        std::fs::write(&busy, "5\n").unwrap();
        std::fs::set_permissions(&busy, std::fs::Permissions::from_mode(0o000)).unwrap();
        let gpus = read(sys.path()).unwrap();
        assert_eq!(gpus[3].unreadable, Some(Unreadable::Permission));
    }
}

#[test]
fn none_is_apart_from_one_that_cannot_be_told() {
    let sys = tempfile::tempdir().unwrap();
    assert_eq!(read(sys.path()), Some(vec![]), "a kernel without graphics");
    std::fs::create_dir_all(sys.path().join("drm")).unwrap();
    assert_eq!(read(sys.path()), Some(vec![]));
    // One that is not on PCI, as of a small ARM computer.
    card(sys.path(), "card0", "fec00000.v3d", &[], &[]);
    assert_eq!(read(sys.path()), None);
    std::fs::remove_dir_all(sys.path().join("drm")).unwrap();
    std::fs::write(sys.path().join("drm"), "").unwrap();
    assert_eq!(read(sys.path()), None, "it cannot be listed");
}

#[test]
fn a_row_of_nvidia_smi_is_read() {
    let gpu = row("0, 00000000:01:00.0, NVIDIA GeForce RTX 4090, 62, 2048, 24564").unwrap();
    assert_eq!((gpu.id.as_str(), gpu.usage), ("0000:01:00.0", Some(62.0)));
    // What it cannot tell.
    let gpu = row("0, 00000000:01:00.0, NVIDIA T400, [N/A], [N/A], 2048").unwrap();
    assert_eq!((gpu.usage, gpu.memory_used), (None, None));
    assert_eq!(gpu.memory_total, Some(Int(2048 * 1024 * 1024)));
    assert_eq!(gpu.unreadable, Some(Unreadable::Unsupported));
    for none in [
        "",
        "No devices were found",
        "NVIDIA-SMI has failed because it couldn't communicate with the NVIDIA driver. Make sure, that, it, is, there",
    ] {
        assert_eq!(row(none), None, "{none}");
    }
}

#[test]
fn an_address_is_the_same_however_it_is_written() {
    for (written, address) in [
        ("0000:01:00.0", Some("0000:01:00.0")),
        ("00000000:0A:1F.7", Some("0000:0a:1f.7")),
        // Behind an Intel VMD, Linux writes 5 digits.
        ("00010000:E1:00.0", Some("10000:e1:00.0")),
        ("10000:e1:00.0", Some("10000:e1:00.0")),
        ("fec00000.v3d", None),
        ("soc:gpu", None),
        ("", None),
    ] {
        assert_eq!(pci_address(written).as_deref(), address, "{written}");
    }
}

/// A value is told only the time it was read: what nvidia-smi told before is not told again.
#[test]
fn a_value_is_not_told_twice() {
    let sys = tempfile::tempdir().unwrap();
    card(sys.path(), "card0", RTX.0, RTX.1, &[]);
    let cards = || read(sys.path());
    let mut known = Vec::new();

    // While it starts, no reason is told: it is not known yet.
    let gpus = with_nvidia(cards(), &Told::Silent, &mut known).unwrap();
    assert_eq!((gpus[0].usage, gpus[0].unreadable), (None, None));
    assert_eq!(gpus[0].name.as_deref(), Some("GeForce RTX 4090"));

    let rows = || {
        vec![
            row("0, 00000000:01:00.0, NVIDIA GeForce RTX 4090, 62, 2048, 24564").unwrap(),
            row("1, 00000000:0A:00.0, NVIDIA GeForce RTX 3060, 5, 100, 12288").unwrap(),
        ]
    };
    let gpus = with_nvidia(cards(), &Told::Rows(rows()), &mut known).unwrap();
    assert_eq!(gpus.len(), 2);

    // Both are still there, without the values of before.
    let gpus = with_nvidia(cards(), &Told::Silent, &mut known).unwrap();
    assert_eq!(gpus.len(), 2);
    assert!(
        gpus.iter()
            .all(|g| g.usage.is_none() && g.memory_used.is_none() && g.unreadable.is_none() && g.name.is_some()),
        "{gpus:?}"
    );

    let gpus = with_nvidia(cards(), &Told::Failed, &mut known).unwrap();
    assert!(
        gpus.iter()
            .all(|g| g.usage.is_none() && g.unreadable == Some(Unreadable::Driver)),
        "{gpus:?}"
    );

    // The cards could not be listed this time: what nvidia-smi told is there all the same.
    let gpus = with_nvidia(None, &Told::Rows(rows()), &mut known).unwrap();
    assert_eq!(gpus.len(), 2);
    assert_eq!(with_nvidia(None, &Told::Failed, &mut Vec::new()), None);
}
