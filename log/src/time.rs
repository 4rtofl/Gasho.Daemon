// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The log's times: UTC, and a day as the number its name has (20270102).
#[cfg(not(target_family = "wasm"))]
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const DAY_MS: i64 = 86_400_000;
/// 9999-12-31T23:59:59.999Z: a year has four digits.
const LAST_MS: i64 = 253_402_300_799_999;

/// Where a log takes the time from.
#[cfg(not(target_family = "wasm"))]
pub trait Clock: Send + Sync {
    /// Milliseconds since 1970-01-01T00:00:00Z.
    fn now_ms(&self) -> i64;
}

/// The system's clock.
#[cfg(not(target_family = "wasm"))]
pub struct SystemClock;

#[cfg(not(target_family = "wasm"))]
impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        ms_of(SystemTime::now())
    }
}

#[cfg(not(target_family = "wasm"))]
pub(crate) fn ms_of(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// The year, the month and the day `days` after 1970-01-01 (Howard Hinnant's civil_from_days).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (
        yoe + era * 400 + i64::from(month <= 2),
        month,
        doy - (153 * mp + 2) / 5 + 1,
    )
}

/// The days from 1970-01-01 to `year`-`month`-`day` (his days_from_civil); None when there is no such day.
fn days(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let yoe = y.rem_euclid(400);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + day - 1;
    let days = y.div_euclid(400) * 146_097 + doe - 719_468;
    (civil(days) == (year, month, day)).then_some(days)
}

/// 2027-01-02T03:04:05.678Z
#[cfg(not(target_family = "wasm"))]
pub(crate) fn iso(ms: i64) -> String {
    written(ms, 'T') + "Z"
}

/// 2027-01-02 and 03:04:05.678, with `between` between them.
pub(crate) fn written(ms: i64, between: char) -> String {
    let ms = ms.clamp(0, LAST_MS);
    let (year, month, day) = civil(ms / DAY_MS);
    let s = ms % DAY_MS / 1000;
    format!(
        "{year:04}-{month:02}-{day:02}{between}{:02}:{:02}:{:02}.{:03}",
        s / 3600,
        s % 3600 / 60,
        s % 60,
        ms % 1000
    )
}

/// The time `iso` wrote.
pub(crate) fn parse_iso(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let form = b"0000-00-00T00:00:00.000Z";
    let fits = |(c, f): (&u8, &u8)| if *f == b'0' { c.is_ascii_digit() } else { c == f };
    if b.len() != form.len() || !b.iter().zip(form).all(fits) {
        return None;
    }
    let n = |from: usize, to: usize| text[from..to].parse::<i64>().ok();
    let (h, m, s) = (n(11, 13)?, n(14, 16)?, n(17, 19)?);
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    let day = days(n(0, 4)?, n(5, 7)?, n(8, 10)?)?;
    Some(day * DAY_MS + (h * 3600 + m * 60 + s) * 1000 + n(20, 23)?)
}

/// The day of a time: 20270102.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn day_of(ms: i64) -> u32 {
    let (year, month, day) = civil(ms.clamp(0, LAST_MS) / DAY_MS);
    (year * 10_000 + month * 100 + day) as u32
}

/// How many days after 1970-01-01 a day like 20270102 is; None when there is no such day.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn days_of(day: u32) -> Option<i64> {
    let day = i64::from(day);
    days(day / 10_000, day / 100 % 100, day % 100)
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_written_and_read() {
        for (ms, text, day) in [
            (0, "1970-01-01T00:00:00.000Z", 19_700_101),
            (951_827_696_789, "2000-02-29T12:34:56.789Z", 20_000_229),
            (1_798_859_045_678, "2027-01-02T03:04:05.678Z", 20_270_102),
            (LAST_MS, "9999-12-31T23:59:59.999Z", 99_991_231),
        ] {
            assert_eq!(iso(ms), text);
            assert_eq!(parse_iso(text), Some(ms));
            assert_eq!(day_of(ms), day);
            assert_eq!(days_of(day), Some(ms / DAY_MS));
        }
        assert_eq!(iso(-1), iso(0));
        assert_eq!(iso(i64::MAX), iso(LAST_MS));
    }

    #[test]
    fn what_is_no_time_or_day_is_none() {
        for text in [
            "",
            "2027-01-02",
            "2027-02-29T00:00:00.000Z",
            "2027-01-02T24:00:00.000Z",
            "2027-01-02T00:00:00.000+",
            "+027-01-02T00:00:00.000Z",
            "2027-01-02T00:00:00.00あ",
        ] {
            assert_eq!(parse_iso(text), None, "{text}");
        }
        for day in [0, 20_270_100, 20_270_132, 20_270_001, 20_271_301, 20_270_229] {
            assert_eq!(days_of(day), None, "{day}");
        }
    }
}
