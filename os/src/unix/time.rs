// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

/// `secs` since 1970 in the local time.
pub fn local(secs: i64) -> Option<libc::tm> {
    let secs = secs as libc::time_t;
    // SAFETY: a tm of zeros is a valid one, and localtime_r only writes into it.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (!libc::localtime_r(&secs, &mut tm).is_null()).then_some(tm)
    }
}

/// The seconds since 1970 of a local time; its fields are put right.
pub fn seconds(tm: &mut libc::tm) -> i64 {
    // SAFETY: mktime reads and writes the tm alone.
    (unsafe { libc::mktime(tm) }) as i64
}

/// How many seconds the local time at `secs` is ahead of UTC (behind it, when negative).
pub fn offset(secs: i64) -> Option<i64> {
    // A c_long, which is i64 on the 64-bit machines gasho-daemon is for.
    local(secs).map(|tm| tm.tm_gmtoff)
}
