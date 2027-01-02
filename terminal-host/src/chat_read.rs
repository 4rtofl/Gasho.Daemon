// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The PreToolUse hook of Read in the chats of Claude Code that gasho-daemon starts (`gasho-terminal-host
// chat-read-hook <attachments>`, with the call as JSON on stdin; 4rtofl/Gasho.Epic#1002). A chat has no file tools
// (4rtofl/Gasho.Epic#176) but this one, for the files attached to it: the hook allows a file that is in the chat's own
// folder of <attachments> (named after the session's id, which Claude Code says), and denies every other, and whatever
// it cannot read. gasho-daemon runs it with `|| exit 2`, which denies the call when the hook itself fails.
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path};

use serde_json::{Value, json};

const ONLY_ATTACHED: &str = "Gasho: このチャットで読めるのは、このチャットに添付されたファイルだけです。";

pub fn run(attachments: &str) {
    let mut input = Vec::new();
    let _ = io::stdin().read_to_end(&mut input);
    let _ = writeln!(io::stdout(), "{}", reply(&input, Path::new(attachments)));
}

fn reply(input: &[u8], attachments: &Path) -> Value {
    let allowed = serde_json::from_slice::<Value>(input).is_ok_and(|call| attached(&call, attachments));
    let mut out = json!({
        "hookEventName": "PreToolUse",
        "permissionDecision": if allowed { "allow" } else { "deny" },
    });
    if !allowed {
        out["permissionDecisionReason"] = json!(ONLY_ATTACHED);
    }
    json!({ "hookSpecificOutput": out })
}

/// Whether the call reads a file attached to its own chat: a plain file right in the chat's folder once the symbolic
/// links are followed. A path with ".." is never one: gasho-daemon writes none, and Claude Code could take it for
/// another file than the one found here.
fn attached(call: &Value, attachments: &Path) -> bool {
    let (Some("Read"), Some(session), Some(file)) = (
        call["tool_name"].as_str(),
        call["session_id"].as_str(),
        call["tool_input"]["file_path"].as_str(),
    ) else {
        return false;
    };
    let file = Path::new(file);
    if session.is_empty()
        || !session.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || !file.is_absolute()
        || file.components().any(|c| c == Component::ParentDir)
    {
        return false;
    }
    let (Ok(dir), Ok(real)) = (fs::canonicalize(attachments.join(session)), fs::canonicalize(file)) else {
        return false;
    };
    real.parent() == Some(dir.as_path()) && real.is_file()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    const CHAT: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER: &str = "22222222-2222-4222-8222-222222222222";

    /// A folder of this test's own with `attachments` (a file in the folders of CHAT and OTHER) and `secret.txt` beside.
    struct Files(PathBuf);

    impl Files {
        fn new(name: &str) -> Files {
            let dir = std::env::temp_dir().join(format!("gasho-chat-read-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            for id in [CHAT, OTHER] {
                fs::create_dir_all(dir.join("attachments").join(id)).unwrap();
                fs::write(dir.join("attachments").join(id).join("1-a.pdf"), "a").unwrap();
            }
            fs::write(dir.join("secret.txt"), "s").unwrap();
            Files(dir)
        }

        fn attachments(&self) -> PathBuf {
            self.0.join("attachments")
        }

        fn chat(&self) -> PathBuf {
            self.attachments().join(CHAT)
        }

        fn allows(&self, file: &Path) -> bool {
            self.allows_in(CHAT, file)
        }

        fn allows_in(&self, session: &str, file: &Path) -> bool {
            let r = reply(&read(session, &file.to_string_lossy()), &self.attachments());
            decision(&r) == "allow"
        }
    }

    impl Drop for Files {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn read(session: &str, file: &str) -> Vec<u8> {
        json!({
            "hook_event_name": "PreToolUse", "session_id": session, "cwd": "/",
            "tool_name": "Read", "tool_input": { "file_path": file },
        })
        .to_string()
        .into_bytes()
    }

    fn decision(reply: &Value) -> &str {
        let out = &reply["hookSpecificOutput"];
        assert_eq!(out["hookEventName"], "PreToolUse");
        out["permissionDecision"].as_str().unwrap()
    }

    #[test]
    fn a_chat_reads_the_files_attached_to_it_and_no_other() {
        let f = Files::new("own");
        assert!(f.allows(&f.chat().join("1-a.pdf")));
        assert!(!f.allows(&f.attachments().join(OTHER).join("1-a.pdf")));
        assert!(!f.allows(&f.0.join("secret.txt")));
        assert!(!f.allows(Path::new("/etc/hostname")));
        assert!(!f.allows(&f.chat()));
        assert!(!f.allows(&f.chat().join("gone.pdf")));
        assert!(f.allows_in(OTHER, &f.attachments().join(OTHER).join("1-a.pdf")));
    }

    #[test]
    fn no_path_leads_out_of_the_chats_folder() {
        let f = Files::new("out");
        let chat = f.chat();
        for path in [
            chat.join("../../secret.txt"),
            chat.join(format!("../{OTHER}/1-a.pdf")),
            // Also one that comes back in.
            chat.join(format!("../{CHAT}/1-a.pdf")),
        ] {
            assert!(path.exists(), "{}", path.display());
            assert!(!f.allows(&path), "{}", path.display());
        }
        symlink(f.0.join("secret.txt"), chat.join("link.txt")).unwrap();
        assert!(!f.allows(&chat.join("link.txt")));
        symlink(&f.0, chat.join("folder")).unwrap();
        assert!(!f.allows(&chat.join("folder").join("secret.txt")));
        // A name that starts as the chat's folder does.
        let beside = f.attachments().join(format!("{CHAT}-2"));
        fs::create_dir(&beside).unwrap();
        fs::write(beside.join("b.txt"), "b").unwrap();
        assert!(!f.allows(&beside.join("b.txt")));
    }

    #[test]
    fn the_attachments_may_be_reached_through_a_symbolic_link() {
        let f = Files::new("linked");
        let linked = f.0.join("linked");
        symlink(f.attachments(), &linked).unwrap();
        let r = reply(
            &read(CHAT, &linked.join(CHAT).join("1-a.pdf").to_string_lossy()),
            &linked,
        );
        assert_eq!(decision(&r), "allow");
    }

    #[test]
    fn a_session_id_that_names_another_folder_allows_nothing() {
        let f = Files::new("session");
        for session in ["", ".", "..", "/", &format!("{CHAT}/..")] {
            assert!(!f.allows_in(session, &f.0.join("secret.txt")), "{session:?}");
            assert!(!f.allows_in(session, &f.chat().join("1-a.pdf")), "{session:?}");
        }
    }

    #[test]
    fn what_it_cannot_read_and_other_tools_are_denied_with_the_reason() {
        let f = Files::new("unread");
        let path = f.chat().join("1-a.pdf").to_string_lossy().into_owned();
        for payload in [
            b"".to_vec(),
            b"null".to_vec(),
            b"{}".to_vec(),
            read(CHAT, "1-a.pdf"),
            read(CHAT, "~/1-a.pdf"),
            json!({ "session_id": CHAT, "tool_name": "Read", "tool_input": {} })
                .to_string()
                .into_bytes(),
            json!({ "session_id": CHAT, "tool_name": "Write", "tool_input": { "file_path": path } })
                .to_string()
                .into_bytes(),
        ] {
            let r = reply(&payload, &f.attachments());
            assert_eq!(decision(&r), "deny", "{}", String::from_utf8_lossy(&payload));
            assert_eq!(r["hookSpecificOutput"]["permissionDecisionReason"], ONLY_ATTACHED);
        }
    }
}
