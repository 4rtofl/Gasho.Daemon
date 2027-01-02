// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Reads the events of a repository on GitHub with gh's GraphQL (with gh's own login): the reviews and comments of the
// issues and pull requests updated since a time, the reviews requested of people on those pull requests, and the checks
// of the open pull requests' head commits. One call of gh for a repository each time.
use std::time::Duration;

use serde_json::Value;

use super::{Event, Kind};
use crate::util::iso_time;

/// The issues and pull requests a read lists, and the reviews and comments of each (the latest).
const PAGE: usize = 50;
const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_OUTPUT: usize = 32 * 1024 * 1024;

const QUERY: &str = "query($updated: String!, $open: String!, $withUpdated: Boolean!, $withOpen: Boolean!, $withRequests: Boolean!) {
  viewer @include(if: $withRequests) { login }
  updated: search(query: $updated, type: ISSUE, first: 50) @include(if: $withUpdated) {
    nodes {
      __typename
      ... on PullRequest {
        number title url updatedAt headRefName isCrossRepository authorAssociation
        reviews(last: 20) { nodes { id url state body submittedAt author { login } authorAssociation } }
        comments(last: 20) { nodes { id url body createdAt author { login } authorAssociation } }
        author @include(if: $withRequests) { login }
        timelineItems(itemTypes: [REVIEW_REQUESTED_EVENT], last: 20) @include(if: $withRequests) {
          nodes { ... on ReviewRequestedEvent { id createdAt requestedReviewer { __typename ... on User { login } } } }
        }
      }
      ... on Issue {
        number title url updatedAt authorAssociation
        comments(last: 20) { nodes { id url body createdAt author { login } authorAssociation } }
      }
    }
  }
  open: search(query: $open, type: ISSUE, first: 50) @include(if: $withOpen) {
    nodes {
      ... on PullRequest {
        number title url headRefName isCrossRepository author { login } authorAssociation
        commits(last: 1) { nodes { commit { oid statusCheckRollup { state
          contexts(first: 100) { nodes { __typename ... on CheckRun { completedAt } ... on StatusContext { createdAt } } }
        } } } }
      }
    }
  }
}";

/// What a read found.
#[derive(Debug, Default, PartialEq)]
pub struct Read {
    pub events: Vec<Event>,
    /// Where the next read of updates begins: this read's start, or, when it listed a whole page, after the last one
    /// it listed (the rest come next time).
    pub until: i64,
}

/// A time as GitHub's search takes it ("2026-12-10T01:02:03Z").
fn search_time(ms: i64) -> String {
    let iso = iso_time(ms);
    format!("{}Z", &iso[..19])
}

/// What a read of a repository reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wants {
    /// The issues and pull requests updated: their reviews and comments.
    pub updates: bool,
    /// The open pull requests' checks.
    pub checks: bool,
    /// The reviews requested on the pull requests updated, and who gh is logged in as (also reads the updates).
    pub requests: bool,
}

/// The arguments of gh for a read of `repo` from `since`, of what `wants` says.
pub fn args(repo: &str, since: i64, wants: Wants) -> Vec<String> {
    let s = |x: &str| x.to_string();
    vec![
        s("api"),
        s("graphql"),
        s("-f"),
        format!("query={QUERY}"),
        s("-f"),
        format!("updated=repo:{repo} updated:>={} sort:updated-asc", search_time(since)),
        s("-f"),
        format!("open=repo:{repo} is:pr is:open sort:updated-desc"),
        s("-F"),
        format!("withUpdated={}", wants.updates || wants.requests),
        s("-F"),
        format!("withOpen={}", wants.checks),
        s("-F"),
        format!("withRequests={}", wants.requests),
    ]
}

/// Reads `repo` with gh (`gh`: its path), from `since`; `now` is when the read began.
pub async fn read(gh: &str, repo: &str, since: i64, now: i64, wants: Wants) -> Result<Read, String> {
    let out = crate::github::exec(gh, &args(repo, since, wants), TIMEOUT, MAX_OUTPUT)
        .await
        .map_err(|e| {
            let said = e.stderr.trim();
            if said.is_empty() { e.message } else { said.to_string() }
        })?;
    let v: Value = serde_json::from_str(&out.stdout).map_err(|e| format!("gh の答えを読めません：{e}"))?;
    if let Some(errors) = v.get("errors").and_then(Value::as_array).filter(|e| !e.is_empty()) {
        let said: Vec<&str> = errors.iter().filter_map(|e| e.get("message")?.as_str()).collect();
        return Err(said.join(" / "));
    }
    let data = v.get("data").ok_or("gh の答えに data がありません")?;
    Ok(read_of(data, repo, now))
}

fn str_at<'v>(v: &'v Value, k: &str) -> Option<&'v str> {
    v.get(k).and_then(Value::as_str)
}

fn string_at(v: &Value, k: &str) -> Option<String> {
    str_at(v, k).map(String::from)
}

fn nodes(v: Option<&Value>) -> impl Iterator<Item = &Value> {
    v.and_then(|c| c.get("nodes"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|n| n.is_object())
}

fn ms_at(v: &Value, k: &str) -> Option<i64> {
    str_at(v, k).and_then(crate::js::date_parse)
}

/// The events in what GitHub answered (`data`) for `repo`; `now` is when the read began.
pub fn read_of(data: &Value, repo: &str, now: i64) -> Read {
    let mut events = Vec::new();
    let viewer = data.get("viewer").and_then(|v| string_at(v, "login"));
    let updated: Vec<&Value> = nodes(data.get("updated")).collect();
    for n in &updated {
        let pr = str_at(n, "__typename") == Some("PullRequest");
        let base = Event {
            repo: Some(repo.to_string()),
            number: n.get("number").and_then(Value::as_i64),
            title: string_at(n, "title"),
            url: string_at(n, "url"),
            branch: if pr { string_at(n, "headRefName") } else { None },
            pr,
            fork: n.get("isCrossRepository") == Some(&Value::Bool(true)),
            title_relation: string_at(n, "authorAssociation"),
            ..Event::default()
        };
        for r in nodes(n.get("reviews")) {
            // A review still pending has not been submitted.
            let (Some(id), Some(at), Some(state)) = (str_at(r, "id"), ms_at(r, "submittedAt"), str_at(r, "state"))
            else {
                continue;
            };
            if state == "PENDING" {
                continue;
            }
            events.push(Event {
                key: format!("review:{id}"),
                kind: Kind::Review,
                at,
                url: string_at(r, "url").or(base.url.clone()),
                author: r.get("author").and_then(|a| string_at(a, "login")),
                relation: string_at(r, "authorAssociation"),
                state: Some(state.to_ascii_lowercase()),
                body: string_at(r, "body"),
                ..base.clone()
            });
        }
        for c in nodes(n.get("comments")) {
            let (Some(id), Some(at)) = (str_at(c, "id"), ms_at(c, "createdAt")) else {
                continue;
            };
            events.push(Event {
                key: format!("comment:{id}"),
                kind: Kind::Comment,
                at,
                url: string_at(c, "url").or(base.url.clone()),
                author: c.get("author").and_then(|a| string_at(a, "login")),
                relation: string_at(c, "authorAssociation"),
                body: string_at(c, "body"),
                ..base.clone()
            });
        }
        // A review requested of a person (one of a team has no login), each time it is requested.
        for q in nodes(n.get("timelineItems")) {
            let reviewer = q.get("requestedReviewer").and_then(|r| string_at(r, "login"));
            let (Some(id), Some(at), Some(reviewer)) = (str_at(q, "id"), ms_at(q, "createdAt"), reviewer) else {
                continue;
            };
            events.push(Event {
                key: format!("review-request:{id}"),
                kind: Kind::ReviewRequest,
                at,
                author: n.get("author").and_then(|a| string_at(a, "login")),
                // As with `author`: the one who opened the pull request.
                relation: string_at(n, "authorAssociation"),
                reviewer: Some(reviewer),
                viewer: viewer.clone(),
                ..base.clone()
            });
        }
    }
    for n in nodes(data.get("open")) {
        let Some(number) = n.get("number").and_then(Value::as_i64) else {
            continue;
        };
        for c in nodes(n.get("commits")) {
            let Some(commit) = c.get("commit") else { continue };
            let rollup = commit.get("statusCheckRollup");
            let state = match rollup.and_then(|r| str_at(r, "state")) {
                Some("SUCCESS") => "success",
                Some("FAILURE" | "ERROR") => "failure",
                // Still running (PENDING, EXPECTED), or none at all.
                _ => continue,
            };
            let ended = nodes(rollup.and_then(|r| r.get("contexts")))
                .filter_map(|x| ms_at(x, "completedAt").or_else(|| ms_at(x, "createdAt")))
                .max();
            let (Some(at), Some(oid)) = (ended, str_at(commit, "oid")) else {
                continue;
            };
            events.push(Event {
                key: format!("checks:{}#{number}@{oid}:{state}", repo.to_ascii_lowercase()),
                kind: Kind::Checks,
                at,
                repo: Some(repo.to_string()),
                number: Some(number),
                title: string_at(n, "title"),
                url: string_at(n, "url"),
                state: Some(state.to_string()),
                branch: string_at(n, "headRefName"),
                pr: true,
                fork: n.get("isCrossRepository") == Some(&Value::Bool(true)),
                author: n.get("author").and_then(|a| string_at(a, "login")),
                relation: string_at(n, "authorAssociation"),
                title_relation: string_at(n, "authorAssociation"),
                ..Event::default()
            });
        }
    }
    let until = if updated.len() >= PAGE {
        updated
            .last()
            .and_then(|n| ms_at(n, "updatedAt"))
            .map_or(now, |t| t + super::OVERLAP_MS)
    } else {
        now
    };
    events.sort_by_key(|e| e.at);
    Read { events, until }
}
