// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::io;

use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows_sys::Win32::System::SystemInformation::{
    ComputerNamePhysicalDnsHostname, GetComputerNameExW, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::System::WindowsProgramming::GetUserNameW;

use super::{done, text_of};

/// A text the system writes into a buffer whose length it takes and gives.
fn named(read: impl FnOnce(*mut u16, *mut u32) -> i32) -> io::Result<String> {
    let mut buf = [0u16; 512];
    let mut len = buf.len() as u32;
    done(read(buf.as_mut_ptr(), &mut len))?;
    Ok(text_of(&buf))
}

/// This machine's name (`os.hostname()`).
pub fn hostname() -> String {
    // SAFETY: it writes at most `len` characters.
    named(|buf, len| unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, buf, len) }).unwrap_or_default()
}

/// The name of the user running this (`os.userInfo().username`).
pub fn user_name() -> Option<String> {
    // SAFETY: it writes at most `len` characters.
    named(|buf, len| unsafe { GetUserNameW(buf, len) }).ok()
}

/// The login shell the user database names: Windows has none.
pub fn login_shell() -> Option<String> {
    None
}

/// Whether this runs with every right ("as administrator").
pub fn is_root() -> bool {
    super::security::is_elevated()
}

/// This machine's memory, and how much of it is in use, in bytes.
pub fn memory() -> Option<(u64, u64)> {
    // SAFETY: a struct of numbers, whose length is said before it is filled.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: as above.
    done(unsafe { GlobalMemoryStatusEx(&mut m) }).ok()?;
    Some((m.ullTotalPhys, m.ullTotalPhys.saturating_sub(m.ullAvailPhys)))
}

/// The most memory this process has had, in bytes.
pub fn max_memory() -> u64 {
    // SAFETY: a struct of numbers, filled up to the length said.
    unsafe {
        let mut m: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let len = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, len) == 0 {
            return 0;
        }
        m.PeakWorkingSetSize as u64
    }
}

/// The number of the user running this: Windows has none, and Node.js's process.getuid, which Claude Code names its
/// temporary folder after, is not there either (it takes 0 then).
pub fn uid() -> u32 {
    0
}
