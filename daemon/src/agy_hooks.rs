// Antigravity's hook that asks before a file is written outside the session's folder (4rtofl/Gasho.Daemon#129).
// agy asks before it writes outside its workspace, except into /tmp (agy 1.5.25 and 1.5.26): a PreToolUse hook, agy's
// supported way of extending it, answers `force_ask` there, so that the permission dialog opens in Gasho as for the
// others. The hook is an entry named `gasho` in agy's global hooks file (~/.gemini/config/hooks.json; agy does not
// load hooks from a plugin's folder, nor from settings.json), which agy reads again as it changes. Its command is
// `gasho-daemon antigravity-hook`, which reads the tool call on its standard input. The agy Gasho starts has
// SESSION_ENV, which its hooks inherit; in any other agy the hook answers `allow` (agy's own rules decide), so agy
// outside Gasho goes on as before.
//
// agy lets the call through when its hook fails (exits with an error, answers no JSON, takes too long, or is not
// there; agy 1.5.26): the hook neither reaches the daemon nor fails on what it reads, and in a session of Gasho always
// answers. Once gasho-daemon is removed, its command is not there and agy goes back to what it did before.
//
// The daemon puts the entry in when it starts a session of Antigravity and the entry is not there, and says so once.
// `antigravity-hooks uninstall` takes it out and leaves OFF_FILE in the daemon's state folder, so that the daemon does
// not put it back; an entry turned off in agy's `/hooks` (`"enabled": false`) is not written over either. Each
// session started meanwhile says that the hook is off. `antigravity-hooks install` puts it back in both cases.
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use serde_json::{Map, Value, json};

/// The name of Gasho's entry in agy's hooks file: the one entry Gasho adds and takes away.
pub const HOOK_NAME: &str = "gasho";
/// The tools that write a file, by the names agy gives them (its hooks' documentation; agy 1.5.26).
/// `generate_image` saves into agy's own folder (it is given no path), and copying it elsewhere is a command, which
/// agy asks about.
pub const MATCHER: &str = "write_file|edit_file";
/// The words that end the hook's command, after the program.
pub const HOOK_WORDS: [&str; 1] = ["antigravity-hook"];
/// Set on the agy Gasho starts (and so on its hooks): the hook asks about writes outside the workspace only there.
pub const SESSION_ENV: &str = "GASHO_AGY_SESSION";
/// The hooks file to use in place of agy's global one (tests, and a person who keeps it elsewhere).
pub const FILE_ENV: &str = "GASHO_AGY_HOOKS_FILE";
/// Left in the daemon's state folder by `antigravity-hooks uninstall`: the daemon does not put the entry back.
pub const OFF_FILE: &str = "antigravity-hooks-off";
/// How long agy waits for the hook (seconds).
const TIMEOUT: u64 = 10;
/// Why the write is asked about: agy sends it no further than its log (it does not reach the client).
const OUTSIDE: &str = "Gasho: このファイルは、セッションのフォルダーの外にあります。";
const NO_PATH: &str = "Gasho: 書き込むファイルのパスが分かりません。";

/// agy's global hooks file under `home`.
pub fn hooks_file(home: &Path) -> PathBuf {
    home.join(".gemini").join("config").join("hooks.json")
}

/// The hooks file the daemon and `antigravity-hooks` change: FILE_ENV, else agy's global one.
pub fn default_file() -> PathBuf {
    match std::env::var_os(FILE_ENV) {
        Some(f) if !f.is_empty() => PathBuf::from(f),
        _ => hooks_file(&crate::util::home_dir()),
    }
}

/// `file` as the messages show it: under the home folder, from `~`.
pub fn shown(file: &Path) -> String {
    match file.strip_prefix(crate::util::home_dir()) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => file.display().to_string(),
    }
}

/// `antigravity-hook`: answers agy's PreToolUse (on the standard input) on the standard output. It always answers and
/// ends well, whatever it reads: agy lets the call through when its hook fails. Nothing of the environment is written.
pub fn hook_main() {
    let mut input = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut input);
    let input = serde_json::from_slice::<Value>(&input).ok();
    let gasho = std::env::var_os(SESSION_ENV).is_some_and(|v| !v.is_empty());
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{}", decide(input.as_ref(), gasho));
    let _ = out.flush();
}

/// The command of the hook: `program` (a path an update keeps, see install.rs) with HOOK_WORDS.
pub fn hook_command(program: &Path) -> String {
    let mut words = vec![program.to_string_lossy().into_owned()];
    words.extend(HOOK_WORDS.iter().map(|w| w.to_string()));
    crate::session_args::command_of(&words)
}

/// Gasho's entry of the hooks file.
pub fn hook_entry(program: &Path) -> Value {
    json!({
        "PreToolUse": [{
            "matcher": MATCHER,
            "hooks": [{ "type": "command", "command": hook_command(program), "timeout": TIMEOUT }]
        }]
    })
}

// ---- the decision ----

/// What the hook answers agy for a tool call (`input`, the JSON on its standard input). `gasho`: the agy that calls it
/// was started by Gasho. Outside Gasho, and for a file inside the workspace, `allow` leaves the decision to agy's own
/// rules (it does not approve anything). A file outside the workspace, or one whose path cannot be read, is asked
/// about whatever agy remembers (`force_ask`).
pub fn decide(input: Option<&Value>, gasho: bool) -> Value {
    if !gasho {
        return json!({ "decision": "allow" });
    }
    match input.and_then(write_target) {
        None => json!({ "decision": "force_ask", "reason": NO_PATH }),
        Some((file, workspace)) => {
            if workspace.iter().any(|w| file.starts_with(w)) {
                json!({ "decision": "allow" })
            } else {
                json!({ "decision": "force_ask", "reason": OUTSIDE })
            }
        }
    }
}

/// The file a tool call writes, and the folders of the workspace, as real paths (links followed). None when the input
/// does not say the file, or says it relative to no folder.
fn write_target(input: &Value) -> Option<(PathBuf, Vec<PathBuf>)> {
    let cwd = input.get("cwd").and_then(Value::as_str).filter(|s| !s.is_empty());
    let path = input.pointer("/toolCall/args/Path").and_then(Value::as_str)?;
    let path = path.strip_prefix("file://").unwrap_or(path);
    if path.is_empty() {
        return None;
    }
    let path = Path::new(path);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        Path::new(cwd?).join(path)
    };
    let mut workspace: Vec<PathBuf> = input
        .get("workspacePaths")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(Path::new)
        .filter(|p| p.is_absolute())
        .map(real_path)
        .collect();
    if workspace.is_empty() {
        workspace.extend(cwd.map(Path::new).filter(|p| p.is_absolute()).map(real_path));
    }
    Some((real_path(&path), workspace))
}

/// `path` (absolute) as the file system will take it: the deepest part of it that is there with its links followed,
/// then the rest, which is not there yet, with `.` and `..` worked out. A file to be written may not be there yet, and
/// a link inside the workspace may lead out of it.
pub fn real_path(path: &Path) -> PathBuf {
    let mut there = path.to_path_buf();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(real) = std::fs::canonicalize(&there) {
            let mut out = real;
            for part in rest.iter().rev() {
                push_part(&mut out, Path::new(part));
            }
            return out;
        }
        match (there.file_name().map(|n| n.to_os_string()), there.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                there = parent.to_path_buf();
            }
            // `..` at the end, or nothing of it is there (the root always is).
            _ => return lexical(path),
        }
    }
}

/// `path` with `.` and `..` worked out without the file system.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    push_part(&mut out, path);
    out
}

fn push_part(out: &mut PathBuf, part: &Path) {
    for c in part.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
}

// ---- the hooks file ----

/// What became of the hooks file.
#[derive(Debug, PartialEq, Eq)]
pub enum Changed {
    /// It was as asked already: not written.
    Kept,
    /// Gasho's entry is there turned off (`"enabled": false`, as agy's `/hooks` turns a hook off): the person's choice,
    /// not written over.
    TurnedOff,
    /// Written; the backup of what it was (None when there was no file).
    Written { backup: Option<PathBuf> },
}

/// Gasho's entry in the hooks file (its text), for `doctor`.
#[derive(Debug, PartialEq, Eq)]
pub enum Entry {
    /// As `program` would write it.
    Installed,
    /// Not there (nor the file).
    Missing,
    /// Turned off (`"enabled": false`).
    TurnedOff,
    /// There, but not as it would be written now (another program, an older form).
    Other,
    /// The file is not a JSON object.
    Unreadable,
}

/// Gasho's entry in the hooks file (`text`: None when there is no file).
pub fn entry_of(text: Option<&str>, program: &Path) -> Entry {
    let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
        return Entry::Missing;
    };
    let Ok(Value::Object(hooks)) = serde_json::from_str::<Value>(text) else {
        return Entry::Unreadable;
    };
    match hooks.get(HOOK_NAME) {
        None => Entry::Missing,
        Some(e) if *e == hook_entry(program) => Entry::Installed,
        Some(e) if turned_off(e) => Entry::TurnedOff,
        Some(_) => Entry::Other,
    }
}

fn turned_off(entry: &Value) -> bool {
    entry.get("enabled") == Some(&Value::Bool(false))
}

/// Puts Gasho's entry into the hooks file, in place of an earlier one; the other entries are kept as they are. Not
/// written when it is there already, nor (unless `force`) when the person turned it off. A file that is not a JSON
/// object is left alone (an error).
pub fn install(file: &Path, program: &Path, force: bool) -> Result<Changed, String> {
    let mut off = false;
    let changed = change(file, |hooks| {
        let entry = hook_entry(program);
        match hooks.get(HOOK_NAME) {
            Some(e) if *e == entry => false,
            Some(e) if turned_off(e) && !force => {
                off = true;
                false
            }
            _ => {
                hooks.insert(HOOK_NAME.into(), entry);
                true
            }
        }
    })?;
    Ok(if off { Changed::TurnedOff } else { changed })
}

/// Takes Gasho's entry out of the hooks file; the others are kept. Not written when it is not there.
pub fn uninstall(file: &Path) -> Result<Changed, String> {
    change(file, |hooks| hooks.remove(HOOK_NAME).is_some())
}

/// What a session of Antigravity is started with: puts Gasho's entry into `file` unless it was taken out with
/// `antigravity-hooks uninstall` (OFF_FILE in `state_dir`) or turned off. Returns what to tell the person: that it was
/// put in (once: it is there from then on), that it is off, or that it could not be put in.
pub fn ensure(file: &Path, state_dir: &Path, program: &Path) -> Option<String> {
    let off = || {
        format!(
            "Antigravity の hook を外しているので、セッションのフォルダーの外（/tmp など）へのファイルの書き込みに確認が出ません。入れ直すには gasho-daemon antigravity-hooks install を実行してください（{}）。",
            shown(file)
        )
    };
    if state_dir.join(OFF_FILE).exists() {
        return Some(off());
    }
    if program.as_os_str().is_empty() {
        return Some("Antigravity の hook を入れられませんでした：gasho-daemon の場所が分かりません。".into());
    }
    match install(file, program, false) {
        Ok(Changed::Kept) => None,
        Ok(Changed::TurnedOff) => Some(off()),
        Ok(Changed::Written { backup }) => {
            let backup = backup
                .map(|b| format!("（元のファイル：{}）", shown(&b)))
                .unwrap_or_default();
            crate::log!("put Gasho's hook of Antigravity into {}", file.display());
            Some(format!(
                "Antigravity の hook を {} に入れました{backup}。Gasho のセッションで、セッションのフォルダーの外（/tmp など）へのファイルの書き込みに確認を出します。Gasho の外で使う agy の動きは変わりません。外すには gasho-daemon antigravity-hooks uninstall を実行してください。",
                shown(file)
            ))
        }
        Err(e) => {
            crate::log!("could not put Gasho's hook of Antigravity in: {e}");
            Some(format!(
                "Antigravity の hook を入れられませんでした（{e}）。セッションのフォルダーの外（/tmp など）へのファイルの書き込みに確認が出ません。"
            ))
        }
    }
}

/// `doctor`'s check of the hook, when agy is there (`agy`) or the hooks file has Gasho's entry.
pub fn check(file: &Path, state_dir: &Path, program: &Path, agy: bool) -> Option<crate::setup::Check> {
    use crate::setup::{Check, Level};
    let text = std::fs::read_to_string(file).ok();
    let entry = entry_of(text.as_deref(), program);
    let removed = state_dir.join(OFF_FILE).exists();
    if !agy && entry == Entry::Missing {
        return None;
    }
    let install = || Some("gasho-daemon antigravity-hooks install を実行してください".to_string());
    let (level, detail, hint) = match entry {
        Entry::Installed => (Level::Ok, format!("{} に入っています", shown(file)), None),
        Entry::Missing if removed => (
            Level::Warn,
            "外しています（antigravity-hooks uninstall）。セッションのフォルダーの外への書き込みに確認が出ません"
                .into(),
            install(),
        ),
        Entry::Missing => (
            Level::Ok,
            "まだ入っていません。Antigravity のセッションを起動するときに入れます".into(),
            None,
        ),
        Entry::TurnedOff => (
            Level::Warn,
            format!(
                "{} で切ってあります（enabled: false）。セッションのフォルダーの外への書き込みに確認が出ません",
                shown(file)
            ),
            install(),
        ),
        Entry::Other => (
            Level::Warn,
            format!(
                "{} の gasho の項目が、今の gasho-daemon の書くものと違います",
                shown(file)
            ),
            install(),
        ),
        Entry::Unreadable => (
            Level::Warn,
            format!("{} が JSON のオブジェクトではないので、入れられません", shown(file)),
            None,
        ),
    };
    Some(Check {
        level,
        name: "Antigravity の hook".into(),
        detail,
        hint,
    })
}

/// Reads the hooks file (an empty object when it is not there), lets `edit` change it, and writes it back when it
/// says it did, with a backup of the file it was beside it first.
fn change(file: &Path, edit: impl FnOnce(&mut Map<String, Value>) -> bool) -> Result<Changed, String> {
    let shown = file.display();
    let original = match std::fs::read_to_string(file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{shown}: {e}")),
    };
    let mut hooks = match original.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(t) => match serde_json::from_str::<Value>(t).map_err(|e| format!("{shown}: {e}"))? {
            Value::Object(m) => m,
            _ => return Err(format!("{shown}: not a JSON object")),
        },
        None => Map::new(),
    };
    if !edit(&mut hooks) {
        return Ok(Changed::Kept);
    }
    let backup = match &original {
        Some(o) => {
            let backup = PathBuf::from(format!("{shown}.bak"));
            std::fs::write(&backup, o).map_err(|e| format!("{}: {e}", backup.display()))?;
            Some(backup)
        }
        None => None,
    };
    let text = format!("{}\n", crate::js::stringify_pretty(&Value::Object(hooks)));
    crate::hooks::write_whole(file, &text).map_err(|e| format!("{shown}: {e}"))?;
    Ok(Changed::Written { backup })
}

#[cfg(test)]
mod tests;
