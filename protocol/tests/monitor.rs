// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The messages of the hardware monitor (4rtofl/Gasho.Epic#2234): the Gasho server turns it on and off (monitor.set),
// and gasho-daemon sends what it read (monitor). What could not be read is absent, and stays apart from what is empty.
use gasho_protocol::{DaemonToHub, HubToDaemon, Int, MonitorGpuUnreadable, MonitorGpuVendor};
use serde_json::{Value, json};

fn both_ways<T: serde::de::DeserializeOwned + serde::Serialize>(v: &Value) -> T {
    let m: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v} does not read: {e}"));
    assert_eq!(serde_json::to_value(&m).unwrap(), *v);
    m
}

#[test]
fn the_monitor_is_turned_on_and_off() {
    for on in [true, false] {
        let m: HubToDaemon = both_ways(&json!({ "type": "monitor.set", "on": on }));
        assert_eq!(m, HubToDaemon::MonitorSet { on });
    }
}

#[test]
fn a_sample_has_every_part_or_only_those_that_were_read() {
    let whole = json!({ "type": "monitor", "sample": {
        "at": 1767000000000_i64,
        "cpu": { "usage": 12.5, "cores": [20.0, 5.0], "load1": 1.25 },
        "memory": { "total": 32000, "used": 17000, "swapTotal": 8000, "swapUsed": 0 },
        "gpus": [
            { "id": "0000:01:00.0", "name": "NVIDIA GeForce RTX 5090", "vendor": "nvidia", "usage": 31.0,
              "memoryUsed": 1000, "memoryTotal": 2000 },
            { "id": "0000:00:02.0", "vendor": "intel", "clockMhz": 300, "clockMaxMhz": 1300,
              "unreadable": "permission" }
        ],
        "disks": [{ "mount": "/", "fs": "ext4", "total": 500, "used": 100 }],
        "diskIo": { "readBytesPerSec": 10, "writeBytesPerSec": 20 },
        "net": { "rxBytesPerSec": 1, "txBytesPerSec": 2,
                 "interfaces": [{ "name": "enp1s0", "rxBytesPerSec": 1, "txBytesPerSec": 2 }] }
    } });
    let DaemonToHub::Monitor { sample } = both_ways(&whole) else {
        panic!("not monitor")
    };
    let gpus = sample.gpus.unwrap();
    assert_eq!(
        (gpus[0].vendor, gpus[0].usage),
        (Some(MonitorGpuVendor::Nvidia), Some(31.0))
    );
    assert_eq!(
        (gpus[1].clock_mhz, gpus[1].unreadable),
        (Some(Int(300)), Some(MonitorGpuUnreadable::Permission))
    );

    // No GPU, and GPUs that could not be told.
    let DaemonToHub::Monitor { sample } = both_ways(&json!({ "type": "monitor", "sample": { "at": 1, "gpus": [] } }))
    else {
        panic!("not monitor")
    };
    assert_eq!(sample.gpus, Some(vec![]));
    let DaemonToHub::Monitor { sample } = both_ways(&json!({ "type": "monitor", "sample": { "at": 1 } })) else {
        panic!("not monitor")
    };
    assert!(sample.gpus.is_none() && sample.cpu.is_none() && sample.disks.is_none());
}
