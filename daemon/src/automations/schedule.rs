// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The times of the automations that start at a time of day (trigger "schedule"), in the working server's local time.
use gasho_protocol::AutomationDay;

/// "HH:MM" as hours and minutes.
pub fn clock_of(at: &str) -> Option<(i32, i32)> {
    let (h, m) = at.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m)).then_some((h, m))
}

fn day_of(wday: i32) -> AutomationDay {
    [
        AutomationDay::Sun,
        AutomationDay::Mon,
        AutomationDay::Tue,
        AutomationDay::Wed,
        AutomationDay::Thu,
        AutomationDay::Fri,
        AutomationDay::Sat,
    ][wday.rem_euclid(7) as usize]
}

/// The local date of `now`, `back` days before, at h:m: its time (ms) and day of the week. mktime puts a time that a
/// change of the clock skips into the hour after.
// libc's time_t is deprecated on musl only to say it will be 64-bit there, as it is on the 64-bit machines it is for.
#[allow(deprecated)]
fn local_at(now: i64, back: i32, h: i32, m: i32) -> Option<(i64, AutomationDay)> {
    let secs = now.div_euclid(1000) as libc::time_t;
    // SAFETY: localtime_r and mktime write into `tm`, which lives on this stack; both pointers are valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return None;
    }
    tm.tm_mday -= back;
    tm.tm_hour = h;
    tm.tm_min = m;
    tm.tm_sec = 0;
    tm.tm_isdst = -1;
    // time_t is i64 on the machines gasho-daemon is built for.
    let t: i64 = unsafe { libc::mktime(&mut tm) };
    (t != -1).then(|| (t * 1000, day_of(tm.tm_wday)))
}

/// The last time at `at` ("HH:MM") not after `now`, on one of `days` (any day when none): within the last 8 days, so
/// that a time missed while gasho-daemon was stopped is run once.
pub fn latest(at: &str, days: Option<&[AutomationDay]>, now: i64) -> Option<i64> {
    let (h, m) = clock_of(at)?;
    (0..8).find_map(|back| {
        let (t, day) = local_at(now, back, h, m)?;
        (t <= now && days.is_none_or(|d| d.contains(&day))).then_some(t)
    })
}

/// The local midnight that began the day of `now`: the day the limit of sessions counts.
pub fn midnight(now: i64) -> i64 {
    local_at(now, 0, 0, 0).map_or(now - now.rem_euclid(86_400_000), |(t, _)| t)
}
