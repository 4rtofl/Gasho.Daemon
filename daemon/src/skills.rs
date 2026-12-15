// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The skills and custom commands that a session's Claude Code takes after "/" (skills.ts), read where Claude Code
// reads them (code.claude.com/docs/en/skills and …/plugins-reference): the person's ~/.claude, the session's folder
// and those above it up to the top of its repository, the enabled plugins, and the skills synced from claude.ai.
// Claude Code's built-in commands and bundled skills are inside Claude Code, so they are not here.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use futures_util::future::join_all;
use gasho_protocol::{SessionWorktree, SkillInfo};
use serde_json::{Map, Value};
use tokio::io::AsyncReadExt;

use crate::js;
use crate::util::{is_inside, resolve};

/// Synced skills always answer to this prefix. Their bare name answers too, unless another command has it.
const SYNCED_PREFIX: &str = "anthropic-skills:";
/// What is read of a SKILL.md or a command file: enough for its frontmatter and the start of its text.
const HEAD_BYTES: u64 = 16 * 1024;
const MAX_DESCRIPTION: usize = 200;
const MAX_SKILLS: usize = 1000;
/// How deep the folders of a commands folder are read ("a/b/c.md" is /a:b:c).
const MAX_COMMAND_DEPTH: usize = 3;

pub struct SkillPlaces {
    /// ~/.claude
    pub claude_dir: PathBuf,
    /// ~/.claude.json, which names the claude.ai account whose synced skills are used.
    pub claude_json: PathBuf,
    /// The session's folder.
    pub cwd: PathBuf,
    pub worktree: Option<SessionWorktree>,
    /// The plugins the session's Claude Code was started with (`--plugin-dir`): gasho-daemon's own.
    pub plugin_dirs: Vec<PathBuf>,
}

/// A skill or a command file as read: the name its frontmatter gives, its description, whether "/" offers it.
#[derive(Clone, Debug, Default)]
struct Entry {
    name: Option<String>,
    description: Option<String>,
    invocable: bool,
}

/// An entry and what runs it: the folder of a skill, or the command of a command file or a plugin's skill.
#[derive(Clone, Debug)]
struct Named {
    entry: Entry,
    key: String,
}

type Settings = Map<String, Value>;

/// What can be typed after "/" in a session's Claude Code, by name.
pub async fn list_skills(p: &SkillPlaces) -> Vec<SkillInfo> {
    let settings = join_all(
        [
            p.claude_dir.join("settings.json"),
            p.cwd.join(".claude").join("settings.json"),
            p.cwd.join(".claude").join("settings.local.json"),
        ]
        .iter()
        .map(|f| read_json(f)),
    )
    .await;
    // Later files win, key by key: the folder's local settings over its shared ones over the person's.
    let merged = |key: &str| -> Settings {
        let mut out = Settings::new();
        for s in settings.iter().flatten() {
            if let Some(Value::Object(o)) = s.get(key) {
                for (k, v) in o {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
        out
    };
    let overrides = merged("skillOverrides");
    let enabled = merged("enabledPlugins");

    let projects = project_dirs(&p.cwd, p.worktree.as_ref());
    let mut skill_dirs: Vec<PathBuf> = projects.iter().map(|d| d.join(".claude").join("skills")).collect();
    // A linked worktree without skills of its own at its top gets those of the repository's main checkout.
    if let Some(wt) = &p.worktree
        && wt.path != wt.repo
        && projects.contains(&resolve(Path::new(&wt.path)))
        && !is_dir(&Path::new(&wt.path).join(".claude").join("skills")).await
    {
        skill_dirs.push(Path::new(&wt.repo).join(".claude").join("skills"));
    }

    let personal = skills_in(&p.claude_dir.join("skills"), Some("synced")).await;
    let mut project = Vec::new();
    for d in &skill_dirs {
        project.extend(skills_in(d, None).await);
    }
    let personal_commands = commands_in(&p.claude_dir.join("commands"), true, "", 0).await;
    let mut project_commands = Vec::new();
    for d in &projects {
        project_commands.extend(commands_in(&d.join(".claude").join("commands"), true, "", 0).await);
    }
    let plugins = plugin_skills(p, &enabled).await;
    let synced = synced_skills(p).await;

    // The first of a name is the one Claude Code runs: a personal skill over a project one, a skill over a command.
    let mut out: Vec<SkillInfo> = Vec::new();
    let mut taken: HashSet<String> = HashSet::new();
    let mut add = |names: &[Option<&str>], e: &Entry, overridable: bool| {
        let Some(name) = names.iter().flatten().find(|n| !taken.contains(**n)) else {
            return;
        };
        taken.insert(name.to_string());
        if !e.invocable {
            return;
        }
        // skillOverrides name skills without a plugin's prefix (and plugins are not subject to them).
        let bare = name.strip_prefix(SYNCED_PREFIX).unwrap_or(name);
        if overridable && overrides.get(bare).and_then(Value::as_str) == Some("off") {
            return;
        }
        out.push(SkillInfo {
            name: name.to_string(),
            description: e.description.clone(),
        });
    };
    // In a folder of skills, the frontmatter's name is the command; the folder's name also runs it.
    for s in personal.iter().chain(&project) {
        add(&[s.entry.name.as_deref(), Some(&s.key)], &s.entry, true);
    }
    for c in personal_commands.iter().chain(&project_commands) {
        add(&[Some(&c.key)], &c.entry, true);
    }
    for s in &plugins {
        add(&[Some(&s.key)], &s.entry, false);
    }
    for s in &synced {
        add(&[Some(&s.key)], &s.entry, true);
    }
    // JavaScript compares the names by their UTF-16 code units.
    out.sort_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));
    out.truncate(MAX_SKILLS);
    out
}

/// The session's folder and those above it, up to the top of its worktree (only the folder, outside a repository).
fn project_dirs(cwd: &Path, worktree: Option<&SessionWorktree>) -> Vec<PathBuf> {
    let top = match worktree {
        Some(w) if is_inside(cwd, Path::new(&w.path)) => resolve(Path::new(&w.path)),
        _ => resolve(cwd),
    };
    let mut dirs = Vec::new();
    let mut d = resolve(cwd);
    loop {
        dirs.push(d.clone());
        match d.parent() {
            Some(parent) if d != top => d = parent.to_path_buf(),
            _ => return dirs,
        }
    }
}

/// The skills of a skills folder (`<name>/SKILL.md`), with their folder's name.
async fn skills_in(dir: &Path, skip: Option<&str>) -> Vec<Named> {
    let names: Vec<String> = names_in(dir)
        .await
        .into_iter()
        .filter(|n| Some(n.as_str()) != skip && valid_name(n))
        .collect();
    let mut out = Vec::new();
    for n in names {
        if let Some(e) = read_entry(&dir.join(&n).join("SKILL.md")).await {
            out.push(Named { entry: e, key: n });
        }
    }
    out
}

/// The command files of a commands folder: "deploy.md" is /deploy, "frontend/component.md" /frontend:component.
fn commands_in<'a>(
    dir: &'a Path,
    nested: bool,
    prefix: &'a str,
    depth: usize,
) -> std::pin::Pin<Box<dyn Future<Output = Vec<Named>> + Send + 'a>> {
    Box::pin(async move {
        let mut out = Vec::new();
        for n in names_in(dir).await {
            let file = dir.join(&n);
            let stat = tokio::fs::metadata(&file).await.ok();
            if stat.as_ref().is_some_and(std::fs::Metadata::is_dir) {
                if nested && depth < MAX_COMMAND_DEPTH && valid_name(&n) {
                    out.extend(commands_in(&file, nested, &format!("{prefix}{n}:"), depth + 1).await);
                }
                continue;
            }
            let Some(base) = n.strip_suffix(".md") else { continue };
            if !stat.is_some_and(|s| s.is_file()) || !valid_name(base) {
                continue;
            }
            if let Some(e) = read_entry(&file).await {
                out.push(Named {
                    entry: e,
                    key: format!("{prefix}{base}"),
                });
            }
        }
        out
    })
}

/// The skills and commands of the plugins Claude Code loads in the session's folder, as "<plugin>:<name>".
async fn plugin_skills(p: &SkillPlaces, enabled: &Settings) -> Vec<Named> {
    let installed = read_json(&p.claude_dir.join("plugins").join("installed_plugins.json")).await;
    let plugins = installed
        .as_ref()
        .and_then(|i| i.get("plugins"))
        .and_then(Value::as_object);
    let mut here = vec![resolve(&p.cwd)];
    if let Some(w) = &p.worktree {
        here.push(resolve(Path::new(&w.path)));
    }
    let mut out = Vec::new();
    for (id, installs) in plugins.into_iter().flatten() {
        let Some(installs) = installs.as_array() else { continue };
        let scope = |i: &Value| i.get("scope").and_then(Value::as_str).map(str::to_string);
        let of_here = |i: &&Value| {
            i.is_object()
                && matches!(scope(i).as_deref(), Some("project" | "local"))
                && i.get("projectPath")
                    .and_then(Value::as_str)
                    .is_some_and(|pp| here.contains(&resolve(Path::new(pp))))
        };
        let install = installs.iter().find(of_here).or_else(|| {
            installs
                .iter()
                .find(|i| i.is_object() && matches!(scope(i).as_deref(), Some("user" | "managed")))
        });
        let Some(path) = install.and_then(|i| i.get("installPath")).and_then(Value::as_str) else {
            continue;
        };
        let fallback = id.split('@').next().map(str::to_string);
        // `enabled[id] ?? manifest.defaultEnabled ?? true`, which must be true.
        let on = enabled.get(id).filter(|v| !v.is_null()).cloned();
        let use_it = move |m: &Settings| {
            on.clone()
                .or_else(|| m.get("defaultEnabled").filter(|v| !v.is_null()).cloned())
                .unwrap_or(Value::Bool(true))
                == Value::Bool(true)
        };
        out.extend(plugin_entries(&resolve(Path::new(path)), fallback.as_deref(), use_it).await);
    }
    // A plugin given with --plugin-dir is loaded for that session whatever the settings say.
    for dir in &p.plugin_dirs {
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned());
        out.extend(plugin_entries(&resolve(dir), name.as_deref(), |_| true).await);
    }
    out
}

/// The skills and commands of the plugin in `root`, as "<plugin>:<name>"; none when `use_it` says it is off.
async fn plugin_entries(root: &Path, fallback: Option<&str>, use_it: impl Fn(&Settings) -> bool) -> Vec<Named> {
    let manifest = read_json(&root.join(".claude-plugin").join("plugin.json"))
        .await
        .unwrap_or_default();
    if !use_it(&manifest) {
        return Vec::new();
    }
    let name = match manifest.get("name").and_then(Value::as_str) {
        Some(n) if valid_name(n) => Some(n.to_string()),
        _ => fallback.map(str::to_string),
    };
    let Some(name) = name.filter(|n| valid_name(n)) else {
        return Vec::new();
    };
    let skills = plugin_skill_entries(root, &manifest, &name).await;
    let commands = plugin_command_entries(root, &manifest).await;
    let mut out: Vec<Named> = skills
        .into_iter()
        .map(|s| {
            let key = match &s.entry.name {
                Some(n) if n.starts_with(&format!("{name}:")) => n.clone(),
                Some(n) => format!("{name}:{n}"),
                None => format!("{name}:{}", s.key),
            };
            Named { entry: s.entry, key }
        })
        .collect();
    out.extend(commands.into_iter().map(|c| Named {
        key: format!("{name}:{}", c.key),
        entry: c.entry,
    }));
    out
}

/// A plugin's skills: its `skills/` folder, the folders its manifest adds (each a folder of skills or one skill), or
/// the plugin itself when it is one SKILL.md. A folder's name that the "/" menu cannot show has those characters as
/// "-".
async fn plugin_skill_entries(root: &Path, manifest: &Settings, plugin: &str) -> Vec<Named> {
    let listed = paths_of(root, manifest.get("skills"));
    let default_dir = root.join("skills");
    if listed.is_empty() && !is_dir(&default_dir).await {
        return match read_entry(&root.join("SKILL.md")).await {
            Some(e) => vec![Named {
                entry: e,
                key: plugin.into(),
            }],
            None => Vec::new(),
        };
    }
    let mut dirs = vec![default_dir.clone()];
    dirs.extend(listed.into_iter().filter(|d| *d != default_dir));
    let mut out = Vec::new();
    for dir in dirs {
        if let Some(one) = read_entry(&dir.join("SKILL.md")).await {
            let key = if dir == root {
                plugin.to_string()
            } else {
                dir.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            };
            out.push(Named { entry: one, key });
            continue;
        }
        for n in names_in(&dir).await {
            if let Some(e) = read_entry(&dir.join(&n).join("SKILL.md")).await {
                let key = n.chars().map(|c| if refused_char(c) { '-' } else { c }).collect();
                out.push(Named { entry: e, key });
            }
        }
    }
    out
}

/// A plugin's commands: its `commands/` folder (its files, not its folders), or what its manifest names instead.
async fn plugin_command_entries(root: &Path, manifest: &Settings) -> Vec<Named> {
    let declared = manifest.get("commands");
    if let Some(Value::Object(declared)) = declared {
        let mut out = Vec::new();
        for (command, spec) in declared {
            if !valid_name(command) || !spec.is_object() {
                continue;
            }
            let file = spec
                .get("source")
                .and_then(Value::as_str)
                .and_then(|s| paths_of(root, Some(&Value::String(s.into()))).into_iter().next());
            let e = match (file, spec.get("content").and_then(Value::as_str)) {
                (Some(f), _) => read_entry(&f).await,
                (None, Some(content)) => Some(entry_of(content)),
                (None, None) => None,
            };
            let Some(mut e) = e else { continue };
            if let Some(d) = spec.get("description").and_then(Value::as_str) {
                e.description = one_line(Some(d));
            }
            out.push(Named {
                entry: e,
                key: command.clone(),
            });
        }
        return out;
    }
    let listed = if declared.is_none() {
        vec![root.join("commands")]
    } else {
        paths_of(root, declared)
    };
    let mut out = Vec::new();
    for p in listed {
        if is_dir(&p).await {
            out.extend(commands_in(&p, false, "", 0).await);
            continue;
        }
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let base = name.strip_suffix(".md").unwrap_or(&name).to_string();
        if name.ends_with(".md")
            && valid_name(&base)
            && let Some(e) = read_entry(&p).await
        {
            out.push(Named { entry: e, key: base });
        }
    }
    out
}

/// The skills synced from the claude.ai account Claude Code is signed in with, as "anthropic-skills:<name>".
async fn synced_skills(p: &SkillPlaces) -> Vec<Named> {
    let json = read_json(&p.claude_json).await;
    let account = json.as_ref().and_then(|j| j.get("oauthAccount"));
    let (Some(org), Some(acc)) = (
        account.and_then(|a| a.get("organizationUuid")).and_then(Value::as_str),
        account.and_then(|a| a.get("accountUuid")).and_then(Value::as_str),
    ) else {
        return Vec::new();
    };
    let folder = format!("{org}_{acc}");
    if !valid_name(&folder) {
        return Vec::new();
    }
    skills_in(&p.claude_dir.join("skills").join("synced").join(folder), None)
        .await
        .into_iter()
        .map(|s| Named {
            key: format!("{SYNCED_PREFIX}{}", s.entry.name.clone().unwrap_or(s.key)),
            entry: s.entry,
        })
        .collect()
}

/// The manifest's paths (one, or several) inside the plugin's folder; those outside it are not loaded.
fn paths_of(root: &Path, value: Option<&Value>) -> Vec<PathBuf> {
    let list: Vec<&str> = match value {
        Some(Value::String(s)) => vec![s],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    list.into_iter()
        .map(|v| resolve(&root.join(v)))
        .filter(|p| is_inside(p, root))
        .collect()
}

/// A SKILL.md or a command file, or None when there is none.
async fn read_entry(file: &Path) -> Option<Entry> {
    read_head(file).await.map(|t| entry_of(&t))
}

fn entry_of(text: &str) -> Entry {
    let (fields, body) = frontmatter(text);
    // Without a description, Claude Code uses the first line of the text.
    let first = body
        .split('\n')
        .map(|l| js::trim(l.trim_start_matches('#')).to_string())
        .find(|l| !l.is_empty());
    let name = fields.iter().find(|(k, _)| k == "name").map(|(_, v)| v.clone());
    let described = fields
        .iter()
        .find(|(k, _)| k == "description")
        .map(|(_, v)| v.clone())
        .filter(|d| !d.is_empty());
    let description = one_line(described.or(first).as_deref());
    let invocable = fields
        .iter()
        .find(|(k, _)| k == "user-invocable")
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    Entry {
        name: name.filter(|n| valid_name(n)),
        description,
        invocable: !matches!(invocable.to_ascii_lowercase().as_str(), "false" | "no" | "off" | "0"),
    }
}

/// The top-level keys of a Markdown file's frontmatter (from a first line "---" to the next), each value as one line
/// of text: a quoted string, a block scalar ("|", ">") or a plain value over several lines. Nested values come as
/// text. The last of a key counts, in the place of its first.
pub fn frontmatter(text: &str) -> (Vec<(String, String)>, String) {
    let text_nb = text.strip_prefix('\u{feff}').unwrap_or(text);
    let lines: Vec<&str> = text_nb.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    // `^(---|\.\.\.)\s*$`
    let is_end = |l: &str| (l.starts_with("---") || l.starts_with("...")) && l[3..].chars().all(js::is_space);
    let end = if lines.first().map(|l| js::trim_end(l)) == Some("---") {
        lines
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, l)| is_end(l))
            .map(|(i, _)| i)
    } else {
        None
    };
    let Some(end) = end else {
        return (Vec::new(), text.to_string());
    };
    let mut fields: Vec<(String, String)> = Vec::new();
    let mut i = 1;
    while i < end {
        let line = lines[i];
        let Some((key, first)) = key_line(line) else {
            i += 1;
            continue;
        };
        let first = js::trim(first).to_string();
        let mut more = Vec::new();
        while i + 1 < end && (lines[i + 1].starts_with(js::is_space) || js::trim(lines[i + 1]).is_empty()) {
            i += 1;
            more.push(js::trim(lines[i]).to_string());
        }
        let value = if block_scalar(&first) {
            more.join(" ")
        } else if first.starts_with('"') {
            double_quoted(&[vec![first.clone()], more].concat().join(" "))
        } else if first.starts_with('\'') {
            let v = [vec![first.clone()], more].concat().join(" ");
            let v = v.strip_prefix('\'').unwrap_or(&v);
            let v = v.strip_suffix('\'').unwrap_or(v);
            v.replace("''", "'")
        } else {
            [vec![first.clone()], more].concat().join(" ")
        };
        let value = js::trim(&collapse(&value)).to_string();
        match fields.iter_mut().find(|(k, _)| *k == key) {
            Some(f) => f.1 = value,
            None => fields.push((key, value)),
        }
        i += 1;
    }
    (fields, lines[end + 1..].join("\n"))
}

/// `^([A-Za-z0-9_-]+)\s*:(?:\s+(.*))?$`: a key and what follows it.
fn key_line(line: &str) -> Option<(String, &str)> {
    let n = line
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
        .count();
    if n == 0 {
        return None;
    }
    let rest = js::trim_start(&line[n..]);
    let rest = rest.strip_prefix(':')?;
    if rest.is_empty() {
        return Some((line[..n].into(), ""));
    }
    // `\s+(.*)$`: a blank first, and `.` takes no line break.
    if !rest.starts_with(js::is_space) || rest.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    Some((line[..n].into(), rest))
}

/// `^[|>][+-]?\d*(\s+#.*)?$`.
fn block_scalar(s: &str) -> bool {
    let Some(rest) = s.strip_prefix(['|', '>']) else {
        return false;
    };
    let rest = rest.strip_prefix(['+', '-']).unwrap_or(rest);
    let rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    if rest.is_empty() {
        return true;
    }
    let t = js::trim_start(rest);
    t.len() < rest.len() && t.starts_with('#')
}

/// Blanks of any length as one space (`\s+` → " ").
fn collapse(s: &str) -> String {
    let mut out = String::new();
    let mut blank = false;
    for c in s.chars() {
        if js::is_space(c) {
            blank = true;
            continue;
        }
        if blank {
            out.push(' ');
            blank = false;
        }
        out.push(c);
    }
    if blank {
        out.push(' ');
    }
    out
}

fn double_quoted(s: &str) -> String {
    if let Ok(Value::String(v)) = serde_json::from_str::<Value>(s) {
        return v;
    }
    // YAML escapes that JSON does not take: shown as written.
    let s = s.strip_prefix('"').unwrap_or(s);
    s.strip_suffix('"').unwrap_or(s).to_string()
}

pub(crate) fn one_line(s: Option<&str>) -> Option<String> {
    let t = js::trim(&collapse(s?)).to_string();
    if t.is_empty() {
        return None;
    }
    let units: Vec<u16> = t.encode_utf16().collect();
    if units.len() > MAX_DESCRIPTION {
        return Some(format!("{}…", String::from_utf16_lossy(&units[..MAX_DESCRIPTION - 1])));
    }
    Some(t)
}

/// Characters Claude Code refuses in a command's name (blanks too: a name with them cannot be typed as one word):
/// `[\s<>\p{Cc}\p{Cf}\p{Co}\p{Cn}]`.
fn refused_char(c: char) -> bool {
    let u = c as u32;
    js::is_space(c)
        || c == '<'
        || c == '>'
        || c.is_control()
        // Format characters (Cf) that names meet: soft hyphen, the zero-width and bidirectional marks, BOM.
        || matches!(u, 0xad | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x180e | 0x200b..=0x200f | 0x202a..=0x202e | 0x2060..=0x2064 | 0x2066..=0x206f | 0xfeff | 0xfff9..=0xfffb)
        // Private use (Co).
        || matches!(u, 0xe000..=0xf8ff | 0xf0000..=0xffffd | 0x100000..=0x10fffd)
        // Noncharacters, which are unassigned (Cn).
        || (0xfdd0..=0xfdef).contains(&u)
        || u & 0xfffe == 0xfffe
}

fn valid_name(n: &str) -> bool {
    let len = crate::util::js_len(n);
    len > 0 && len <= 200 && !n.starts_with('.') && !n.chars().any(refused_char)
}

async fn names_in(dir: &Path) -> Vec<String> {
    let Ok(mut rd) = tokio::fs::read_dir(dir).await else {
        return Vec::new();
    };
    let mut names = Vec::new();
    while let Ok(Some(e)) = rd.next_entry().await {
        let n = e.file_name().to_string_lossy().into_owned();
        if !n.starts_with('.') {
            names.push(n);
        }
    }
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    names
}

async fn is_dir(p: &Path) -> bool {
    tokio::fs::metadata(p).await.is_ok_and(|m| m.is_dir())
}

/// The start of a file, or None when it is not a file that can be read.
async fn read_head(file: &Path) -> Option<String> {
    // A FIFO would block the open: only regular files are opened.
    if !tokio::fs::metadata(file).await.ok()?.is_file() {
        return None;
    }
    let fh = tokio::fs::File::open(file).await.ok()?;
    let mut buf = Vec::new();
    fh.take(HEAD_BYTES).read_to_end(&mut buf).await.ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

async fn read_json(file: &Path) -> Option<Settings> {
    let text = tokio::fs::read_to_string(file).await.ok()?;
    match serde_json::from_str(&text).ok()? {
        Value::Object(o) => Some(o),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    #[test]
    fn frontmatter_values() {
        let (f, body) = frontmatter(
            "---\nname: a\ndescription: >\n  folded\n  text\nother: \"q\\u0041\"\nx: 'it''s'\n---\n# Title\n",
        );
        assert_eq!(
            f,
            [
                ("name".to_string(), "a".to_string()),
                ("description".into(), "folded text".into()),
                ("other".into(), "qA".into()),
                ("x".into(), "it's".into())
            ]
        );
        assert_eq!(body, "# Title\n");
        let (f, body) = frontmatter("no frontmatter");
        assert!(f.is_empty());
        assert_eq!(body, "no frontmatter");
    }

    #[test]
    fn entries() {
        let e = entry_of("---\nuser-invocable: false\n---\n## Does things\n");
        assert_eq!((e.description.as_deref(), e.invocable), (Some("Does things"), false));
        let e = entry_of(&format!("---\nname: bad name\ndescription: {}\n---\n", "a".repeat(300)));
        assert_eq!(e.name, None);
        assert_eq!(e.description.unwrap().chars().count(), 200);
    }

    #[tokio::test]
    async fn skills_of_a_session() {
        let tmp = tempfile::tempdir().unwrap();
        let claude = tmp.path().join(".claude");
        let repo = tmp.path().join("repo");
        let cwd = repo.join("app");
        std::fs::create_dir_all(&cwd).unwrap();
        write(
            &claude.join("skills/review/SKILL.md"),
            "---\nname: impl-review\ndescription: Reviews\n---\n",
        );
        write(&claude.join("skills/off/SKILL.md"), "---\ndescription: Off\n---\n");
        write(&claude.join("commands/deploy.md"), "Deploys it\n");
        write(
            &claude.join("commands/front/comp.md"),
            "---\ndescription: Component\n---\n",
        );
        write(
            &claude.join("settings.json"),
            r#"{"skillOverrides":{"off":"off"},"enabledPlugins":{"p@m":true}}"#,
        );
        write(
            &repo.join(".claude/skills/review/SKILL.md"),
            "---\ndescription: Project review\n---\n",
        );
        write(&cwd.join(".claude/commands/local.md"), "Local\n");
        let plugin = tmp.path().join("plugins/p");
        write(&plugin.join(".claude-plugin/plugin.json"), r#"{"name":"pl"}"#);
        write(&plugin.join("skills/do/SKILL.md"), "---\ndescription: Does\n---\n");
        write(&plugin.join("commands/run.md"), "Runs\n");
        write(
            &claude.join("plugins/installed_plugins.json"),
            &format!(
                r#"{{"plugins":{{"p@m":[{{"scope":"user","installPath":"{}"}}]}}}}"#,
                plugin.display()
            ),
        );
        write(
            &tmp.path().join(".claude.json"),
            r#"{"oauthAccount":{"organizationUuid":"o","accountUuid":"a"}}"#,
        );
        write(
            &claude.join("skills/synced/o_a/pdf/SKILL.md"),
            "---\ndescription: PDF\n---\n",
        );
        let places = SkillPlaces {
            claude_dir: claude,
            claude_json: tmp.path().join(".claude.json"),
            cwd: cwd.clone(),
            worktree: Some(SessionWorktree {
                path: repo.to_string_lossy().into(),
                repo: repo.to_string_lossy().into(),
                branch: None,
            }),
            plugin_dirs: Vec::new(),
        };
        let got: Vec<(String, Option<String>)> = list_skills(&places)
            .await
            .into_iter()
            .map(|s| (s.name, s.description))
            .collect();
        let want: Vec<(String, Option<String>)> = [
            ("anthropic-skills:pdf", "PDF"),
            ("deploy", "Deploys it"),
            ("front:comp", "Component"),
            ("impl-review", "Reviews"),
            ("local", "Local"),
            ("pl:do", "Does"),
            ("pl:run", "Runs"),
            ("review", "Project review"),
        ]
        .iter()
        .map(|(n, d)| (n.to_string(), Some(d.to_string())))
        .collect();
        assert_eq!(got, want);
    }

    // agent-worktrees.test.ts:80
    #[tokio::test]
    async fn the_plugin_has_the_skills_and_the_menu_of_a_session_started_with_it_lists_them_under_its_name() {
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../claude-plugin");
        let manifest = read_json(&plugin.join(".claude-plugin/plugin.json")).await.unwrap();
        assert_eq!(manifest["name"], "gasho");
        let empty = tempfile::tempdir().unwrap();
        let places = |plugin_dirs: Vec<PathBuf>| SkillPlaces {
            claude_dir: empty.path().join("claude"),
            claude_json: empty.path().join("claude.json"),
            cwd: empty.path().to_path_buf(),
            worktree: None,
            plugin_dirs,
        };
        let names: Vec<String> = list_skills(&places(vec![plugin]))
            .await
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(
            names,
            [
                "gasho:launch-gasho-session",
                "gasho:manage-gasho-automations",
                "gasho:remove-gasho-worktree",
                "gasho:verify-in-chrome"
            ]
        );
        assert!(list_skills(&places(Vec::new())).await.is_empty());
    }
}
