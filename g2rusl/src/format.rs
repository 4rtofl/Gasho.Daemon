// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! How a number is written, in Japanese: grouped by 3 digits, with its unit apart so that a screen can show it small.
//! Numbers are rounded as they are written (1.005 to two digits is 1.01), half away from 0.
use serde::Serialize;

use crate::catalog::words;
use crate::limits::UNIT;
use crate::value::Value;

/// What is written where there is no value.
pub(crate) const NOTHING: &str = "—";
/// The most digits after the point.
const DIGITS: u8 = 12;

words! {
    /// What a number is.
    Style {
        Number = "number",
        /// Of 100: 42 is 42%.
        Percent = "percent",
        Currency = "currency",
        /// Of seconds.
        Duration = "duration",
    }
}

/// The attribute `format`: a style, a unit, or both with the digits after the point.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Format {
    pub style: Style,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digits: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// ISO 4217; JPY when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}

impl Default for Format {
    fn default() -> Format {
        Format {
            style: Style::Number,
            digits: None,
            unit: None,
            currency: None,
        }
    }
}

impl Format {
    /// The format a value of the attribute says: a style's name, a unit, or a record of them. None when its unit or
    /// its currency is over UNIT: it is copied for each number.
    pub(crate) fn read(value: &Value) -> Option<Format> {
        let unit = |t: &str| short_enough(t).then(|| t.to_owned());
        Some(match value {
            Value::Text(t) => match Style::from_word(t) {
                Some(style) => Format {
                    style,
                    ..Format::default()
                },
                None => Format {
                    unit: Some(unit(t)?),
                    ..Format::default()
                },
            },
            Value::Record(r) => {
                let text = |name| r.get(name).and_then(Value::as_text);
                Format {
                    style: text("style").and_then(Style::from_word).unwrap_or(Style::Number),
                    digits: r
                        .get("digits")
                        .and_then(Value::as_number)
                        .map(|d| d.clamp(0.0, f64::from(DIGITS)) as u8),
                    unit: match text("unit") {
                        Some(u) if !u.is_empty() => Some(unit(u)?),
                        _ => None,
                    },
                    currency: match text("currency") {
                        Some(c) => Some(unit(c)?),
                        None => None,
                    },
                }
            }
            _ => Format::default(),
        })
    }
}

/// Whether a unit is within UNIT.
pub(crate) fn short_enough(unit: &str) -> bool {
    unit.chars().nth(UNIT).is_none()
}

/// A piece of a written number: the number itself, or its unit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Piece {
    pub text: String,
    pub unit: bool,
}

fn number(text: impl Into<String>) -> Piece {
    Piece {
        text: text.into(),
        unit: false,
    }
}

fn unit(text: impl Into<String>) -> Piece {
    Piece {
        text: text.into(),
        unit: true,
    }
}

/// The digits of a number as they are written: 0.d1d2d3… × 10^point.
struct Decimal {
    negative: bool,
    digits: Vec<u8>,
    point: i32,
}

impl Decimal {
    fn of(n: f64) -> Decimal {
        // The shortest digits that are read back as `n`: "-1.2345e3".
        let written = format!("{:e}", n.abs());
        let (mantissa, exponent) = written.split_once('e').unwrap_or((&written, "0"));
        let digits: Vec<u8> = mantissa.bytes().filter(u8::is_ascii_digit).map(|b| b - b'0').collect();
        Decimal {
            negative: n < 0.0,
            digits,
            point: exponent.parse::<i32>().unwrap_or(0) + 1,
        }
    }

    /// Rounded to `places` digits after the point (before it when negative), half away from 0.
    fn round(mut self, places: i32) -> Decimal {
        let keep = self.point.saturating_add(places);
        if keep < 0 {
            self.digits.clear();
        } else if (keep as usize) < self.digits.len() {
            let keep = keep as usize;
            let up = self.digits[keep] >= 5;
            self.digits.truncate(keep);
            if up {
                match self.digits.iter().rposition(|d| *d < 9) {
                    Some(i) => {
                        self.digits[i] += 1;
                        self.digits.truncate(i + 1);
                    }
                    None => {
                        self.digits = vec![1];
                        self.point += 1;
                    }
                }
            }
        }
        while self.digits.last() == Some(&0) {
            self.digits.pop();
        }
        if self.digits.is_empty() {
            self.negative = false;
            self.point = 0;
        }
        self
    }

    /// Read from its few digits: written out, 1e300 would be 300 of them.
    fn number(&self) -> Option<f64> {
        let digits: String = self.digits.iter().map(|d| char::from(b'0' + d)).collect();
        let sign = if self.negative { "-" } else { "" };
        format!("{sign}0.{digits}0e{}", self.point).parse().ok()
    }

    /// Written with at least `least` digits after the point, the whole part grouped by `group`.
    fn write(&self, least: usize, group: &str) -> String {
        let whole = self.point.max(0) as usize;
        let mut out = String::new();
        if self.negative {
            out.push('-');
        }
        if whole == 0 {
            out.push('0');
        }
        for i in 0..whole {
            if i > 0 && (whole - i).is_multiple_of(3) {
                out.push_str(group);
            }
            out.push(char::from(b'0' + self.digits.get(i).copied().unwrap_or(0)));
        }
        let mut fraction: Vec<u8> = vec![0; self.point.min(0).unsigned_abs() as usize];
        fraction.extend(self.digits.iter().skip(whole));
        while fraction.len() < least {
            fraction.push(0);
        }
        if !fraction.is_empty() && !(self.digits.is_empty() && least == 0) {
            out.push('.');
            out.extend(fraction.iter().map(|d| char::from(b'0' + d)));
        }
        out
    }
}

/// `n` rounded to `places` digits after the point, as it is written.
pub(crate) fn round(n: f64, places: f64) -> f64 {
    let places = places.clamp(-300.0, 300.0) as i32;
    Decimal::of(n).round(places).number().unwrap_or(n)
}

/// The digits after the point of a number no format says: 3 significant ones below 1, fewer as it grows.
fn digits_of(n: f64) -> u8 {
    let size = n.abs();
    if n.fract() == 0.0 {
        0
    } else if size >= 100.0 {
        1
    } else if size >= 1.0 {
        2
    } else {
        (2.0 - size.log10().floor()).clamp(0.0, f64::from(DIGITS)) as u8
    }
}

/// 1,234.5: with `digits` after the point, or at most as many as `n` needs.
fn grouped(n: f64, digits: Option<u8>) -> String {
    // Beyond this, a row of digits says nothing.
    if n.abs() >= 1e21 {
        return format!("{:.2e}", n);
    }
    let places = digits.unwrap_or_else(|| digits_of(n)).min(DIGITS);
    Decimal::of(n)
        .round(i32::from(places))
        .write(digits.map_or(0, usize::from), ",")
}

/// A number in pieces, "—" when there is none.
pub fn format_number(n: Option<f64>, format: &Format) -> Vec<Piece> {
    let Some(n) = n.filter(|n| n.is_finite()) else {
        return vec![number(NOTHING)];
    };
    match format.style {
        Style::Percent => vec![number(grouped(n, format.digits)), unit("%")],
        Style::Currency => {
            let code = format.currency.as_deref().unwrap_or("JPY");
            let sign = match code {
                "JPY" => "￥",
                "USD" => "$",
                "EUR" => "€",
                "GBP" => "£",
                "KRW" => "₩",
                "CNY" => "元 ",
                "TWD" => "NT$",
                other => {
                    return vec![
                        unit(format!("{other} ")),
                        number(grouped(n, Some(format.digits.unwrap_or(0)))),
                    ];
                }
            };
            let written = grouped(n.abs(), Some(format.digits.unwrap_or(0)));
            let negative = n < 0.0 && written.chars().any(|c| ('1'..='9').contains(&c));
            vec![
                unit(format!("{}{sign}", if negative { "-" } else { "" })),
                number(written),
            ]
        }
        Style::Duration => duration(n),
        Style::Number => {
            let mut out = vec![number(grouped(n, format.digits))];
            if let Some(u) = &format.unit {
                out.push(unit(format!(" {u}")));
            }
            out
        }
    }
}

/// Seconds as "17 時間 30 分", the smaller units left out when they are 0.
fn duration(seconds: f64) -> Vec<Piece> {
    let whole = seconds.abs().round();
    let sign = if seconds < 0.0 && whole > 0.0 { "-" } else { "" };
    let hours = (whole / 3600.0).floor();
    let minutes = ((whole % 3600.0) / 60.0).floor();
    let rest = whole % 60.0;
    let (first, first_unit, second, second_unit) = if hours > 0.0 {
        (hours, " 時間", minutes, " 分")
    } else if minutes > 0.0 {
        (minutes, " 分", rest, " 秒")
    } else {
        (rest, " 秒", 0.0, "")
    };
    let mut out = vec![number(format!("{sign}{}", grouped(first, None))), unit(first_unit)];
    if second > 0.0 {
        out.push(number(format!(" {}", grouped(second, None))));
        out.push(unit(second_unit));
    }
    out
}

pub(crate) fn join(pieces: &[Piece]) -> String {
    pieces.iter().map(|p| p.text.as_str()).collect()
}

/// A number with no format.
pub(crate) fn plain(n: f64) -> String {
    grouped(n, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(n: f64, format: &str) -> String {
        join(&format_number(Some(n), &Format::read(&Value::from(format)).unwrap()))
    }

    #[test]
    fn numbers_are_grouped_and_rounded_as_they_are_written() {
        for (n, expected) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1234.0, "1,234"),
            (1234567.0, "1,234,567"),
            (-1234.5, "-1,234.5"),
            (12104.25, "12,104.3"),
            (0.052, "0.052"),
            (0.0523456, "0.0523"),
            (1.0 / 3.0, "0.333"),
            (99.999, "100"),
            (0.1 + 0.2, "0.3"),
            (0.99999, "1"),
            (1e15, "1,000,000,000,000,000"),
            (1e300, "1.00e300"),
            (1e-300, "0"),
        ] {
            assert_eq!(plain(n), expected, "{n}");
        }
    }

    // JavaScript's Math.round(-2.5) is -2, and (1.005 * 100) is 100.49999999999999: here a half goes away from 0, and
    // the digits are those the number is written with.
    #[test]
    fn a_half_is_rounded_away_from_zero_by_the_digits_written() {
        assert_eq!(round(1.005, 2.0), 1.01);
        for n in [1e300, -1e300, f64::MAX, 1.5e-300, 9_007_199_254_740_993.0] {
            assert_eq!(round(n, 0.0), if n.abs() < 1.0 { 0.0 } else { n });
            assert_eq!(round(n, 300.0), n);
        }
        assert_eq!(round(1.26e300, -299.0), 1.3e300);
        assert_eq!(round(2.5, 0.0), 3.0);
        assert_eq!(round(-2.5, 0.0), -3.0);
        assert_eq!(round(1250.0, -2.0), 1300.0);
        assert_eq!(round(0.4, 0.0), 0.0);
        assert_eq!(round(0.5, 0.0), 1.0);
        assert_eq!(round(9.99, 1.0), 10.0);
        assert_eq!(round(1.5, 1e9), 1.5);
        assert_eq!(round(1.5, -1e9), 0.0);
        assert_eq!(round(1e300, 3.0), 1e300);
    }

    #[test]
    fn styles() {
        assert_eq!(written(64.2857, "percent"), "64.29%");
        assert_eq!(written(1234.0, "currency"), "￥1,234");
        assert_eq!(written(-0.2, "currency"), "￥0");
        assert_eq!(written(63000.0, "duration"), "17 時間 30 分");
        assert_eq!(written(50040.0, "duration"), "13 時間 54 分");
        assert_eq!(written(3600.0, "duration"), "1 時間");
        assert_eq!(written(61.0, "duration"), "1 分 1 秒");
        assert_eq!(written(0.2, "duration"), "0 秒");
        assert_eq!(written(-90.0, "duration"), "-1 分 30 秒");
        assert_eq!(written(5.0, "日"), "5 日");
        assert_eq!(join(&format_number(None, &Format::default())), "—");
        assert_eq!(join(&format_number(Some(f64::NAN), &Format::default())), "—");
        let digits = Format {
            digits: Some(2),
            ..Format::default()
        };
        assert_eq!(join(&format_number(Some(3.0), &digits)), "3.00");
        assert_eq!(join(&format_number(Some(0.0), &digits)), "0.00");
        assert_eq!(join(&format_number(Some(0.004), &digits)), "0.00");
        let yen = Format {
            style: Style::Currency,
            currency: Some("USD".into()),
            digits: Some(2),
            unit: None,
        };
        assert_eq!(join(&format_number(Some(-1234.5), &yen)), "-$1,234.50");
    }
}
