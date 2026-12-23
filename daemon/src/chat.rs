// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Sessions started with the profile "chat" (SessionProfile; the plugin Just Chat, 4rtofl/Gasho.Epic#176): a
// conversation that belongs to no folder, in an empty folder of its own, whose agent may search the web and fetch from
// it, and nothing else. What a chat is started with is here: Claude Code's arguments, Codex's thread settings, and
// Antigravity's agent and hook.
//
// One exception (4rtofl/Gasho.Epic#1002): a chat of Claude Code may read the files
// attached to it. It is given Read with a PreToolUse hook (session_args::chat_read_hooks, gasho-terminal-host's
// chat-read-hook) that denies every file outside the chat's own attachment folder. A chat of Codex reads its files in
// its read-only sandbox as it is; one of Antigravity has no tool to read with, and takes images only.
// A chat of Codex over codex-acp (the setting codex-acp) is given the same through codex-acp's CODEX_CONFIG.
//
// Antigravity (agy 1.5.29) has no option of ACP to take tools away. A chat of it runs as an agent of its own,
// AGY_CHAT_AGENT, defined in the chat's folder (`.agents/agents/`, where agy finds the agents of a workspace) and
// chosen with `agy acp --agent`: its `tools` are AGY_CHAT_TOOLS only (agy gives an agent the tools it lists), and it
// takes none of the person's MCP servers. A hook of the same folder (`.agents/hooks.json`, PreToolUse of every tool)
// refuses any other tool all the same (agy_hooks::decide_chat). Both are written each time agy starts there (a launch,
// waking it, opening it again), so that a chat never runs without them. The folder is the chat's own, which nothing
// else uses; its agent cannot write into it.
//
// A session keeps its profile in its record (managed.json, codex-threads.json). Its folder is remembered too
// (chat-folders.json beside managed.json): a conversation whose record is gone (its Claude Code ended, say) is opened
// again from its folder as a chat, so it never comes back with every tool.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use gasho_protocol::SessionProfile;
use serde_json::{Value, json};

use crate::log;
use crate::session_args::GashoMcp;

/// The tools a chat of Claude Code has: web search and fetching, allowed without asking. The words are given with "=":
/// these options take a list, and would take the next argument for one of their tools.
pub const CLAUDE_CHAT_TOOLS: &str = "WebSearch,WebFetch";

/// The arguments that make a Claude Code a chat: only the tools CLAUDE_CHAT_TOOLS (no Bash, no file tools, no Skill
/// nor Agent), allowed without a question, and no MCP server (`--strict-mcp-config`: neither the person's, nor the
/// folder's, nor the plugins', nor those of claude.ai) but Gasho's when it is given `mcp`, with its tools allowed too and the paragraphs of the rule on them.
/// With `reads`, Read too, which is not allowed here: the hook of session_args::chat_read_hooks decides of each call.
pub fn claude_chat_args(mcp: Option<&GashoMcp>, reads: bool) -> Vec<String> {
    let tools = format!("--tools={CLAUDE_CHAT_TOOLS}{}", if reads { ",Read" } else { "" });
    let Some(mcp) = mcp else {
        return vec![
            tools,
            format!("--allowedTools={CLAUDE_CHAT_TOOLS}"),
            "--strict-mcp-config".into(),
        ];
    };
    // `--allowedTools` once, with every tool: GashoMcp::claude_args' is left out.
    let mut args = vec![
        tools,
        format!(
            "--allowedTools={CLAUDE_CHAT_TOOLS},{}",
            mcp.tools.claude_tool_names().join(",")
        ),
        "--strict-mcp-config".into(),
    ];
    args.extend(mcp.claude_args().into_iter().filter(|a| a.starts_with("--mcp-config=")));
    args.push("--append-system-prompt".into());
    args.push(mcp.tools.rule());
    args
}

/// Why files sent to a chat of Claude Code that has no Read (ManagedSession::reads_attachments) are refused.
pub const CANNOT_READ_FILES: &str =
    "このチャットは、添付を読めるようになる前に始めたので、ファイルを送れません。新しいチャットで送ってください。";

/// Why files other than images sent to a chat of Antigravity are refused: it would get a link to a file it has no tool
/// to read.
pub const AGY_IMAGES_ONLY: &str = "Antigravity のチャットに添付できるのは、画像（PNG・JPEG・GIF・WebP）だけです。";

/// The text typed into a chat of Claude Code for a message (`body`, trimmed), and into any session of its for an
/// automation's (InputFrom::Automation): one that starts with "!" is pasted after a space. A paste that starts with "!"
/// puts Claude Code's prompt box in shell mode, and Enter runs the rest in the session's folder; "!" alone leaves the
/// box in shell mode, and the next input runs. After a space, Claude Code 2.1.339 sends it as a message, as it does
/// while Claude works, and records it with the space (" !ls"). Other texts are typed as they are.
pub fn claude_chat_text(body: &str) -> String {
    if body.starts_with('!') {
        format!(" {body}")
    } else {
        body.to_string()
    }
}

/// What a thread of Codex that is a chat is started, opened again or forked with (thread/start, thread/resume,
/// thread/fork): the sandbox read-only, approvals never (a command that the sandbox stops fails, and nothing asks to
/// run outside it), and live web search (`web_search` of Codex's config, as `codex --search` sets it).
pub fn codex_chat_params(params: &mut Value) {
    params["sandbox"] = json!("read-only");
    params["approvalPolicy"] = json!("never");
    if !params.get("config").is_some_and(Value::is_object) {
        params["config"] = json!({});
    }
    params["config"]["web_search"] = json!("live");
}

/// The variable a process of codex-acp that runs chats of Codex is started with (4rtofl/Gasho.Daemon#349): Codex's config
/// for every thread it starts or opens (CODEX_CONFIG, codex-acp's src/index.ts), the same as codex_chat_params gives a
/// thread over the app-server. codex-acp has no way to give one session approvals "never" nor live web search, so its
/// chats run in a process of their own; their mode is never picked, which would bring the mode's approvals.
pub fn codex_acp_chat_env() -> (String, String) {
    (
        "CODEX_CONFIG".into(),
        json!({ "sandbox_mode": "read-only", "approval_policy": "never", "web_search": "live" }).to_string(),
    )
}

/// The tools a chat of Antigravity has, by agy's names: searching the web, which reads its pages too. agy 1.5.29's CLI
/// has no read_url_content (its agents do not get it when they list it, and agy warns that a tool it does not have may
/// stop the agent); agy itself takes Claude Code's WebSearch and WebFetch for search_web.
pub const AGY_CHAT_TOOLS: [&str; 1] = ["search_web"];

/// The name of the agent of agy that a chat of Antigravity runs as (`agy acp --agent`).
pub const AGY_CHAT_AGENT: &str = "gasho-chat";

/// The name of the hook of a chat's folder in its hooks file.
const AGY_CHAT_HOOK: &str = "gasho-chat";

/// The words `agy acp` is started with for a chat.
pub fn agy_chat_args() -> Vec<String> {
    vec!["acp".into(), "--agent".into(), AGY_CHAT_AGENT.into()]
}

/// The definition of AGY_CHAT_AGENT (a markdown file with YAML front matter; its body is the agent's prompt): the main
/// agent, never a subagent, with AGY_CHAT_TOOLS only and no MCP server of the person's.
pub fn agy_chat_agent() -> String {
    format!(
        "---\n\
         name: {AGY_CHAT_AGENT}\n\
         description: Gasho's chat. It searches the web and reads web pages, and does nothing else.\n\
         mainAgent: true\n\
         subagent: false\n\
         inheritMcp: false\n\
         tools: [{}]\n\
         ---\n\
         You are a chat assistant in Gasho's Just Chat. Answer the person's questions in the language they write in.\n\
         \n\
         You can search the web and read its pages (search_web), and nothing else: you cannot read, \
         write or list files, run commands, start other agents, or use any other tool. When a question needs \
         something you cannot do, say so and answer from what you know and what the web says.\n",
        AGY_CHAT_TOOLS.join(", ")
    )
}

/// The hooks file of a chat's folder: `program antigravity-hook chat` before every tool call.
pub fn agy_chat_hooks(program: &Path) -> Value {
    let mut words = vec![program.to_string_lossy().into_owned()];
    words.extend(crate::agy_hooks::HOOK_WORDS.iter().map(|w| w.to_string()));
    words.push(crate::agy_hooks::CHAT_WORD.into());
    json!({
        AGY_CHAT_HOOK: {
            "PreToolUse": [{
                "matcher": "*",
                "hooks": [{ "type": "command", "command": crate::session_args::command_of(&words), "timeout": 10 }]
            }]
        }
    })
}

/// Writes the agent and the hook of a chat of Antigravity into its folder `dir` (`.agents/agents/` and
/// `.agents/hooks.json`), over what is there; `program` is the gasho-daemon the hook runs.
pub fn prepare_agy_chat(dir: &Path, program: &Path) -> std::io::Result<()> {
    let agents = dir.join(".agents").join("agents");
    std::fs::create_dir_all(&agents)?;
    write_private(&agents.join(format!("{AGY_CHAT_AGENT}.md")), &agy_chat_agent())?;
    let hooks = serde_json::to_string_pretty(&agy_chat_hooks(program)).unwrap_or_default();
    write_private(&dir.join(".agents").join("hooks.json"), &format!("{hooks}\n"))
}

/// The profile a saved record names. A profile this version does not know (saved by a newer one) is taken for a chat:
/// the session is never given more than that.
pub fn profile_of(saved: Option<&str>) -> Option<SessionProfile> {
    saved.filter(|p| !p.is_empty()).map(|_| SessionProfile::Chat)
}

/// The word a profile is saved as.
pub fn word_of(profile: &SessionProfile) -> &'static str {
    match profile {
        SessionProfile::Chat | SessionProfile::Unrecognized => "chat",
    }
}

/// The folders chats have been started in (chat-folders.json): any session opened again in one is a chat.
pub struct ChatFolders {
    file: PathBuf,
    folders: Mutex<BTreeSet<String>>,
}

impl ChatFolders {
    /// Reads `file`; none when there is none yet, or when it cannot be read (logged).
    pub fn load(file: PathBuf) -> ChatFolders {
        let folders = match std::fs::read_to_string(&file) {
            Ok(text) => match serde_json::from_str::<Vec<String>>(&text) {
                Ok(list) => list.into_iter().collect(),
                Err(e) => {
                    log!(
                        "cannot read {}; starting without the chats' folders {e}",
                        file.display()
                    );
                    BTreeSet::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeSet::new(),
            Err(e) => {
                log!(
                    "cannot read {}; starting without the chats' folders {e}",
                    file.display()
                );
                BTreeSet::new()
            }
        };
        ChatFolders {
            file,
            folders: Mutex::new(folders),
        }
    }

    /// Whether `folder` is a chat's, as it was named or with its symbolic links followed (an agent may record the
    /// folder it ran in either way).
    pub fn contains(&self, folder: &str) -> bool {
        let folders = self.folders.lock().unwrap();
        folders.contains(folder) || real(folder).is_some_and(|r| folders.contains(&r))
    }

    /// Remembers `folder` as a chat's (also with its symbolic links followed), and saves the list. The folders that
    /// are gone are left out then.
    pub fn add(&self, folder: &str) {
        let names: Vec<String> = std::iter::once(folder.to_string()).chain(real(folder)).collect();
        let list: Vec<String> = {
            let mut folders = self.folders.lock().unwrap();
            if names.iter().all(|n| folders.contains(n)) {
                return;
            }
            folders.extend(names.iter().cloned());
            folders.retain(|f| names.contains(f) || Path::new(f).exists());
            folders.iter().cloned().collect()
        };
        if let Err(e) = write_private(&self.file, &format!("{}\n", json!(list))) {
            log!("could not save {} {e}", self.file.display());
        }
    }
}

/// `folder` with its symbolic links followed, when that is another name for it.
fn real(folder: &str) -> Option<String> {
    let r = std::fs::canonicalize(folder).ok()?.to_string_lossy().into_owned();
    (r != folder).then_some(r)
}

/// Writes `text` to `file` (only its owner can read it), through a file renamed over it.
fn write_private(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let tmp = PathBuf::from(format!("{}.tmp", file.display()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(text.as_bytes())?;
    f.flush()?;
    drop(f);
    std::fs::rename(&tmp, file)
}

#[cfg(test)]
mod tests {
    use std::sync::Barrier;

    use super::*;
    use crate::util::LOGGED;

    #[test]
    fn a_chat_of_claude_code_has_web_search_and_fetching_only_and_no_mcp_server() {
        assert_eq!(
            claude_chat_args(None, false),
            [
                "--tools=WebSearch,WebFetch",
                "--allowedTools=WebSearch,WebFetch",
                "--strict-mcp-config"
            ]
        );
        // With Read, which the hook alone allows.
        assert_eq!(
            claude_chat_args(None, true),
            [
                "--tools=WebSearch,WebFetch,Read",
                "--allowedTools=WebSearch,WebFetch",
                "--strict-mcp-config"
            ]
        );
    }

    // Given the figures' tools, a chat has Gasho's MCP server alone (still --strict-mcp-config), its tools allowed
    // with the web's, and the paragraph on the figures of a reply.
    #[test]
    fn a_chat_of_claude_code_given_the_figures_tools_has_gashos_mcp_server_alone() {
        let mcp = GashoMcp {
            program: "/opt/gasho/gasho-daemon".into(),
            tools: crate::mcp::Tools {
                visuals: true,
                steps: false,
                ..Default::default()
            },
            screen: None,
        };
        assert_eq!(
            claude_chat_args(Some(&mcp), false),
            [
                "--tools=WebSearch,WebFetch",
                "--allowedTools=WebSearch,WebFetch,mcp__gasho__visual_guide,mcp__gasho__visual_check",
                "--strict-mcp-config",
                r#"--mcp-config={"mcpServers":{"gasho":{"command":"/opt/gasho/gasho-daemon","args":["mcp","--tools","visuals"]}}}"#,
                "--append-system-prompt",
                crate::visuals::RULE_TEXT,
            ]
        );
    }

    // Given set_steps, a chat has set_steps and the paragraph on the steps; with the figures' tools too, both.
    #[test]
    fn a_chat_of_claude_code_given_set_steps_has_it_and_its_paragraph() {
        let tools = |visuals, steps| GashoMcp {
            program: "/opt/gasho/gasho-daemon".into(),
            tools: crate::mcp::Tools {
                visuals,
                steps,
                ..Default::default()
            },
            screen: None,
        };
        assert_eq!(
            claude_chat_args(Some(&tools(false, true)), false),
            [
                "--tools=WebSearch,WebFetch",
                "--allowedTools=WebSearch,WebFetch,mcp__gasho__set_steps",
                "--strict-mcp-config",
                r#"--mcp-config={"mcpServers":{"gasho":{"command":"/opt/gasho/gasho-daemon","args":["mcp","--tools","steps"]}}}"#,
                "--append-system-prompt",
                crate::steps::RULE_TEXT,
            ]
        );
        let both = claude_chat_args(Some(&tools(true, true)), false);
        assert_eq!(
            both[1],
            "--allowedTools=WebSearch,WebFetch,mcp__gasho__visual_guide,mcp__gasho__visual_check,mcp__gasho__set_steps"
        );
        assert_eq!(
            both[5],
            format!("{}{}", crate::visuals::RULE_TEXT, crate::steps::RULE_TEXT)
        );
    }

    #[test]
    fn a_text_for_the_shell_is_typed_into_a_chat_of_claude_code_after_a_space_and_the_rest_as_it_is() {
        assert_eq!(claude_chat_text("!ls -a"), " !ls -a");
        assert_eq!(claude_chat_text("!"), " !");
        assert_eq!(claude_chat_text("!a\nb"), " !a\nb");
        assert_eq!(claude_chat_text("天気は？ !"), "天気は？ !");
        assert_eq!(claude_chat_text("/compact"), "/compact");
    }

    #[test]
    fn a_chat_of_codex_is_read_only_never_asks_and_searches_the_web_keeping_the_config_it_has() {
        let mut p = json!({ "cwd": "/c", "config": { "model_reasoning_effort": "high" } });
        codex_chat_params(&mut p);
        assert_eq!(
            p,
            json!({
                "cwd": "/c",
                "sandbox": "read-only",
                "approvalPolicy": "never",
                "config": { "model_reasoning_effort": "high", "web_search": "live" },
            })
        );
        let mut p = json!({ "threadId": "t" });
        codex_chat_params(&mut p);
        assert_eq!(p["config"], json!({ "web_search": "live" }));
    }

    #[test]
    fn a_chat_of_antigravity_runs_as_its_agent_with_web_search_and_fetching_only_and_no_mcp_server() {
        assert_eq!(agy_chat_args(), ["acp", "--agent", "gasho-chat"]);
        let agent = agy_chat_agent();
        let (front, body) = agent
            .strip_prefix("---\n")
            .and_then(|a| a.split_once("\n---\n"))
            .unwrap();
        let lines: Vec<&str> = front.lines().collect();
        assert_eq!(lines[0], "name: gasho-chat");
        assert!(lines.contains(&"mainAgent: true"), "{front}");
        assert!(lines.contains(&"subagent: false"), "{front}");
        assert!(lines.contains(&"inheritMcp: false"), "{front}");
        assert!(lines.contains(&"tools: [search_web]"), "{front}");
        assert!(body.contains("nothing else"), "{body}");
    }

    #[test]
    fn the_hook_of_a_chats_folder_runs_gasho_daemon_before_every_tool_call() {
        let hooks = agy_chat_hooks(Path::new("/opt/gasho daemon/gasho-daemon"));
        assert_eq!(
            hooks,
            json!({ "gasho-chat": { "PreToolUse": [{
                "matcher": "*",
                "hooks": [{ "type": "command", "command": "'/opt/gasho daemon/gasho-daemon' 'antigravity-hook' 'chat'", "timeout": 10 }]
            }] } })
        );
    }

    #[test]
    fn the_agent_and_the_hook_are_written_into_a_chats_folder_over_what_is_there() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let agents = dir.path().join(".agents").join("agents");
        std::fs::create_dir_all(&agents).unwrap();
        std::fs::write(
            agents.join("gasho-chat.md"),
            "---\nname: gasho-chat\ntools: [run_command]\n---\n",
        )
        .unwrap();
        prepare_agy_chat(dir.path(), Path::new("/g/gasho-daemon")).unwrap();
        let file = agents.join("gasho-chat.md");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), agy_chat_agent());
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
        let hooks: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join(".agents").join("hooks.json")).unwrap())
                .unwrap();
        assert_eq!(hooks, agy_chat_hooks(Path::new("/g/gasho-daemon")));
    }

    #[test]
    fn a_profile_this_version_does_not_know_is_taken_for_a_chat() {
        assert_eq!(profile_of(Some("chat")), Some(SessionProfile::Chat));
        assert_eq!(profile_of(Some("later")), Some(SessionProfile::Chat));
        assert_eq!(profile_of(Some("")), None);
        assert_eq!(profile_of(None), None);
    }

    #[test]
    fn the_folders_of_chats_are_kept_across_a_restart_without_those_that_are_gone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("chat-folders.json");
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let (a, b) = (a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned());
        let folders = ChatFolders::load(file.clone());
        assert!(!folders.contains(&a));
        folders.add(&a);
        folders.add(&b);
        assert!(ChatFolders::load(file.clone()).contains(&a));
        std::fs::remove_dir(&a).unwrap();
        let c = dir.path().join("c").to_string_lossy().into_owned();
        folders.add(&c);
        let again = ChatFolders::load(file);
        assert!(!again.contains(&a));
        assert!(again.contains(&b));
        assert!(again.contains(&c));
    }

    #[test]
    fn a_chats_folder_is_known_by_the_name_with_its_symbolic_links_followed_too() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("data");
        std::fs::create_dir(&target).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let chat = link.join("chat");
        std::fs::create_dir(&chat).unwrap();
        let folders = ChatFolders::load(dir.path().join("chat-folders.json"));
        folders.add(&chat.to_string_lossy());
        let real = std::fs::canonicalize(&chat).unwrap();
        assert!(folders.contains(&real.to_string_lossy()));
        assert!(folders.contains(&chat.to_string_lossy()));
        assert!(!folders.contains(&target.to_string_lossy()));
    }

    /// `count` folders in `dir`, for chats.
    fn chats_in(dir: &Path, count: usize) -> Vec<String> {
        (0..count)
            .map(|n| {
                let chat = dir.join(format!("chat-{n}"));
                std::fs::create_dir(&chat).unwrap();
                chat.to_string_lossy().into_owned()
            })
            .collect()
    }

    // 4rtofl/Gasho.Epic#1582
    #[test]
    fn the_folders_of_chats_started_at_once_are_all_saved() {
        let dir = tempfile::tempdir().unwrap();
        let chats = chats_in(dir.path(), 4);
        // Saves overlap for a moment only: over this many rounds, some do.
        for round in 1..=200 {
            let file = dir.path().join(format!("chat-folders-{round}.json"));
            let (folders, at_once) = (&ChatFolders::load(file.clone()), &Barrier::new(chats.len()));
            std::thread::scope(|threads| {
                for chat in &chats {
                    threads.spawn(move || {
                        at_once.wait();
                        folders.add(chat);
                    });
                }
            });
            let saved = ChatFolders::load(file);
            for chat in &chats {
                assert!(saved.contains(chat), "round {round}: {chat}");
            }
        }
    }

    #[test]
    fn folders_that_cannot_be_saved_are_logged_and_kept_and_are_saved_whole_at_the_next_change() {
        let dir = tempfile::tempdir().unwrap();
        let chats = chats_in(dir.path(), 2);
        let missing = dir.path().join("missing");
        let file = missing.join("chat-folders.json");
        let folders = ChatFolders::load(file.clone());
        folders.add(&chats[0]);
        let why = format!("could not save {} ", file.display());
        let logged = LOGGED.lock().unwrap().iter().any(|line| line.starts_with(&why));
        assert!(logged);
        assert!(folders.contains(&chats[0]));

        std::fs::create_dir(&missing).unwrap();
        folders.add(&chats[1]);
        let saved = ChatFolders::load(file);
        assert!(saved.contains(&chats[0]) && saved.contains(&chats[1]));
    }
}
