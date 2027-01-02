// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// `gasho-daemon automation` (4rtofl/Gasho.Epic#251): adds, changes, lists, pauses and removes the automations that
// start a session on an event of GitHub, at a time or on a session that stopped (Gasho.Hub's docs/automations.md),
// through the control socket (automation.*), so that the daemon that runs them takes the change at once. A conversation
// does it for the person: the skill manage-gasho-automations (claude-plugin/skills) tells it how. The screens call them
// Reactions (4rtofl/Gasho.Epic#823): one made there is a draft until `edit` gives it its event, folder and prompt.
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::control::{ReadText, Request};
use crate::terminal::BoxFuture;

pub const AUTOMATION_USAGE: &str = "  automation list                                  list the automations as JSON (a draft has \"draft\": true
                                                   and no trigger, folder nor prompt; \"emoji\" is its emoji)
  automation add --name NAME [--emoji EMOJI] --on EVENT [CONDITIONS] (--worktree | --cwd DIR) [--chrome] (--prompt TEXT | --prompt-file FILE | --prompt -)
                                                   add an automation: on EVENT, start a session in the worktree that has
                                                   the pull request's branch, or in the folder of the session that
                                                   stopped (--worktree), or in DIR, and send it the prompt with {number},
                                                   {repo}, {branch}, {url}, {author} and {title} filled in; on session,
                                                   {session} (the id), {cwd} and {title}. EVENT and its CONDITIONS:
                                                     review    [--author LOGIN] [--state approved|changes_requested|commented] [--body TEXT]
                                                     checks    [--conclusion success|failure] [--author LOGIN]
                                                     comment   [--comment-on issue|pr] [--author LOGIN] [--body TEXT]
                                                     schedule  --at HH:MM [--days sun,mon,tue,wed,thu,fri,sat]
                                                     review-request [--reviewer LOGIN|@me] [--author LOGIN]
                                                     session   --in DIR [--state question|ended] [--body TEXT]
                                                   --repo OWNER/NAME: the repository on GitHub (default: the current
                                                   folder's). --body: the text has it in it. review-request: a review
                                                   requested of a person on a pull request, each time it is requested
                                                   (not of a team); --reviewer: of whom (@me: the one gh is logged in
                                                   as), --author: who opened the pull request. session: a session of
                                                   Claude Code that Gasho started in DIR, or below it, stopped, once for
                                                   each question or turn; question: it asks one (session answer answers
                                                   it), ended: its turn ended (not with session wait); --body: in the
                                                   question or the last reply. Not a permission it waits for, nor the
                                                   sessions automations start. --chrome starts the
                                                   session with Claude in Chrome (as session launch --chrome).
                                                   Without --author, an event of GitHub starts it only when it is of the
                                                   repository's people (OWNER, MEMBER, COLLABORATOR); --author: of
                                                   that login, whoever they are. {title}, and {branch} of a fork, are
                                                   put at the end of the text, apart from your words.
                                                   --emoji: one emoji, shown in place of the name. Prints it as JSON,
                                                   with \"runsFor\": whose events start it
  automation edit <ID|NAME> [OPTIONS]              change what the options of add say (an empty value takes a condition
                                                   or the emoji away, --chrome=false takes Claude in Chrome away); it
                                                   starts on the events from then on. A draft (made from Gasho's
                                                   Reactions) is given --on, --worktree or --cwd, and the prompt at
                                                   once: it is a draft no more, and enabled
  automation pause <ID|NAME>                       pause it: it starts nothing until resumed
  automation resume <ID|NAME>                      resume it: it starts on the events from then on
  automation remove <ID|NAME>                      remove it (its runs stay)
  automation runs [<ID|NAME>] [--limit N]          what they started or let pass, the latest first, as JSON";

/// What `gasho-daemon automation` needs: the control socket, the texts, where to print, and the folders.
pub struct AutomationCliIo<'a> {
    pub request: Request<'a>,
    pub read_file: ReadText<'a>,
    pub read_stdin: ReadText<'a>,
    pub out: Box<dyn Fn(&str) + 'a>,
    /// A folder given as an absolute path (`path.resolve`).
    pub resolve: Box<dyn Fn(&str) -> String + 'a>,
    /// The GitHub repository ("owner/name") of the current folder, if it is in one.
    pub here_repo: Box<dyn Fn() -> BoxFuture<'a, Option<String>> + 'a>,
}

const VALUED: [&str; 17] = [
    "--name",
    "--emoji",
    "--on",
    "--repo",
    "--reviewer",
    "--author",
    "--state",
    "--body",
    "--conclusion",
    "--comment-on",
    "--at",
    "--days",
    "--in",
    "--cwd",
    "--prompt",
    "--prompt-file",
    "--limit",
];

/// The options given, and the words that are not options.
#[derive(Default)]
struct Opts {
    values: Map<String, Value>,
    worktree: bool,
    /// --chrome (true), --chrome=true or --chrome=false; None when not given.
    chrome: Option<bool>,
    words: Vec<String>,
}

impl Opts {
    fn parse(args: &[String]) -> Result<Opts, String> {
        let mut o = Opts::default();
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if a == "--worktree" {
                o.worktree = true;
            } else if let Some(v) = a.strip_prefix("--chrome") {
                let v = match v {
                    "" | "=true" => true,
                    "=false" => false,
                    _ => return Err(format!("--chrome takes no value but =true or =false, not {a}")),
                };
                if o.chrome.replace(v).is_some() {
                    return Err("--chrome is given twice".into());
                }
            } else if VALUED.contains(&a.as_str()) {
                let Some(v) = args.get(i + 1) else {
                    return Err(format!("{a} needs a value"));
                };
                if o.values.insert(a[2..].to_string(), json!(v)).is_some() {
                    return Err(format!("{a} is given twice"));
                }
                i += 1;
            } else if a.starts_with("--") {
                return Err(format!("unknown option: {a}\n{}", usage()));
            } else {
                o.words.push(a.clone());
            }
            i += 1;
        }
        Ok(o)
    }

    fn get(&self, k: &str) -> Option<&str> {
        self.values.get(k).and_then(Value::as_str)
    }
}

fn usage() -> String {
    format!("usage: gasho-daemon\n{AUTOMATION_USAGE}")
}

/// The options each event takes, besides --repo (the field each sets in the trigger).
fn conditions(on: &str) -> Option<&'static [(&'static str, &'static str)]> {
    Some(match on {
        "review" => &[("author", "author"), ("state", "state"), ("body", "body")],
        "checks" => &[("conclusion", "conclusion"), ("author", "author")],
        "comment" => &[("comment-on", "on"), ("author", "author"), ("body", "body")],
        "schedule" => &[("at", "at"), ("days", "days")],
        "review-request" => &[("reviewer", "reviewer"), ("author", "author")],
        "session" => &[("in", "in"), ("state", "state"), ("body", "body")],
        _ => return None,
    })
}

const CONDITIONS: [&str; 9] = [
    "author",
    "reviewer",
    "state",
    "body",
    "conclusion",
    "comment-on",
    "at",
    "days",
    "in",
];

const EVENTS: &str = "review, checks, comment, schedule, review-request or session";

/// The trigger's type in the protocol for the word of --on, and back.
fn type_of(on: &str) -> &str {
    match on {
        "review-request" => "reviewRequest",
        on => on,
    }
}

fn on_of(t: &str) -> &str {
    match t {
        "reviewRequest" => "review-request",
        t => t,
    }
}

/// The trigger the options make: from `old` (an automation's, when it is changed) with what they say over it.
async fn trigger_of(o: &Opts, old: Option<&Value>, io: &AutomationCliIo<'_>) -> Result<Value, String> {
    let old_type = old.and_then(|t| t.get("type")).and_then(Value::as_str);
    let on = o
        .get("on")
        .or(old_type.map(on_of))
        .ok_or_else(|| format!("--on is needed ({EVENTS})"))?;
    let fields = conditions(on).ok_or_else(|| format!("--on must be {EVENTS}, not {on}"))?;
    for c in CONDITIONS {
        if o.values.contains_key(c) && !fields.iter().any(|(opt, _)| *opt == c) {
            return Err(format!("--{c} is not a condition of {on}"));
        }
    }
    // The same event keeps its conditions; another starts without them.
    let mut t = match old {
        Some(Value::Object(t)) if old_type == Some(type_of(on)) => t.clone(),
        _ => Map::new(),
    };
    t.insert("type".into(), json!(type_of(on)));
    for (opt, field) in fields {
        match o.get(opt) {
            None => {}
            Some("") => {
                t.remove(*field);
            }
            Some(v) if *field == "days" => {
                t.insert((*field).into(), json!(v.split(',').map(str::trim).collect::<Vec<_>>()));
            }
            Some(v) => {
                t.insert((*field).into(), json!(v));
            }
        }
    }
    if on == "schedule" {
        t.remove("repo");
        if !t.contains_key("at") {
            return Err("schedule needs --at HH:MM".into());
        }
    } else if on == "session" {
        if o.values.contains_key("repo") {
            return Err("--repo is not a condition of session".into());
        }
        if let Some(dir) = o.get("in").filter(|d| !d.is_empty()) {
            t.insert("in".into(), json!((io.resolve)(dir)));
        }
        if !t.contains_key("in") {
            return Err("session needs --in DIR: it starts on the sessions in that folder, or below it".into());
        }
    } else if let Some(repo) = o.get("repo") {
        t.insert("repo".into(), json!(repo));
    } else if !t.contains_key("repo") {
        let old_repo = old.and_then(|t| t.get("repo")).cloned();
        let repo = match old_repo {
            Some(r) => r,
            None => json!(
                (io.here_repo)()
                    .await
                    .ok_or("--repo OWNER/NAME is needed: the current folder is not in a repository of GitHub")?
            ),
        };
        t.insert("repo".into(), repo);
    }
    Ok(Value::Object(t))
}

/// The prompt given (--prompt TEXT, --prompt -, --prompt-file FILE), if any.
fn prompt_of(o: &Opts, io: &AutomationCliIo<'_>) -> Result<Option<String>, String> {
    match (o.get("prompt"), o.get("prompt-file")) {
        (Some(_), Some(_)) => Err("give the prompt once (--prompt or --prompt-file)".into()),
        (Some("-"), None) => (io.read_stdin)("-").map(Some),
        (Some(p), None) => Ok(Some(p.to_string())),
        (None, Some(f)) => (io.read_file)(f).map(Some),
        (None, None) => Ok(None),
    }
}

/// The folder given (--worktree, --cwd DIR), if any.
fn folder_of(o: &Opts, io: &AutomationCliIo<'_>) -> Result<Option<Value>, String> {
    match (o.worktree, o.get("cwd")) {
        (true, Some(_)) => Err("give --worktree or --cwd, not both".into()),
        (true, None) => Ok(Some(json!({ "type": "worktree" }))),
        (false, Some(dir)) => Ok(Some(json!({ "type": "path", "path": (io.resolve)(dir) }))),
        (false, None) => Ok(None),
    }
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// What add and edit print: the automation, with whose events start it when the daemon says.
fn shown_of(answer: &Value) -> Value {
    let mut a = answer.get("automation").cloned().unwrap_or_default();
    if let (Some(o), Some(who)) = (a.as_object_mut(), answer.get("runsFor")) {
        o.insert("runsFor".into(), who.clone());
    }
    a
}

pub async fn automation_command(args: &[String], io: &AutomationCliIo<'_>) -> Result<(), String> {
    let call = |req: Value| async move {
        let r = (io.request)(req).await?;
        if r.get("ok") != Some(&Value::Bool(true)) {
            return Err(r
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("no answer")
                .to_string());
        }
        Ok::<Value, String>(r)
    };
    let list = || async {
        let mut r = call(json!({ "op": "automation.list" })).await?;
        if let Some(o) = r.as_object_mut() {
            o.remove("ok");
        }
        Ok::<Value, String>(r)
    };
    let (sub, rest) = match args.split_first() {
        Some((s, rest)) => (s.as_str(), rest),
        None => return Err(usage()),
    };
    let o = Opts::parse(rest)?;
    let target = || -> Result<String, String> {
        match o.words.as_slice() {
            [t] => Ok(t.clone()),
            _ => Err(format!(
                "automation {sub} needs the automation's id or name\n{}",
                usage()
            )),
        }
    };
    let only_target = |o: &Opts| -> Result<(), String> {
        if o.values.is_empty() && !o.worktree && o.chrome.is_none() {
            Ok(())
        } else {
            Err(usage())
        }
    };
    let shown = match sub {
        "list" => {
            if !o.words.is_empty() || !o.values.is_empty() || o.worktree || o.chrome.is_some() {
                return Err(usage());
            }
            list().await?
        }
        "add" => {
            if !o.words.is_empty() || o.values.contains_key("limit") {
                return Err(usage());
            }
            let name = o.get("name").ok_or("--name is needed")?;
            let folder = folder_of(&o, io)?.ok_or("give --worktree or --cwd DIR")?;
            let prompt =
                prompt_of(&o, io)?.ok_or("give the prompt (--prompt TEXT, --prompt-file FILE or --prompt -)")?;
            let trigger = trigger_of(&o, None, io).await?;
            let mut a = json!({ "name": name, "trigger": trigger, "folder": folder, "prompt": prompt });
            if o.chrome == Some(true) {
                a["chrome"] = json!(true);
            }
            if let Some(e) = o.get("emoji").filter(|e| !e.is_empty()) {
                a["emoji"] = json!(e);
            }
            let r = call(json!({ "op": "automation.add", "automation": a })).await?;
            // Says (on stderr) when the automations do not run yet.
            list().await?;
            shown_of(&r)
        }
        "edit" => {
            let id = target()?;
            if o.values.contains_key("limit") {
                return Err(usage());
            }
            let all = list().await?;
            let old = all
                .get("automations")
                .and_then(Value::as_array)
                .and_then(|l| {
                    l.iter()
                        .find(|a| a.get("id").and_then(Value::as_str) == Some(&id))
                        .or_else(|| l.iter().find(|a| a.get("name").and_then(Value::as_str) == Some(&id)))
                })
                .cloned()
                .ok_or_else(|| format!("no automation is {id}"))?;
            let touches_trigger = o.values.contains_key("on")
                || o.values.contains_key("repo")
                || CONDITIONS.iter().any(|c| o.values.contains_key(*c));
            let folder = folder_of(&o, io)?;
            let prompt = prompt_of(&o, io)?;
            let draft = old.get("draft") == Some(&Value::Bool(true));
            let mut a = json!({
                "name": o.get("name").map_or_else(|| old.get("name").cloned().unwrap_or_default(), |n| json!(n)),
            });
            // Absent: the emoji stays; empty: it is taken away.
            if let Some(e) = o.get("emoji") {
                a["emoji"] = json!(e);
            }
            let defines = touches_trigger || folder.is_some() || prompt.is_some() || o.chrome.is_some();
            // A draft only renamed (or given an emoji) stays a draft; one given a definition is given all of it.
            if !draft || defines {
                if draft && (!o.values.contains_key("on") || folder.is_none() || prompt.is_none()) {
                    return Err(format!(
                        "{id} is a draft: give it --on EVENT, --worktree or --cwd DIR, and the prompt (--prompt TEXT, --prompt-file FILE or --prompt -) at once"
                    ));
                }
                let trigger = if touches_trigger {
                    trigger_of(&o, old.get("trigger"), io).await?
                } else {
                    old.get("trigger").cloned().unwrap_or_default()
                };
                let chrome = o
                    .chrome
                    .unwrap_or_else(|| old.get("chrome") == Some(&Value::Bool(true)));
                a["trigger"] = trigger;
                a["folder"] = folder.unwrap_or_else(|| old.get("folder").cloned().unwrap_or_default());
                a["prompt"] = prompt.map_or_else(|| old.get("prompt").cloned().unwrap_or_default(), |p| json!(p));
                if chrome {
                    a["chrome"] = json!(true);
                }
            }
            let id = old.get("id").cloned().unwrap_or_default();
            let r = call(json!({ "op": "automation.update", "id": id, "automation": a })).await?;
            shown_of(&r)
        }
        "pause" | "resume" => {
            only_target(&o)?;
            let r = call(json!({ "op": "automation.set", "id": target()?, "enabled": sub == "resume" })).await?;
            r.get("automation").cloned().unwrap_or_default()
        }
        "remove" => {
            only_target(&o)?;
            let r = call(json!({ "op": "automation.remove", "id": target()? })).await?;
            r.get("removed").cloned().unwrap_or_default()
        }
        "runs" => {
            if o.words.len() > 1 || o.worktree || o.chrome.is_some() || o.values.keys().any(|k| k != "limit") {
                return Err(usage());
            }
            let mut req = json!({ "op": "automation.runs" });
            if let Some(id) = o.words.first() {
                req["id"] = json!(id);
            }
            if let Some(l) = o.get("limit") {
                let n: u64 = l
                    .parse()
                    .map_err(|_| format!("--limit must be a whole number, not {l}"))?;
                req["limit"] = json!(n);
            }
            call(req).await?.get("runs").cloned().unwrap_or_default()
        }
        _ => return Err(usage()),
    };
    (io.out)(&pretty(&shown));
    Ok(())
}

/// The GitHub repository ("owner/name") of the folder `dir`'s origin.
pub async fn repo_here(dir: &Path) -> Option<String> {
    crate::git::github_repo_of(dir)
        .await
        .map(|g| format!("{}/{}", g.owner, g.name))
}

#[cfg(test)]
mod tests;
