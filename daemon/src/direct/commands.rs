// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a screen connected directly asks of the working server, checked before gasho-daemon is given it: as the Gasho
// server checks it (Gasho.Hub's go/internal/relay/check.go and client.go), in the same words, but for what gasho-daemon
// says itself. Also what the record of what the screens asked says of it, and how long its answer is waited for.
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use crate::js;
use crate::launch::{MAX_INPUT, TOO_LONG};
use crate::util::{js_len, non_empty};

const MAX_NAME: usize = 60;
const MAX_PATH: usize = 1024;
const MAX_FILES: usize = 5;
const MAX_FILES_BYTES: usize = 10 << 20;
const MAX_WRITE_BYTES: usize = 1 << 20;
/// The id of a permission: "permission-profile:" and a profile's name is the longest.
const MAX_PERMISSION: usize = 128;

/// The commands passed on to gasho-daemon. Not the grants of Senjus' screens, of which a screen connected directly is told
/// none.
const COMMANDS: [&str; 47] = [
    "daemon.update",
    "session.launch",
    "session.input",
    "session.cancelInput",
    "session.interrupt",
    "session.stopTask",
    "session.rename",
    "session.pin",
    "session.setPermissions",
    "session.switchAccount",
    "session.handoff",
    "session.fork",
    "session.remove",
    "session.history",
    "session.skills",
    "session.resume",
    "session.wake",
    "session.end",
    "schedule.create",
    "schedule.edit",
    "schedule.cancel",
    "permission.answer",
    "folder.create",
    "folder.list",
    "repo.clone",
    "repo.register",
    "repo.unregister",
    "repo.cloneable",
    "github.refs",
    "github.refs.resolve",
    "file.write",
    "worktree.remove",
    "worktree.check",
    "account.login.start",
    "account.login.code",
    "account.login.cancel",
    "account.logout",
    "account.default.set",
    "account.api.add",
    "account.cvp.set",
    "automation.set",
    "automation.runs",
    "automation.create",
    "automation.edit",
    "automation.remove",
    "automation.run",
    "automation.chat",
];

pub fn is_command(kind: &str) -> bool {
    // Setting up the working server's tools (canSetUpTools): one gasho-daemon does not know is refused as it is read.
    COMMANDS.contains(&kind) || kind.starts_with("setup.")
}

/// Whether a command changes nothing: it is not recorded.
pub fn only_lists(kind: &str) -> bool {
    matches!(
        kind,
        "session.history"
            | "session.skills"
            | "automation.runs"
            | "folder.list"
            | "repo.cloneable"
            | "github.refs"
            | "github.refs.resolve"
            | "worktree.check"
            | "setup.get"
    )
}

/// How long the answer to a command is waited for.
pub fn answered_within(kind: &str) -> Duration {
    Duration::from_secs(match kind {
        "session.launch" | "session.resume" | "automation.create" | "automation.run" | "automation.chat"
        | "session.rename" => 45,
        "automation.remove" | "session.remove" | "session.end" => 30,
        "session.input" | "worktree.remove" => 150,
        "session.interrupt" | "session.stopTask" => 60,
        // It waits for what is being sent to the session, or for the session being opened again.
        "session.fork" | "session.handoff" | "session.setPermissions" => 90,
        "repo.clone" => 630,
        "repo.cloneable" => 65,
        "github.refs.resolve" => 35,
        "account.login.start" | "account.login.cancel" | "account.logout" | "account.api.add" | "account.cvp.set" => 20,
        "account.login.code" => 40,
        "account.default.set" => 70,
        k if k.starts_with("setup.") => 60,
        _ => 15,
    })
}

/// The first `max` characters.
pub fn cut(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn has_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

/// An absolute path on the working server, as this system has them.
pub fn folder(v: &Value) -> Result<(), String> {
    match v.as_str() {
        Some(d) if Path::new(d).is_absolute() && js_len(d) <= MAX_PATH && !has_control(d) => Ok(()),
        _ => Err("フォルダーを絶対パスで指定してください。".into()),
    }
}

/// A name or a title of one line, trimmed; `what`: what it is called in the error.
fn line(v: &Value, what: &str, max: usize) -> Result<String, String> {
    let name = js::trim(v.as_str().unwrap_or_default());
    if name.is_empty() {
        return Err(format!("{what}を入れてください。"));
    }
    if js_len(name) > max {
        return Err(format!("{what}は{max}文字までです。"));
    }
    if has_control(name) {
        return Err(format!("{what}に改行や制御文字は使えません。"));
    }
    Ok(name.into())
}

pub fn heading_title(v: &Value) -> Result<String, String> {
    line(v, "見出しの名前", 80)
}

/// The name given to a worktree; empty to take it away.
pub fn worktree_name(v: &Value) -> Result<String, String> {
    match v {
        Value::Null => Ok(String::new()),
        Value::String(s) if js::trim(s).is_empty() => Ok(String::new()),
        Value::String(_) => line(v, "名前", MAX_NAME),
        _ => Err("名前が正しくありません。".into()),
    }
}

fn folder_name(v: &Value) -> Result<(), String> {
    let name = v.as_str().unwrap_or_default();
    let wrong = if name.is_empty() {
        "フォルダーの名前を入れてください。"
    } else if js::trim(name) != name {
        "フォルダーの名前の前後に空白は使えません。"
    } else if matches!(name, "." | "..") || name.contains('/') || name.starts_with('-') || has_control(name) {
        "このフォルダーの名前は使えません。"
    } else if name.len() > 255 {
        "フォルダーの名前が長すぎます。"
    } else {
        return Ok(());
    };
    Err(wrong.into())
}

/// A path inside a session's folder.
pub fn file_path(v: &Value, file: bool) -> Result<(), String> {
    let Some(p) = v.as_str().filter(|p| js_len(p) <= 4096 && !p.contains('\0')) else {
        return Err("パスの指定が正しくありません。".into());
    };
    if p.is_empty() {
        return if file {
            Err("ファイルを指定してください。".into())
        } else {
            Ok(())
        };
    }
    if p.split('/').any(|s| matches!(s, "" | "." | "..")) {
        return Err("セッションのフォルダーの中のパスを指定してください。".into());
    }
    Ok(())
}

/// The size of the data a base64 string holds.
fn base64_bytes(data: &str) -> usize {
    (data.len() * 3 / 4).saturating_sub(data.bytes().rev().take_while(|b| *b == b'=').count())
}

/// The form of a permission's id (PermissionOption.id): whether the session offers it is gasho-daemon's to say.
fn is_permission(id: &str) -> bool {
    id.len() <= MAX_PERMISSION
        && id.starts_with(|c: char| c.is_ascii_alphanumeric())
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-'))
}

fn input(cmd: &Value) -> Result<(), String> {
    let text = cmd["text"].as_str().unwrap_or_default();
    let none = Vec::new();
    let files = cmd["files"].as_array().unwrap_or(&none);
    if js::trim(text).is_empty() && files.is_empty() {
        return Err("入力が空です。".into());
    }
    if js_len(text) > MAX_INPUT {
        return Err(TOO_LONG.into());
    }
    if files.len() > MAX_FILES {
        return Err(format!("添付できるファイルは {MAX_FILES} 個までです。"));
    }
    let mut total = 0;
    for f in files {
        if !non_empty(f, "name").is_some_and(|n| js_len(n) <= 255) {
            return Err("ファイル名が正しくありません。".into());
        }
        total += base64_bytes(f["data"].as_str().unwrap_or_default());
    }
    if total > MAX_FILES_BYTES {
        return Err(format!(
            "添付できるのは、合わせて {}MB までです。",
            MAX_FILES_BYTES >> 20
        ));
    }
    Ok(())
}

/// Why a command cannot be asked, for the person. What only its form can be wrong in is found as gasho-daemon reads it.
/// `request`: the permission request an answer is to (null when it is not known).
pub fn check(kind: &str, cmd: &Value, request: &Value) -> Result<(), String> {
    if let Some(id) = cmd.get("sessionId")
        && !id.as_str().is_some_and(|s| !s.is_empty() && js_len(s) <= 100)
    {
        return Err("セッションの指定が正しくありません。".into());
    }
    match kind {
        "session.launch" => {
            folder(&cmd["cwd"])?;
            if cmd
                .get("name")
                .is_some_and(|n| n.as_str().is_none_or(|n| js_len(n) > MAX_NAME))
            {
                return Err(format!("名前は{MAX_NAME}文字までです。"));
            }
            Ok(())
        }
        "session.history" => folder(&cmd["cwd"]),
        "folder.create" => folder(&cmd["parent"]).and_then(|()| folder_name(&cmd["name"])),
        "folder.list" => cmd.get("path").map_or(Ok(()), folder),
        "repo.clone" => {
            let repo = cmd["repo"].as_str().unwrap_or_default();
            if js::trim(repo).is_empty() {
                return Err("clone するリポジトリを入れてください。".into());
            }
            if js_len(repo) > 300 || repo.chars().any(|c| c.is_whitespace() || c.is_control()) || repo.starts_with('-')
            {
                return Err("リポジトリの指定が正しくありません。".into());
            }
            folder(&cmd["parent"])?;
            cmd.get("name").map_or(Ok(()), folder_name)
        }
        "repo.register" | "repo.unregister" => folder(&cmd["path"]),
        "daemon.update" if !cmd["version"].as_str().is_some_and(crate::install::is_version) => {
            Err("版の指定が正しくありません。".into())
        }
        "session.input" => input(cmd),
        "schedule.create" => input(cmd),
        "session.rename" => line(&cmd["name"], "名前", MAX_NAME).map(|_| ()),
        "session.setPermissions" if !cmd["permission"].as_str().is_some_and(is_permission) => {
            Err("権限の指定が正しくありません。".into())
        }
        "session.fork" if cmd.get("name").is_some() => line(&cmd["name"], "名前", MAX_NAME).map(|_| ()),
        "worktree.remove" => {
            folder(&cmd["path"]).map_err(|_| "worktree のフォルダーを絶対パスで指定してください。".into())
        }
        "file.write" => {
            file_path(&cmd["path"], true)?;
            if cmd["content"].as_str().is_some_and(|c| c.len() > MAX_WRITE_BYTES) {
                return Err(format!("保存できるのは {}MB までです。", MAX_WRITE_BYTES >> 20));
            }
            Ok(())
        }
        "permission.answer" => {
            if cmd["message"].as_str().is_some_and(|m| js_len(m) > MAX_INPUT) {
                return Err(format!("伝えることは{MAX_INPUT}文字までです。"));
            }
            answerable(cmd, request)
        }
        _ => Ok(()),
    }
}

/// Whether the answer of a command reaches what asked (client.go's unsupported).
fn answerable(cmd: &Value, request: &Value) -> Result<(), String> {
    if non_empty(request, "unanswerable").is_some() {
        return Err("この質問は Gasho から答えられません。ターミナルか公式アプリで答えてください。".into());
    }
    if cmd["decision"] == "deny" {
        return Ok(());
    }
    match request["toolName"].as_str() {
        Some("AskUserQuestion") if !request["questions"].is_array() => {
            Err("この質問は Gasho から答えられません。ターミナルか公式アプリで答えてください。".into())
        }
        Some("AskUserQuestion") if cmd["answers"].as_array().is_none_or(Vec::is_empty) => {
            Err("答えが選ばれていません。画面を読み込み直してから、もう一度答えてください。".into())
        }
        Some("ExitPlanMode") if request.get("plan").is_none() => {
            Err("この確認は Gasho から答えられません。ターミナルか公式アプリで答えてください。".into())
        }
        _ => Ok(()),
    }
}

/// The session of an id among those of the machine; null when it is not there.
pub fn session_in<'a>(machine: &'a Value, id: &Value) -> &'a Value {
    let found = machine["sessions"]
        .as_array()
        .and_then(|l| l.iter().find(|s| s["sessionId"] == *id));
    found.filter(|_| id.is_string()).unwrap_or(&Value::Null)
}

/// The permission request `id` of a session; null when it is not there.
pub fn request_in<'a>(session: &'a Value, id: &Value) -> &'a Value {
    let found = session["permissionRequests"]
        .as_array()
        .and_then(|l| l.iter().find(|r| r["id"] == *id));
    found.filter(|_| id.is_string()).unwrap_or(&Value::Null)
}

/// What the record says of a command. Of a key, a code, and what is set up (names, e-mail addresses, codes) it says
/// nothing.
pub fn summary(kind: &str, cmd: &Value, machine: &Value) -> String {
    let text = |k: &str| cmd[k].as_str().unwrap_or_default();
    let tag = |k: &str| non_empty(cmd, k).map(|v| format!("[{k}: {v}]")).unwrap_or_default();
    let session = session_in(machine, &cmd["sessionId"]);
    let named = || {
        let name = non_empty(session, "name").or_else(|| non_empty(session, "title"));
        name.unwrap_or_default().to_string()
    };
    let parts: Vec<String> = match kind {
        "session.launch" => vec![
            text("cwd").into(),
            if cmd["trust"] == true {
                "[trust]".into()
            } else {
                String::new()
            },
            non_empty(cmd, "agent")
                .filter(|a| *a != "claude")
                .map(|a| format!("[{a}]"))
                .unwrap_or_default(),
            tag("profile"),
            tag("model"),
            tag("effort"),
        ],
        "session.input" => {
            let mut parts = vec![cut(text("text"), 300), tag("model"), tag("effort")];
            for key in ["ultracode", "fast", "simplify", "plan", "goal", "orchestration"] {
                if let Some(on) = cmd[key].as_bool() {
                    parts.push(format!("[{key}: {}]", if on { "on" } else { "off" }));
                }
            }
            for f in cmd["files"].as_array().into_iter().flatten() {
                let kb = base64_bytes(f["data"].as_str().unwrap_or_default()).div_ceil(1024);
                let name = cut(f["name"].as_str().unwrap_or_default(), 100);
                parts.push(format!("[file: {name}, {kb}KB]"));
            }
            parts
        }
        "schedule.create" => vec![cut(text("text"), 300)],
        "schedule.edit" | "schedule.cancel" => vec![text("id").into()],
        "session.rename" | "session.fork" => vec![js::trim(text("name")).into()],
        "session.pin" => vec![named(), if cmd["pinned"] == true { "[pin]" } else { "[unpin]" }.into()],
        "session.setPermissions" => vec![named(), tag("permission")],
        "session.remove" | "session.switchAccount" | "session.handoff" | "session.interrupt" | "session.stopTask" => {
            vec![named()]
        }
        "session.end" => {
            let ids = cmd["sessionIds"].as_array().into_iter().flatten();
            let names = ids.map(|id| {
                let s = session_in(machine, id);
                let name = non_empty(s, "title").or_else(|| non_empty(s, "name"));
                name.or(id.as_str()).unwrap_or_default().to_string()
            });
            vec![cut(&names.collect::<Vec<_>>().join(", "), 300)]
        }
        "session.resume" | "session.wake" => vec![text("sessionId").into()],
        "permission.answer" => {
            let request = request_in(session, &cmd["permissionId"]);
            let word = |k: &str| request[k].as_str().unwrap_or_default();
            return cut(
                js::trim(&format!(
                    "[{}] {} {}",
                    text("decision"),
                    word("toolName"),
                    word("summary")
                )),
                300,
            );
        }
        "folder.create" => vec![Path::new(text("parent")).join(text("name")).to_string_lossy().into()],
        "repo.clone" => vec![
            text("repo").into(),
            "→".into(),
            text("parent").into(),
            text("name").into(),
        ],
        "repo.register" | "repo.unregister" => vec![cut(text("path"), 300)],
        "daemon.update" => vec![
            machine["daemonVersion"].as_str().unwrap_or("?").into(),
            "→".into(),
            text("version").into(),
        ],
        "worktree.remove" => vec![
            cut(text("path"), 300),
            tag("branch"),
            if cmd["force"] == true {
                "[force]".into()
            } else {
                String::new()
            },
        ],
        "file.write" => vec![
            cut(text("path"), 300),
            format!("[{}KB]", text("content").len().div_ceil(1024)),
        ],
        k if k.starts_with("account.") => vec![tag("agent")],
        k if k.starts_with("automation.") => vec![cut(text("name"), 300), cut(text("id"), 100)],
        _ => Vec::new(),
    };
    let parts: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_command_is_refused_in_words_for_the_person() {
        let none = Value::Null;
        let refused = |kind: &str, cmd: Value| check(kind, &cmd, &none).unwrap_err();
        assert_eq!(
            refused("session.launch", json!({ "cwd": "w" })),
            "フォルダーを絶対パスで指定してください。"
        );
        assert_eq!(
            refused("session.input", json!({ "sessionId": "s", "text": " " })),
            "入力が空です。"
        );
        let long = "あ".repeat(MAX_INPUT + 1);
        assert_eq!(
            refused("session.input", json!({ "sessionId": "s", "text": long })),
            TOO_LONG
        );
        assert_eq!(
            refused("session.rename", json!({ "sessionId": "", "name": "x" })),
            "セッションの指定が正しくありません。"
        );
        assert!(check("session.input", &json!({ "sessionId": "s", "text": "x" }), &none).is_ok());
        assert!(refused("file.write", json!({ "sessionId": "s", "path": "../x", "content": "" })).contains("中のパス"));
    }

    // 4rtofl/Gasho.Epic#1842
    #[test]
    fn a_permission_is_asked_for_by_an_id_of_its_form_and_recorded_with_the_session() {
        let kind = "session.setPermissions";
        assert!(is_command(kind) && !only_lists(kind));
        let asks = |permission: Value| {
            let cmd = json!({ "sessionId": "s", "permission": permission });
            check(kind, &cmd, &Value::Null)
        };
        let longest = "p".repeat(MAX_PERMISSION);
        for good in [
            "read-only",
            "full-access",
            "agent",
            "permission-profile:custom",
            "a.b_c:d/e-1",
            "1",
            longest.as_str(),
        ] {
            assert_eq!(asks(json!(good)), Ok(()), "{good}");
        }
        for wrong in [
            json!(""),
            json!(" "),
            json!("read only"),
            json!(" read-only"),
            json!("read-only\n"),
            json!("read\u{0}only"),
            json!("-read-only"),
            json!(":workspace"),
            json!("読み取り"),
            json!("a\u{200b}"),
            json!(format!("{longest}p")),
            json!(1),
            json!(["read-only"]),
            Value::Null,
        ] {
            assert_eq!(
                asks(wrong.clone()),
                Err("権限の指定が正しくありません。".to_string()),
                "{wrong}"
            );
        }
        assert!(check(kind, &json!({ "sessionId": "s" }), &Value::Null).is_err());
        assert_eq!(
            check(kind, &json!({ "sessionId": "", "permission": "agent" }), &Value::Null),
            Err("セッションの指定が正しくありません。".to_string())
        );
        let machine = json!({ "sessions": [{ "sessionId": "s", "name": "直す" }] });
        let cmd = json!({ "sessionId": "s", "permission": "full-access" });
        assert_eq!(summary(kind, &cmd, &machine), "直す [permission: full-access]");
        let of_none = json!({ "sessionId": "other", "permission": "read-only" });
        assert_eq!(summary(kind, &of_none, &machine), "[permission: read-only]");
    }

    // 4rtofl/Gasho.Epic#1842: a plugin sends inputs too.
    #[test]
    fn an_input_with_a_permission_is_none_that_gasho_daemon_reads() {
        use gasho_protocol::HubToDaemon;
        let input = json!({ "type": "session.input", "requestId": "r", "sessionId": "s", "text": "x" });
        assert!(serde_json::from_value::<HubToDaemon>(input.clone()).is_ok());
        for (key, value) in [
            ("permission", json!("full-access")),
            ("permissions", json!({ "current": "full-access" })),
        ] {
            let mut with = input.clone();
            with[key] = value;
            assert!(serde_json::from_value::<HubToDaemon>(with).is_err(), "{key}");
        }
        let change = json!({ "type": "session.setPermissions", "requestId": "r", "sessionId": "s",
            "permission": "read-only" });
        assert_eq!(
            serde_json::from_value::<HubToDaemon>(change).unwrap(),
            HubToDaemon::SessionSetPermissions {
                request_id: "r".into(),
                session_id: "s".into(),
                permission: "read-only".into(),
            }
        );
    }

    #[test]
    fn a_folder_is_an_absolute_path_of_this_system() {
        let (good, wrong) = if cfg!(windows) {
            ([r"C:\作業 フォルダー", r"\\server\share\x"], ["/home/x", r"C:x", r"\x"])
        } else {
            (["/", "/home/x y"], [r"C:\x", "~/x", "x/y"])
        };
        for p in good {
            assert_eq!(folder(&json!(p)), Ok(()), "{p}");
        }
        for p in wrong {
            assert!(folder(&json!(p)).is_err(), "{p}");
        }
        let (parent, made) = if cfg!(windows) {
            (r"C:\w", r"C:\w\x")
        } else {
            ("/w/", "/w/x")
        };
        let cmd = json!({ "parent": parent, "name": "x" });
        assert_eq!(summary("folder.create", &cmd, &Value::Null), made);
    }

    #[test]
    fn a_question_is_answered_with_what_it_offers() {
        let question = json!({ "id": "p", "toolName": "AskUserQuestion", "questions": [] });
        let answer = json!({ "sessionId": "s", "permissionId": "p", "decision": "allow" });
        assert!(check("permission.answer", &answer, &question).is_err());
        let deny = json!({ "sessionId": "s", "permissionId": "p", "decision": "deny" });
        assert!(check("permission.answer", &deny, &question).is_ok());
        let command = json!({ "id": "p", "toolName": "Bash", "summary": "ls" });
        assert!(check("permission.answer", &answer, &command).is_ok());
    }

    #[test]
    fn the_record_says_what_was_asked_and_no_secret() {
        let machine = json!({ "sessions": [{ "sessionId": "s", "name": "直す", "permissionRequests":
            [{ "id": "p", "toolName": "Bash", "summary": "ls" }] }] });
        let answer = json!({ "sessionId": "s", "permissionId": "p", "decision": "allow" });
        assert_eq!(summary("permission.answer", &answer, &machine), "[allow] Bash ls");
        let launch = json!({ "cwd": "/w", "agent": "codex", "trust": true, "effort": "high" });
        assert_eq!(
            summary("session.launch", &launch, &machine),
            "/w [trust] [codex] [effort: high]"
        );
        let key = json!({ "agent": "claude", "key": "secret", "name": "x" });
        assert_eq!(summary("account.api.add", &key, &machine), "[agent: claude]");
        let git = json!({ "name": "someone", "email": "someone@example.test" });
        assert_eq!(summary("setup.git", &git, &machine), "");
    }
}
