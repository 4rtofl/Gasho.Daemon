// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Codex's sessions over ACP (4rtofl/Gasho.Daemon#346): run by codex-acp (@agentclientprotocol/codex-acp), in place of
// Codex's app-server (codex_sessions.rs), while the setting codex-acp is on (settings.rs) and codex-acp is found. The
// sessions are AgySessions (antigravity.rs) of the flavor CODEX: one process of codex-acp runs every session of an
// account, with its CODEX_HOME. What they show is what a session of Codex shows over the app-server: its tools named as
// codex_map.rs names them, its subagents as calls of Agent, its compactions marked.
use gasho_protocol::{AgentKind, AgentModel, Int, PermissionOption, SessionPermissions, TranscriptBlock};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::antigravity::Flavor;
use crate::codex_map::{stringify_pretty, unwrapped};
use crate::orchestration::access::Access;
use crate::util::{clip, js_len};

const MAX_TOOL: usize = 2000;
const MAX_SUMMARY: usize = 200;

/// The most text kept of one tool call until it ends, for the card of a permission asked about it.
pub(crate) const MAX_KEPT: usize = 32_000;

/// Codex's reasoning efforts, lowest first.
const LEVELS: [&str; 6] = ["none", "minimal", "low", "medium", "high", "xhigh"];

/// What a session tells when Codex is not logged in (session/new's -32000 "Authentication required").
pub const LOGIN: &str =
    "Codex にログインしていません。working server の端末で codex login を実行して、ログインしてください。";

pub static CODEX: Flavor = Flavor {
    kind: AgentKind::Codex,
    name: "Codex",
    levels: &LEVELS,
    login: LOGIN,
    prompt_in_meta: false,
    // Codex keeps the sandbox and approvals it chose for the folder (its config), as over the app-server.
    mode: None,
    shared: true,
    system_prompt: true,
    always: true,
    load: true,
    options: true,
    shell: true,
    as_codex: true,
    mcp_server_in: Some("server"),
};

/// The version on `codex-acp --version`'s line ("@agentclientprotocol/codex-acp 2.16.1").
pub fn codex_acp_version_of(output: &str) -> Option<String> {
    crate::antigravity::agy_version_of(output)
}

fn str_at<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// A tool call of codex-acp as a session of Codex names it (codex_map::tool_of): (its name, its input, what it is
/// about). A command is Bash, as the agent wrote it (the actions Codex reads, searches and lists with are commands of
/// its, shown by their title); a file change is apply_patch; an MCP tool is mcp__<server>__<tool>; a web search is
/// WebSearch; looking at an image is Read. Others keep codex-acp's title.
pub fn tool_call(update: &Value) -> Option<(String, Value, String)> {
    str_at(update, "toolCallId")?;
    let title = str_at(update, "title").unwrap_or("").to_string();
    let raw = update.get("rawInput").filter(|r| r.is_object());
    let raw_str = |k: &str| raw.and_then(|r| str_at(r, k));
    let paths = || {
        update
            .get("locations")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|l| str_at(l, "path"))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default()
    };
    if str_at(update, "name") == Some("view_image")
        && let Some(path) = raw_str("path")
    {
        return Some(("Read".into(), json!({ "file_path": path }), path.into()));
    }
    if let (Some(server), Some(tool)) = (raw_str("server"), raw_str("tool")) {
        let input = match raw.and_then(|r| r.get("arguments")) {
            Some(Value::Object(a)) => Value::Object(a.clone()),
            _ => json!({}),
        };
        return Some((format!("mcp__{server}__{tool}"), input, title));
    }
    // A web search, as the app-server's session shows one (codex_map's webSearch): what it searches for and its
    // action's fields, once they are known.
    if is_web_search(update) {
        let query = raw_str("query").filter(|q| !q.is_empty());
        let mut input = Map::new();
        if let Some(q) = query {
            input.insert("query".into(), json!(q));
        }
        if let Some(Value::Object(action)) = raw.and_then(|r| r.get("action")) {
            for (k, v) in action.iter().filter(|(k, v)| *k != "type" && !v.is_null()) {
                input.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
        let summary = query.map_or_else(|| title.clone(), String::from);
        return Some(("WebSearch".into(), Value::Object(input), summary));
    }
    match str_at(update, "kind").unwrap_or("") {
        "execute" => {
            let command = raw_str("command")
                .map(|c| unwrapped(c).unwrap_or_else(|| c.to_string()))
                .unwrap_or_else(|| title.clone());
            Some(("Bash".into(), json!({ "command": command }), command))
        }
        // A command Codex read as reading, searching or listing files.
        "read" | "search" | "list" => Some(("Bash".into(), json!({ "command": title }), title)),
        "edit" | "delete" | "move" => {
            let files = paths();
            let mut input = Map::new();
            if let Some(Value::Object(r)) = raw {
                input.extend(r.clone());
            }
            input.insert("files".into(), json!(files));
            Some(("apply_patch".into(), Value::Object(input), files))
        }
        _ => {
            let input = raw.cloned().unwrap_or(json!({}));
            let name = if title.is_empty() {
                "tool".to_string()
            } else {
                title.clone()
            };
            Some((name, input, title))
        }
    }
}

/// Whether a tool call is a web search of Codex (codex-acp's WebSearchReporter): told as it runs, its rawInput names
/// the item's type; replayed, it is a search with an action. Its start does not know yet what it searches for.
pub(crate) fn is_web_search(update: &Value) -> bool {
    let raw = update.get("rawInput").filter(|r| r.is_object());
    raw.and_then(|r| str_at(r, "type")) == Some("webSearch")
        || (str_at(update, "kind") == Some("search") && raw.is_some_and(|r| r.get("action").is_some()))
}

/// What is kept of a tool call until it ends: what was kept of it before, with this update laid over.
pub(crate) fn keep_call(kept: Option<Value>, update: &Value) -> Value {
    let mut budget = MAX_KEPT;
    bounded(&Value::Object(laid_over(kept, update)), &mut budget)
}

/// The fields of a tool call that a permission's card is made of, those of `update` laid over those of `earlier`:
/// rawInput field by field, and of the content only the diffs. What names the call comes first, so that it stays when
/// the rest is cut.
fn laid_over(earlier: Option<Value>, update: &Value) -> Map<String, Value> {
    let mut earlier = match earlier {
        Some(Value::Object(o)) => o,
        _ => Map::new(),
    };
    let told = |key: &str| update.get(key).filter(|v| !v.is_null());
    let mut call = Map::new();
    for key in ["name", "title", "kind", "locations"] {
        if let Some(v) = told(key).cloned().or_else(|| earlier.remove(key)) {
            call.insert(key.into(), v);
        }
    }
    let mut raw = match earlier.remove("rawInput") {
        Some(Value::Object(o)) => o,
        _ => Map::new(),
    };
    if let Some(Value::Object(new)) = told("rawInput") {
        raw.extend(new.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    if !raw.is_empty() {
        let mut ordered = Map::new();
        for key in ["server", "tool", "cwd", "command", "url"] {
            if let Some((k, v)) = raw.remove_entry(key) {
                ordered.insert(k, v);
            }
        }
        ordered.extend(raw);
        call.insert("rawInput".into(), Value::Object(ordered));
    }
    let diffs: Vec<Value> = told("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| str_at(c, "type") == Some("diff"))
        .map(|c| {
            let mut diff = Map::new();
            diff.insert("type".into(), json!("diff"));
            let kind = c.pointer("/_meta/kind").or_else(|| c.get("kind"));
            for (key, v) in [
                ("path", c.get("path")),
                ("kind", kind),
                ("oldText", c.get("oldText")),
                ("newText", c.get("newText")),
            ] {
                if let Some(v) = v.filter(|v| !v.is_null()) {
                    diff.insert(key.into(), v.clone());
                }
            }
            Value::Object(diff)
        })
        .collect();
    if !diffs.is_empty() {
        call.insert("content".into(), Value::Array(diffs));
    } else if let Some(v) = earlier.remove("content") {
        call.insert("content".into(), v);
    }
    call
}

/// `v` with no more than about `budget` bytes of it, what is cut marked "…".
fn bounded(v: &Value, budget: &mut usize) -> Value {
    match v {
        Value::String(s) => {
            if s.len() <= *budget {
                *budget -= s.len();
                return v.clone();
            }
            let mut end = *budget;
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            *budget = 0;
            Value::String(format!("{}…", &s[..end]))
        }
        Value::Array(a) => {
            let mut out = Vec::new();
            for x in a {
                if *budget == 0 {
                    out.push(json!("…"));
                    break;
                }
                *budget = budget.saturating_sub(4);
                out.push(bounded(x, budget));
            }
            Value::Array(out)
        }
        Value::Object(o) => {
            let mut out = Map::new();
            for (k, x) in o {
                if *budget == 0 || k.len() > *budget {
                    *budget = 0;
                    out.insert("…".into(), json!("…"));
                    break;
                }
                *budget = budget.saturating_sub(k.len() + 6);
                out.insert(k.clone(), bounded(x, budget));
            }
            Value::Object(out)
        }
        v => {
            *budget = budget.saturating_sub(8);
            v.clone()
        }
    }
}

/// The name of a card of a permission of which nothing says what it allows.
const UNKNOWN: &str = "中身の分からない許可";

/// What a permission is about, as far as what "from now on" allows goes.
enum Subject {
    Command,
    /// A connection to this host.
    Network(String),
    Mcp(String, String),
    /// A change of these files.
    Files(Vec<String>),
    /// More permissions of the sandbox.
    Permissions,
    /// Shown, but nothing Gasho can say the extent of.
    Other,
}

/// The card of a permission codex-acp asks for.
pub(crate) struct Card {
    pub name: String,
    pub input: Value,
    pub summary: String,
    subject: Subject,
}

/// The card of the permission for the call `asked`, laid over what was told of that call before (`earlier`):
/// codex-acp asks with little more than the call's id, and expects the rest to be looked up by it.
pub(crate) fn permission_card(earlier: Option<&Value>, asked: &Value, options: &[Value]) -> Card {
    let call = Value::Object(laid_over(earlier.cloned(), asked));
    let raw = call.get("rawInput").and_then(Value::as_object);
    let raw_str = |k: &str| {
        raw.and_then(|r| r.get(k))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let title = str_at(&call, "title").unwrap_or("").to_string();
    let card = |name: &str, input: Value, summary: String, subject: Subject| Card {
        name: name.to_string(),
        input,
        summary,
        subject,
    };
    let as_told = || Value::Object(raw.cloned().unwrap_or_default());

    if let Some(asked_raw) = asked.get("rawInput").filter(|r| r.get("permissions").is_some()) {
        let name = if title.is_empty() { "Permissions" } else { &title };
        return card(name, asked_raw.clone(), title.clone(), Subject::Permissions);
    }
    if let (Some(server), Some(tool)) = (raw_str("server"), raw_str("tool")) {
        let input = match raw.and_then(|r| r.get("arguments")) {
            Some(Value::Object(a)) => Value::Object(a.clone()),
            None | Some(Value::Null) => json!({}),
            Some(other) => json!({ "arguments": other }),
        };
        return card(
            &format!("mcp__{server}__{tool}"),
            input,
            format!("{server}: {tool}"),
            Subject::Mcp(server.into(), tool.into()),
        );
    }
    // A command's input: its folder first (a long command is cut), the command as it came, then what else is asked.
    let command_input = || {
        let mut input = Map::new();
        for key in ["cwd", "command"] {
            if let Some(v) = raw.and_then(|r| r.get(key)) {
                input.insert(key.into(), v.clone());
            }
        }
        for (k, v) in raw.into_iter().flatten() {
            input.entry(k.clone()).or_insert_with(|| v.clone());
        }
        Value::Object(input)
    };
    // Told apart by codex-acp's names of the options, which no command can make.
    let network = options.iter().any(|o| str_at(o, "name") == Some("Yes, just this once"));
    if network && let Some((_, host)) = str_at(asked, "title").and_then(|t| t.split_once(" network access to ")) {
        return card(
            "Bash",
            command_input(),
            format!("{host} への接続"),
            Subject::Network(host.into()),
        );
    }
    if matches!(str_at(&call, "kind"), Some("edit" | "delete" | "move")) {
        let locations = call.get("locations").and_then(Value::as_array);
        let locations = locations.map(Vec::as_slice).unwrap_or_default();
        let paths: Vec<String> = locations
            .iter()
            .filter_map(|l| str_at(l, "path"))
            .map(String::from)
            .collect();
        if !paths.is_empty() {
            let mut input = Map::new();
            let files = paths.join(", ");
            input.insert("files".into(), json!(files));
            match call.get("content").and_then(Value::as_array) {
                Some(diffs) => {
                    let changes = diffs
                        .iter()
                        .cloned()
                        .map(|mut d| {
                            if let Some(d) = d.as_object_mut() {
                                d.shift_remove("type");
                            }
                            d
                        })
                        .collect();
                    input.insert("changes".into(), Value::Array(changes));
                }
                None => {
                    input.insert("diff".into(), json!("差分は分かりません"));
                }
            }
            // Only when every path is there to be named.
            let subject = if paths.len() == locations.len() {
                Subject::Files(paths)
            } else {
                Subject::Other
            };
            return card("apply_patch", Value::Object(input), files, subject);
        }
    } else if let Some(command) = raw_str("command") {
        return card("Bash", command_input(), command.into(), Subject::Command);
    } else if raw_str("url").is_some() || raw_str("plan").is_some() {
        let name = if title.is_empty() { UNKNOWN } else { &title };
        return card(name, as_told(), title.clone(), Subject::Other);
    }
    card(UNKNOWN, as_told(), title.clone(), Subject::Other)
}

/// The option that answers "allow from now on" for a card, and how the card names what it allows: codex-acp's own
/// extent of it. None when the card cannot say it.
pub(crate) fn always_of(card: &Card, options: &[Value]) -> Option<(String, String)> {
    let offered = |id: &str| {
        options
            .iter()
            .any(|o| str_at(o, "kind") == Some("allow_always") && str_at(o, "optionId") == Some(id))
    };
    let for_session =
        |id: &str, what: &str| offered(id).then(|| (id.to_string(), format!("このセッションの間、{what}")));
    match &card.subject {
        // Codex's rule for such commands first, as over the app-server.
        Subject::Command if offered("accept_execpolicy_amendment") => {
            crate::antigravity::always_of(&Value::Null, options)
        }
        Subject::Command => for_session("allow_for_session", "同じコマンド"),
        Subject::Network(host) => for_session("allow_for_session", &format!("{host} への接続")),
        Subject::Files(paths) => for_session("allow_for_session", &paths.join(", ")),
        Subject::Mcp(server, tool) => {
            let what = format!("{server} の {tool}（引数によらず）");
            for_session("allow_session", &what).or_else(|| {
                offered("allow_always").then(|| ("allow_always".into(), format!("ずっと・すべての Codex で、{what}")))
            })
        }
        // As over the app-server: only when the card shows all of it.
        Subject::Permissions if js_len(&stringify_pretty(&card.input)) <= MAX_TOOL => {
            for_session("allow_permissions_session", "要求された権限")
        }
        Subject::Permissions | Subject::Other => None,
    }
}

/// A tool call as the conversation shows it.
pub(crate) fn tool_use(update: &Value) -> Option<TranscriptBlock> {
    let (name, input, summary) = tool_call(update)?;
    Some(TranscriptBlock::ToolUse {
        id: str_at(update, "toolCallId").map(String::from),
        input: clip(&stringify_pretty(&input), MAX_TOOL),
        name: clip(&name, MAX_SUMMARY),
        sent: None,
        summary: (!summary.is_empty()).then(|| clip(&summary, MAX_SUMMARY)),
    })
}

/// The name codex-acp makes of a model's id when the model has no display name of its own (its formatModelDisplayName):
/// "gpt-5.2-codex" is "5.2 Codex".
fn display_name_of(id: &str) -> String {
    let rest = id.strip_prefix("gpt-").unwrap_or(id);
    rest.split(['-', '/'])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The models of Codex a working server offers while its sessions run over codex-acp: codex-acp's, by its ids, named as
/// the app-server names them (with their efforts and default effort) where it lists the same id, so that a model reads
/// the same on either path. One the app-server does not list keeps codex-acp's name, unless codex-acp made it from the
/// id: then the id, as the app-server names such a model. Without codex-acp's list (not read yet), the app-server's.
pub fn merge_models(acp: Option<Vec<AgentModel>>, server: Option<Vec<AgentModel>>) -> Option<Vec<AgentModel>> {
    let Some(acp) = acp.filter(|a| !a.is_empty()) else {
        return server;
    };
    let server = server.unwrap_or_default();
    Some(
        acp.into_iter()
            .map(|m| match server.iter().find(|s| s.id == m.id) {
                Some(s) => s.clone(),
                None if m.name == display_name_of(&m.id) => AgentModel {
                    name: m.id.clone(),
                    ..m
                },
                None => m,
            })
            .collect(),
    )
}

/// A mode of codex-acp's that a session can be put in (its select of the category "mode"): what it may do without
/// asking. "permission-profile:<id>" is a permission profile of the person's config.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct ModeOption {
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

/// The place of a mode among codex-acp's, a larger one going further; None of one that Gasho does not know, a
/// permission profile among them.
pub fn mode_rank(mode: &str) -> Option<i64> {
    match mode {
        "read-only" => Some(0),
        "default" => Some(1),
        "workspace-write" => Some(2),
        "agent" => Some(3),
        "agent-full-access" | "full-access" => Some(4),
        _ => None,
    }
}

/// Whether the mode `then` is known to narrow a session in the mode `now`: only when the places of both are.
pub fn narrows(now: Option<&str>, then: &str) -> bool {
    matches!((now.and_then(mode_rank), mode_rank(then)), (Some(now), Some(then)) if then < now)
}

/// Whether the mode `then` is known to go further than the mode `now`.
pub fn widens(now: &str, then: &str) -> bool {
    match (mode_rank(now), mode_rank(then)) {
        (Some(now), Some(then)) => then > now,
        // Nothing goes less far than the narrowest.
        (Some(0), None) => true,
        _ => false,
    }
}

/// SessionInfo.permissions of a session over codex-acp: in the mode `current`, of those it offers, which it can be
/// changed to when `changeable`.
pub fn permissions_of(current: Option<&str>, options: &[ModeOption], changeable: bool) -> SessionPermissions {
    let rank = |mode: &str| mode_rank(mode).map(Int);
    let label = |o: &ModeOption| (!o.name.is_empty()).then(|| o.name.clone());
    let offered = || {
        let mut all: Vec<PermissionOption> = options
            .iter()
            .map(|o| PermissionOption {
                access: Access::of_acp(Some(&o.id)).into(),
                // codex-acp does not tell the policies of its modes.
                approval: None,
                id: o.id.clone(),
                label: label(o),
                rank: rank(&o.id),
                sandbox: None,
            })
            .collect();
        // Those whose place is not known come last, in codex-acp's order.
        all.sort_by_key(|o| o.rank.map_or(i64::MAX, |r| r.0));
        all
    };
    SessionPermissions {
        access: Access::of_acp(current).into(),
        approval: None,
        current: current.map(String::from),
        label: options.iter().find(|o| Some(o.id.as_str()) == current).and_then(label),
        options: (changeable && !options.is_empty()).then(offered),
        rank: current.and_then(rank),
        sandbox: None,
    }
}

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;
