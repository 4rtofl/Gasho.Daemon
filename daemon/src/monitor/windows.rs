// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the hardware monitor does not read on Windows yet (docs/monitor.md): the GPUs, how full the disks are, and what
// they and the network did. None, as of what could not be read: it is left out of the sample. The CPU and the memory are
// read as on the other systems.
use gasho_protocol::{MonitorDisk, MonitorGpu};

use super::Counters;

pub(super) fn gpus() -> Option<Vec<MonitorGpu>> {
    None
}

pub(super) fn disks() -> Option<Vec<MonitorDisk>> {
    None
}

pub(super) fn disk_counters() -> Option<Counters> {
    None
}

pub(super) fn net_counters() -> Option<Counters> {
    None
}
