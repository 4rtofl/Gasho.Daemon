// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The usage limits of an account of Antigravity, as `agy usage --json` tells them (4rtofl/Gasho.Epic#1053), for
// usage.get with agent antigravity. agy reads its own login: Gasho reads none of it. Each group of models
// (command.data.groups) has a 5-hour limit and a weekly one (its buckets' `window`); only the JSON's fields are read,
// never the words agy prints for the person, but for the names of a group's models, which agy tells only in the
// group's description ("Models within this group: Gemini 4 Neon, …").
//
// agy is run only when a screen asks, and what it told is told again for KEEP_MS. When agy tells nothing (not
// installed, or not logged in: it then ends with 1 and a line on stderr), the account has no groups, not an error.
use std::collections::HashMap;
use std::sync::Mutex;

use gasho_protocol::{AntigravityUsage, AntigravityUsageGroup, Int, PlanUsageWindow};
use serde_json::Value;

use crate::js;
use crate::log;
use crate::util::{aside, now_ms};

/// What agy told is told again for this long: the limits change slowly.
const KEEP_MS: i64 = 30_000;
/// What the Gasho server passes on (its isAntigravityUsage): names of up to 80 UTF-16 units, up to 20 groups of up to
/// 50 models each.
const NAME_UNITS: usize = 80;
const GROUPS: usize = 20;
const MODELS: usize = 50;

/// `name` cut to NAME_UNITS units, as JavaScript counts them.
fn cut(name: &str) -> String {
    let units: Vec<u16> = name.encode_utf16().take(NAME_UNITS).collect();
    String::from_utf16_lossy(&units)
}

/// The names of a group's models, from its description: what follows its first colon, split at the commas.
fn models_of(description: Option<&str>) -> Vec<String> {
    let Some((_, list)) = description.and_then(|d| d.split_once(':')) else {
        return Vec::new();
    };
    list.split(',')
        .map(js::trim)
        .filter(|m| !m.is_empty())
        .take(MODELS)
        .map(cut)
        .collect()
}

/// A bucket's limit: the share used is what does not remain.
fn window_of(bucket: &Value) -> Option<PlanUsageWindow> {
    let remaining = bucket.get("remaining_fraction")?.as_f64().filter(|f| f.is_finite())?;
    Some(PlanUsageWindow {
        percent: (1.0 - remaining.clamp(0.0, 1.0)) * 100.0,
        resets_at: bucket
            .get("reset_time")
            .and_then(Value::as_str)
            .and_then(js::date_parse)
            .map(Int),
    })
}

fn group_of(g: &Value) -> Option<AntigravityUsageGroup> {
    let name = js::trim(g.get("name")?.as_str()?);
    if name.is_empty() {
        return None;
    }
    let mut group = AntigravityUsageGroup {
        name: cut(name),
        models: models_of(g.get("description").and_then(Value::as_str)),
        five_hour: None,
        weekly: None,
    };
    for b in g.get("buckets").and_then(Value::as_array).into_iter().flatten() {
        let slot = match b.get("window").and_then(Value::as_str) {
            Some("5h") => &mut group.five_hour,
            Some("weekly") => &mut group.weekly,
            _ => continue,
        };
        if slot.is_none() {
            *slot = window_of(b);
        }
    }
    (group.five_hour.is_some() || group.weekly.is_some()).then_some(group)
}

/// The groups in what `agy usage --json` printed: none when it is not that JSON.
pub fn usage_of(stdout: &str, now: i64) -> AntigravityUsage {
    let groups = serde_json::from_str::<Value>(stdout)
        .ok()
        .as_ref()
        .and_then(|v| v.pointer("/command/data/groups")?.as_array().cloned())
        .unwrap_or_default();
    AntigravityUsage {
        at: Int(now),
        groups: groups.iter().filter_map(group_of).take(GROUPS).collect(),
    }
}

/// What agy last told of each account, by account id (accounts.rs).
pub struct AgyUsageCache {
    /// The time now, in ms (the tests set it).
    now: fn() -> i64,
    last: Mutex<HashMap<String, AntigravityUsage>>,
}

impl Default for AgyUsageCache {
    fn default() -> Self {
        AgyUsageCache {
            now: now_ms,
            last: Mutex::new(HashMap::new()),
        }
    }
}

impl AgyUsageCache {
    /// The limits of the account `account`: those told within KEEP_MS, else those `agy` (what `agy usage --json`
    /// printed, or why it printed nothing) tells now.
    pub async fn read(&self, account: &str, agy: impl Future<Output = Result<String, String>>) -> AntigravityUsage {
        let now = self.now;
        if let Some(last) = self.last.lock().unwrap().get(account)
            && now() - last.at.0 < KEEP_MS
        {
            return last.clone();
        }
        let usage = match agy.await {
            Ok(out) => usage_of(&out, now()),
            Err(why) => {
                log!(
                    "agy did not tell the usage limits of the account {account} {why}",
                    why = aside(&why)
                );
                usage_of("", now())
            }
        };
        self.last.lock().unwrap().insert(account.to_string(), usage.clone());
        usage
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// What agy 1.6.0 printed, but for the words of the reply.
    fn printed() -> String {
        json!({
            "status": "SUCCESS",
            "response": "Gemini Models\tWeekly Limit Remaining\t64%\t2026-12-20T10:53:03Z\n",
            "command": { "name": "usage", "data": {
                "description": "Within each group, models share a weekly limit and a 5-hour limit.",
                "groups": [
                    {
                        "name": "Gemini Models",
                        "description": "Models within this group: Gemini 4 Neon, Gemini 4 Carbon, Orchestrator (Neon)",
                        "buckets": [
                            { "id": "gemini-weekly", "window": "weekly", "remaining_fraction": 0.64,
                              "reset_time": "2026-12-20T10:53:03Z" },
                            { "id": "gemini-5h", "window": "5h", "remaining_fraction": 0.9,
                              "reset_time": "2026-12-18T17:43:15Z" }
                        ]
                    },
                    {
                        "name": "Claude and GPT models",
                        "description": "Models within this group: Claude Opus 5.5, Claude Sonnet 5.5",
                        "buckets": [
                            { "id": "3p-weekly", "window": "weekly", "remaining_fraction": 1 },
                            { "id": "3p-5h", "window": "5h", "remaining_fraction": 1 }
                        ]
                    }
                ]
            }}
        })
        .to_string()
    }

    #[test]
    fn usage_of_reads_each_group_s_windows_as_the_share_used() {
        let u = usage_of(&printed(), 7);
        assert_eq!(u.at, Int(7));
        let names: Vec<&str> = u.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["Gemini Models", "Claude and GPT models"]);
        let gemini = &u.groups[0];
        assert_eq!(
            gemini.models,
            ["Gemini 4 Neon", "Gemini 4 Carbon", "Orchestrator (Neon)"]
        );
        let five = gemini.five_hour.as_ref().unwrap();
        assert!((five.percent - 10.0).abs() < 1e-9);
        assert_eq!(five.resets_at, js::date_parse("2026-12-18T17:43:15Z").map(Int));
        let week = gemini.weekly.as_ref().unwrap();
        assert!((week.percent - 36.0).abs() < 1e-9);
        // A bucket without reset_time: no time.
        let other = &u.groups[1];
        assert_eq!(other.models, ["Claude Opus 5.5", "Claude Sonnet 5.5"]);
        assert_eq!(
            other.weekly,
            Some(PlanUsageWindow {
                percent: 0.0,
                resets_at: None
            })
        );
    }

    #[test]
    fn usage_of_leaves_out_what_it_cannot_read() {
        // Not the JSON (agy not logged in prints an error on stderr, nothing on stdout).
        assert!(usage_of("", 1).groups.is_empty());
        assert!(usage_of("Error: Please sign in", 1).groups.is_empty());
        assert!(usage_of(&json!({"status": "SUCCESS"}).to_string(), 1).groups.is_empty());
        let out = json!({"command": {"data": {"groups": [
            // No name, no limit it knows, a fraction that is not a number: left out.
            { "buckets": [{ "window": "5h", "remaining_fraction": 0.5 }] },
            { "name": "Other", "buckets": [{ "window": "monthly", "remaining_fraction": 0.5 }] },
            { "name": "Odd", "buckets": [{ "window": "5h", "remaining_fraction": "half" }] },
            // No description: no models. A fraction outside 0-1 is kept to it.
            { "name": "Kept", "buckets": [{ "window": "weekly", "remaining_fraction": 1.5 }] },
        ]}}});
        let u = usage_of(&out.to_string(), 1);
        assert_eq!(u.groups.len(), 1);
        assert_eq!(u.groups[0].name, "Kept");
        assert!(u.groups[0].models.is_empty() && u.groups[0].five_hour.is_none());
        assert_eq!(u.groups[0].weekly.as_ref().unwrap().percent, 0.0);
        // Kept to what the Gasho server passes on.
        let long = "あ".repeat(100);
        let many: Vec<String> = (0..60).map(|n| format!("M{n}")).collect();
        let group = json!({ "name": long, "description": format!("Models: {}", many.join(", ")),
                            "buckets": [{ "window": "5h", "remaining_fraction": 0.5 }] });
        let out = json!({"command": {"data": {"groups": vec![group; 25]}}});
        let u = usage_of(&out.to_string(), 1);
        assert_eq!(u.groups.len(), GROUPS);
        assert_eq!(u.groups[0].name.encode_utf16().count(), NAME_UNITS);
        assert_eq!(u.groups[0].models.len(), MODELS);
    }

    #[tokio::test]
    async fn the_cache_tells_again_what_agy_told_within_keep_ms_for_each_account() {
        static NOW: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1_000);
        let cache = AgyUsageCache {
            now: || NOW.load(std::sync::atomic::Ordering::SeqCst),
            ..AgyUsageCache::default()
        };
        let first = cache.read("home", async { Ok(printed()) }).await;
        assert_eq!(first.groups.len(), 2);
        // Within KEEP_MS agy is not run again.
        NOW.store(1_000 + KEEP_MS - 1, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(cache.read("home", async { Err("agy ran again".into()) }).await, first);
        // Another account is its own; agy failing is no groups, not an error.
        let other = cache.read("other", async { Err("Error: Please sign in".into()) }).await;
        assert!(other.groups.is_empty());
        // Then it is read anew.
        NOW.store(1_000 + KEEP_MS, std::sync::atomic::Ordering::SeqCst);
        assert!(cache.read("home", async { Err("gone".into()) }).await.groups.is_empty());
    }
}
