// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use serde_json::{Value, json};

/// The hook that runs `words`, for `timeout` seconds at most. With `args`, Claude Code starts the program itself.
pub fn hook(words: &[String], timeout: u64) -> Value {
    let (program, args) = words.split_first().map_or(("", words), |(p, a)| (p.as_str(), a));
    json!({ "type": "command", "command": program, "args": args, "timeout": timeout })
}

/// The hook that runs `words`, and denies what it was asked about when they fail: they say so themselves, for no shell
/// is there to say it after them.
pub fn hook_or_denied(words: &[String], timeout: u64) -> Value {
    hook(words, timeout)
}

/// The command of a status line that runs `words`: a line for the shell Claude Code runs it with, Git Bash where it is
/// installed, else PowerShell.
pub fn status_line(words: &[String]) -> String {
    line(words, gasho_os::process::git_bash().is_some())
}

fn line(words: &[String], bash: bool) -> String {
    let words: Vec<String> = words
        .iter()
        // Git Bash takes a "\" that is not quoted for itself.
        .map(|w| w.replace('\\', "/"))
        .collect();
    // Without a quote, the line is the same for both.
    let plain = |w: &String| {
        !w.is_empty()
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | ':' | '.' | '-' | '_'))
    };
    if words.iter().all(plain) {
        return words.join(" ");
    }
    if bash {
        return crate::session_args::command_of(&words);
    }
    let quoted: Vec<String> = words.iter().map(|w| format!("'{}'", w.replace('\'', "''"))).collect();
    format!("& {}", quoted.join(" "))
}

/// The program that the hook `h` runs with the words `tail` after it; None when it runs something else.
pub fn program_before(h: &Value, tail: &[String]) -> Option<String> {
    let args = h.get("args")?.as_array()?;
    let same = args.len() == tail.len() && args.iter().zip(tail).all(|(a, t)| a.as_str() == Some(t));
    same.then(|| h.get("command")?.as_str().map(String::from)).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    /// What `line` prints when `shell` runs it as Claude Code does, with `input`.
    fn printed(mut shell: Command, line: &str, input: &str) -> String {
        let mut child = shell
            .arg(line)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{line}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn the_status_line_runs_in_either_shell_with_its_input_from_a_folder_with_a_space_and_japanese() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("山田 太郎's");
        std::fs::create_dir(&folder).unwrap();
        let program = folder.join("find it.exe");
        let windows = std::env::var("SystemRoot").unwrap();
        std::fs::copy(format!(r"{windows}\System32\findstr.exe"), &program).unwrap();
        let words = vec![program.to_string_lossy().into_owned(), "model".to_string()];
        let input = "{\"model\":1}\r\n";

        let mut bash = Command::new(gasho_os::process::git_bash().unwrap());
        bash.arg("-c");
        assert_eq!(printed(bash, &line(&words, true), input), input.trim());
        for shell in ["pwsh.exe", "powershell.exe"] {
            let mut c = Command::new(shell);
            c.args(["-NoProfile", "-NonInteractive", "-Command"]);
            assert_eq!(printed(c, &line(&words, false), input), input.trim(), "{shell}");
        }
    }

    #[test]
    fn a_hook_is_a_program_and_its_arguments_and_is_found_again_by_them() {
        let words: Vec<String> = [r"C:\a b\gasho-daemon.exe", "hooks", "relay"].map(String::from).into();
        let h = hook(&words, 5);
        assert_eq!(h["command"], r"C:\a b\gasho-daemon.exe");
        assert_eq!(h["args"], json!(["hooks", "relay"]));
        assert_eq!(program_before(&h, &words[1..]).as_deref(), Some(words[0].as_str()));
        assert_eq!(program_before(&h, &words[2..]), None);
    }
}
