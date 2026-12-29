// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The usage limits of the agents' plans, as the orchestration goes by them (4rtofl/Gasho.Epic#1737): which models each
// window of a plan is the limit of, whether a turn stopped at one, and how it is told. A turn is taken to have stopped
// at a limit only by what its agent says of nothing else: too many requests at a time and an overloaded model end by
// themselves, and are failures like any other.
use gasho_protocol::{
    AgentKind, AntigravityUsage, CodexLimits, Int, OrchestrationLimit, OrchestrationLimitKind,
    OrchestrationLimitWindow, OrchestrationModel, PlanUsage, PlanUsageWindow,
};
use serde_json::Value;

use super::access::name_of;

const FIVE_HOURS: i64 = 5 * 60;
const WEEK: i64 = 7 * 24 * 60;
/// A window that a turn stopped at was used up to this share at least when it was read: it may have been read a little
/// before, and is told rounded.
const SPENT: f64 = 95.0;

/// The models that a window is the limit of.
#[derive(Clone, Debug, PartialEq)]
pub enum Models {
    All,
    /// Those with this word in their name ("Opus").
    Family(String),
    /// Those called one of these.
    Named(Vec<String>),
}

impl Models {
    /// Whether the model `id`, shown as `name`, is one of them.
    pub fn have(&self, id: &str, name: &str) -> bool {
        let (id, name) = (id.to_lowercase(), name.to_lowercase());
        match self {
            Models::All => true,
            Models::Family(word) => {
                let word = word.to_lowercase();
                id.contains(&word) || name.contains(&word)
            }
            Models::Named(names) => names.iter().map(|n| n.to_lowercase()).any(|n| n == id || n == name),
        }
    }
}

/// One of the usage limits of a plan, as far as its agent told it.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub models: Models,
    pub minutes: Option<i64>,
    /// The model or the group of models it is the limit of, as the agent names it.
    pub name: Option<String>,
    /// The share used.
    pub percent: Option<f64>,
    /// When it can be used again (ms).
    pub resets_at: Option<i64>,
}

impl Window {
    fn read(models: Models, name: Option<&str>, minutes: i64, w: &PlanUsageWindow) -> Window {
        Window {
            models,
            minutes: Some(minutes),
            name: name.map(String::from),
            percent: Some(w.percent),
            resets_at: w.resets_at.map(|t| t.0),
        }
    }

    /// Whether nothing of it is left, as it was read.
    pub fn used_up(&self) -> bool {
        self.percent.is_some_and(|p| p >= 100.0)
    }

    pub fn told(&self, agent: AgentKind, account: &str, kind: OrchestrationLimitKind) -> OrchestrationLimit {
        OrchestrationLimit {
            agent,
            account: Some(account.into()),
            window: OrchestrationLimitWindow {
                minutes: self.minutes.map(Int),
                name: self.name.clone(),
            },
            kind,
            percent: self.percent,
            resets_at: self.resets_at.map(Int),
        }
    }
}

pub fn windows_of_claude(u: &PlanUsage) -> Vec<Window> {
    let family = |name: &str| Models::Family(name.into());
    let all = [(&u.five_hour, FIVE_HOURS), (&u.seven_day, WEEK)];
    let all = all
        .into_iter()
        .filter_map(|(w, minutes)| Some(Window::read(Models::All, None, minutes, w.as_ref()?)));
    let sonnet = u.seven_day_sonnet.iter();
    let sonnet = sonnet.map(|w| Window::read(family("Sonnet"), Some("Sonnet"), WEEK, w));
    // Claude Code does not tell how long the limit of one model is.
    let models = u.models.iter().map(|m| Window {
        models: family(&m.name),
        minutes: None,
        name: Some(m.name.clone()),
        percent: Some(m.percent),
        resets_at: m.resets_at.map(|t| t.0),
    });
    all.chain(sonnet).chain(models).collect()
}

pub fn windows_of_codex(l: &CodexLimits) -> Vec<Window> {
    let windows = [&l.primary, &l.secondary].into_iter().flatten();
    windows
        .map(|w| Window {
            models: Models::All,
            minutes: w.minutes.map(|m| m.0),
            name: None,
            percent: Some(w.percent),
            resets_at: w.resets_at.map(|t| t.0),
        })
        .collect()
}

pub fn windows_of_antigravity(u: &AntigravityUsage) -> Vec<Window> {
    let of_group = u.groups.iter().flat_map(|g| {
        [(&g.five_hour, FIVE_HOURS), (&g.weekly, WEEK)]
            .into_iter()
            .filter_map(|(w, minutes)| {
                let models = Models::Named(g.models.clone());
                Some(Window::read(models, Some(&g.name), minutes, w.as_ref()?))
            })
    });
    of_group.collect()
}

/// The window among `windows` that the model `id`, shown as `name`, is to be spared for: used up to `from` percent or
/// beyond, and not reset since it was read. Of several, one used up goes first, then the one that is reset last.
pub fn near<'a>(windows: &'a [Window], id: &str, name: &str, from: f64, now: i64) -> Option<&'a Window> {
    windows
        .iter()
        .filter(|w| w.models.have(id, name))
        .filter(|w| w.percent.is_some_and(|p| p >= from) && w.resets_at.is_none_or(|t| t > now))
        .max_by_key(|w| (w.used_up(), w.resets_at))
}

/// What an agent said of the limit that a turn stopped at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hit {
    /// None when it does not say which.
    pub window: Option<Window>,
    pub resets_at: Option<i64>,
}

impl Hit {
    /// The window that the model `id` of `agent`, shown as `name`, stopped at, by what the plan's limits were read as
    /// just after.
    pub fn window_in(self, read: &[Window], agent: AgentKind, id: &str, name: &str) -> Window {
        let window = match self.window {
            Some(w) => {
                let same = read.iter().find(|r| r.models == w.models && r.minutes == w.minutes);
                Window {
                    percent: same.and_then(|r| r.percent),
                    ..w
                }
            }
            None => {
                let spent = read.iter().filter(|w| w.models.have(id, name));
                let spent = spent.filter(|w| w.percent.is_some_and(|p| p >= SPENT));
                spent.max_by_key(|w| w.resets_at).cloned().unwrap_or(Window {
                    // Each of Codex's limits is of all of its models.
                    models: match agent {
                        AgentKind::Codex => Models::All,
                        _ => Models::Named(vec![id.into(), name.into()]),
                    },
                    minutes: None,
                    name: None,
                    percent: None,
                    resets_at: None,
                })
            }
        };
        Window {
            resets_at: self.resets_at.or(window.resets_at),
            ..window
        }
    }
}

/// The error that the last turn of a session of Claude Code ended with, as its transcript (`tail`, the end of it) has
/// it; none when it did not end with one, or that is not written yet.
pub fn claude_error(tail: &str) -> Option<Value> {
    let set = |v: &Value, k: &str| v.get(k) == Some(&Value::Bool(true));
    let said = |v: &Value| {
        matches!(v.get("type").and_then(Value::as_str), Some("user" | "assistant"))
            && !set(v, "isSidechain")
            && !set(v, "isMeta")
    };
    let mut lines = tail.lines().rev().filter_map(|l| serde_json::from_str(l).ok());
    lines.find(said).filter(|v| set(v, "isApiErrorMessage"))
}

/// The usage limit that `error` (claude_error) is about. Claude Code has the same `error` ("rate_limit") for too many
/// requests at a time, which it says is no limit of the plan ("not your usage limit").
pub fn claude_hit(error: &Value) -> Option<Hit> {
    let text = error.pointer("/message/content/0/text").and_then(Value::as_str);
    let of_plan = error.get("apiError").and_then(Value::as_str) == Some("usage_limit_reached")
        || (error.get("error").and_then(Value::as_str) == Some("rate_limit")
            && text.is_some_and(|t| t.starts_with("You've hit your ") && t.contains(" limit")));
    if !of_plan {
        return None;
    }
    let info = error.pointer("/apiErrorParams/rate_limit_info");
    let resets_at = info.and_then(|i| i.get("resetsAt")).and_then(Value::as_i64);
    let resets_at = resets_at.map(|s| s * 1000);
    let kind = info.and_then(|i| i.get("rateLimitType")).and_then(Value::as_str);
    let window = |family: Option<&str>, minutes: i64| Window {
        models: family.map_or(Models::All, |f| Models::Family(f.into())),
        minutes: Some(minutes),
        name: family.map(String::from),
        percent: None,
        resets_at,
    };
    let window = match kind {
        Some("five_hour") => Some(window(None, FIVE_HOURS)),
        Some("seven_day") => Some(window(None, WEEK)),
        Some("seven_day_opus") => Some(window(Some("Opus"), WEEK)),
        Some("seven_day_sonnet") => Some(window(Some("Sonnet"), WEEK)),
        _ => None,
    };
    Some(Hit { window, resets_at })
}

/// Whether Codex ended `turn` (turn/completed's) at a limit of the plan, or at what the person or their organization
/// lets it spend. "rateLimitExceeded" and "serverOverloaded" are others, which pass.
pub fn codex_spent(turn: &Value) -> bool {
    matches!(
        turn.pointer("/error/codexErrorInfo").and_then(Value::as_str),
        Some(
            "usageLimitExceeded"
                | "apiKeySpendLimitExceeded"
                | "projectSpendLimitExceeded"
                | "organizationSpendLimitExceeded"
        )
    )
}

/// codex-acp's code for the same, as the error of session/prompt.
pub const CODEX_ACP_SPENT: i64 = -32003;

/// The usage limit that Qwen Code (0.30.0) stopped at, by its error of session/prompt: it adds `subscriptionQuota` to
/// `data` for the quota of its own plan, and begins with "Quota exhausted: " when the server of its model says that a
/// quota is used up until a time. Neither its code tells it (-32603 is that of any failure, 429 also that of too many
/// requests at a time) nor another error of that server.
pub fn qwen_hit(message: &str, data: Option<&Value>) -> Option<Hit> {
    let of_data = |k: &str| data.and_then(|d| d.get(k));
    if let Some(quota) = of_data("subscriptionQuota") {
        let resets_at = quota.get("resetAt").and_then(Value::as_i64);
        return Some(Hit {
            window: None,
            resets_at: resets_at.map(|s| s * 1000),
        });
    }
    let details = of_data("details").and_then(Value::as_str);
    let says_so = |text: &str| text.starts_with("Quota exhausted: ");
    (says_so(message) || details.is_some_and(says_so)).then(Hit::default)
}

/// The usage limit that agy says a turn stopped at: it ends the turn without an error, with a line of its own at the end
/// of what it said (`said`, at `at`): "⚠ Individual quota reached. … Resets in 4h20m47s." It says "Resource has been
/// exhausted (e.g. check quota)" also while there is quota left.
pub fn antigravity_hit(said: &str, at: i64) -> Option<Hit> {
    let last = said.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    if !(last.starts_with('⚠') && last.contains("quota reached")) {
        return None;
    }
    let left = last.split_once("Resets in ").and_then(|(_, t)| duration_ms(t));
    Some(Hit {
        window: None,
        resets_at: left.map(|ms| at + ms),
    })
}

/// "4h20m47s." as milliseconds.
fn duration_ms(text: &str) -> Option<i64> {
    let (mut total, mut number, mut any) = (0, None::<i64>, false);
    for c in text.chars() {
        if let Some(d) = c.to_digit(10) {
            number = number.unwrap_or(0).checked_mul(10)?.checked_add(d.into());
            continue;
        }
        let unit = match c {
            'd' => 86_400_000,
            'h' => 3_600_000,
            'm' => 60_000,
            's' => 1000,
            _ => break,
        };
        total += number.take()?.checked_mul(unit)?;
        any = true;
    }
    any.then_some(total)
}

/// A model, as the reasons name it.
pub fn called(m: &OrchestrationModel) -> String {
    format!("{} の {}", name_of(m.agent), m.model)
}

/// `limit` in words, for the session that gives the subtasks and for the person.
pub fn reason_of(limit: &OrchestrationLimit) -> String {
    let mut window = name_of(limit.agent).to_string();
    if let Some(n) = &limit.window.name {
        window += &format!(" の {n}");
    }
    window += &match limit.window.minutes.map(|m| m.0) {
        Some(WEEK) => " の週の利用枠".to_string(),
        Some(m) if m % 60 == 0 => format!(" の {} 時間の利用枠", m / 60),
        Some(m) => format!(" の {m} 分の利用枠"),
        None => " の利用枠".into(),
    };
    let how = match (limit.kind, limit.percent) {
        (OrchestrationLimitKind::Near, Some(p)) => format!("{window}を {}% まで使っています", p.floor()),
        (OrchestrationLimitKind::Near, None) => format!("{window}が残りわずかです"),
        _ => format!("{window}の上限に達しています"),
    };
    let resets = limit.resets_at.and_then(|t| local_time(t.0));
    match resets {
        Some(t) => format!("{how}（リセット：{t}）"),
        None => format!("{how}（リセットの時刻は分かりません）"),
    }
}

/// "12/25 21:42", on the clock of the machine.
// libc's time_t is deprecated on musl only to say it will be 64-bit there, as it is on the 64-bit machines it is for.
#[allow(deprecated)]
pub fn local_time(ms: i64) -> Option<String> {
    let secs = ms.div_euclid(1000) as libc::time_t;
    // SAFETY: localtime_r writes into `tm`, which lives on this stack; both pointers are valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut tm) }.is_null() {
        return None;
    }
    Some(format!(
        "{}/{} {}:{:02}",
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min
    ))
}

#[cfg(test)]
mod tests;
