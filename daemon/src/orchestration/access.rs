// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// How far a subtask may go without asking the person (4rtofl/Gasho.Daemon#500): never further than the session that
// gives it. The orchestration tools are called without asking, so a session with a read-only sandbox, or one that asks
// before each change, must not write or run through a subtask what it could not itself. Each agent has modes of its own:
// they are put on one scale here (Access), and a subtask's session is started, and started again, with its agent's
// nearest mode that goes no further.
use std::path::Path;

use gasho_protocol::{AgentKind, PermissionAccess};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::Isolation;

/// How far a session goes without asking the person, the narrowest first.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Access {
    /// It changes nothing (a plan mode, a read-only sandbox); also what is taken when its mode cannot be told.
    Read,
    /// It asks about each change and each command.
    Ask,
    /// It changes the files of its folder, or runs commands that can change nothing else.
    Edit,
    /// It also runs the commands its agent takes for safe, or any.
    Auto,
}

impl Access {
    /// Of a session of Claude Code, by its permission mode (screen::mode_shown).
    pub fn of_claude(mode: Option<&str>) -> Access {
        match mode {
            // The manual mode is "default" where Claude Code notes it itself.
            Some("manual" | "default" | "dontAsk") => Access::Ask,
            Some("acceptEdits") => Access::Edit,
            Some("auto" | "bypassPermissions") => Access::Auto,
            _ => Access::Read,
        }
    }

    /// Of a session of Claude Code, by the mode it noted last in its `transcript`: in lines of their own and with each
    /// message of the person's (2.1.337 to 2.1.354).
    pub fn noted_by_claude(transcript: &str) -> Option<Access> {
        let mut lines = transcript.lines().rev().filter(|l| l.contains("\"permissionMode\""));
        lines.find_map(|l| {
            let line: Value = serde_json::from_str(l).ok()?;
            Some(Access::of_claude(Some(line.get("permissionMode")?.as_str()?)))
        })
    }

    /// Of a thread of Codex's app-server, by its sandbox (`sandbox` of the answer to thread/start, `sandboxPolicy` of
    /// its settings) and its `approvalPolicy`.
    pub fn of_codex(settings: &Value) -> Access {
        let sandbox = settings.get("sandbox").or_else(|| settings.get("sandboxPolicy"));
        let access = match sandbox.and_then(|s| s.get("type")).and_then(Value::as_str) {
            Some("workspaceWrite") => Access::Edit,
            Some("dangerFullAccess") => Access::Auto,
            _ => Access::Read,
        };
        // It asks about each command it does not know to be harmless.
        if settings.get("approvalPolicy") == Some(&json!("untrusted")) {
            access.min(Access::Ask)
        } else {
            access
        }
    }

    /// Of a session over ACP (Antigravity, Codex over codex-acp), by its mode (configOptions' category "mode").
    pub fn of_acp(mode: Option<&str>) -> Access {
        match mode {
            Some("default") => Access::Ask,
            Some("accept-edits" | "workspace-write" | "agent") => Access::Edit,
            Some("auto" | "agent-full-access" | "full-access") => Access::Auto,
            _ => Access::Read,
        }
    }
}

impl From<Access> for PermissionAccess {
    fn from(access: Access) -> PermissionAccess {
        match access {
            Access::Read => PermissionAccess::Read,
            Access::Ask => PermissionAccess::Ask,
            Access::Edit => PermissionAccess::Edit,
            Access::Auto => PermissionAccess::Auto,
        }
    }
}

/// Whether a session over ACP in `mode` asks about each change and each command: a subtask may be left in it.
pub fn asks_about_each(mode: &str) -> bool {
    matches!(mode, "default" | "plan" | "read-only")
}

/// What the session of a subtask is kept to: saved with it, and so also when it starts again or is forked.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Subtask {
    /// How far the session that gave it could go then.
    pub access: Access,
    pub isolation: Isolation,
    /// A session of another agent gave it: what the person has allowed this agent (or a folder's settings do) was not
    /// allowed that one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub foreign: bool,
    /// It works in another folder than the session that gave it (4rtofl/Gasho.Daemon#551): what the person has trusted
    /// that session's folder with is not said of this one, whose settings it goes without.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub elsewhere: bool,
    /// The commit its worktree was made at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// It is no subtask, but a session that went on with the work of another one with the orchestration tools
    /// (daemon/orchestration/handoff.rs): it is kept to what that one could do, and gives subtasks itself.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub commander: bool,
}

/// The tools of Claude Code that change files.
const CLAUDE_WRITES: &str = "Edit,Write,NotebookEdit";

impl Subtask {
    fn reads_only(&self) -> bool {
        self.isolation == Isolation::Read
    }

    /// Whether it changes files without asking.
    fn writes(&self) -> bool {
        !self.reads_only() && self.access >= Access::Edit
    }

    /// Whether codex_params goes by what the person has said of the trust of its repository.
    pub fn needs_repo(&self) -> bool {
        self.writes() && !self.elsewhere
    }

    /// Whether what its agent is allowed besides its mode would let it go further than the session that gave it.
    pub fn confined(&self) -> bool {
        self.foreign && self.access < Access::Auto
    }

    /// What its Claude Code is started with. `--restricted` leaves out the settings of the person and of the folder,
    /// with the commands they allow and the hooks they run, and holds the file tools to the folder.
    pub fn claude_args(&self) -> Vec<String> {
        let mode = match self.access {
            // The person takes its plan before it changes anything. Not with the tools of `--restricted` below, which
            // lack the one that shows a plan.
            Access::Read if self.commander && !self.foreign => "plan",
            Access::Read | Access::Ask => "manual",
            Access::Edit => "acceptEdits",
            Access::Auto => "auto",
        };
        let mut args = vec!["--permission-mode".to_string(), mode.to_string()];
        if self.foreign {
            args.push("--restricted".into());
            args.push(format!(
                "--tools=Read,Grep,Glob,Bash,WebFetch,WebSearch,AskUserQuestion{}",
                if self.reads_only() {
                    String::new()
                } else {
                    format!(",{CLAUDE_WRITES}")
                }
            ));
        }
        if self.reads_only() {
            args.push(format!("--disallowedTools={CLAUDE_WRITES}"));
        }
        args
    }

    /// Gives the params of thread/start, thread/resume or thread/fork its sandbox and approvals. `cwd`: the folder of the
    /// thread; `repo`: what else than it Codex goes by the trust of (needs_repo, codex_sessions.rs's repo_trusted_for).
    /// `config`: the answer to config/read, which names the MCP servers a confined one goes without (Codex runs them outside
    /// its sandbox), and the folders the person has said to trust or not.
    pub fn codex_params(&self, cwd: &str, repo: Option<&str>, config: &Value, params: &mut Value) {
        let writes = self.writes();
        params["sandbox"] = json!(if writes { "workspace-write" } else { "read-only" });
        params["approvalPolicy"] = json!(if self.reads_only() { "never" } else { "on-request" });
        if self.elsewhere || (self.needs_repo() && !trust_is_said(cwd, repo, config)) {
            // Codex (0.180.0) saves the repository of a folder it is to write in as trusted, unless it is told of its
            // trust, and then goes by the config, the hooks and the rules there: whether to trust it is the person's to
            // say. It looks at each folder up to the top of the repository by itself. What is told here is not saved.
            // Untrusted, it goes without the AGENTS.md there too.
            let folders = Path::new(cwd).ancestors();
            let untrusted = folders.map(|f| (f.to_string_lossy().into_owned(), json!({ "trust_level": "untrusted" })));
            config_of(params)["projects"] = untrusted.collect();
        }
        if self.access == Access::Auto {
            return;
        }
        // The person answers, not a model in their place.
        params["approvalsReviewer"] = json!("user");
        let set = config_of(params);
        set["sandbox_workspace_write.network_access"] = json!(false);
        set["sandbox_workspace_write.writable_roots"] = json!([]);
        if self.foreign {
            // Connectors, and what plugins bring: MCP servers too.
            set["features.apps"] = json!(false);
            set["features.plugins"] = json!(false);
            let servers = config.pointer("/config/mcp_servers").and_then(Value::as_object);
            for name in servers.into_iter().flat_map(|s| s.keys()) {
                set[format!("mcp_servers.{name}.enabled")] = json!(false);
            }
        }
    }

    /// Whether Gasho's hook of Antigravity is to refuse its writes (agy_hooks.rs), so that it can go on without asking.
    pub fn writes_refused(&self, agent: AgentKind) -> bool {
        agent == AgentKind::Antigravity && self.reads_only() && self.access == Access::Auto
    }

    /// The mode its session over ACP is put in (Antigravity, Qwen Code, Codex over codex-acp). None of them has one that
    /// refuses each change and still works on: a subtask that is to change nothing asks about each, unless its writes
    /// are `refused` otherwise (writes_refused).
    pub fn acp_mode(&self, agent: AgentKind, refused: bool) -> &'static str {
        let access = if self.reads_only() && !refused {
            Access::Ask
        } else {
            self.access
        };
        match (agent, access) {
            (AgentKind::Codex, Access::Edit | Access::Auto) => "agent",
            (AgentKind::Codex, _) => "read-only",
            (AgentKind::Qwen, Access::Edit) => "auto-edit",
            (_, Access::Edit) => "accept-edits",
            (_, Access::Auto) => "auto",
            _ => "default",
        }
    }
}

/// Whether the person has told Codex to trust `cwd` or not, by `config` (the answer to config/read): as Codex (0.180.0)
/// looks it up when a thread starts, by the folder itself, else by `repo`.
fn trust_is_said(cwd: &str, repo: Option<&str>, config: &Value) -> bool {
    let projects = config.pointer("/config/projects");
    let said = |folder: &str| projects?.get(folder);
    let project = said(cwd).or_else(|| said(repo?));
    project.and_then(|p| p.get("trust_level")).is_some_and(Value::is_string)
}

/// `config` of the params of a thread, made when they have none.
fn config_of(params: &mut Value) -> &mut Value {
    let config = &mut params["config"];
    if !config.is_object() {
        *config = json!({});
    }
    config
}

/// What the folders from `folder` up to `top` (its repository's) have `agent` allow or run. None for Claude Code, which
/// `--restricted` keeps from it.
pub fn set_in_folder(agent: AgentKind, home: &Path, folder: &Path, top: &Path) -> Option<String> {
    let names: &[&str] = match agent {
        AgentKind::Codex => &[".codex/config.toml", ".codex/hooks.json", ".codex/rules"],
        AgentKind::Antigravity => &[".agents/hooks.json", ".agents/mcp_config.json"],
        AgentKind::Qwen => &[".qwen/settings.json"],
        _ => &[],
    };
    let real = |p: &Path| gasho_os::fs::real_path(p).ok();
    folder
        .ancestors()
        .take_while(|a| a.starts_with(top))
        .flat_map(|a| names.iter().map(|n| a.join(n)))
        // In the person's home folder, the agent's own is no folder's: already_allowed looks at it.
        .find(|p| p.exists() && p.parent().and_then(real) != real(home))
        .map(|p| {
            format!(
                "このフォルダーに {} の設定があるため（{}）",
                name_of(agent),
                p.display()
            )
        })
}

/// What would let a confined subtask of `agent` go further than the session that gives it, whatever its mode: what the
/// person has allowed the agent for good, in the settings in `home`, and what the folder has it allow or run
/// (set_in_folder). None for Claude Code, which `--restricted` keeps from both.
pub fn already_allowed(agent: AgentKind, home: &Path, folder: &Path, top: &Path) -> Option<String> {
    let of_person = match agent {
        AgentKind::Codex => {
            let rules = home.join("rules");
            let any = std::fs::read_dir(&rules)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|f| std::fs::read_to_string(f.path()).ok())
                .any(|text| {
                    text.lines()
                        .map(str::trim)
                        .any(|l| !l.is_empty() && !l.starts_with('#'))
                });
            any.then(|| format!("「今後も許可」したコマンドがあるため（{}）", rules.display()))
        }
        AgentKind::Antigravity => allowed_in(&home.join("settings.json"), |s| {
            let asks = matches!(
                s.get("toolPermission").and_then(Value::as_str),
                None | Some("" | "request-review" | "strict")
            );
            !asks || lists(s, "/permissions/allow") || s.get("allowNonWorkspaceAccess") == Some(&json!(true))
        }),
        AgentKind::Qwen => allowed_in(&home.join("settings.json"), |s| {
            let trusted = s
                .get("mcpServers")
                .and_then(Value::as_object)
                .is_some_and(|m| m.values().any(|v| v.get("trust") == Some(&json!(true))));
            trusted || lists(s, "/permissions/allow") || lists(s, "/tools/allowed")
        }),
        _ => None,
    };
    of_person.or_else(|| set_in_folder(agent, home, folder, top))
}

/// The agent as the person knows it.
pub fn name_of(agent: AgentKind) -> &'static str {
    match agent {
        AgentKind::Codex => "Codex",
        AgentKind::Antigravity => "Antigravity",
        AgentKind::Qwen => "Qwen Code",
        _ => "Claude Code",
    }
}

/// Whether `s` has a list with something in it at `at`.
fn lists(s: &Value, at: &str) -> bool {
    s.pointer(at).and_then(Value::as_array).is_some_and(|a| !a.is_empty())
}

/// Why the settings in `file` allow something for good, if they do (`allows`). Those that cannot be read may.
fn allowed_in(file: &Path, allows: impl Fn(&Value) -> bool) -> Option<String> {
    let text = match std::fs::read(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(format!("設定を読めないため（{}：{e}）", file.display())),
    };
    match serde_json::from_slice::<Value>(&text) {
        Ok(s) if !allows(&s) => None,
        Ok(_) => Some(format!(
            "確認なしで使えるようにした道具があるため（{}）",
            file.display()
        )),
        Err(e) => Some(format!("設定を読めないため（{}：{e}）", file.display())),
    }
}

#[cfg(test)]
mod tests;
