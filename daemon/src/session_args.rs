// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the sessions Gasho starts are started with, besides Claude Code's own options (statusline.ts and
// agent-worktrees.ts):
// - a status line command that relays the context window and the plan's limits to gasho-daemon (/statusline) and
//   prints the status line the user set up, so that the terminal shows what it showed before;
// - a PreToolUse hook that stops the Agent tool's `isolation: "worktree"` and EnterWorktree, which would work out of
//   Gasho's sight, and says what to do instead: a session of its own in the worktree;
// - the plugin with the skill to start that session (`--plugin-dir`), and the same rule in `--append-system-prompt`
//   (Codex's threads get the rule alone, as developer instructions: codex_instructions);
// - a PermissionRequest hook for Claude's questions (AskUserQuestion), so that they reach Gasho without "hooks install"
//   (questionHooks of hooks.ts).
// The relay and the hooks are gasho-terminal-host's `statusline-relay`, `worktree-guard-hook` and `question-hook`
// (question-hook.ts runs on Node.js in the TypeScript gasho-daemon, whose package has JavaScript). None of these touches
// the person's settings: they hold for the sessions Gasho starts, and only while they run.
use std::path::{Path, PathBuf};

use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::agent_commands::{hook, hook_or_denied};
use crate::log;
pub use crate::mcp::Tools;
use crate::util::{Run, run};

/// The variables the relay reads besides where to send (hooks::SOCKET_ENV): the hook server's secret, and the user's own
/// status line command.
pub const RELAY_SECRET_ENV: &str = "GASHO_STATUSLINE_SECRET";
pub const RELAY_COMMAND_ENV: &str = "GASHO_STATUSLINE_COMMAND";

/// The plugin's name, as its skills are called ("gasho:launch-gasho-session").
const LAUNCH_SKILL: &str = "gasho:launch-gasho-session";

/// The tools the hook looks at: the Agent tool (Task in older Claude Code) and EnterWorktree.
pub const GUARD_MATCHER: &str = "Agent|Task|EnterWorktree";

/// The rule's words that Claude Code's sessions and Codex's threads share.
const STARTED_BY_GASHO: &str =
    "このセッションは Gasho（gasho-daemon）が起動した。Gasho の利用者は、画面でセッションを見守る。";
const LAUNCH_INSTEAD: &str = "worktree を作り、その中に Gasho のセッションを `gasho-daemon session launch` で起動して、そのセッションに指示する。";
const LAUNCH_STEPS: &str = "git worktree add で worktree を作り、`gasho-daemon session launch --cwd <worktree> --name <名前> --trust --prompt-file <指示文>` で起動して指示文を送る";

/// When to say that a turn ends to go on later (`gasho-daemon session wait`; daemon/awaiting.rs). The same words for every agent.
const WAIT_RULE: &str = "ターンを終えるときに、後で自分から作業を続けるつもり（裏で動かしたリリースや CI、タスクの終わりの知らせを待つなど）なら、ターンの最後に `gasho-daemon session wait --for <何を待つか> --then <終わったら何をするか>` を実行する。Gasho の画面は、そのターンを完了ではなく作業中として見せ、--for と --then を「いまの様子」に出す。--for と --then は、利用者が読む短い文で書く。頼まれた作業を終えたとき、利用者の答えや指示を待つときは実行しない。後で続けるつもりのないターンの終わりに実行すると、完了した回答が画面に出なくなる。";

/// How Codex and agy run `gasho-daemon session wait`: their sandbox (Codex's) and their missing session id (agy's) keep
/// it from reaching gasho-daemon, which reads the command itself.
const WAIT_AS_IS: &str = "このコマンドは、承認を求めずに（サンドボックスの外で実行する承認も求めずに）そのまま実行する。失敗しても、実行したことは Gasho に伝わるので、やり直さない。ほかのコマンドと `&&`・`;`・`|` などでつながず、`cd` も前に付けず、それだけを 1 つのコマンドとして実行する。";

/// How to write the number of an issue or a pull request of another repository: Gasho's screens link a bare "#123" to the
/// session's own. The same words for every agent.
const REF_RULE: &str = "返答で Issue・PR の番号を書くとき、セッションのリポジトリ以外のものは `owner/repo#番号` で書く（番号だけの `#123` は、画面でセッションのリポジトリのものとしてリンクになる）。";

/// The rule of the sessions of Claude Code that Gasho starts, appended to the system prompt: what to do instead of a
/// subagent in a worktree, when to run `gasho-daemon session wait`, how to write the issues and pull requests of other
/// repositories, and the paragraphs on the tools of Gasho's MCP server it is given (`tools`): when to put a figure in a
/// reply, and when to write the steps.
pub fn system_prompt(tools: Tools) -> String {
    let instead = format!("{LAUNCH_INSTEAD}手順はスキル {LAUNCH_SKILL} にある（{LAUNCH_STEPS}）。");
    let tools = tools.rule();
    format!(
        "{STARTED_BY_GASHO}worktree で作業するとき、また作業を worktree に分けて任せるときは、Agent ツールの isolation: \"worktree\" の Subagent や EnterWorktree を使わず、{instead}「Subagent でやって」と頼まれても、worktree を使う作業はこの形にする（これらは hook で止められる）。worktree を使わない Subagent（Explore などの調べもの）はそのまま使ってよい。{WAIT_RULE}{REF_RULE}{tools}"
    )
}

/// The same rule for the threads of Codex that Gasho starts, as their developer instructions. Codex has neither the
/// plugin nor the hook, so the rule names the skill's file. Codex's sandbox stops connections to the control socket
/// (EPERM under read-only, and workspace-write without network), hence the approval to run outside it: of
/// gasho-daemon's commands, asked for `session launch` alone, written out whole, and without a rule to allow it from
/// then on. An approval "from now on" is a prefix rule kept for every thread of Codex, and `session send` (to a session
/// that may do more), `session remove` and `worktree remove` outside the sandbox would let a thread get round its
/// sandbox and its approvals.
pub fn codex_instructions(plugin_dir: Option<&Path>, tools: Tools) -> String {
    let skill = match plugin_dir {
        Some(dir) => {
            let file = dir.join("skills").join("launch-gasho-session").join("SKILL.md");
            format!(
                "詳しい手順は {} にある（Claude Code 向けに書いてある。Codex では、worktree を作って起動するところまでを使い、`$GD` の変数は使わない）。",
                file.display()
            )
        }
        None => String::new(),
    };
    let tools = tools.rule();
    format!(
        "{STARTED_BY_GASHO}worktree で作業するとき、また作業を worktree に分けて任せるときは、subagent にその worktree で作業させず、{LAUNCH_INSTEAD}手順は、{LAUNCH_STEPS}。{skill}{CODEX_LAUNCH_ONLY}{CODEX_SANDBOX_BROKEN}「subagent でやって」と頼まれても、worktree を使う作業はこの形にする。worktree を使わない subagent はそのまま使ってよい。{WAIT_RULE}{WAIT_AS_IS}{REF_RULE}{tools}"
    )
}

/// The same rule for the conversations of Antigravity that Gasho starts (`_meta.antigravity.systemPrompt.append` of
/// session/new, which agy keeps after session/resume). agy has neither the plugin nor the hook either; it asks before it
/// runs any command, so the person approves `gasho-daemon session launch` as any other.
pub fn antigravity_instructions(plugin_dir: Option<&Path>, tools: Tools) -> String {
    acp_instructions("Antigravity", plugin_dir, tools)
}

/// The same rule for the conversations of Qwen Code that Gasho starts (its --append-system-prompt, given each time it
/// starts). Qwen Code asks before it runs a command, as agy does.
pub fn qwen_instructions(plugin_dir: Option<&Path>, tools: Tools) -> String {
    acp_instructions("Qwen Code", plugin_dir, tools)
}

/// The rule of an agent over ACP (`agent`: its name), which has neither the plugin nor the hook.
fn acp_instructions(agent: &str, plugin_dir: Option<&Path>, tools: Tools) -> String {
    let skill = match plugin_dir {
        Some(dir) => {
            let file = dir.join("skills").join("launch-gasho-session").join("SKILL.md");
            format!(
                "詳しい手順は {} にある（Claude Code 向けに書いてある。{agent} では、worktree を作って起動するところまでを使い、`$GD` の変数は使わない）。",
                file.display()
            )
        }
        None => String::new(),
    };
    let tools = tools.rule();
    format!(
        "{STARTED_BY_GASHO}worktree で作業するとき、また作業を worktree に分けて任せるときは、subagent にその worktree で作業させず、{LAUNCH_INSTEAD}手順は、{LAUNCH_STEPS}。{skill}「subagent でやって」と頼まれても、worktree を使う作業はこの形にする。worktree を使わない subagent はそのまま使ってよい。{WAIT_RULE}{WAIT_AS_IS}{REF_RULE}{tools}"
    )
}

/// What Codex may run outside its sandbox, and how (codex_instructions).
const CODEX_LAUNCH_ONLY: &str = "Codex のサンドボックスの中からは gasho-daemon につながらない。gasho-daemon のコマンドのうち、サンドボックスの外で実行する承認を求めてよいのは、セッションを起動する `gasho-daemon session launch --cwd <worktree> --name <名前> --trust --prompt-file <指示文>` だけ。このコマンドは、引数を省かずに書き、ほかのコマンドと `&&`・`;`・`|` などでつながず、シェルの変数や展開を使わずに、それだけを 1 つのコマンドとして実行する（`gasho-daemon` が PATH に無ければ、その絶対パスで書く）。承認を求めるときに、今後も同じ形のコマンドを許可する規則（prefix_rule）は付けない。`gasho-daemon session send`・`gasho-daemon session remove`・`gasho-daemon worktree remove` など、ほかの gasho-daemon のコマンドは、サンドボックスの外で実行する承認を求めない。起動したセッションに指示を足すときや、worktree とセッションを片付けるときは、利用者に頼む。gasho-daemon 以外のコマンド（`git worktree add` など）は、この制限を受けず、Codex のふだんの決まりのとおりに承認を求めてよい。";

/// What Codex does when its sandbox cannot start on this machine (bwrap without the right to set up its namespaces):
/// every command fails then, those that only read too, and only the person's approval lets one run.
const CODEX_SANDBOX_BROKEN: &str = "コマンドの中身によらず `bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted` のような `bwrap:` のエラーで失敗するときは、サンドボックスそのものが起動できていない。gasho-daemon 以外のコマンドは、要るものだけを、サンドボックスの外で実行する承認を求めてやり直す（worktree を作る、指示文のファイルを書く、なども同じ）。承認なしにサンドボックスを外そうとしない。利用者には、原因がコマンドではなく、このマシンで Codex のサンドボックス（bwrap）が起動できないことにあると、エラーの文と一緒に伝える。承認を求められない設定のときも、そう伝える。";

/// The commands, as words, that Claude Code runs in the sessions Gasho starts: the status line's (the relay), the
/// PreToolUse hook's, the question hook's and the message's (which take the hook socket after these words), and the
/// hook's of Read in a chat (which takes the attachments' folder after them). Claude Code starts them at every update,
/// every message and every call of those tools.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionCommands {
    pub status_line: Vec<String>,
    pub guard: Vec<String>,
    pub question: Vec<String>,
    pub prompt: Vec<String>,
    pub chat_read: Vec<String>,
}

/// The commands of the sessions started here: the terminal host's. Says so when the host does not run the relay (one
/// built before the relay was in it takes the word for its settings file, and fails).
pub async fn session_commands(native: &Path) -> SessionCommands {
    let host = native.to_string_lossy().into_owned();
    // With nothing to send and no command of the user's, the relay reads its input and ends with 0.
    let o = Run {
        timeout: std::time::Duration::from_secs(10),
        clear_env: true,
        ..Run::default()
    };
    if let Err(e) = run(&host, &["statusline-relay"], &o).await {
        log!(
            "the terminal host {host} does not run the status line here ({}); the sessions' status lines and hooks may fail",
            e.logged()
        );
    }
    SessionCommands {
        status_line: vec![host.clone(), "statusline-relay".into()],
        guard: vec![host.clone(), "worktree-guard-hook".into()],
        question: vec![host.clone(), "question-hook".into()],
        prompt: vec![host.clone(), "prompt-hook".into()],
        chat_read: vec![host, "chat-read-hook".into()],
    }
}

/// A word for the shell, as it is (bash runs the status line's and the hook's commands).
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub(crate) fn command_of(words: &[String]) -> String {
    words.iter().map(|w| shell_quote(w)).collect::<Vec<_>>().join(" ")
}

/// A status line as Claude Code's settings describe it (`statusLine`), of type "command".
#[derive(Clone, Debug, PartialEq)]
pub struct StatusLineSetting {
    pub command: String,
    pub padding: Option<serde_json::Number>,
    pub refresh_interval: Option<serde_json::Number>,
    pub hide_vim_mode_indicator: bool,
}

fn setting_of(v: &Value) -> Option<StatusLineSetting> {
    let s = v.as_object()?;
    let command = s.get("command")?.as_str()?.trim();
    if s.get("type").and_then(Value::as_str) != Some("command") || command.is_empty() {
        return None;
    }
    let num = |k: &str| match s.get(k) {
        Some(Value::Number(n)) => Some(n.clone()),
        _ => None,
    };
    Some(StatusLineSetting {
        command: command.to_string(),
        padding: num("padding"),
        refresh_interval: num("refreshInterval").filter(|n| n.as_f64().is_some_and(|f| f >= 1.0)),
        hide_vim_mode_indicator: s.get("hideVimModeIndicator") == Some(&Value::Bool(true)),
    })
}

/// The status line the user set up for sessions in `cwd`, as Claude Code picks it: the folder's local settings, then
/// its shared ones, then the user's. The settings of an organization's policy are left out: they win over
/// `--settings` anyway, and then the relay never runs.
pub fn user_status_line(cwd: &Path, claude_dir: &Path) -> Option<StatusLineSetting> {
    for file in [
        cwd.join(".claude").join("settings.local.json"),
        cwd.join(".claude").join("settings.json"),
        claude_dir.join("settings.json"),
    ] {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        let Ok(settings) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        match settings.get("statusLine") {
            None => continue,
            Some(raw) => return setting_of(raw),
        }
    }
    None
}

/// The arguments and the environment that make a session's status line command the relay. The user's own status
/// line keeps its padding and its interval, and the relay runs its command, so that the terminal shows what it showed.
/// `socket`: the hook socket, which the hooks of the person's settings take from the environment too. `more`: more
/// settings to pass in the same `--settings` (the hooks).
pub fn status_line_launch(
    socket: &Path,
    secret: Option<&str>,
    user: Option<&StatusLineSetting>,
    relay: &[String],
    more: Map<String, Value>,
) -> (Vec<String>, IndexMap<String, String>) {
    let mut status_line = Map::new();
    status_line.insert("type".into(), json!("command"));
    status_line.insert("command".into(), json!(crate::agent_commands::status_line(relay)));
    if let Some(u) = user {
        if let Some(p) = &u.padding {
            status_line.insert("padding".into(), Value::Number(p.clone()));
        }
        if let Some(r) = &u.refresh_interval {
            status_line.insert("refreshInterval".into(), Value::Number(r.clone()));
        }
        if u.hide_vim_mode_indicator {
            status_line.insert("hideVimModeIndicator".into(), Value::Bool(true));
        }
    }
    let mut settings = more;
    settings.insert("statusLine".into(), Value::Object(status_line));
    let mut env = IndexMap::new();
    env.insert(
        crate::hooks::SOCKET_ENV.to_string(),
        socket.to_string_lossy().into_owned(),
    );
    if let Some(s) = secret {
        env.insert(RELAY_SECRET_ENV.to_string(), s.to_string());
    }
    if let Some(u) = user {
        env.insert(RELAY_COMMAND_ENV.to_string(), u.command.clone());
    }
    (vec!["--settings".into(), Value::Object(settings).to_string()], env)
}

/// The PreToolUse hook to put in a session's `--settings`, running `command` (its words). Claude Code adds it to the
/// hooks of the person's and the folder's settings; it replaces none of them.
pub fn guard_hooks(command: &[String]) -> Map<String, Value> {
    let mut hooks = Map::new();
    hooks.insert(
        "PreToolUse".into(),
        json!([{ "matcher": GUARD_MATCHER, "hooks": [hook(command, 10)] }]),
    );
    hooks
}

/// The PreToolUse hook of a chat that is given Read (chat::claude_chat_args): it lets the chat read the files attached
/// to it, in its folder of `attachments`, and no other, running `command` (its words). It stands in for guard_hooks: a
/// chat has none of those tools. Claude Code goes on with its own rules when a hook fails, and they let the files of
/// the session's folder be read without asking (2.1.352): a hook that fails denies the call instead (hook_or_denied).
pub fn chat_read_hooks(command: &[String], attachments: &Path) -> Map<String, Value> {
    let mut words = command.to_vec();
    words.push(attachments.to_string_lossy().into_owned());
    let mut hooks = Map::new();
    hooks.insert(
        "PreToolUse".into(),
        json!([{ "matcher": "Read", "hooks": [hook_or_denied(&words, 10)] }]),
    );
    hooks
}

/// How long Claude Code waits for an answer from Gasho to a question (seconds). Its dialog is shown meanwhile and can
/// be answered there; past this, the hook gives no decision and only the dialog is left (PERMISSION_TIMEOUT_S).
pub const PERMISSION_TIMEOUT_S: u64 = 3600;

/// The PermissionRequest hook to put in the `--settings` of the sessions Gasho starts, so that Claude's questions reach
/// Gasho without "hooks install": `command` (its words) with the hook socket. The transcript cannot stand in for it: a
/// question's dialog may open before Claude's reply has ended, and the transcript then has no record of the question
/// until it is answered (2.1.332).
pub fn question_hooks(command: &[String], socket: &Path) -> Map<String, Value> {
    let mut words = command.to_vec();
    words.push(socket.to_string_lossy().into_owned());
    let mut hooks = Map::new();
    hooks.insert(
        "PermissionRequest".into(),
        json!([{ "matcher": "AskUserQuestion", "hooks": [hook(&words, PERMISSION_TIMEOUT_S)] }]),
    );
    hooks
}

/// The UserPromptSubmit hook to put in the `--settings` of the sessions Gasho starts: `command` (its words)
/// with the hook socket, whose server answers with what is told to Claude with the message (Daemon::told_with_prompt).
/// Its additionalContext is not in the message as the person wrote it.
pub fn prompt_hooks(command: &[String], socket: &Path) -> Map<String, Value> {
    let mut words = command.to_vec();
    words.push(socket.to_string_lossy().into_owned());
    let mut hooks = Map::new();
    hooks.insert("UserPromptSubmit".into(), json!([{ "hooks": [hook(&words, 10)] }]));
    hooks
}

/// The plugin's folder (claude-plugin, with the skills): beside this program (as a release has it), or in a folder up
/// to two above it (a clone's, for a program cargo built in target/release/). From this
/// program's real path (this_release_program), so that a session keeps the plugin of the version that started it, as
/// the TypeScript one does (each version's folder stays while a process runs from it). None when it is not there.
pub fn plugin_dir() -> Option<PathBuf> {
    let exe = crate::install::this_release_program();
    exe.ancestors()
        .skip(1)
        .take(3)
        .map(|d| d.join("claude-plugin"))
        .find(|d| d.is_dir())
}

/// The arguments that give a session the plugin and the rule (the hook goes with the status line's `--settings`), and
/// Gasho's MCP server when it is given `mcp`.
pub fn agent_worktree_args(plugin_dir: Option<&Path>, mcp: Option<&GashoMcp>) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(dir) = plugin_dir {
        args.push("--plugin-dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    args.push("--append-system-prompt".into());
    args.push(system_prompt(mcp.map_or_else(Tools::default, |m| m.tools)));
    if let Some(mcp) = mcp {
        args.extend(mcp.claude_args());
    }
    args
}

/// What a Reaction's conversation may use without asking (4rtofl/Gasho.Epic#823): `gasho-daemon automation`, and the
/// skills (manage-gasho-automations). Nothing more.
pub const REACTION_ALLOWED: [&str; 2] = ["Bash(gasho-daemon automation:*)", "Skill"];

/// The arguments of a Reaction's conversation (the session of an automation, Automation.chatSessionId): those of
/// agent_worktree_args, with `reaction` (what the conversation is for, reactions.rs) appended to the rule, and
/// REACTION_ALLOWED allowed with the tools of Gasho's MCP server. `--append-system-prompt` and `--allowedTools` are given
/// once each: Claude Code keeps one of each.
pub fn reaction_args(plugin_dir: Option<&Path>, mcp: Option<&GashoMcp>, reaction: &str) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(dir) = plugin_dir {
        args.push("--plugin-dir".into());
        args.push(dir.to_string_lossy().into_owned());
    }
    args.push("--append-system-prompt".into());
    args.push(format!(
        "{}\n\n{reaction}",
        system_prompt(mcp.map_or_else(Tools::default, |m| m.tools))
    ));
    let mut allowed: Vec<String> = REACTION_ALLOWED.iter().map(|t| t.to_string()).collect();
    if let Some(mcp) = mcp {
        args.extend(mcp.claude_args().into_iter().filter(|a| a.starts_with("--mcp-config=")));
        allowed.extend(mcp.tools.claude_tool_names());
    }
    args.push(format!("--allowedTools={}", allowed.join(",")));
    args
}

/// Gasho's MCP server (`gasho-daemon mcp`, mcp.rs), which the sessions are given, with its tools (`tools`): run by the
/// program that stays across updates (install::lasting_program, `current`'s gasho-daemon for an installed version), as a
/// session may outlive the version that started it.
#[derive(Clone, Debug, PartialEq)]
pub struct GashoMcp {
    pub program: PathBuf,
    pub tools: Tools,
    /// With tools gasho-daemon answers (Tools::needs_key): the key that names the session to gasho-daemon (made anew at
    /// each start; see Daemon::make_screen_key), and its control socket, which the server is given in its environment
    /// (senju::tools).
    pub screen: Option<ScreenEnv>,
}

/// What `gasho-daemon mcp` is given for the tools gasho-daemon answers (senju::tools::KEY_ENV and SOCKET_ENV).
#[derive(Clone, Debug, PartialEq)]
pub struct ScreenEnv {
    pub key: String,
    pub socket: PathBuf,
}

/// The keys of the tools gasho-daemon answers (daemon/screen.rs): one is made at each start of an agent with them, and
/// bound to the session, at once when its id is known (`session`), else once it is (bind).
pub trait ScreenKeys: Send + Sync {
    fn make(&self, session: Option<&str>) -> Option<ScreenEnv>;
    fn bind(&self, key: &str, session: &str);
}

/// Keys that are bound to nothing, for the tests of the agents' sessions.
#[cfg(test)]
pub(crate) struct FakeKeys;

#[cfg(test)]
impl ScreenKeys for FakeKeys {
    fn make(&self, _: Option<&str>) -> Option<ScreenEnv> {
        Some(ScreenEnv {
            key: "k".into(),
            socket: "/s".into(),
        })
    }

    fn bind(&self, _: &str, _: &str) {}
}

impl GashoMcp {
    /// The server with `tools`: none when there is no tool to give. The key is not kept: each start is given one of its
    /// own (with_screen).
    pub fn with(&self, tools: Tools) -> Option<GashoMcp> {
        tools.any().then(|| GashoMcp {
            program: self.program.clone(),
            tools,
            screen: None,
        })
    }

    /// The same with a key and the socket (when it has tools gasho-daemon answers).
    pub fn with_screen(mut self, key: String, socket: PathBuf) -> GashoMcp {
        if self.tools.needs_key() {
            self.screen = Some(ScreenEnv { key, socket });
        }
        self
    }

    /// The server for a start of an agent with `tools` (none without any): with tools gasho-daemon answers, a key made
    /// for this start by `keys` (bound to `session` when it is known; see key). Without `keys`, they are left out.
    pub fn for_start(&self, tools: Tools, keys: Option<&dyn ScreenKeys>, session: Option<&str>) -> Option<GashoMcp> {
        let env = tools.needs_key().then(|| keys.and_then(|k| k.make(session))).flatten();
        let tools = Tools {
            screen: tools.screen && env.is_some(),
            browser: tools.browser && env.is_some(),
            html: tools.html && env.is_some(),
            orchestration: tools.orchestration && env.is_some(),
            ..tools
        };
        let m = self.with(tools)?;
        Some(match env {
            Some(e) => m.with_screen(e.key, e.socket),
            None => m,
        })
    }

    /// The key it was given, to bind once the session's id is known.
    pub fn key(&self) -> Option<&str> {
        self.screen.as_ref().map(|s| s.key.as_str())
    }

    fn command(&self) -> String {
        self.program.to_string_lossy().into_owned()
    }

    /// The words after the program: `mcp --tools visuals,steps`.
    fn args(&self) -> Value {
        json!([crate::mcp::COMMAND, crate::mcp::TOOLS_OPTION, self.tools.words()])
    }

    /// The variables of its environment: the key and the socket.
    fn env(&self) -> Vec<(&'static str, String)> {
        match &self.screen {
            Some(s) => vec![
                (crate::senju::tools::KEY_ENV, s.key.clone()),
                (crate::senju::tools::SOCKET_ENV, s.socket.to_string_lossy().into_owned()),
            ],
            None => Vec::new(),
        }
    }

    /// Its entry in Claude Code's `--mcp-config` and in Codex's `mcp_servers`.
    fn stdio(&self) -> Value {
        let mut v = json!({ "command": self.command(), "args": self.args() });
        let env = self.env();
        if !env.is_empty() {
            v["env"] = env
                .into_iter()
                .map(|(k, v)| (k.to_string(), json!(v)))
                .collect::<Map<_, _>>()
                .into();
        }
        v
    }

    /// The arguments of Claude Code: the server, added to the person's (or alone, with `--strict-mcp-config`), and
    /// its tools allowed without asking. The words are given with "=": these options take a list, and would take the
    /// next argument for one of theirs.
    pub fn claude_args(&self) -> Vec<String> {
        let config = json!({ "mcpServers": { crate::mcp::SERVER_NAME: self.stdio() } });
        vec![
            format!("--mcp-config={config}"),
            format!("--allowedTools={}", self.tools.claude_tool_names().join(",")),
        ]
    }

    /// Adds the server to a thread's `config` (thread/start, thread/resume, thread/fork of Codex's app-server), as
    /// `mcp_servers.gasho`: a key of the config with dots is a path in it, as `codex -c` takes it, so the person's
    /// servers stay.
    pub fn add_to_codex(&self, params: &mut Value) {
        if !params.get("config").is_some_and(Value::is_object) {
            params["config"] = json!({});
        }
        let mut server = self.stdio();
        if self.tools.needs_key() {
            // The screen and the browser tools are not asked for in Codex: gasho-daemon asks the person (senju.rs,
            // browser/leave.rs). Nor are the orchestration tools: a subtask may do no more than the session
            // (daemon/orchestration.rs). Their calls wait for the person's answer, for the Senju, for the page, for the
            // subtasks: longer than Codex waits for a tool by default.
            server["default_tools_approval_mode"] = json!("approve");
            server["tool_timeout_sec"] = json!(crate::senju::tools::TOOL_TIMEOUT.as_secs());
        }
        params["config"][format!("mcp_servers.{}", crate::mcp::SERVER_NAME)] = server;
    }

    /// Its entry in `mcpServers` of ACP's session/new, session/load and session/resume (Antigravity).
    pub fn acp(&self) -> Value {
        let env: Vec<Value> = self
            .env()
            .into_iter()
            .map(|(name, value)| json!({ "name": name, "value": value }))
            .collect();
        json!({ "name": crate::mcp::SERVER_NAME, "command": self.command(), "args": self.args(), "env": env })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const NONE: Tools = Tools {
        visuals: false,
        steps: false,
        ..Tools::ALL
    };
    const VISUALS: Tools = Tools {
        visuals: true,
        steps: false,
        ..Tools::ALL
    };
    const STEPS: Tools = Tools {
        visuals: false,
        steps: true,
        ..Tools::ALL
    };
    const BOTH: Tools = Tools {
        visuals: true,
        steps: true,
        ..Tools::ALL
    };

    #[test]
    fn user_status_line_takes_the_folders_local_settings_then_its_shared_ones_then_the_users() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().join("repo");
        let claude_dir = root.path().join("claude");
        std::fs::create_dir_all(cwd.join(".claude")).unwrap();
        std::fs::create_dir_all(&claude_dir).unwrap();
        let line = |command: &str| StatusLineSetting {
            command: command.into(),
            padding: None,
            refresh_interval: None,
            hide_vim_mode_indicator: false,
        };
        assert_eq!(user_status_line(&cwd, &claude_dir), None);
        std::fs::write(
            claude_dir.join("settings.json"),
            r#"{"statusLine":{"type":"command","command":"~/bin/line","padding":1,"refreshInterval":5}}"#,
        )
        .unwrap();
        assert_eq!(
            user_status_line(&cwd, &claude_dir),
            Some(StatusLineSetting {
                padding: Some(1.into()),
                refresh_interval: Some(5.into()),
                ..line("~/bin/line")
            })
        );
        std::fs::write(
            cwd.join(".claude").join("settings.json"),
            r#"{"statusLine":{"type":"command","command":"project-line"}}"#,
        )
        .unwrap();
        assert_eq!(user_status_line(&cwd, &claude_dir), Some(line("project-line")));
        // A local file that is not JSON is passed over, as one without a status line.
        std::fs::write(cwd.join(".claude").join("settings.local.json"), "{ not json").unwrap();
        assert_eq!(user_status_line(&cwd, &claude_dir), Some(line("project-line")));
        std::fs::write(
            cwd.join(".claude").join("settings.local.json"),
            r#"{"statusLine":{"type":"command","command":"local-line","hideVimModeIndicator":true}}"#,
        )
        .unwrap();
        assert_eq!(
            user_status_line(&cwd, &claude_dir),
            Some(StatusLineSetting {
                hide_vim_mode_indicator: true,
                ..line("local-line")
            })
        );
    }

    #[test]
    fn status_line_launch_makes_the_relay_the_status_line_keeping_the_users_padding_interval_and_command() {
        let user = StatusLineSetting {
            command: "~/bin/line --short".into(),
            padding: Some(2.into()),
            refresh_interval: Some(10.into()),
            hide_vim_mode_indicator: false,
        };
        let relay = [
            "/opt/node 24/bin/node".to_string(),
            "/lib/statusline-relay.js".to_string(),
        ];
        let socket = Path::new("/state/hooks-7741.sock");
        let (args, env) = status_line_launch(socket, Some("s3cret"), Some(&user), &relay, Map::new());
        assert_eq!(args[0], "--settings");
        assert_eq!(
            serde_json::from_str::<Value>(&args[1]).unwrap(),
            json!({ "statusLine": { "type": "command", "command": "'/opt/node 24/bin/node' '/lib/statusline-relay.js'", "padding": 2, "refreshInterval": 10 } })
        );
        let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(
            env,
            [
                ("GASHO_HOOK_SOCKET", "/state/hooks-7741.sock"),
                ("GASHO_STATUSLINE_SECRET", "s3cret"),
                ("GASHO_STATUSLINE_COMMAND", "~/bin/line --short"),
            ]
        );
        // Without a status line of the user's, and without a secret.
        let line = if cfg!(windows) { "node /r.js" } else { "'node' '/r.js'" };
        let relay = ["node".to_string(), "/r.js".to_string()];
        let (args, env) = status_line_launch(socket, None, None, &relay, Map::new());
        assert_eq!(
            serde_json::from_str::<Value>(&args[1]).unwrap(),
            json!({ "statusLine": { "type": "command", "command": line } })
        );
        assert_eq!(env.len(), 1);
        // Other settings go in the same --settings, before the status line.
        let mut more = Map::new();
        more.insert("hooks".into(), json!({ "Stop": [] }));
        let (args, _) = status_line_launch(socket, None, None, &relay, more);
        assert_eq!(
            args[1],
            format!(r#"{{"hooks":{{"Stop":[]}},"statusLine":{{"type":"command","command":"{line}"}}}}"#)
        );
    }

    #[test]
    fn shell_quote_keeps_quotes_and_dollar_signs_as_they_are() {
        let word = "it's $HOME";
        #[cfg(unix)]
        let bash = "bash";
        // bash.exe of Windows itself is WSL's.
        #[cfg(windows)]
        let bash = gasho_os::process::git_bash().unwrap();
        let out = std::process::Command::new(bash)
            .args(["-c", &format!("printf %s {}", shell_quote(word))])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), word);
    }

    #[test]
    fn the_hook_stops_work_in_a_worktree_and_the_rule_points_to_the_skill() {
        // A line for the shell, or, on Windows, the program and its arguments (agent_commands.rs).
        let hook = |line: &str, words: &[&str], timeout: u64| {
            if cfg!(windows) {
                json!({ "type": "command", "command": words[0], "args": words[1..], "timeout": timeout })
            } else {
                json!({ "type": "command", "command": line, "timeout": timeout })
            }
        };
        assert_eq!(
            Value::Object(question_hooks(
                &["/x/gasho-terminal-host".into(), "question-hook".into()],
                Path::new("/state/hooks-7741.sock")
            )),
            json!({ "PermissionRequest": [{ "matcher": "AskUserQuestion", "hooks": [hook("'/x/gasho-terminal-host' 'question-hook' '/state/hooks-7741.sock'", &["/x/gasho-terminal-host", "question-hook", "/state/hooks-7741.sock"], 3600)] }] })
        );
        let hooks = guard_hooks(&["/x/gasho-terminal-host".into(), "worktree-guard-hook".into()]);
        assert_eq!(
            Value::Object(hooks),
            json!({ "PreToolUse": [{ "matcher": "Agent|Task|EnterWorktree", "hooks": [hook("'/x/gasho-terminal-host' 'worktree-guard-hook'", &["/x/gasho-terminal-host", "worktree-guard-hook"], 10)] }] })
        );
        // A chat's hook of Read denies the call when it cannot run.
        let hooks = chat_read_hooks(
            &["/x/gasho-terminal-host".into(), "chat-read-hook".into()],
            Path::new("/state/it's/attachments"),
        );
        assert_eq!(
            Value::Object(hooks),
            json!({ "PreToolUse": [{ "matcher": "Read", "hooks": [hook("'/x/gasho-terminal-host' 'chat-read-hook' '/state/it'\\''s/attachments' || exit 2", &["/x/gasho-terminal-host", "chat-read-hook", "/state/it's/attachments"], 10)] }] })
        );
        let args = agent_worktree_args(Some(Path::new("/pkg/claude-plugin")), None);
        assert_eq!(
            args[..3],
            ["--plugin-dir", "/pkg/claude-plugin", "--append-system-prompt"]
        );
        assert!(args[3].contains("gasho:launch-gasho-session"));
        // agent-worktrees.test.ts:16
        assert!(args[3].contains("gasho-daemon session launch"));
        assert_eq!(agent_worktree_args(None, None)[0], "--append-system-prompt");
        // Codex's threads get the rule with the skill's file, and run gasho-daemon outside the sandbox.
        let codex = codex_instructions(Some(Path::new("/pkg/claude-plugin")), NONE);
        let skill: std::path::PathBuf = ["/pkg/claude-plugin", "skills", "launch-gasho-session", "SKILL.md"]
            .iter()
            .collect();
        assert!(codex.contains(&*skill.to_string_lossy()));
        assert!(codex.contains("gasho-daemon session launch"));
        assert!(codex.contains("サンドボックスの外で実行する承認を求めてよいのは、セッションを起動する `gasho-daemon session launch --cwd <worktree> --name <名前> --trust --prompt-file <指示文>` だけ"));
        assert!(!codex_instructions(None, NONE).contains("SKILL.md"));
    }

    // Every agent is told when to run `gasho-daemon session wait`, Codex and Antigravity also to run it as it is.
    #[test]
    fn the_rule_says_when_to_run_session_wait() {
        let wait = "`gasho-daemon session wait --for <何を待つか> --then <終わったら何をするか>`";
        let claude = system_prompt(NONE);
        assert!(claude.contains(wait));
        assert!(claude.contains("頼まれた作業を終えたとき、利用者の答えや指示を待つときは実行しない"));
        assert!(!claude.contains("承認を求めずに"));
        assert_eq!(agent_worktree_args(None, None)[1], claude);
        let plugin = Some(Path::new("/pkg/claude-plugin"));
        for other in [codex_instructions(plugin, NONE), antigravity_instructions(plugin, NONE)] {
            assert!(other.contains(wait));
            assert!(other.contains("承認を求めずに（サンドボックスの外で実行する承認も求めずに）そのまま実行する"));
        }
    }

    // A bare "#123" becomes a link to the session's own repository in Gasho's screens, so every agent is told, once and in
    // the same words, to write the others' as `owner/repo#番号` (4rtofl/Gasho.Epic#1775).
    #[test]
    fn every_agent_is_told_once_how_to_write_the_issues_and_prs_of_other_repositories() {
        let rule = "返答で Issue・PR の番号を書くとき、セッションのリポジトリ以外のものは `owner/repo#番号` で書く";
        let plugin = Some(Path::new("/pkg/claude-plugin"));
        for tools in [NONE, BOTH] {
            for (agent, told) in [
                ("Claude Code", system_prompt(tools)),
                ("Codex", codex_instructions(plugin, tools)),
                ("Antigravity", antigravity_instructions(plugin, tools)),
                ("Qwen Code", qwen_instructions(plugin, tools)),
            ] {
                assert_eq!(told.matches(rule).count(), 1, "{agent}: {told}");
                assert_eq!(told.matches("owner/repo#").count(), 1, "{agent}: {told}");
            }
        }
    }

    // The figures of a reply: Claude Code is given Gasho's MCP server, its tools allowed, and the paragraph on the
    // figures of a reply; Codex and Antigravity the paragraph (their servers go with their threads). Without the server
    // (its program not known), nothing of it.
    #[test]
    fn the_sessions_get_gashos_mcp_server_and_the_paragraph_on_figures() {
        let mcp = GashoMcp {
            program: "/h/.local/share/gasho/daemon/current/gasho-daemon".into(),
            tools: VISUALS,
            screen: None,
        };
        let plugin = Some(Path::new("/pkg/claude-plugin"));
        let off = agent_worktree_args(plugin, None);
        let on = agent_worktree_args(plugin, Some(&mcp));
        assert_eq!(off.len(), 4);
        assert_eq!(on[..3], off[..3]);
        assert_eq!(on[3], format!("{}{}", off[3], crate::visuals::RULE_TEXT));
        assert_eq!(
            on[4..],
            [
                r#"--mcp-config={"mcpServers":{"gasho":{"command":"/h/.local/share/gasho/daemon/current/gasho-daemon","args":["mcp","--tools","visuals"]}}}"#,
                "--allowedTools=mcp__gasho__visual_guide,mcp__gasho__visual_check",
            ]
        );
        assert!(!off.iter().any(|a| a.contains("mcp") || a.contains("gasho-ui")));
        for (on, off) in [
            (system_prompt(VISUALS), system_prompt(NONE)),
            (codex_instructions(plugin, VISUALS), codex_instructions(plugin, NONE)),
            (
                antigravity_instructions(plugin, VISUALS),
                antigravity_instructions(plugin, NONE),
            ),
        ] {
            assert_eq!(on, format!("{off}{}", crate::visuals::RULE_TEXT));
            assert!(!off.contains("visual_check"));
        }

        // Codex: a key with dots, so that the person's servers stay; the settings already there stay too.
        let mut params = json!({ "cwd": "/w", "config": { "web_search": "live" } });
        mcp.add_to_codex(&mut params);
        assert_eq!(
            params["config"],
            json!({ "web_search": "live", "mcp_servers.gasho": { "command": "/h/.local/share/gasho/daemon/current/gasho-daemon", "args": ["mcp", "--tools", "visuals"] } })
        );
        let mut params = json!({ "cwd": "/w" });
        mcp.add_to_codex(&mut params);
        assert_eq!(
            params["config"]["mcp_servers.gasho"]["args"],
            json!(["mcp", "--tools", "visuals"])
        );
        // Antigravity: an entry of ACP's mcpServers.
        assert_eq!(
            mcp.acp(),
            json!({ "name": "gasho", "command": "/h/.local/share/gasho/daemon/current/gasho-daemon", "args": ["mcp", "--tools", "visuals"], "env": [] })
        );
    }

    // Outside the sandbox, a thread of Codex runs `session launch` alone, written out whole, with no rule to allow
    // commands like it from then on: `session send` (to a session that may do more), `session remove` and `worktree
    // remove` would let it get round its sandbox and approvals (4rtofl/Gasho.Daemon#117's review).
    #[test]
    fn codex_asks_to_run_outside_its_sandbox_only_the_launch_of_a_session_written_out_whole() {
        let codex = codex_instructions(Some(Path::new("/pkg/claude-plugin")), NONE);
        // No longer: the whole of `gasho-daemon session` and `gasho-daemon worktree`, and `session send` for SendMessage.
        assert!(!codex.contains("`gasho-daemon session` と `gasho-daemon worktree` のコマンドは"));
        assert!(!codex.contains("SendMessage の代わりに"));
        let only = codex.find("承認を求めてよいのは").unwrap();
        for (i, other) in [
            "`gasho-daemon session send`",
            "`gasho-daemon session remove`",
            "`gasho-daemon worktree remove`",
        ]
        .iter()
        .enumerate()
        {
            let at = codex.find(other).unwrap_or_else(|| panic!("{other} is named"));
            assert!(at > only, "{i}: {other} comes among the commands not to run outside");
        }
        assert!(codex.contains("ほかの gasho-daemon のコマンドは、サンドボックスの外で実行する承認を求めない"));
        assert!(codex.contains("引数を省かずに書き"));
        assert!(codex.contains("シェルの変数や展開を使わず"));
        assert!(codex.contains("規則（prefix_rule）は付けない"));
    }

    // The limit is on gasho-daemon's commands alone: where the sandbox cannot start, every other command needs the
    // person's approval to run at all, `git worktree add` before a launch too (4rtofl/Gasho.Epic#1838).
    #[test]
    fn codex_may_ask_to_run_other_commands_outside_a_sandbox_that_does_not_start() {
        let codex = codex_instructions(None, NONE);
        assert!(codex.contains("gasho-daemon のコマンドのうち、サンドボックスの外で実行する承認を求めてよいのは"));
        assert!(codex.contains("gasho-daemon 以外のコマンド（`git worktree add` など）は、この制限を受けず"));
        assert!(codex.contains("`bwrap:` のエラー"));
        assert!(codex.contains("承認なしにサンドボックスを外そうとしない"));
        for other in [antigravity_instructions(None, NONE), qwen_instructions(None, NONE)] {
            assert!(!other.contains("bwrap"));
        }
    }

    // The steps of a piece of work: the paragraph on the steps, after the figures' when both are given, for every agent;
    // Gasho's MCP server with set_steps alone, or with every tool. The figures' alone: neither of them.
    #[test]
    fn the_sessions_get_set_steps_and_the_paragraph_on_the_steps() {
        let plugin = Some(Path::new("/pkg/claude-plugin"));
        for (with, without) in [
            (system_prompt(STEPS), system_prompt(NONE)),
            (codex_instructions(plugin, STEPS), codex_instructions(plugin, NONE)),
            (
                antigravity_instructions(plugin, STEPS),
                antigravity_instructions(plugin, NONE),
            ),
        ] {
            assert_eq!(with, format!("{without}{}", crate::steps::RULE_TEXT));
            assert!(!without.contains("set_steps"));
        }
        for both in [
            system_prompt(BOTH),
            codex_instructions(plugin, BOTH),
            antigravity_instructions(plugin, BOTH),
        ] {
            assert!(both.ends_with(&format!("{}{}", crate::visuals::RULE_TEXT, crate::steps::RULE_TEXT)));
        }
        for visuals in [system_prompt(VISUALS), codex_instructions(plugin, VISUALS)] {
            assert!(!visuals.contains("set_steps"));
        }
        assert!(crate::steps::RULE_TEXT.contains("update_plan"));
        assert!(crate::steps::RULE_TEXT.contains("TaskCreate"));

        let program = "/h/.local/share/gasho/daemon/current/gasho-daemon";
        let base = GashoMcp {
            program: program.into(),
            tools: NONE,
            screen: None,
        };
        assert_eq!(base.with(NONE), None);
        let steps = base.with(STEPS).unwrap();
        assert_eq!(
            steps.claude_args(),
            [
                format!(
                    r#"--mcp-config={{"mcpServers":{{"gasho":{{"command":"{program}","args":["mcp","--tools","steps"]}}}}}}"#
                ),
                "--allowedTools=mcp__gasho__set_steps".to_string(),
            ]
        );
        assert_eq!(steps.acp()["args"], json!(["mcp", "--tools", "steps"]));
        let both = base.with(BOTH).unwrap();
        let mut params = json!({});
        both.add_to_codex(&mut params);
        assert_eq!(
            params["config"]["mcp_servers.gasho"]["args"],
            json!(["mcp", "--tools", "visuals,steps"])
        );
        assert_eq!(
            both.claude_args()[1],
            "--allowedTools=mcp__gasho__visual_guide,mcp__gasho__visual_check,mcp__gasho__set_steps"
        );
        let args = agent_worktree_args(plugin, Some(&steps));
        assert_eq!(args[3], system_prompt(STEPS));
    }

    /// Keys that make "the-key" at every start, and keep the sessions it was bound to.
    #[derive(Default)]
    pub(crate) struct OneKey(std::sync::Mutex<Vec<String>>);

    impl OneKey {
        pub(crate) fn bound(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }

    impl ScreenKeys for OneKey {
        fn make(&self, session: Option<&str>) -> Option<ScreenEnv> {
            if let Some(s) = session {
                self.bind("the-key", s);
            }
            Some(ScreenEnv {
                key: "the-key".into(),
                socket: "/state/control.sock".into(),
            })
        }
        fn bind(&self, _: &str, session: &str) {
            self.0.lock().unwrap().push(session.into());
        }
    }

    // 4rtofl/Gasho.Daemon#500: the orchestration tools go to gasho-daemon with the key of the start, as the screen tools
    // do, and no agent asks for their calls. Without a key they are left out, with their paragraph.
    #[test]
    fn the_orchestration_tools_are_not_asked_for_by_any_agent_and_their_server_gets_the_key() {
        let on = Tools {
            orchestration: true,
            ..Tools::ALL
        };
        let base = GashoMcp {
            program: "/g/gasho-daemon".into(),
            tools: Tools::default(),
            screen: None,
        };
        let keys = OneKey::default();
        let mcp = base.for_start(on, Some(&keys), Some("s-1")).unwrap();
        assert_eq!(mcp.tools, on);
        assert_eq!(mcp.key(), Some("the-key"));
        assert_eq!(keys.bound(), ["s-1"]);
        let claude = mcp.claude_args();
        assert!(
            claude[0].contains(r#""args":["mcp","--tools","visuals,steps,orchestration"]"#),
            "{}",
            claude[0]
        );
        assert!(claude[0].contains(r#""GASHO_SCREEN_KEY":"the-key""#), "{}", claude[0]);
        for t in crate::orchestration::NAMES {
            assert!(claude[1].contains(&format!("mcp__gasho__{t}")), "{t}: {}", claude[1]);
        }
        let mut params = json!({});
        mcp.add_to_codex(&mut params);
        let server = &params["config"]["mcp_servers.gasho"];
        assert_eq!(server["default_tools_approval_mode"], json!("approve"));
        assert!(server["tool_timeout_sec"].as_u64().unwrap() > crate::orchestration::MAX_WAIT_SECONDS);
        assert_eq!(
            mcp.acp()["env"][0],
            json!({ "name": "GASHO_SCREEN_KEY", "value": "the-key" })
        );
        for rule in [
            system_prompt(on),
            codex_instructions(None, on),
            antigravity_instructions(None, on),
        ] {
            assert!(rule.ends_with(crate::orchestration::RULE_TEXT));
        }

        let without = base.for_start(on, None, None).unwrap();
        assert_eq!(without.tools, Tools::ALL);
        assert!(without.key().is_none());
    }

    // 4rtofl/Gasho.Daemon#550: the rule on the orchestration tools is a section of its own after the rest, for every agent
    // and in the MCP server's instructions. It starts with the three things a session does before it takes up work.
    // Without the tools there is nothing of it.
    #[test]
    fn the_rule_on_the_orchestration_tools_starts_with_what_a_session_does_before_it_takes_up_work() {
        let on = Tools {
            orchestration: true,
            ..Tools::ALL
        };
        let rules = |t: Tools| {
            [
                system_prompt(t),
                codex_instructions(None, t),
                antigravity_instructions(None, t),
                t.rule(),
            ]
        };
        for (with, without) in rules(on).iter().zip(rules(Tools::ALL)) {
            assert!(!without.contains("orchestration") && !without.contains("オーケストレーション"));
            let section = with.strip_prefix(&without).unwrap();
            assert!(section.starts_with("\n\n# オーケストレーション"), "{section}");
            let mut lines = section.lines().filter(|l| !l.is_empty()).skip(1);
            let asked = lines.next().unwrap();
            assert!(asked.contains("取りかかる前に、必ず"), "{asked}");
            for said in [
                ["1. ", "orchestration_roster", "呼"],
                ["2. ", "任せるか", "利用者に短く示す"],
                ["3. ", "任せないなら", "理由"],
            ] {
                let line = lines.next().unwrap();
                assert!(line.starts_with(said[0]), "{line}");
                assert!(said.iter().all(|w| line.contains(w)), "{line}");
            }
        }
    }

    // The screen tools of the Senjus: none of the three agents asks for their calls, as gasho-daemon asks
    // the person itself. Claude Code allows them (`--allowedTools`), Codex approves them with a timeout longer than a
    // call takes, Antigravity is answered by gasho-daemon (antigravity.rs: gasho_tool_allowed). The server is given the
    // key of this start and the control socket in its environment.
    #[test]
    fn the_screen_tools_are_not_asked_for_by_any_agent_and_their_server_gets_the_key() {
        let screen = Tools {
            screen: true,
            ..Tools::ALL
        };
        let mcp = GashoMcp {
            program: "/g/gasho-daemon".into(),
            tools: screen,
            screen: None,
        }
        .with_screen("the-key".into(), "/state/control.sock".into());
        let claude = mcp.claude_args();
        assert!(
            claude[0].contains(r#""env":{"GASHO_SCREEN_KEY":"the-key","GASHO_SCREEN_SOCKET":"/state/control.sock"}"#),
            "{}",
            claude[0]
        );
        assert!(claude[0].contains(r#""args":["mcp","--tools","visuals,steps,screen"]"#));
        let allowed = claude[1].strip_prefix("--allowedTools=").unwrap();
        for t in crate::senju::tools::NAMES {
            assert!(allowed.split(',').any(|a| a == format!("mcp__gasho__{t}")), "{t}");
        }
        let mut params = json!({});
        mcp.add_to_codex(&mut params);
        let server = &params["config"]["mcp_servers.gasho"];
        assert_eq!(server["default_tools_approval_mode"], json!("approve"));
        let timeout = server["tool_timeout_sec"].as_u64().unwrap();
        // Longer than a question is waited for and the Gasho server waits for the Senju.
        assert!(timeout > 60 + 30, "{timeout}");
        assert_eq!(server["env"]["GASHO_SCREEN_KEY"], json!("the-key"));
        assert_eq!(
            mcp.acp()["env"],
            json!([{ "name": "GASHO_SCREEN_KEY", "value": "the-key" }, { "name": "GASHO_SCREEN_SOCKET", "value": "/state/control.sock" }])
        );
        // The rule has their paragraph.
        assert!(system_prompt(screen).ends_with(crate::senju::tools::RULE_TEXT));

        // Without the screen tools: no key, nothing approved, as before.
        let plain = GashoMcp {
            program: "/g/gasho-daemon".into(),
            tools: VISUALS,
            screen: None,
        }
        .with_screen("k".into(), "/s".into());
        assert!(plain.screen.is_none());
        let mut params = json!({});
        plain.add_to_codex(&mut params);
        assert!(
            params["config"]["mcp_servers.gasho"]
                .get("default_tools_approval_mode")
                .is_none()
        );
        assert!(plain.acp()["env"].as_array().unwrap().is_empty());

        // for_start: a key of this start from the keys, bound at once when the session is known; none without keys.
        struct Keys(std::sync::Mutex<Vec<(Option<String>, String)>>);
        impl ScreenKeys for Keys {
            fn make(&self, session: Option<&str>) -> Option<ScreenEnv> {
                self.0.lock().unwrap().push((session.map(String::from), "made".into()));
                Some(ScreenEnv {
                    key: "made".into(),
                    socket: "/s".into(),
                })
            }
            fn bind(&self, _: &str, _: &str) {}
        }
        let keys = Keys(Default::default());
        let base = GashoMcp {
            program: "/g".into(),
            tools: Tools::default(),
            screen: None,
        };
        let m = base.for_start(screen, Some(&keys), Some("s-1")).unwrap();
        assert_eq!(m.key(), Some("made"));
        assert_eq!(keys.0.lock().unwrap()[0].0.as_deref(), Some("s-1"));
        let m = base.for_start(screen, None, None).unwrap();
        assert!(!m.tools.screen && m.key().is_none());
        assert!(
            base.for_start(screen.without_screen(), Some(&keys), None)
                .unwrap()
                .key()
                .is_none()
        );
        // Started without them, a session is never given them again.
        assert!(!screen.without_screen().again(screen).screen);
        assert!(Tools::ALL.again(screen).screen);
        // A session kept with fewer tools (by an older gasho-daemon) is given those of a session started now.
        assert_eq!(Tools::default().again(Tools::ALL), Tools::ALL);
        assert_eq!(
            Tools::default().without_screen().again(screen),
            Tools::ALL.without_screen()
        );
    }
}
