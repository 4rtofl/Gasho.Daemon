// Sessions started with the profile "chat" (SessionProfile; the plugin Just Chat, 4rtofl/Gasho.Epic#176): a
// conversation that belongs to no folder, in an empty folder of its own, whose agent may search the web and fetch from
// it, and nothing else. What a chat is started with is here: Claude Code's arguments and Codex's thread settings.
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
/// folder's, nor the plugins', nor those of claude.ai) but Gasho's when it is given `visuals` (the Beta feature
/// reply-visuals), with its tools allowed too and the paragraph of the rule on the figures of a reply.
pub fn claude_chat_args(visuals: Option<&GashoMcp>) -> Vec<String> {
    let Some(mcp) = visuals else {
        return vec![
            format!("--tools={CLAUDE_CHAT_TOOLS}"),
            format!("--allowedTools={CLAUDE_CHAT_TOOLS}"),
            "--strict-mcp-config".into(),
        ];
    };
    // `--allowedTools` once, with every tool: GashoMcp::claude_args' is left out.
    let mut args = vec![
        format!("--tools={CLAUDE_CHAT_TOOLS}"),
        format!(
            "--allowedTools={CLAUDE_CHAT_TOOLS},{}",
            crate::mcp::claude_tool_names().join(",")
        ),
        "--strict-mcp-config".into(),
    ];
    args.extend(mcp.claude_args().into_iter().filter(|a| a.starts_with("--mcp-config=")));
    args.push("--append-system-prompt".into());
    args.push(crate::visuals::RULE_TEXT.into());
    args
}

/// The text typed into a chat of Claude Code for a message (`body`, trimmed): one that starts with "!" is pasted after a
/// space. A paste that starts with "!" puts Claude Code's prompt box in shell mode, and Enter runs the rest in the
/// chat's folder; "!" alone leaves the box in shell mode, and the next input runs. After a space, Claude Code 2.1.339
/// sends it as a message, as it does while Claude works, and records it with the space (" !ls"). Other texts are typed
/// as they are.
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
    use super::*;

    #[test]
    fn a_chat_of_claude_code_has_web_search_and_fetching_only_and_no_mcp_server() {
        assert_eq!(
            claude_chat_args(None),
            [
                "--tools=WebSearch,WebFetch",
                "--allowedTools=WebSearch,WebFetch",
                "--strict-mcp-config"
            ]
        );
    }

    // With reply-visuals enabled, a chat has Gasho's MCP server alone (still --strict-mcp-config), its tools allowed
    // with the web's, and the paragraph on the figures of a reply.
    #[test]
    fn a_chat_of_claude_code_has_gashos_mcp_server_alone_while_reply_visuals_is_enabled() {
        let mcp = GashoMcp {
            program: "/opt/gasho/gasho-daemon".into(),
        };
        assert_eq!(
            claude_chat_args(Some(&mcp)),
            [
                "--tools=WebSearch,WebFetch",
                "--allowedTools=WebSearch,WebFetch,mcp__gasho__visual_guide,mcp__gasho__visual_check",
                "--strict-mcp-config",
                r#"--mcp-config={"mcpServers":{"gasho":{"command":"/opt/gasho/gasho-daemon","args":["mcp"]}}}"#,
                "--append-system-prompt",
                crate::visuals::RULE_TEXT,
            ]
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
}
