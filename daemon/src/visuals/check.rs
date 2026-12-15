// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// visual_check: a gasho-ui block's JSON, checked for its shape (errors: it cannot be placed) and its use (warnings: it
// can, but is not advised), and the block tidied (the prototype's check.ts of 4rtofl/Gasho.Epic#647, as Gasho.Web's
// check of the shape: the same block can be placed in both, or in neither). The messages are the prototype's.
//
// It reads the JSON as JavaScript would: the keys of an object in the order of Object.keys, numbers as JSON.stringify
// writes them, and the blanks of trim().
use serde_json::{Map, Value, json};

use super::{
    DATA_TABLE, MAX_CELLS, MAX_COLUMNS, MAX_JSON_BYTES, MAX_POINTS, MAX_ROWS, MAX_SERIES, VISUAL_LANG, catalog,
    not_in_replies,
};
use crate::js;

/// A place in the block (`stats[0].goodWhen`; "" for the whole) and what is wrong there.
#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub path: String,
    pub message: String,
}

/// What visual_check finds.
#[derive(Clone, Debug, PartialEq)]
pub struct CheckResult {
    pub ok: bool,
    pub errors: Vec<Issue>,
    pub warnings: Vec<Issue>,
    /// The component's name, when it could be read.
    pub component: Option<String>,
    /// The block to place in the reply as it is (when ok): the tidied JSON in a gasho-ui fence.
    pub block: Option<String>,
}

impl CheckResult {
    pub fn to_json(&self) -> Value {
        let issues = |list: &[Issue]| -> Value {
            list.iter()
                .map(|i| json!({ "path": i.path, "message": i.message }))
                .collect()
        };
        let mut o = Map::new();
        o.insert("ok".into(), json!(self.ok));
        if let Some(c) = &self.component {
            o.insert("component".into(), json!(c));
        }
        o.insert("errors".into(), issues(&self.errors));
        o.insert("warnings".into(), issues(&self.warnings));
        if let Some(b) = &self.block {
            o.insert("block".into(), json!(b));
        }
        Value::Object(o)
    }
}

type Obj = Map<String, Value>;

const TOO_MANY: &str = "色を繰り返さないため 8 個までです。小さいものは「その他」にまとめます";

/// Words of a measure that is worse when it goes up (for the warning of a missing goodWhen). `/…/i` of JavaScript,
/// which folds the case of ASCII letters alone.
const BAD_WHEN_UP: [&str; 15] = [
    "費用",
    "コスト",
    "料金",
    "遅延",
    "待ち",
    "時間",
    "失敗",
    "エラー",
    "解約",
    "落ち",
    "latency",
    "cost",
    "error",
    "fail",
    "churn",
];

fn bad_when_up(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    BAD_WHEN_UP.iter().any(|w| lower.contains(w))
}

fn obj(v: Option<&Value>) -> Option<&Obj> {
    v.and_then(Value::as_object)
}

fn is_text(v: &Value) -> bool {
    v.as_str().is_some_and(|s| !js::trim(s).is_empty())
}

/// `^\d{4}-\d{2}-\d{2}$` and a date `Date.parse` reads (V8 takes any day up to 31).
fn is_date(v: Option<&Value>) -> bool {
    let Some(s) = v.and_then(Value::as_str) else {
        return false;
    };
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    if ![0, 1, 2, 3, 5, 6, 8, 9].iter().all(|&i| b[i].is_ascii_digit()) {
        return false;
    }
    let month: u32 = s[5..7].parse().unwrap_or(0);
    let day: u32 = s[8..10].parse().unwrap_or(0);
    (1..=12).contains(&month) && (1..=31).contains(&day)
}

/// Whether `Number(s)` of a string is a number (not NaN).
fn js_number_text(s: &str) -> bool {
    let t = js::trim(s);
    if t.is_empty() || matches!(t, "Infinity" | "+Infinity" | "-Infinity") {
        return true;
    }
    for (prefix, radix) in [("0x", 16), ("0X", 16), ("0o", 8), ("0O", 8), ("0b", 2), ("0B", 2)] {
        if let Some(digits) = t.strip_prefix(prefix) {
            return !digits.is_empty() && digits.chars().all(|c| c.is_digit(radix));
        }
    }
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    let (mantissa, exp) = match body.find(['e', 'E']) {
        Some(i) => (&body[..i], Some(&body[i + 1..])),
        None => (body, None),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = digits(int) && digits(frac) && !(int.is_empty() && frac.is_empty());
    let exp_ok = exp.is_none_or(|e| {
        let e = e.strip_prefix(['+', '-']).unwrap_or(e);
        !e.is_empty() && digits(e)
    });
    mantissa_ok && exp_ok
}

/// A place inside `path`: `path[i]` for an index, `path.key` (or `key` at the top) for a key.
fn at(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

fn at_i(path: &str, i: usize) -> String {
    format!("{path}[{i}]")
}

fn n(x: f64) -> Value {
    serde_json::Number::from_f64(x).map_or(Value::Null, Value::Number)
}

/// Inserts `v` under `k` when there is one (what JSON.stringify keeps of an undefined).
fn put(o: &mut Obj, k: &str, v: Option<Value>) {
    if let Some(v) = v {
        o.insert(k.into(), v);
    }
}

#[derive(Default)]
struct Checker {
    errors: Vec<Issue>,
    warnings: Vec<Issue>,
    points: usize,
}

impl Checker {
    fn err(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.errors.push(Issue {
            path: path.into(),
            message: message.into(),
        });
    }

    fn warn(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.warnings.push(Issue {
            path: path.into(),
            message: message.into(),
        });
    }

    fn text(&mut self, o: &Obj, key: &str, path: &str, required: bool) -> Option<String> {
        match o.get(key) {
            None => {
                if required {
                    self.err(at(path, key), "文字列が要ります");
                }
                None
            }
            Some(v) if is_text(v) => v.as_str().map(|s| js::trim(s).to_string()),
            Some(_) => {
                self.err(at(path, key), "空でない文字列で書きます");
                None
            }
        }
    }

    fn num(&mut self, o: &Obj, key: &str, path: &str, required: bool) -> Option<f64> {
        match o.get(key) {
            None => {
                if required {
                    self.err(at(path, key), "数が要ります");
                }
                None
            }
            Some(Value::Number(x)) => x.as_f64(),
            Some(v) => {
                let quoted = v.as_str().is_some_and(|s| !js::trim(s).is_empty() && js_number_text(s));
                self.err(
                    at(path, key),
                    if quoted {
                        "数を文字列で書いています（引用符を外す）"
                    } else {
                        "数で書きます"
                    },
                );
                None
            }
        }
    }

    fn list<'a>(&mut self, o: &'a Obj, key: &str, path: &str, min: usize) -> Option<&'a Vec<Value>> {
        match o.get(key) {
            Some(Value::Array(a)) if a.len() >= min => Some(a),
            Some(Value::Array(_)) => {
                self.err(at(path, key), format!("{min} 個以上要ります"));
                None
            }
            None => {
                self.err(at(path, key), "配列が要ります");
                None
            }
            Some(_) => {
                self.err(at(path, key), "配列で書きます");
                None
            }
        }
    }

    fn one_of(&mut self, o: &Obj, key: &str, path: &str, values: &[&str]) -> Option<String> {
        let v = o.get(key)?;
        match v.as_str() {
            Some(s) if values.contains(&s) => Some(s.to_string()),
            _ => {
                let said: Vec<String> = values.iter().map(|x| format!("\"{x}\"")).collect();
                self.err(at(path, key), format!("{} のどれかです", said.join("・")));
                None
            }
        }
    }

    fn numbers(&mut self, o: &Obj, key: &str, path: &str, min: usize) -> Option<Vec<f64>> {
        let v = o.get(key)?;
        let Some(list) = v
            .as_array()
            .and_then(|a| a.iter().map(Value::as_f64).collect::<Option<Vec<f64>>>())
        else {
            self.err(at(path, key), "数の配列で書きます");
            return None;
        };
        if list.len() < min {
            self.warn(at(path, key), format!("{min} 個未満なので、小さな線は出ません"));
        }
        self.points += list.len();
        Some(list)
    }

    fn texts(&mut self, o: &Obj, key: &str, path: &str) -> Option<Vec<String>> {
        let v = o.get(key)?;
        let Some(list) = v.as_array().and_then(|a| {
            a.iter()
                .map(|x| x.as_str().map(String::from))
                .collect::<Option<Vec<String>>>()
        }) else {
            self.err(at(path, key), "文字列の配列で書きます");
            return None;
        };
        Some(list)
    }

    fn format(&mut self, o: &Obj, path: &str) -> Option<Value> {
        let v = o.get("format")?;
        let p = at(path, "format");
        let Some(v) = v.as_object() else {
            self.err(p, "オブジェクトで書きます");
            return None;
        };
        let mut f = Obj::new();
        let style = self.one_of(v, "style", &p, &["number", "percent", "currency", "duration"]);
        put(&mut f, "style", style.clone().map(Value::String));
        if let Some(unit) = v.get("unit") {
            match unit.as_str() {
                Some(u) if u.encode_utf16().count() <= 8 => {
                    f.insert("unit".into(), json!(u));
                }
                _ => self.err(at(&p, "unit"), "8 文字までの文字列で書きます"),
            }
        }
        let mut currency = false;
        if let Some(c) = v.get("currency") {
            match c.as_str().filter(|c| is_currency(c)) {
                Some(c) => {
                    f.insert("currency".into(), json!(c));
                    currency = true;
                }
                None => self.err(at(&p, "currency"), "ISO 4217 の 3 文字（JPY・USD）で書きます"),
            }
        }
        if let Some(d) = v.get("digits") {
            match d.as_f64().filter(|d| d.fract() == 0.0 && (0.0..=6.0).contains(d)) {
                Some(d) => {
                    f.insert("digits".into(), n(d));
                }
                None => self.err(at(&p, "digits"), "0〜6 の整数で書きます"),
            }
        }
        if let Some(c) = v.get("compact") {
            match c.as_bool() {
                Some(b) => {
                    f.insert("compact".into(), json!(b));
                }
                None => self.err(at(&p, "compact"), "true か false で書きます"),
            }
        }
        if currency && style.as_deref() != Some("currency") {
            self.warn(at(&p, "currency"), "style が currency でないので、通貨は使われません");
        }
        Some(Value::Object(f))
    }

    /// Points with a date, put in the order of their dates, one for each date.
    fn series(&mut self, o: &Obj, key: &str, path: &str, min: usize) -> Option<Vec<Dated>> {
        let list = self.list(o, key, path, min)?;
        let here = at(path, key);
        let mut out = Vec::new();
        for (i, raw) in list.iter().enumerate() {
            let p = at_i(&here, i);
            let Some(raw) = raw.as_object() else {
                self.err(p, "{ \"date\", \"value\" } で書きます");
                continue;
            };
            let dated = is_date(raw.get("date"));
            if !dated {
                self.err(at(&p, "date"), "YYYY-MM-DD で書きます");
            }
            let value = self.num(raw, "value", &p, true);
            if let (true, Some(value)) = (dated, value) {
                let date = raw["date"].as_str().unwrap_or_default().to_string();
                let mut o = Obj::new();
                o.insert("date".into(), json!(date));
                o.insert("value".into(), n(value));
                out.push(Dated { date, value: o });
            }
        }
        self.points += out.len();
        Some(by_date(out, &here, self))
    }
}

fn is_currency(c: &str) -> bool {
    c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase())
}

/// An item with a date (a point, a bar), and what it is written as.
struct Dated {
    date: String,
    value: Obj,
}

/// The items in the order of their dates (a stable sort), the later of two with the same date kept in the place of the
/// first, as a Map of JavaScript keeps it.
fn by_date(items: Vec<Dated>, path: &str, c: &mut Checker) -> Vec<Dated> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|a, b| items[*a].date.cmp(&items[*b].date));
    if order.iter().enumerate().any(|(i, x)| i != *x) {
        c.warn(path, "日付の順に並べ替えました");
    }
    let mut items: Vec<Option<Dated>> = items.into_iter().map(Some).collect();
    let mut seen: indexmap::IndexMap<String, Dated> = indexmap::IndexMap::new();
    let total = order.len();
    for i in order {
        if let Some(x) = items[i].take() {
            seen.insert(x.date.clone(), x);
        }
    }
    if seen.len() < total {
        c.warn(
            path,
            format!("同じ日付が {} 個あったので、後のほうを残しました", total - seen.len()),
        );
    }
    seen.into_values().collect()
}

fn dated_values(items: Vec<Dated>) -> Value {
    Value::Array(items.into_iter().map(|d| Value::Object(d.value)).collect())
}

// ---- Each component ----------------------------------------------------------------------------------------------

fn stat_card(o: &Obj, c: &mut Checker) -> Option<Obj> {
    let list = c.list(o, "stats", "", 1)?;
    if list.len() > 4 {
        c.warn(
            "stats",
            format!("{} 個あります。5 個以上は表のほうが読みやすいです", list.len()),
        );
    }
    let mut stats = Vec::new();
    for (i, raw) in list.iter().enumerate() {
        let p = at_i("stats", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "オブジェクトで書きます");
            stats.push(Value::Null);
            continue;
        };
        let label = c.text(raw, "label", &p, true);
        let value = c.num(raw, "value", &p, true);
        let trend = c.numbers(raw, "trend", &p, 2);
        let trend_labels = c.texts(raw, "trendLabels", &p);
        if let (Some(t), Some(l)) = (&trend, &trend_labels)
            && t.len() != l.len()
        {
            c.warn(at(&p, "trendLabels"), "trend と同じ数にします");
        }
        let previous = c.num(raw, "previous", &p, false);
        let delta = c.num(raw, "delta", &p, false);
        let good_when = c.one_of(raw, "goodWhen", &p, &["up", "down", "neither"]);
        if good_when.is_none()
            && let Some(l) = label.as_deref().filter(|l| bad_when_up(l))
            && (previous.is_some() || delta.is_some())
        {
            c.warn(
                at(&p, "goodWhen"),
                format!("「{l}」は増えると悪い指標に見えます。そうなら \"goodWhen\": \"down\" にします"),
            );
        }
        let period = c.text(raw, "period", &p, false);
        let format = c.format(raw, &p);
        c.points += 1;
        let mut s = Obj::new();
        put(&mut s, "label", label.map(Value::String));
        put(&mut s, "value", value.map(n));
        put(&mut s, "trend", trend.map(|t| t.into_iter().map(n).collect()));
        put(&mut s, "trendLabels", trend_labels.map(|l| json!(l)));
        put(&mut s, "previous", previous.map(n));
        put(&mut s, "delta", delta.map(n));
        put(&mut s, "goodWhen", good_when.map(Value::String));
        put(&mut s, "period", period.map(Value::String));
        put(&mut s, "format", format);
        stats.push(Value::Object(s));
    }
    let mut body = Obj::new();
    body.insert("stats".into(), Value::Array(stats));
    Some(body)
}

fn bar_chart(o: &Obj, c: &mut Checker) -> Option<Obj> {
    let variant = c.one_of(o, "variant", "", &["grouped", "stacked"]);
    let series_raw = c.list(o, "series", "", 1);
    let data_raw = c.list(o, "data", "", 1);
    let (series_raw, data_raw) = (series_raw?, data_raw?);
    let mut keys: indexmap::IndexSet<String> = indexmap::IndexSet::new();
    let mut series = Vec::new();
    for (i, raw) in series_raw.iter().enumerate() {
        let p = at_i("series", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "{ \"key\", \"label\" } で書きます");
            series.push(Value::Null);
            continue;
        };
        let key = c.text(raw, "key", &p, true);
        let label = c.text(raw, "label", &p, true);
        if let Some(k) = &key {
            if keys.contains(k) {
                c.err(at(&p, "key"), format!("key「{k}」が重なっています"));
            }
            keys.insert(k.clone());
        }
        let mut s = Obj::new();
        put(&mut s, "key", key.map(Value::String));
        put(&mut s, "label", label.map(Value::String));
        series.push(Value::Object(s));
    }
    if series.len() > MAX_SERIES {
        c.err("series", TOO_MANY);
    } else if series.len() > 5 {
        c.warn("series", "系列が 5 を超えると色で見分けにくくなります");
    }
    if data_raw.len() > 24 {
        c.warn(
            "data",
            format!(
                "項目が {} 個あります。24 を超えると横軸のラベルが間引かれます",
                data_raw.len()
            ),
        );
    }
    let mut negatives = 0;
    let mut data = Vec::new();
    for (i, raw) in data_raw.iter().enumerate() {
        let p = at_i("data", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "オブジェクトで書きます");
            data.push(Value::Null);
            continue;
        };
        let label = c.text(raw, "label", &p, true);
        let mut row = Obj::new();
        put(&mut row, "label", label.map(Value::String));
        for k in &keys {
            match raw.get(k) {
                None => c.warn(at(&p, k), "値がないので 0 として描きます"),
                Some(Value::Number(x)) => {
                    let x = x.as_f64().unwrap_or(0.0);
                    if x < 0.0 {
                        negatives += 1;
                    }
                    row.insert(k.clone(), n(x));
                    c.points += 1;
                }
                Some(_) => c.err(at(&p, k), "数で書きます"),
            }
        }
        for (k, _) in js::entries(raw) {
            if k != "label" && !keys.contains(k) {
                c.warn(at(&p, k), "series に無い key です（描きません）");
            }
        }
        data.push(Value::Object(row));
    }
    if negatives > 0 {
        c.warn(
            "data",
            format!("負の値が {negatives} 個あります。棒グラフでは 0 として描かれるので、増減は文か表で伝えます"),
        );
    }
    let mut body = Obj::new();
    put(&mut body, "variant", variant.map(Value::String));
    body.insert("series".into(), Value::Array(series));
    body.insert("data".into(), Value::Array(data));
    Some(body)
}

fn donut_chart(o: &Obj, c: &mut Checker) -> Option<Obj> {
    let variant = c.one_of(o, "variant", "", &["donut", "semi"]);
    let center_label = c.text(o, "centerLabel", "", false);
    let list = c.list(o, "data", "", 1)?;
    let mut total = 0.0;
    let mut data = Vec::new();
    for (i, raw) in list.iter().enumerate() {
        let p = at_i("data", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "{ \"label\", \"value\" } で書きます");
            data.push(Value::Null);
            continue;
        };
        let label = c.text(raw, "label", &p, true);
        let value = c.num(raw, "value", &p, true);
        if value.is_some_and(|v| v < 0.0) {
            c.warn(at(&p, "value"), "負の値は 0 として描かれます");
        }
        total += value.unwrap_or(0.0).max(0.0);
        c.points += 1;
        let mut d = Obj::new();
        put(&mut d, "label", label.map(Value::String));
        put(&mut d, "value", value.map(n));
        data.push(Value::Object(d));
    }
    if list.len() > MAX_SERIES {
        c.err("data", TOO_MANY);
    } else if list.len() > 5 {
        c.warn(
            "data",
            format!(
                "項目が {} 個あります。6 個以上は角度で見分けにくいので、bar-chart を勧めます",
                list.len()
            ),
        );
    }
    if list.len() == 1 && variant.as_deref() != Some("semi") {
        c.warn("data", "項目が 1 つだけです。割合を見せるなら、残りも項目にします");
    }
    if total == 0.0 && c.errors.is_empty() {
        c.err("data", "合計が 0 なので描けません");
    }
    let mut body = Obj::new();
    put(&mut body, "variant", variant.map(Value::String));
    put(&mut body, "centerLabel", center_label.map(Value::String));
    body.insert("data".into(), Value::Array(data));
    Some(body)
}

fn funnel_chart(o: &Obj, c: &mut Checker) -> Option<Obj> {
    let list = c.list(o, "stages", "", 2)?;
    let mut stages: Vec<Option<(Option<String>, Option<f64>)>> = Vec::new();
    for (i, raw) in list.iter().enumerate() {
        let p = at_i("stages", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "{ \"label\", \"value\" } で書きます");
            stages.push(None);
            continue;
        };
        let label = c.text(raw, "label", &p, true);
        let value = c.num(raw, "value", &p, true);
        if value.is_some_and(|v| v < 0.0) {
            c.err(at(&p, "value"), "負の値は書けません");
        }
        c.points += 1;
        stages.push(Some((label, value)));
    }
    for i in 1..stages.len() {
        if let (Some((_, Some(value))), Some((prev_label, Some(prev)))) = (&stages[i], &stages[i - 1])
            && value > prev
        {
            let prev_label = prev_label.as_deref().unwrap_or("undefined");
            c.warn(
                at_i("stages", i),
                format!(
                    "前の段階（{prev_label}）より多いので、抜けた割合がマイナスになります。順に減る流れでなければ bar-chart を勧めます"
                ),
            );
        }
    }
    let stages = stages
        .into_iter()
        .map(|s| match s {
            None => Value::Null,
            Some((label, value)) => {
                let mut o = Obj::new();
                put(&mut o, "label", label.map(Value::String));
                put(&mut o, "value", value.map(n));
                Value::Object(o)
            }
        })
        .collect();
    let mut body = Obj::new();
    body.insert("stages".into(), Value::Array(stages));
    Some(body)
}

fn area_chart(o: &Obj, c: &mut Checker) -> Option<Obj> {
    let Some(raw) = obj(o.get("ranges")).filter(|r| !r.is_empty()) else {
        c.err("ranges", "{ \"<期間>\": [{ \"date\", \"value\" }] } で書きます");
        return None;
    };
    let mut ranges = Obj::new();
    for (key, _) in js::entries(raw) {
        if let Some(s) = c.series(raw, key, "ranges", 2) {
            ranges.insert(key.clone(), dated_values(s));
        }
    }
    if raw.len() > 4 {
        c.warn("ranges", "期間の切替が 5 つ以上あると、ボタンが狭い画面に収まりません");
    }
    let good_when = c.one_of(o, "goodWhen", "", &["up", "down", "neither"]);
    if good_when.is_none()
        && let Some(title) = o.get("title").and_then(Value::as_str).filter(|t| bad_when_up(t))
    {
        c.warn(
            "goodWhen",
            format!("「{title}」は増えると悪い量に見えます。そうなら \"goodWhen\": \"down\" にします"),
        );
    }
    let mut default_range = c.text(o, "defaultRange", "", false);
    if let Some(d) = default_range.as_deref()
        && !ranges.contains_key(d)
    {
        c.warn(
            "defaultRange",
            format!("ranges に「{d}」が無いので、最初の期間を出します"),
        );
        default_range = None;
    }
    let mut body = Obj::new();
    put(&mut body, "defaultRange", default_range.map(Value::String));
    put(&mut body, "goodWhen", good_when.map(Value::String));
    body.insert("ranges".into(), Value::Object(ranges));
    Some(body)
}

fn heatmap(o: &Obj, c: &mut Checker) -> Option<Obj> {
    let unit = c.text(o, "unit", "", false);
    if unit.is_none() {
        c.warn(
            "unit",
            "数えているもの（「コミット」「セッション」）を unit に書くと、ツールチップが読みやすくなります",
        );
    }
    let days = c.series(o, "days", "", 1)?;
    if days
        .iter()
        .any(|d| d.value.get("value").and_then(Value::as_f64).is_some_and(|v| v < 0.0))
    {
        c.err("days", "負の値は書けません");
    }
    if days.len() > 371 {
        c.warn("days", "直近の 53 週だけを描きます");
    }
    if days.len() < 14 {
        c.warn(
            "days",
            "期間が 2 週間より短いと、ムラが見えません。bar-chart のほうが向きます",
        );
    }
    let mut body = Obj::new();
    put(&mut body, "unit", unit.map(Value::String));
    body.insert("days".into(), dated_values(days));
    Some(body)
}

fn traffic_card(o: &Obj, c: &mut Checker) -> Option<Obj> {
    let unit = c.text(o, "unit", "", false);
    let channels_raw = c.list(o, "channels", "", 1);
    let ranges_raw = c.list(o, "ranges", "", 1);
    let (channels_raw, ranges_raw) = (channels_raw?, ranges_raw?);
    let mut ids: indexmap::IndexSet<String> = indexmap::IndexSet::new();
    let mut channels = Vec::new();
    for (i, raw) in channels_raw.iter().enumerate() {
        let p = at_i("channels", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "{ \"id\", \"label\" } で書きます");
            channels.push(Value::Null);
            continue;
        };
        let id = c.text(raw, "id", &p, true);
        let label = c.text(raw, "label", &p, true);
        if let Some(id) = &id {
            ids.insert(id.clone());
        }
        let mut ch = Obj::new();
        put(&mut ch, "id", id.map(Value::String));
        put(&mut ch, "label", label.map(Value::String));
        channels.push(Value::Object(ch));
    }
    if channels.len() > MAX_SERIES {
        c.err("channels", TOO_MANY);
    } else if channels.len() > 5 {
        c.warn("channels", "出どころが 5 を超えると色で見分けにくくなります");
    }
    let mut ranges = Vec::new();
    for (i, raw) in ranges_raw.iter().enumerate() {
        let p = at_i("ranges", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "オブジェクトで書きます");
            ranges.push(Value::Null);
            continue;
        };
        let id = c.text(raw, "id", &p, true);
        let label = c.text(raw, "label", &p, true);
        let caption = c.text(raw, "caption", &p, false);
        let points_raw = c.list(raw, "points", &p, 1);
        let mut points = Vec::new();
        for (j, pt) in points_raw.into_iter().flatten().enumerate() {
            let pp = at_i(&at(&p, "points"), j);
            let Some((pt, values_raw)) = pt.as_object().and_then(|pt| Some((pt, obj(pt.get("values"))?))) else {
                c.err(pp, "{ \"label\", \"values\": { \"<id>\": 数 } } で書きます");
                points.push(Value::Null);
                continue;
            };
            let plabel = c.text(pt, "label", &pp, true);
            let mut values = Obj::new();
            for id in &ids {
                let place = at(&at(&pp, "values"), id);
                match values_raw.get(id) {
                    None => c.warn(place, "値がないので 0 として描きます"),
                    Some(Value::Number(x)) if x.as_f64().is_some_and(|x| x >= 0.0) => {
                        values.insert(id.clone(), n(x.as_f64().unwrap_or(0.0)));
                    }
                    Some(_) => c.err(place, "0 以上の数で書きます"),
                }
                c.points += 1;
            }
            let mut point = Obj::new();
            put(&mut point, "label", plabel.map(Value::String));
            point.insert("values".into(), Value::Object(values));
            points.push(Value::Object(point));
        }
        let mut r = Obj::new();
        put(&mut r, "id", id.map(Value::String));
        put(&mut r, "label", label.map(Value::String));
        put(&mut r, "caption", caption.map(Value::String));
        r.insert("points".into(), Value::Array(points));
        ranges.push(Value::Object(r));
    }
    let mut body = Obj::new();
    put(&mut body, "unit", unit.map(Value::String));
    body.insert("channels".into(), Value::Array(channels));
    body.insert("ranges".into(), Value::Array(ranges));
    Some(body)
}

/// The currency of the block (ISO 4217), and an error where it is not one.
fn block_currency(o: &Obj, c: &mut Checker) -> Option<String> {
    let currency = o
        .get("currency")
        .and_then(Value::as_str)
        .filter(|s| is_currency(s))
        .map(String::from);
    if o.contains_key("currency") && currency.is_none() {
        c.err("currency", "ISO 4217 の 3 文字（JPY・USD）で書きます");
    }
    currency
}

fn earnings(o: &Obj, c: &mut Checker) -> Option<Obj> {
    let currency = block_currency(o, c);
    let good_when = c.one_of(o, "goodWhen", "", &["up", "down"]);
    if good_when.is_none()
        && let Some(title) = o.get("title").and_then(Value::as_str).filter(|t| bad_when_up(t))
    {
        c.warn(
            "goodWhen",
            format!("「{title}」は増えると悪い金額に見えます。そうなら \"goodWhen\": \"down\" にします"),
        );
    }
    let list = c.list(o, "periods", "", 1)?;
    let mut periods = Vec::new();
    for (i, raw) in list.iter().enumerate() {
        let p = at_i("periods", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "オブジェクトで書きます");
            periods.push(Value::Null);
            continue;
        };
        let id = c.text(raw, "id", &p, true);
        let label = c.text(raw, "label", &p, true);
        let comparison = c.text(raw, "comparison", &p, false);
        let previous = c.num(raw, "previous", &p, false);
        let trend = c.numbers(raw, "trend", &p, 2);
        if trend.is_none() {
            c.err(at(&p, "trend"), "推移の数の配列が要ります");
        }
        let trend_labels = c.texts(raw, "trendLabels", &p);
        if let (Some(t), Some(l)) = (&trend, &trend_labels)
            && t.len() != l.len()
        {
            c.warn(at(&p, "trendLabels"), "trend と同じ数にします");
        }
        let sources_raw = c.list(raw, "sources", &p, 1);
        if sources_raw.is_some_and(|s| s.len() > MAX_SERIES) {
            c.err(at(&p, "sources"), TOO_MANY);
        }
        let mut sources = Vec::new();
        for (j, s) in sources_raw.into_iter().flatten().enumerate() {
            let sp = at_i(&at(&p, "sources"), j);
            let Some(s) = s.as_object() else {
                c.err(sp, "{ \"id\", \"label\", \"amount\" } で書きます");
                sources.push(Value::Null);
                continue;
            };
            let amount = c.num(s, "amount", &sp, true);
            if amount.is_some_and(|a| a < 0.0) {
                c.err(at(&sp, "amount"), "0 以上で書きます");
            }
            c.points += 1;
            let id = c.text(s, "id", &sp, true);
            let label = c.text(s, "label", &sp, true);
            let change = c.num(s, "change", &sp, false);
            let mut o = Obj::new();
            put(&mut o, "id", id.map(Value::String));
            put(&mut o, "label", label.map(Value::String));
            put(&mut o, "amount", amount.map(n));
            put(&mut o, "change", change.map(n));
            sources.push(Value::Object(o));
        }
        let mut period = Obj::new();
        put(&mut period, "id", id.map(Value::String));
        put(&mut period, "label", label.map(Value::String));
        put(&mut period, "comparison", comparison.map(Value::String));
        put(&mut period, "previous", previous.map(n));
        put(&mut period, "trend", trend.map(|t| t.into_iter().map(n).collect()));
        put(&mut period, "trendLabels", trend_labels.map(|l| json!(l)));
        period.insert("sources".into(), Value::Array(sources));
        periods.push(Value::Object(period));
    }
    let mut body = Obj::new();
    put(&mut body, "currency", currency.map(Value::String));
    put(&mut body, "goodWhen", good_when.map(Value::String));
    body.insert("periods".into(), Value::Array(periods));
    Some(body)
}

fn candlestick(o: &Obj, c: &mut Checker) -> Option<Obj> {
    let symbol = c.text(o, "symbol", "", true);
    let name = c.text(o, "name", "", false);
    let exchange = c.text(o, "exchange", "", false);
    let currency = block_currency(o, c);
    let list = c.list(o, "bars", "", 2)?;
    let mut broken = 0;
    let mut bars = Vec::new();
    for (i, raw) in list.iter().enumerate() {
        let p = at_i("bars", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "オブジェクトで書きます");
            continue;
        };
        let dated = is_date(raw.get("time"));
        if !dated {
            c.err(at(&p, "time"), "YYYY-MM-DD で書きます");
        }
        let open = c.num(raw, "open", &p, true);
        let high = c.num(raw, "high", &p, true);
        let low = c.num(raw, "low", &p, true);
        let close = c.num(raw, "close", &p, true);
        let volume = c.num(raw, "volume", &p, false);
        let (Some(open), Some(high), Some(low), Some(close), true) = (open, high, low, close, dated) else {
            continue;
        };
        if high < open.max(close) || low > open.min(close) {
            if broken < 3 {
                c.err(p, "高値が始値・終値より低いか、安値が始値・終値より高くなっています");
            }
            broken += 1;
        }
        c.points += 1;
        let date = raw["time"].as_str().unwrap_or_default().to_string();
        let mut bar = Obj::new();
        bar.insert("time".into(), json!(date));
        bar.insert("open".into(), n(open));
        bar.insert("high".into(), n(high));
        bar.insert("low".into(), n(low));
        bar.insert("close".into(), n(close));
        put(&mut bar, "volume", volume.map(n));
        bars.push(Dated { date, value: bar });
    }
    if broken > 3 {
        c.err("bars", format!("ほかにも {} 本、値の食い違う足があります", broken - 3));
    }
    let bars = by_date(bars, "bars", c);
    let mut body = Obj::new();
    put(&mut body, "symbol", symbol.map(Value::String));
    put(&mut body, "name", name.map(Value::String));
    put(&mut body, "exchange", exchange.map(Value::String));
    put(&mut body, "currency", currency.map(Value::String));
    body.insert("bars".into(), dated_values(bars));
    Some(body)
}

/// The kinds of a table's columns.
const COLUMN_TYPES: [&str; 4] = ["text", "number", "sparkline", "delta"];

/// A table (the Beta feature reply-data-table). Its cells are not points: a table is held to its rows, its cells and
/// the size of its JSON.
fn data_table(o: &Obj, c: &mut Checker) -> Option<Obj> {
    let points = c.points;
    let columns_raw = c.list(o, "columns", "", 1);
    let rows_raw = c.list(o, "rows", "", 1);
    let (columns_raw, rows_raw) = (columns_raw?, rows_raw?);
    if columns_raw.len() > MAX_COLUMNS {
        c.err("columns", format!("列は {MAX_COLUMNS} つまでです"));
    }
    // The columns' keys, and the kind of those whose kind could be read.
    let mut keys: indexmap::IndexSet<String> = indexmap::IndexSet::new();
    let mut kinds: indexmap::IndexMap<String, String> = indexmap::IndexMap::new();
    let mut columns = Vec::new();
    for (i, raw) in columns_raw.iter().enumerate() {
        let p = at_i("columns", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "{ \"key\", \"label\", \"type\" } で書きます");
            columns.push(Value::Null);
            continue;
        };
        let key = c.text(raw, "key", &p, true);
        let label = c.text(raw, "label", &p, true);
        let mut twice = false;
        if let Some(key) = &key {
            twice = keys.contains(key);
            if twice {
                c.err(at(&p, "key"), format!("key「{key}」が重なっています"));
            }
            keys.insert(key.clone());
        }
        let kind = c.one_of(raw, "type", &p, &COLUMN_TYPES);
        if !raw.contains_key("type") {
            let said: Vec<String> = COLUMN_TYPES.iter().map(|x| format!("\"{x}\"")).collect();
            c.err(at(&p, "type"), format!("{} のどれかです", said.join("・")));
        }
        if let (Some(key), Some(k), false) = (&key, &kind, twice) {
            kinds.insert(key.clone(), k.clone());
        }
        let primary = match raw.get("primary") {
            None => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(_) => {
                c.err(at(&p, "primary"), "true か false で書きます");
                None
            }
        };
        let k = kind.as_deref();
        // format and goodWhen are checked in every column; one of the right shape in a column that does not use it is
        // left out.
        let errors = c.errors.len();
        let mut format = c.format(raw, &p);
        if format.is_some() && c.errors.len() == errors && matches!(k, Some("text" | "delta")) {
            c.warn(
                at(&p, "format"),
                "number・sparkline の列でないので、format は使われません",
            );
            format = None;
        }
        let mut good_when = c.one_of(raw, "goodWhen", &p, &["up", "down", "neither"]);
        if good_when.is_some() && k.is_some_and(|k| k != "delta") {
            c.warn(at(&p, "goodWhen"), "delta の列でないので、goodWhen は使われません");
            good_when = None;
        }
        if k == Some("delta")
            && !raw.contains_key("goodWhen")
            && let Some(l) = label.as_deref().filter(|l| bad_when_up(l))
        {
            c.warn(
                at(&p, "goodWhen"),
                format!("「{l}」は増えると悪い指標に見えます。そうなら \"goodWhen\": \"down\" にします"),
            );
        }
        let mut col = Obj::new();
        put(&mut col, "key", key.map(Value::String));
        put(&mut col, "label", label.map(Value::String));
        put(&mut col, "type", kind.map(Value::String));
        put(&mut col, "primary", primary.map(Value::Bool));
        put(&mut col, "format", format);
        put(&mut col, "goodWhen", good_when.map(Value::String));
        columns.push(Value::Object(col));
    }
    if rows_raw.len() > MAX_ROWS {
        c.err("rows", format!("行は {MAX_ROWS} までです"));
    }
    let cells = rows_raw.len() * columns_raw.len();
    if cells > MAX_CELLS {
        c.err("rows", format!("セルが {cells} 個あります。{MAX_CELLS} 個までにします"));
    }
    let mut rows = Vec::new();
    for (i, raw) in rows_raw.iter().enumerate() {
        let p = at_i("rows", i);
        let Some(raw) = raw.as_object() else {
            c.err(p, "オブジェクトで書きます");
            rows.push(Value::Null);
            continue;
        };
        let mut row = Obj::new();
        for (key, kind) in &kinds {
            // A cell that is not there (or null) is empty.
            let Some(v) = raw.get(key).filter(|v| !v.is_null()) else {
                continue;
            };
            let cell = match kind.as_str() {
                "text" => match v {
                    Value::String(_) | Value::Number(_) => Some(v.clone()),
                    _ => {
                        c.err(at(&p, key), "文字列か数で書きます");
                        None
                    }
                },
                "sparkline" => c.numbers(raw, key, &p, 2).map(|t| t.into_iter().map(n).collect()),
                _ => c.num(raw, key, &p, false).map(n),
            };
            put(&mut row, key, cell);
        }
        for (k, _) in js::entries(raw) {
            if !keys.contains(k) {
                c.warn(at(&p, k), "columns に無い key です（出しません）");
            }
        }
        rows.push(Value::Object(row));
    }
    let default_sort = match o.get("defaultSort") {
        None => None,
        Some(Value::Object(s)) => {
            let key = c.text(s, "key", "defaultSort", true);
            let dir = c.one_of(s, "dir", "defaultSort", &["asc", "desc"]);
            match key {
                Some(k) if !keys.contains(&k) => {
                    c.warn(
                        "defaultSort.key",
                        format!("columns に「{k}」が無いので、並べ替えずに出します"),
                    );
                    None
                }
                Some(k) if kinds.get(&k).is_some_and(|t| t == "sparkline") => {
                    c.warn("defaultSort.key", "sparkline の列では並べ替えられません");
                    None
                }
                Some(k) => {
                    let mut sort = Obj::new();
                    sort.insert("key".into(), json!(k));
                    sort.insert("dir".into(), json!(dir.as_deref().unwrap_or("asc")));
                    Some(Value::Object(sort))
                }
                None => None,
            }
        }
        Some(_) => {
            c.err("defaultSort", "{ \"key\", \"dir\" } で書きます");
            None
        }
    };
    // The numbers of the sparklines are not points either.
    c.points = points;
    let mut body = Obj::new();
    body.insert("columns".into(), Value::Array(columns));
    body.insert("rows".into(), Value::Array(rows));
    put(&mut body, "defaultSort", default_sort);
    Some(body)
}

type Check = fn(&Obj, &mut Checker) -> Option<Obj>;

/// Each component's check, and the keys of its own that the block may have; data-table only with the tables (`table`).
fn check_of(component: &str, table: bool) -> Option<(Check, &'static [&'static str])> {
    Some(match component {
        "stat-card" => (stat_card, &["stats"]),
        "bar-chart" => (bar_chart, &["variant", "series", "data"]),
        "donut-chart" => (donut_chart, &["variant", "centerLabel", "data"]),
        "funnel-chart" => (funnel_chart, &["stages"]),
        "interactive-area-chart" => (area_chart, &["defaultRange", "goodWhen", "ranges"]),
        "activity-heatmap" => (heatmap, &["unit", "days"]),
        "traffic-card" => (traffic_card, &["unit", "channels", "ranges"]),
        "earnings" => (earnings, &["currency", "goodWhen", "periods"]),
        "candlestick-chart" => (candlestick, &["symbol", "name", "exchange", "currency", "bars"]),
        DATA_TABLE if table => (data_table, &["columns", "rows", "defaultSort"]),
        _ => return None,
    })
}

fn names(table: bool) -> String {
    catalog(table).map(|x| x.id).collect::<Vec<_>>().join("・")
}

/// The JSON of a block, from what the agent gave: the JSON itself, or the block with its fence (```gasho-ui … ```).
pub fn unfence(input: &str) -> &str {
    let t = js::trim(input);
    let Some(rest) = t.strip_prefix("```") else {
        return input;
    };
    // The fence's first line (its language) goes; so does the closing fence, if there is one.
    let body = rest.split_once('\n').map_or("", |(_, b)| b);
    let body = js::trim_end(body);
    js::trim_end(body.strip_suffix("```").unwrap_or(body))
}

fn failed(c: Checker, component: Option<String>) -> CheckResult {
    CheckResult {
        ok: false,
        errors: c.errors,
        warnings: c.warnings,
        component,
        block: None,
    }
}

/// Checks the JSON of a gasho-ui block (checkVisual of check.ts). `table`: whether data-table is a component (the Beta
/// feature reply-data-table); without it, it is one that is not there.
pub fn check_visual(input: &str, table: bool) -> CheckResult {
    let mut c = Checker::default();
    if input.len() > MAX_JSON_BYTES {
        c.err(
            "",
            format!(
                "JSON が {} KB を超えています。点を減らすか、まとめます",
                MAX_JSON_BYTES / 1024
            ),
        );
        return failed(c, None);
    }
    let value: Value = match serde_json::from_str(input) {
        Ok(v) => v,
        Err(e) => {
            let trailing = regex_like_trailing_comma(input);
            let hint = if trailing {
                "（最後の要素の後ろの「,」を消します）"
            } else if input.contains("//") || input.contains("/*") {
                "（JSON にコメントは書けません）"
            } else {
                ""
            };
            if hint.is_empty() {
                c.err("", format!("JSON として読めません：{e}"));
            } else {
                c.err("", format!("JSON として読めません{hint}"));
            }
            return failed(c, None);
        }
    };
    let Some(value) = value.as_object() else {
        c.err("", "JSON のオブジェクト（{ … }）で書きます");
        return failed(c, None);
    };
    let Some(component) = value.get("component").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
        c.err("component", format!("部品の名前が要ります（{}）", names(table)));
        return failed(c, None);
    };
    let component = component.to_string();
    if let Some(why) = not_in_replies(&component) {
        c.err("component", format!("{component}：{why}"));
        return failed(c, Some(component));
    }
    let Some((check, own_keys)) = check_of(&component, table) else {
        c.err(
            "component",
            format!("「{component}」という部品はありません（{}）", names(table)),
        );
        return failed(c, Some(component));
    };
    if value.get("v").is_some_and(|v| v.as_f64() != Some(1.0)) {
        c.err("v", "形の版は 1 です");
    }
    let title = c.text(value, "title", "", false);
    let caption = c.text(value, "caption", "", false);
    let source = c.text(value, "source", "", false);
    let format = c.format(value, "");
    if title.is_none() && component != "candlestick-chart" && component != "stat-card" {
        c.warn("title", "題（title）を付けると、何の図かが文を読まなくてもわかります");
    }
    if source.is_none() {
        c.warn("source", "数の出どころ（source）を書くと、読む人が確かめられます");
    }
    let body = check(value, &mut c);
    if c.points > MAX_POINTS {
        c.err("", format!("点が {} 個あります。{MAX_POINTS} 個までにします", c.points));
    }
    // A shape that could not be read (no body) leaves unknown which keys it uses: no warning about them then.
    if body.is_some() {
        let known = ["v", "component", "title", "caption", "source", "format"];
        for (k, _) in js::entries(value) {
            if !known.contains(&k.as_str()) && !own_keys.contains(&k.as_str()) {
                c.warn(k.clone(), "この部品では使わない項目です（無視します）");
            }
        }
    }
    let Some(body) = body.filter(|_| c.errors.is_empty()) else {
        return failed(c, Some(component));
    };
    let mut spec = Obj::new();
    spec.insert("v".into(), json!(1));
    spec.insert("component".into(), json!(component));
    put(&mut spec, "title", title.map(Value::String));
    put(&mut spec, "caption", caption.map(Value::String));
    put(&mut spec, "source", source.map(Value::String));
    put(&mut spec, "format", format);
    spec.extend(body);
    CheckResult {
        ok: true,
        errors: Vec::new(),
        warnings: c.warnings,
        component: Some(component),
        block: Some(to_block(&Value::Object(spec))),
    }
}

/// `/,\s*[}\]]/.test(input)`.
fn regex_like_trailing_comma(input: &str) -> bool {
    input.match_indices(',').any(|(i, _)| {
        js::trim_start(&input[i + 1..])
            .chars()
            .next()
            .is_some_and(|c| c == '}' || c == ']')
    })
}

fn leaf(v: &Value) -> bool {
    !v.is_object() && !v.is_array()
}

fn write_leaf(v: &Value, out: &mut String) {
    match v {
        Value::Number(x) => out.push_str(&js::number_to_string(x.as_f64().unwrap_or(0.0))),
        Value::String(s) => js::quote(s, out),
        v => out.push_str(&js::stringify(v)),
    }
}

/// The JSON with each leaf (an array or object with no array nor object in it) on one line: short, and easy to read.
pub fn stringify(value: &Value, indent: &str) -> String {
    let mut out = String::new();
    match value {
        Value::Array(a) => {
            if a.iter().all(leaf) {
                out.push('[');
                for (i, v) in a.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    write_leaf(v, &mut out);
                }
                out.push(']');
            } else {
                let inner = format!("{indent}  ");
                out.push_str("[\n");
                let items: Vec<String> = a.iter().map(|v| format!("{inner}{}", stringify(v, &inner))).collect();
                out.push_str(&items.join(",\n"));
                out.push('\n');
                out.push_str(indent);
                out.push(']');
            }
        }
        Value::Object(o) => {
            let entries = js::entries(o);
            if entries.iter().all(|(_, v)| leaf(v)) {
                out.push_str("{ ");
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    js::quote(k, &mut out);
                    out.push_str(": ");
                    write_leaf(v, &mut out);
                }
                out.push_str(" }");
            } else {
                let inner = format!("{indent}  ");
                out.push_str("{\n");
                let items: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| {
                        let mut key = String::new();
                        js::quote(k, &mut key);
                        format!("{inner}{key}: {}", stringify(v, &inner))
                    })
                    .collect();
                out.push_str(&items.join(",\n"));
                out.push('\n');
                out.push_str(indent);
                out.push('}');
            }
        }
        v => write_leaf(v, &mut out),
    }
    out
}

/// The block to place in a reply: the JSON in a gasho-ui fence.
pub fn to_block(spec: &Value) -> String {
    format!("```{VISUAL_LANG}\n{}\n```", stringify(spec, ""))
}
