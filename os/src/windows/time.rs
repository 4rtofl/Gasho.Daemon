// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

/// `secs` since 1970 in the local time.
pub fn local(secs: i64) -> Option<libc::tm> {
    // SAFETY: a tm of zeros is a valid one, and localtime_s only writes into it.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        (libc::localtime_s(&mut tm, &secs) == 0).then_some(tm)
    }
}

/// The seconds since 1970 of a local time; its fields are put right.
pub fn seconds(tm: &mut libc::tm) -> i64 {
    unsafe extern "C" {
        fn _mktime64(tm: *mut libc::tm) -> i64;
    }
    // SAFETY: mktime, as the C library has it: it reads and writes the tm alone.
    unsafe { _mktime64(tm) }
}

/// How many seconds the local time at `secs` is ahead of UTC (behind it, when negative).
pub fn offset(secs: i64) -> Option<i64> {
    let tm = local(secs)?;
    // The days from 1970 to a date of the Gregorian calendar (Howard Hinnant's days_from_civil).
    let (y, m, d) = (
        i64::from(tm.tm_year) + 1900,
        i64::from(tm.tm_mon) + 1,
        i64::from(tm.tm_mday),
    );
    let y = if m <= 2 { y - 1 } else { y };
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let of_day = i64::from(tm.tm_hour) * 3600 + i64::from(tm.tm_min) * 60 + i64::from(tm.tm_sec);
    Some(days * 86_400 + of_day - secs)
}
