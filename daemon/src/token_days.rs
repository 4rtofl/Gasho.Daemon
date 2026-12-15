// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The tokens used per day (token-days.ts), kept in token-days.json in gasho-daemon's state folder: the home screen's
// heatmap looks back a year, further than transcripts are read for, and a session's days stay after the session is
// removed. Each session's day holds what its transcripts add up to, so reading them again after a restart replaces
// the value and counts nothing twice. When each fork was made is kept beside them, in token-forks.json: a fork opened
// again after it was removed has no other record of it, and its transcript starts with a copy of the conversation it
// was forked from. Both files are written as the TypeScript gasho-daemon writes them, and read by it.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gasho_protocol::{Int, TokenDay};
use indexmap::IndexMap;
use serde_json::{Map, Value};

use crate::log;
use crate::util::{iso_time, now_ms};

const DAY: i64 = 86_400_000;
/// Japan Standard Time, whatever the time zone of the working server or the browser.
const JST: i64 = 9 * 3_600_000;
/// The days kept and sent: the 53 weeks that the heatmap can show.
pub const TOKEN_DAYS: i64 = 371;

/// The day (YYYY-MM-DD, Japan Standard Time) that a moment falls on.
pub fn token_day_of(at: i64) -> String {
    iso_time(at + JST)[..10].to_string()
}

/// The first day of the last year: the oldest one kept and sent.
pub fn first_day(now: i64) -> String {
    token_day_of(now - (TOKEN_DAYS - 1) * DAY)
}

pub struct TokenDays {
    file: PathBuf,
    forks_file: PathBuf,
    sessions: IndexMap<String, IndexMap<String, i64>>,
    forks: IndexMap<String, i64>,
    /// The days whose total changed since they were last taken.
    changed: BTreeSet<String>,
    unsaved: bool,
}

/// A number of the files that the TypeScript gasho-daemon keeps: finite and above 0, as an integer.
fn positive(v: &Value) -> Option<i64> {
    v.as_f64().filter(|n| n.is_finite() && *n > 0.0)?;
    Int::from_json(v).map(|i| i.0)
}

fn read_object(file: &Path) -> Option<Map<String, Value>> {
    let text = std::fs::read_to_string(file).ok()?;
    match serde_json::from_str(&text).ok()? {
        Value::Object(o) => Some(o),
        _ => None,
    }
}

impl TokenDays {
    pub fn new(file: PathBuf) -> Self {
        let forks_file = file.parent().unwrap_or(Path::new("/")).join("token-forks.json");
        TokenDays {
            file,
            forks_file,
            sessions: IndexMap::new(),
            forks: IndexMap::new(),
            changed: BTreeSet::new(),
            unsaved: false,
        }
    }

    pub fn load(&mut self) {
        if let Some(saved) = read_object(&self.forks_file) {
            for (id, at) in saved {
                if let Some(at) = positive(&at) {
                    self.forks.insert(id, at);
                }
            }
        }
        let Some(saved) = read_object(&self.file) else { return };
        for (id, days) in saved {
            let Value::Object(days) = days else { continue };
            let kept: IndexMap<String, i64> = days
                .into_iter()
                .filter_map(|(d, t)| positive(&t).map(|t| (d, t)))
                .collect();
            if !kept.is_empty() {
                self.sessions.insert(id, kept);
            }
        }
    }

    /// The session is a fork made at `at`: replies in its transcript from before then are not its own.
    pub fn remember_fork(&mut self, session_id: &str, at: i64) {
        if self.forks.get(session_id) == Some(&at) {
            return;
        }
        self.forks.insert(session_id.into(), at);
        self.unsaved = true;
    }

    /// When the session was forked, if it is a fork.
    pub fn forked_at(&self, session_id: &str) -> Option<i64> {
        self.forks.get(session_id).copied()
    }

    /// What a session's transcripts add up to, per day. A day they no longer have keeps the value it had.
    pub fn record(&mut self, session_id: &str, days: &IndexMap<String, i64>, now: i64) {
        let first = first_day(now);
        for (day, tokens) in days {
            if *day < first || self.sessions.get(session_id).and_then(|m| m.get(day)) == Some(tokens) {
                continue;
            }
            self.sessions
                .entry(session_id.into())
                .or_default()
                .insert(day.clone(), *tokens);
            self.changed.insert(day.clone());
            self.unsaved = true;
        }
    }

    /// What has been recorded for a session, per day.
    pub fn of(&self, session_id: &str) -> IndexMap<String, i64> {
        self.sessions.get(session_id).cloned().unwrap_or_default()
    }

    fn total(&self, day: &str) -> i64 {
        self.sessions.values().map(|d| d.get(day).copied().unwrap_or(0)).sum()
    }

    /// Every day of the last year with its total, oldest first. What had changed counts as told.
    pub fn all(&mut self, now: i64) -> Vec<TokenDay> {
        self.changed.clear();
        let first = first_day(now);
        let days: BTreeSet<&String> = self
            .sessions
            .values()
            .flat_map(|d| d.keys())
            .filter(|d| **d >= first)
            .collect();
        days.into_iter()
            .map(|d| TokenDay((d.clone(), Int(self.total(d)))))
            .collect()
    }

    /// The days whose total changed since the last call, oldest first.
    pub fn take_changed(&mut self) -> Vec<TokenDay> {
        let changed = std::mem::take(&mut self.changed);
        changed
            .into_iter()
            .map(|d| TokenDay((d.clone(), Int(self.total(&d)))))
            .collect()
    }

    /// Writes what changed, leaving out the days too old to be shown; a failure is tried again the next time.
    pub fn save(&mut self, now: i64) {
        if !self.unsaved {
            return;
        }
        self.unsaved = false;
        let first = first_day(now);
        for days in self.sessions.values_mut() {
            days.retain(|d, _| *d >= first);
        }
        self.sessions.retain(|_, days| !days.is_empty());
        // What a fork copied is older than the fork: once that is too old to be shown, it can no longer be counted
        // twice.
        self.forks.retain(|_, at| token_day_of(*at) >= first);
        let sessions: Map<String, Value> = self
            .sessions
            .iter()
            .map(|(id, days)| {
                (
                    id.clone(),
                    Value::Object(days.iter().map(|(d, t)| (d.clone(), Value::from(*t))).collect()),
                )
            })
            .collect();
        let forks: Map<String, Value> = self
            .forks
            .iter()
            .map(|(id, at)| (id.clone(), Value::from(*at)))
            .collect();
        let json = Value::Object(sessions).to_string();
        let forks = Value::Object(forks).to_string();
        if let Err(e) = write_both(&self.file, &json, &self.forks_file, &forks) {
            self.unsaved = true;
            log!("could not save the tokens per day {e}");
        }
    }

    /// Saves at the time it is now.
    pub fn save_now(&mut self) {
        self.save(now_ms());
    }
}

fn write_both(file: &Path, json: &str, forks_file: &Path, forks: &str) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if let Some(dir) = file.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    for (file, text) in [(forks_file, forks), (file, json)] {
        let mut tmp = file.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?;
            f.write_all(text.as_bytes())?;
        }
        std::fs::rename(&tmp, file)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::js::date_parse;

    fn now() -> i64 {
        date_parse("2026-11-18T03:00:00Z").unwrap()
    }

    fn days(v: &[(&str, i64)]) -> IndexMap<String, i64> {
        v.iter().map(|(d, t)| (d.to_string(), *t)).collect()
    }

    fn pairs(v: Vec<TokenDay>) -> Vec<(String, i64)> {
        v.into_iter().map(|TokenDay((d, t))| (d, t.0)).collect()
    }

    #[test]
    fn the_day_is_that_of_japan() {
        assert_eq!(
            token_day_of(date_parse("2026-11-17T14:59:59.999Z").unwrap()),
            "2026-11-17"
        );
        assert_eq!(token_day_of(date_parse("2026-11-17T15:00:00Z").unwrap()), "2026-11-18");
    }

    #[test]
    fn reading_again_replaces_and_sessions_add_up() {
        let mut d = TokenDays::new("/nonexistent/token-days.json".into());
        d.record("a", &days(&[("2026-11-18", 10)]), now());
        d.record("a", &days(&[("2026-11-18", 10)]), now());
        d.record("b", &days(&[("2026-11-18", 5)]), now());
        assert_eq!(pairs(d.take_changed()), [("2026-11-18".into(), 15)]);
        d.record("a", &days(&[("2026-11-18", 10)]), now());
        assert_eq!(pairs(d.take_changed()), []);
        d.record("a", &days(&[("2026-11-18", 12)]), now());
        assert_eq!(pairs(d.take_changed()), [("2026-11-18".into(), 17)]);
    }

    // tokens.test.ts:175
    #[test]
    fn days_stay_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("token-days.json");
        let mut before = TokenDays::new(file.clone());
        before.record("removed", &days(&[("2026-11-10", 40)]), now());
        before.record("kept", &days(&[("2026-11-18", 7)]), now());
        before.save(now());
        // The file as the TypeScript gasho-daemon writes it.
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            r#"{"removed":{"2026-11-10":40},"kept":{"2026-11-18":7}}"#
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("token-forks.json")).unwrap(),
            "{}"
        );
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);

        let mut after = TokenDays::new(file);
        after.load();
        after.record("kept", &days(&[("2026-11-18", 9)]), now());
        assert_eq!(
            pairs(after.all(now())),
            [("2026-11-10".into(), 40), ("2026-11-18".into(), 9)]
        );
        assert_eq!(pairs(after.take_changed()), []);
    }

    #[test]
    fn only_the_last_371_days() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("token-days.json");
        let mut d = TokenDays::new(file.clone());
        d.record("a", &days(&[("2025-11-12", 1), ("2025-11-13", 2)]), now());
        assert_eq!(pairs(d.all(now())), [("2025-11-13".into(), 2)]);
        d.save(date_parse("2026-11-19T03:00:00Z").unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{}");
    }

    // tokens.test.ts:201
    #[test]
    fn forks_stay_until_too_old() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("token-days.json");
        let mut before = TokenDays::new(file.clone());
        before.remember_fork("recent", now() - 1000);
        before.remember_fork("old", date_parse("2025-11-12T03:00:00Z").unwrap());
        before.save(now());
        let mut after = TokenDays::new(file);
        after.load();
        assert_eq!(after.forked_at("recent"), Some(now() - 1000));
        assert_eq!(after.forked_at("old"), None);
        assert_eq!(after.forked_at("other"), None);
    }

    #[test]
    fn reads_what_the_typescript_one_wrote() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("token-days.json");
        // As token-days.ts writes them; values that are not counts are left out.
        std::fs::write(
            &file,
            r#"{"a":{"2026-11-17":16,"2026-11-18":26},"b":{"2026-11-18":3,"2026-11-16":0,"x":"y"},"c":5,"d":{}}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("token-forks.json"),
            r#"{"f":1795398000000,"g":-1,"h":"x"}"#,
        )
        .unwrap();
        let mut d = TokenDays::new(file.clone());
        d.load();
        assert_eq!(
            pairs(d.all(now())),
            [("2026-11-17".into(), 16), ("2026-11-18".into(), 29)]
        );
        assert_eq!(d.forked_at("f"), Some(1_795_398_000_000));
        assert_eq!(d.forked_at("g"), None);
        d.record("a", &days(&[("2026-11-18", 27)]), now());
        d.save(now());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            r#"{"a":{"2026-11-17":16,"2026-11-18":27},"b":{"2026-11-18":3}}"#
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("token-forks.json")).unwrap(),
            r#"{"f":1795398000000}"#
        );
    }
}
