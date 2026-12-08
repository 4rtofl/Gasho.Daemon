// The context window and the tokens of a session of Codex, from its app-server's thread/tokenUsage/updated
// (4rtofl/Gasho.Epic#55). Codex's `total` adds up every reply of the thread, but starts again from zero when a context
// overflows: what each report adds to it is counted instead, in all, per hour and per day (as tokens.rs counts Claude
// Code's replies), and kept with the thread in codex-threads.json, so that a restart counts nothing twice.
use gasho_protocol::{ContextWindow, Int, TokenUsage};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::token_days::{first_day, token_day_of};
use crate::tokens::{HOUR, TOKEN_HOURS, Usage};

/// A count of the app-server's: an integer of 0 or more, a fraction rounded; 0 for anything else.
fn count(v: Option<&Value>) -> i64 {
    v.and_then(Int::from_json).map_or(0, |i| i.0.max(0))
}

/// A breakdown of the app-server's (TokenUsageBreakdown) in Gasho's kinds, which do not overlap: its `inputTokens`
/// holds the cached ones and those written to the cache (they come from the Responses API's `input_tokens_details`).
pub fn usage_of_breakdown(b: &Value) -> Usage {
    let cache_read = count(b.get("cachedInputTokens"));
    let cache_write = count(b.get("cacheWriteInputTokens"));
    Usage {
        input: (count(b.get("inputTokens")) - cache_read - cache_write).max(0),
        output: count(b.get("outputTokens")),
        cache_write,
        cache_read,
    }
}

/// The context window a report (ThreadTokenUsage) gives: the latest reply's tokens (`last.totalTokens`, an estimate
/// after a compaction) over the model's window. None when the app-server does not know the window. The same numbers
/// keep the time they were first reported at: a report is sent again with the account's rate limits.
pub fn context_of(before: Option<&ContextWindow>, usage: &Value, now: i64) -> Option<ContextWindow> {
    let size = count(usage.get("modelContextWindow"));
    if size == 0 {
        return None;
    }
    let used = count(usage.get("last").and_then(|l| l.get("totalTokens")));
    if let Some(b) = before.filter(|b| b.used.0 == used && b.size.0 == size) {
        return Some(b.clone());
    }
    Some(ContextWindow {
        used: Int(used),
        size: Int(size),
        percent: (used as f64 / size as f64 * 100.0).round().min(100.0),
        at: Int(now),
    })
}

/// What a thread has used: Codex's total as it last reported it, and what each report added to that, in all, per hour
/// (the last TOKEN_HOURS) and per day (the last year).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThreadUsage {
    seen: Usage,
    total: Usage,
    hours: Vec<(i64, Usage)>,
    days: IndexMap<String, i64>,
}

impl ThreadUsage {
    /// A thread kept by a gasho-daemon that did not count its tokens: what it reports first is what it had used by
    /// then, in its total but in no hour or day, as when it was used is not known.
    pub fn from_first_report(seen: Usage) -> ThreadUsage {
        ThreadUsage {
            seen,
            total: seen,
            ..ThreadUsage::default()
        }
    }

    /// Takes Codex's total as reported at `now`; returns whether what is kept changed. A kind that went down (a
    /// context overflow) takes nothing back: it is the base for the next report.
    pub fn report(&mut self, seen: Usage, now: i64) -> bool {
        let gained = Usage {
            input: (seen.input - self.seen.input).max(0),
            output: (seen.output - self.seen.output).max(0),
            cache_write: (seen.cache_write - self.seen.cache_write).max(0),
            cache_read: (seen.cache_read - self.seen.cache_read).max(0),
        };
        let changed = seen != self.seen;
        self.seen = seen;
        if gained.sum() == 0 {
            return changed;
        }
        self.total.add(&gained, 1);
        let hour = now.div_euclid(HOUR) * HOUR;
        self.hours.retain(|(h, _)| *h > hour - TOKEN_HOURS * HOUR);
        match self.hours.last_mut() {
            Some((h, u)) if *h == hour => u.add(&gained, 1),
            _ => self.hours.push((hour, gained)),
        }
        let first = first_day(now);
        self.days.retain(|d, _| *d >= first);
        *self.days.entry(token_day_of(now)).or_insert(0) += gained.sum();
        true
    }

    /// What the session has used, once it has used any.
    pub fn tokens(&self) -> Option<TokenUsage> {
        (self.total.sum() > 0).then(|| self.total.wire())
    }

    /// The use per hour over the last TOKEN_HOURS hours, oldest first, once there is any.
    pub fn hours(&self, now: i64) -> Option<Vec<(Int, TokenUsage)>> {
        let since = now.div_euclid(HOUR) * HOUR - (TOKEN_HOURS - 1) * HOUR;
        let hours: Vec<(Int, TokenUsage)> = self
            .hours
            .iter()
            .filter(|(h, _)| *h >= since)
            .map(|(h, u)| (Int(*h), u.wire()))
            .collect();
        (!hours.is_empty()).then_some(hours)
    }

    /// The tokens used per day (Japan Standard Time).
    pub fn days(&self) -> &IndexMap<String, i64> {
        &self.days
    }

    /// As codex-threads.json keeps it.
    pub fn to_json(&self) -> Value {
        // In the order of the protocol's TokenUsage.
        let wire = |u: &Usage| json!({ "input": u.input, "output": u.output, "cacheWrite": u.cache_write, "cacheRead": u.cache_read });
        json!({
            "seen": wire(&self.seen),
            "total": wire(&self.total),
            "hours": self.hours.iter().map(|(h, u)| json!([h, wire(u)])).collect::<Vec<_>>(),
            "days": self.days.iter().map(|(d, t)| json!([d, t])).collect::<Vec<_>>(),
        })
    }

    /// What codex-threads.json kept; None when it is not that.
    pub fn from_json(v: &Value) -> Option<ThreadUsage> {
        let usage = |v: Option<&Value>| -> Option<Usage> {
            let o: &Map<String, Value> = v?.as_object()?;
            Some(Usage {
                input: count(o.get("input")),
                output: count(o.get("output")),
                cache_write: count(o.get("cacheWrite")),
                cache_read: count(o.get("cacheRead")),
            })
        };
        let pairs = |key: &str| v.get(key).and_then(Value::as_array).into_iter().flatten();
        Some(ThreadUsage {
            seen: usage(v.get("seen"))?,
            total: usage(v.get("total"))?,
            hours: pairs("hours")
                .filter_map(|p| Some((Int::from_json(p.get(0)?)?.0, usage(p.get(1))?)))
                .collect(),
            days: pairs("days")
                .filter_map(|p| Some((p.get(0)?.as_str()?.to_string(), count(p.get(1)))))
                .filter(|(_, t)| *t > 0)
                .collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::date_parse;

    fn at(iso: &str) -> i64 {
        date_parse(iso).unwrap()
    }

    /// A total as the app-server reports it: `inputTokens` holds the cached and the cache-written ones.
    fn total(input: i64, cached: i64, written: i64, output: i64) -> Usage {
        usage_of_breakdown(&json!({
            "totalTokens": input + output, "inputTokens": input, "cachedInputTokens": cached,
            "cacheWriteInputTokens": written, "outputTokens": output, "reasoningOutputTokens": 0,
        }))
    }

    fn sum_of_days(u: &ThreadUsage) -> i64 {
        u.days().values().sum()
    }

    #[test]
    fn a_breakdown_is_split_into_kinds_that_do_not_overlap() {
        let u = total(1000, 600, 100, 50);
        assert_eq!((u.input, u.output, u.cache_write, u.cache_read), (300, 50, 100, 600));
        // An older app-server has no cacheWriteInputTokens; nothing is below zero.
        let older = usage_of_breakdown(&json!({ "inputTokens": 10, "cachedInputTokens": 30, "outputTokens": -1 }));
        assert_eq!(
            (older.input, older.output, older.cache_write, older.cache_read),
            (0, 0, 0, 30)
        );
    }

    #[test]
    fn the_context_window_is_the_latest_reply_over_the_models_window() {
        let now = at("2026-12-08T03:00:00Z");
        let report =
            |used: i64, window: Value| json!({ "last": { "totalTokens": used }, "modelContextWindow": window });
        let c = context_of(None, &report(2100, json!(200_000)), now).unwrap();
        assert_eq!((c.used.0, c.size.0, c.percent, c.at.0), (2100, 200_000, 1.0, now));
        // The same numbers again keep their time; new ones take the time of the report.
        assert_eq!(
            context_of(Some(&c), &report(2100, json!(200_000)), now + 60_000),
            Some(c.clone())
        );
        assert_eq!(
            context_of(Some(&c), &report(9000, json!(200_000)), now + 60_000)
                .unwrap()
                .at
                .0,
            now + 60_000
        );
        assert_eq!(
            context_of(None, &report(300_000, json!(200_000)), now).unwrap().percent,
            100.0
        );
        // Without the model's window the share cannot be known.
        assert_eq!(context_of(None, &report(2100, Value::Null), now), None);
        assert_eq!(context_of(None, &json!({ "last": { "totalTokens": 5 } }), now), None);
    }

    #[test]
    fn each_report_counts_only_what_the_total_gained_and_an_overflow_takes_nothing_back() {
        let now = at("2026-12-08T03:00:00Z");
        let mut u = ThreadUsage::default();
        assert_eq!(u.tokens(), None);
        assert!(u.report(total(1000, 600, 100, 50), now));
        assert_eq!(sum_of_days(&u), 1050);
        // The same total again (sent again with the account's rate limits) changes nothing.
        assert!(!u.report(total(1000, 600, 100, 50), now));
        assert!(u.report(total(3000, 2000, 100, 150), now));
        assert_eq!(sum_of_days(&u), 3150);
        // A context overflow starts Codex's totals again from zero: what follows is counted from there.
        assert!(u.report(Usage::default(), now));
        assert!(u.report(total(500, 0, 0, 20), now));
        assert_eq!(sum_of_days(&u), 3670);
        let t = u.tokens().unwrap();
        assert_eq!(t.input.0 + t.output.0 + t.cache_write.0 + t.cache_read.0, 3670);
    }

    #[test]
    fn a_thread_kept_without_its_tokens_counts_only_what_it_uses_from_then_on() {
        let now = at("2026-12-08T03:00:00Z");
        let mut u = ThreadUsage::from_first_report(total(9000, 0, 0, 100));
        assert_eq!(u.days().len(), 0);
        assert_eq!(u.hours(now), None);
        u.report(total(9200, 0, 0, 130), now);
        assert_eq!(u.days().values().copied().collect::<Vec<_>>(), [230]);
        // What it had used before is in the session's total, though not in any day.
        assert_eq!(u.tokens().unwrap().input.0, 9200);
    }

    #[test]
    fn hours_and_days_are_those_of_the_report_days_end_at_midnight_in_japan() {
        let mut u = ThreadUsage::default();
        u.report(total(10, 0, 0, 0), at("2026-12-07T14:59:59Z"));
        u.report(total(30, 0, 0, 0), at("2026-12-07T15:00:00Z"));
        assert_eq!(
            u.days().iter().map(|(d, t)| (d.as_str(), *t)).collect::<Vec<_>>(),
            [("2026-12-07", 10), ("2026-12-08", 20)]
        );
        let hours = u.hours(at("2026-12-07T15:30:00Z")).unwrap();
        assert_eq!(
            hours.iter().map(|(h, u)| (h.0, u.input.0)).collect::<Vec<_>>(),
            [(at("2026-12-07T14:00:00Z"), 10), (at("2026-12-07T15:00:00Z"), 20)]
        );
        // Hours older than TOKEN_HOURS are not shown, and are not kept past the next report.
        assert_eq!(u.hours(at("2026-12-09T14:00:00Z")).unwrap().len(), 1);
        assert_eq!(u.hours(at("2026-12-09T15:00:00Z")), None);
        u.report(total(31, 0, 0, 0), at("2026-12-09T15:00:00Z"));
        assert_eq!(u.hours.len(), 1);
    }

    #[test]
    fn what_codex_threads_json_keeps_is_read_back_as_it_was() {
        let mut u = ThreadUsage::default();
        u.report(total(1000, 600, 100, 50), at("2026-12-08T03:00:00Z"));
        let kept = u.to_json();
        assert_eq!(
            kept["seen"],
            json!({ "input": 300, "output": 50, "cacheWrite": 100, "cacheRead": 600 })
        );
        assert_eq!(kept["days"], json!([["2026-12-08", 1050]]));
        assert_eq!(ThreadUsage::from_json(&kept), Some(u));
        assert_eq!(ThreadUsage::from_json(&json!({ "total": {} })), None);
    }
}
