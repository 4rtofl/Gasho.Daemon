// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What JavaScript does that the TypeScript gasho-daemon relies on, done the same way: `Date.parse` of ISO times,
// `JSON.stringify` of a parsed value (numbers and the order of keys as JavaScript writes them), `String(v)`, and the
// blanks of `\s` and `trim()`.
use serde_json::Value;

/// A blank as JavaScript's `\s` and `trim()` take it (WhiteSpace and LineTerminator).
pub fn is_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

/// `s.trim()`.
pub fn trim(s: &str) -> &str {
    s.trim_matches(is_space)
}

/// `s.trimStart()`.
pub fn trim_start(s: &str) -> &str {
    s.trim_start_matches(is_space)
}

/// `s.trimEnd()`.
pub fn trim_end(s: &str) -> &str {
    s.trim_end_matches(is_space)
}

/// A character of `\w`.
pub fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// How many UTF-16 code units the first `bytes` bytes of `s` are (an index of JavaScript's).
pub fn utf16_index(s: &str, bytes: usize) -> usize {
    s[..bytes].encode_utf16().count()
}

/// `Number.prototype.toString()` of a finite number (Number::toString of ECMAScript).
pub fn number_to_string(x: f64) -> String {
    if x == 0.0 {
        return "0".into();
    }
    if !x.is_finite() {
        return if x.is_nan() {
            "NaN".into()
        } else if x > 0.0 {
            "Infinity".into()
        } else {
            "-Infinity".into()
        };
    }
    let sign = if x < 0.0 { "-" } else { "" };
    // The shortest digits that read back as x, and the exponent: "1.2345e-7".
    let e = format!("{:e}", x.abs());
    let (mantissa, exp) = e.split_once('e').unwrap_or((&e, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = digits.len() as i64;
    let n = exp.parse::<i64>().unwrap_or(0) + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let e = if e < 0 { format!("-{}", -e) } else { format!("+{e}") };
        if k == 1 {
            format!("{digits}e{e}")
        } else {
            format!("{}.{}e{e}", &digits[..1], &digits[1..])
        }
    };
    format!("{sign}{body}")
}

pub(crate) fn number_json(n: &serde_json::Number) -> String {
    if n.is_i64() || n.is_u64() {
        return n.to_string();
    }
    number_to_string(n.as_f64().unwrap_or(0.0))
}

/// Whether a key of an object is an array index, which JavaScript puts first, in the order of their values.
fn index_key(k: &str) -> Option<u32> {
    if k.is_empty() || k.len() > 10 || (k.len() > 1 && k.starts_with('0')) || !k.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    k.parse::<u64>()
        .ok()
        .filter(|n| *n < u64::from(u32::MAX))
        .map(|n| n as u32)
}

/// `JSON.stringify(s)` of a string, added to `out`.
pub(crate) fn quote(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// The entries of an object in the order JavaScript gives them (`Object.keys`, `Object.entries`): the array indexes
/// first, by their values, then the other keys in their order.
pub(crate) fn entries(o: &serde_json::Map<String, Value>) -> Vec<(&String, &Value)> {
    let mut indexes: Vec<(u32, &String, &Value)> =
        o.iter().filter_map(|(k, v)| index_key(k).map(|i| (i, k, v))).collect();
    indexes.sort_by_key(|(i, _, _)| *i);
    indexes
        .into_iter()
        .map(|(_, k, v)| (k, v))
        .chain(o.iter().filter(|(k, _)| index_key(k).is_none()))
        .collect()
}

fn write(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number_json(n)),
        Value::String(s) => quote(s, out),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(x, out);
            }
            out.push(']');
        }
        Value::Object(o) => {
            // JSON.parse keeps the keys in their order, except the array indexes, which come first.
            let mut indexes: Vec<(u32, &String, &Value)> =
                o.iter().filter_map(|(k, v)| index_key(k).map(|i| (i, k, v))).collect();
            indexes.sort_by_key(|(i, _, _)| *i);
            let others = o.iter().filter(|(k, _)| index_key(k).is_none());
            out.push('{');
            for (n, (k, v)) in indexes.into_iter().map(|(_, k, v)| (k, v)).chain(others).enumerate() {
                if n > 0 {
                    out.push(',');
                }
                quote(k, out);
                out.push(':');
                write(v, out);
            }
            out.push('}');
        }
    }
}

/// `JSON.stringify(v)` of a value that `JSON.parse` gave.
pub fn stringify(v: &Value) -> String {
    let mut out = String::new();
    write(v, &mut out);
    out
}

/// `JSON.stringify(v, null, 2)` of a value that `JSON.parse` gave.
pub fn stringify_pretty(v: &Value) -> String {
    fn pretty(v: &Value, depth: usize, out: &mut String) {
        let pad = |out: &mut String, d: usize| {
            out.push('\n');
            out.push_str(&"  ".repeat(d));
        };
        match v {
            Value::Array(a) if !a.is_empty() => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    pad(out, depth + 1);
                    pretty(x, depth + 1, out);
                }
                pad(out, depth);
                out.push(']');
            }
            Value::Object(o) if !o.is_empty() => {
                let mut indexes: Vec<(u32, &String, &Value)> =
                    o.iter().filter_map(|(k, v)| index_key(k).map(|i| (i, k, v))).collect();
                indexes.sort_by_key(|(i, _, _)| *i);
                let others = o.iter().filter(|(k, _)| index_key(k).is_none());
                out.push('{');
                for (n, (k, v)) in indexes.into_iter().map(|(_, k, v)| (k, v)).chain(others).enumerate() {
                    if n > 0 {
                        out.push(',');
                    }
                    pad(out, depth + 1);
                    quote(k, out);
                    out.push_str(": ");
                    pretty(v, depth + 1, out);
                }
                pad(out, depth);
                out.push('}');
            }
            _ => write(v, out),
        }
    }
    let mut out = String::new();
    pretty(v, 0, &mut out);
    out
}

/// `String(v)`.
pub fn string_of(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number_json(n),
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|x| match x {
                Value::Null => String::new(),
                x => string_of(x),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// Days from 1970-01-01 to a date of the proleptic Gregorian calendar (Howard Hinnant's days_from_civil).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The offset of local time from UTC at the local time `utc_like` (ms, read as if it were UTC), as Date does.
// libc's time_t is deprecated on musl (the static build of the package for Linux) only to say it will be 64-bit there,
// as it is on the 64-bit machines the package is for.
#[allow(deprecated)]
fn local_offset_ms(utc_like: i64) -> i64 {
    let secs = utc_like.div_euclid(1000) as libc::time_t;
    // SAFETY: localtime_r writes into `tm`, which lives on this stack; both pointers are valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return 0;
    }
    // A first guess at the offset, from the time as UTC; then the offset at the time it gives.
    let guess = tm.tm_gmtoff * 1000;
    let at = (utc_like - guess).div_euclid(1000) as libc::time_t;
    let mut tm2: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&at, &mut tm2) }.is_null() {
        return guess;
    }
    tm2.tm_gmtoff * 1000
}

/// `Date.parse(s)` of the date-time format of ECMAScript ("2026-12-01T09:30:00.123Z", "2026-12-01", "…+09:00"):
/// ms since the epoch, or None where it gives NaN. A date-time without an offset is in local time, as there.
pub fn date_parse(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let mut i = 0;
    let num = |i: &mut usize, n: usize| -> Option<i64> {
        let part = b.get(*i..*i + n)?;
        if !part.iter().all(u8::is_ascii_digit) {
            return None;
        }
        *i += n;
        std::str::from_utf8(part).ok()?.parse().ok()
    };
    let year = match b.first() {
        Some(b'+' | b'-') => {
            let neg = b[0] == b'-';
            i = 1;
            let y = num(&mut i, 6)?;
            if neg && y == 0 {
                return None;
            }
            if neg { -y } else { y }
        }
        _ => num(&mut i, 4)?,
    };
    let (mut month, mut day) = (1, 1);
    if b.get(i) == Some(&b'-') {
        i += 1;
        month = num(&mut i, 2)?;
        if b.get(i) == Some(&b'-') {
            i += 1;
            day = num(&mut i, 2)?;
        }
    }
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    let (mut h, mut min, mut sec, mut ms) = (0, 0, 0, 0);
    let mut local = false;
    let mut offset = 0;
    if i < b.len() {
        if b[i] != b'T' && b[i] != b't' {
            return None;
        }
        i += 1;
        h = num(&mut i, 2)?;
        if b.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        min = num(&mut i, 2)?;
        if b.get(i) == Some(&b':') {
            i += 1;
            sec = num(&mut i, 2)?;
            if b.get(i) == Some(&b'.') {
                i += 1;
                let start = i;
                while b.get(i).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                }
                if i == start {
                    return None;
                }
                // The first three digits are the milliseconds; more are read and dropped.
                let frac = &s[start..i.min(start + 3)];
                ms = format!("{frac:0<3}").parse().ok()?;
            }
        }
        match b.get(i) {
            None => local = true,
            Some(b'Z' | b'z') => {
                i += 1;
            }
            Some(c @ (b'+' | b'-')) => {
                let neg = *c == b'-';
                i += 1;
                let oh = num(&mut i, 2)?;
                if b.get(i) != Some(&b':') {
                    return None;
                }
                i += 1;
                let om = num(&mut i, 2)?;
                if oh > 23 || om > 59 {
                    return None;
                }
                offset = (oh * 60 + om) * 60_000 * if neg { -1 } else { 1 };
            }
            _ => return None,
        }
        if i != b.len() {
            return None;
        }
        // 24:00 is the end of the day; nothing past it.
        if h > 24 || min > 59 || sec > 59 || (h == 24 && (min, sec, ms) != (0, 0, 0)) {
            return None;
        }
    }
    let t = days_from_civil(year, month, day) * 86_400_000 + ((h * 60 + min) * 60 + sec) * 1000 + ms;
    let t = if local { t - local_offset_ms(t) } else { t - offset };
    // The range of Date: ±8.64e15 ms.
    (t.abs() <= 8_640_000_000_000_000).then_some(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_as_javascript_writes_them() {
        assert_eq!(number_to_string(1.0), "1");
        assert_eq!(number_to_string(-0.0), "0");
        assert_eq!(number_to_string(1.5), "1.5");
        assert_eq!(number_to_string(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(number_to_string(1e21), "1e+21");
        assert_eq!(number_to_string(123e20), "1.23e+22");
        assert_eq!(number_to_string(1e20), "100000000000000000000");
        assert_eq!(number_to_string(0.000001), "0.000001");
        assert_eq!(number_to_string(1e-7), "1e-7");
        assert_eq!(number_to_string(-2.5e-8), "-2.5e-8");
    }

    #[test]
    fn stringify_as_javascript() {
        let v: Value =
            serde_json::from_str(r#"{"b":1.0,"2":"x","a":[1e2,null,true],"1":"\u0001\n","10":0.5}"#).unwrap();
        assert_eq!(
            stringify(&v),
            r#"{"1":"\u0001\n","2":"x","10":0.5,"b":1,"a":[100,null,true]}"#
        );
        assert_eq!(stringify(&json!("日本\"")), r#""日本\"""#);
        assert_eq!(string_of(&json!([1, null, "a", [2, 3]])), "1,,a,2,3");
        assert_eq!(string_of(&json!({"a": 1})), "[object Object]");
    }

    #[test]
    fn dates_as_date_parse() {
        assert_eq!(date_parse("2026-12-01T09:30:00.123Z"), Some(1_796_117_400_123));
        assert_eq!(date_parse("2026-12-01T09:30:00Z"), Some(1_796_117_400_000));
        assert_eq!(date_parse("2026-12-01T18:30:00.123456+09:00"), Some(1_796_117_400_123));
        assert_eq!(date_parse("2026-12-01T09:30Z"), Some(1_796_117_400_000));
        assert_eq!(date_parse("2026-12-01"), Some(1_796_083_200_000));
        assert_eq!(date_parse("2026-12"), Some(1_796_083_200_000));
        assert_eq!(date_parse("1970-01-01T00:00:00.5Z"), Some(500));
        assert_eq!(date_parse("2026-02-30T00:00:00Z"), None);
        assert_eq!(date_parse("not a date"), None);
        assert_eq!(date_parse(""), None);
        assert_eq!(date_parse("2026-12-01T25:00:00Z"), None);
        assert_eq!(date_parse("2026-12-01T09:30:00.Z"), None);
    }

    #[test]
    fn blanks_as_javascript() {
        assert_eq!(trim("\u{feff} a \u{3000}"), "a");
        assert!(!is_space('\u{85}'));
    }
}
