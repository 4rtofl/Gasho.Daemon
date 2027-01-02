// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The titles of the turns of conversations, for the session screen that shows a turn at a time (Gasho.Hub's docs/session-paging.md):
// made once a turn ends (the Stop hook of Claude Code's sessions, the end of the turn of Codex's and Antigravity's),
// from the mark that begins the reply when it has one, else by Claude Code's Haiku, and kept by the uuid of the turn's
// instruction. Codex's and Antigravity's turns are titled by Haiku too, with the default account of Claude Code: their
// titles are those of Claude Code's sessions, and the protocol has no other maker of them.
//
// Haiku runs as the plan's usage is read (plan_usage.rs): in a folder of its own inside the plugins' data folder, where
// gasho-daemon takes no Claude Code for a session and passes on no hook, its hooks off and its conversation not saved.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use gasho_protocol::{TurnTitle, TurnTitleBy, TurnTitleState};
use serde_json::Value;
use tokio::sync::watch;

use crate::claude_tmp::is_session_id;
use crate::js;
use crate::log;
use crate::plan_usage::{Ask, run_claude};
use crate::turns::head;
use crate::util::aside;

/// How long a title is: about 20 characters, which a line of the list shows whole; more is cut.
const TITLE_CHARS: usize = 40;
/// How much of the reply Haiku reads: its end is what it came to, and its start says what it is about.
const REPLY_CHARS: usize = 6000;
/// How long Haiku may take: a few seconds, more on a Mac under load.
const RUN: Duration = Duration::from_secs(90);

const SYSTEM: &str = "You title a turn of a conversation between a person and Claude Code, for a list of the turns. \
Read the person's instruction and Claude's reply that ended the turn. Answer with JSON only, nothing else: \
{\"title\": \"...\", \"state\": \"done\"} or {\"title\": \"...\", \"state\": \"ask\"}. \
title: what came of the instruction, in the language of the instruction, about 20 characters (in Japanese, a phrase \
of about 20 characters without a final period). \
state: ask when the reply asks the person to answer, choose or check something before Claude can go on; done \
otherwise.";

/// Claude Code's arguments: Haiku, no tool, no MCP server, its hooks off, the conversation not saved.
fn args() -> [&'static str; 14] {
    [
        "-p",
        "--model",
        "haiku",
        "--output-format",
        "json",
        "--no-session-persistence",
        "--settings",
        r#"{"disableAllHooks":true}"#,
        "--strict-mcp-config",
        "--tools",
        "",
        "--disable-slash-commands",
        "--system-prompt",
        SYSTEM,
    ]
}

/// The titles made, by session, each by the uuid of its turn's instruction; a file a session in `dir`.
pub struct TurnTitles {
    dir: PathBuf,
    claude: String,
    /// Where Claude Code runs: a folder gasho-daemon does not list sessions of.
    cwd: PathBuf,
    read: Mutex<HashMap<String, HashMap<String, TurnTitle>>>,
    /// The run of Haiku under way for each turn (by the uuid of its instruction): when the turn's Stop comes again (a
    /// Stop hook made Claude go on), the title of the later reply is the one kept. Taken before `read`.
    making: Mutex<HashMap<String, u64>>,
    runs: Mutex<u64>,
    /// Set when gasho-daemon stops: a run under way ends at once and Claude Code is stopped.
    stopped: watch::Sender<bool>,
    run: Duration,
}

impl TurnTitles {
    pub fn new(claude: String, dir: PathBuf, cwd: PathBuf) -> Self {
        TurnTitles {
            dir,
            claude,
            cwd,
            read: Mutex::new(HashMap::new()),
            making: Mutex::new(HashMap::new()),
            runs: Mutex::new(0),
            stopped: watch::channel(false).0,
            run: RUN,
        }
    }

    /// The file of a session's titles: by its id, which is a UUID for Claude Code's and Codex's sessions; an id of
    /// another agent's is taken when it is a plain name (letters, digits, "-" and "_"), and no file is kept otherwise.
    fn file(&self, session_id: &str) -> Option<PathBuf> {
        let plain = (1..=128).contains(&session_id.len())
            && session_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_');
        (is_session_id(session_id) || plain).then(|| self.dir.join(format!("{session_id}.json")))
    }

    /// The titles of a session's turns, by the uuid of each instruction.
    pub fn of(&self, session_id: &str) -> HashMap<String, TurnTitle> {
        let mut read = self.read.lock().unwrap();
        read.entry(session_id.into())
            .or_insert_with(|| self.saved(session_id))
            .clone()
    }

    /// The titles in a session's file.
    fn saved(&self, session_id: &str) -> HashMap<String, TurnTitle> {
        self.file(session_id)
            .and_then(|f| std::fs::read_to_string(f).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Keeps the title of a turn, and saves the session's titles: one title at a time, until it is saved.
    fn keep(&self, session_id: &str, uuid: &str, title: TurnTitle) {
        let mut read = self.read.lock().unwrap();
        let titles = read.entry(session_id.into()).or_insert_with(|| self.saved(session_id));
        titles.insert(uuid.into(), title);
        if let Some(file) = self.file(session_id)
            && let Err(e) = std::fs::create_dir_all(&self.dir).and_then(|()| save(&file, titles))
        {
            log!("could not save the titles of the turns of {session_id} {e}");
        }
    }

    /// Makes the title of a turn (`uuid`) of a session that ended with this reply, from its mark, else by Haiku (with
    /// the default account's environment, `env`), and keeps it. None, and nothing kept, when Haiku gave none, or when
    /// the turn ended again meanwhile.
    pub async fn make(
        &self,
        session_id: &str,
        uuid: &str,
        prompt: &str,
        reply: &str,
        env: &[(String, String)],
    ) -> Option<TurnTitle> {
        if let Some(t) = by_mark(reply) {
            // A run of Haiku under way titles an earlier reply of the turn.
            let mut making = self.making.lock().unwrap();
            making.remove(uuid);
            self.keep(session_id, uuid, t.clone());
            return Some(t);
        }
        let run = {
            let mut runs = self.runs.lock().unwrap();
            *runs += 1;
            self.making.lock().unwrap().insert(uuid.into(), *runs);
            *runs
        };
        let title = self.ask_haiku(prompt, reply, env).await;
        // Held until the title is kept: a later reply's is kept after it.
        let mut making = self.making.lock().unwrap();
        if making.get(uuid) != Some(&run) {
            return None;
        }
        making.remove(uuid);
        let title = title?;
        self.keep(session_id, uuid, title.clone());
        Some(title)
    }

    async fn ask_haiku(&self, prompt: &str, reply: &str, env: &[(String, String)]) -> Option<TurnTitle> {
        if let Err(e) = tokio::fs::create_dir_all(&self.cwd).await {
            log!("could not title a turn {e}");
            return None;
        }
        let input = format!(
            "<instruction>\n{prompt}\n</instruction>\n<reply>\n{}\n</reply>\n",
            reply_for_haiku(reply)
        );
        let args = args();
        let ask = Ask {
            args: &args,
            input: &input,
            is_answer: |line| result_of(line).is_some(),
        };
        let asked = run_claude(&self.claude, &self.cwd, env, ask, self.run, self.stopped.subscribe()).await;
        let title = asked.answer.as_deref().and_then(title_of);
        if title.is_none() {
            let why = js::trim(&asked.stderr).lines().next().unwrap_or("").to_string();
            log!(
                "Haiku gave no title for a turn (killed {}, code {:?}, {}) {why}",
                asked.killed,
                asked.code,
                asked.spawn_error.as_deref().unwrap_or("started"),
                why = aside(why)
            );
        }
        title
    }

    /// Stops a run under way (gasho-daemon is stopping).
    pub fn stop(&self) {
        self.stopped.send_replace(true);
    }
}

/// Writes a session's titles to its file, through a file beside it renamed over it: a save that fails, or that
/// gasho-daemon ends in the middle of, leaves the titles saved before.
fn save(file: &Path, titles: &HashMap<String, TurnTitle>) -> std::io::Result<()> {
    let text = serde_json::to_string(titles)?;
    let tmp = file.with_extension("json.tmp");
    crate::terminal::write_private(&tmp, &text)
        .and_then(|()| std::fs::rename(&tmp, file))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// The reply as Haiku reads it: whole when short, else its start and its end.
fn reply_for_haiku(reply: &str) -> String {
    let units: Vec<u16> = reply.encode_utf16().collect();
    if units.len() <= REPLY_CHARS {
        return reply.to_string();
    }
    let half = REPLY_CHARS / 2;
    format!(
        "{}\n…\n{}",
        String::from_utf16_lossy(&units[..half]),
        String::from_utf16_lossy(&units[units.len() - half..])
    )
}

/// The result in what Claude Code printed with --output-format json (a line), if this line is it.
fn result_of(line: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(line).ok()?;
    (v.get("type").and_then(Value::as_str) == Some("result")).then_some(v)
}

/// The title in Haiku's answer: the JSON object in its result, which may come in a code block.
fn title_of(line: &str) -> Option<TurnTitle> {
    let v = result_of(line)?;
    if v.get("is_error").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let text = v.get("result").and_then(Value::as_str)?;
    // get: a "}" before the first "{" would make the range run backwards, and slicing it would abort gasho-daemon.
    let json = text.get(text.find('{')?..=text.rfind('}')?)?;
    let answer: Value = serde_json::from_str(json).ok()?;
    let title = js::trim(answer.get("title").and_then(Value::as_str)?);
    if title.is_empty() {
        return None;
    }
    let state = match answer.get("state").and_then(Value::as_str) {
        Some("ask") => TurnTitleState::Ask,
        _ => TurnTitleState::Done,
    };
    Some(TurnTitle {
        text: head(title.trim_end_matches(['。', '.']), TITLE_CHARS),
        state,
        by: TurnTitleBy::Haiku,
    })
}

/// The title that a reply gives itself: its first line begins with ✅ (done), ⏳ (in progress) or ❓ (asks), then maybe
/// a short label and a colon ("✅ 完了: PR を作った"), then the title. The `**` around the label or the whole title are
/// left out; those around a part of the title stay.
pub fn by_mark(reply: &str) -> Option<TurnTitle> {
    let line = reply.lines().map(js::trim).find(|l| !l.is_empty())?;
    let (bold, line) = match line.strip_prefix("**") {
        Some(line) => (true, line),
        None => (false, line),
    };
    let mut chars = line.chars();
    let state = match chars.next()? {
        '✅' => TurnTitleState::Done,
        '⏳' => TurnTitleState::Progress,
        '❓' => TurnTitleState::Ask,
        _ => return None,
    };
    let rest = after(bold, chars.as_str().trim_start_matches('\u{fe0f}'));
    let labeled = rest
        .split_once([':', '：'])
        .and_then(|(label, title)| Some(after(label_bold(label)?, title)));
    let rest = labeled.unwrap_or(rest);
    let text = without_bold(&rest);
    (!text.is_empty()).then(|| TurnTitle {
        text: head(text, TITLE_CHARS),
        state,
        by: TurnTitleBy::Mark,
    })
}

/// Whether the `**` that begins a label is still open at its end; None for what is no label. A label is a short word
/// before the colon (完了, Done); a colon further on is part of the title.
fn label_bold(label: &str) -> Option<bool> {
    let label = js::trim_end(label);
    let (bold, word) = match label.strip_prefix("**") {
        Some(l) => l.strip_suffix("**").map_or((true, l), |word| (false, word)),
        None => (false, label),
    };
    (word.chars().count() <= 4 && !word.contains("**")).then_some(bold)
}

/// What is left of a line once its start (the mark, the label) is taken off. When a `**` was open there (`bold`), the
/// one that closes it goes too if it comes first; else the rest begins with one, as bold as it was.
fn after(bold: bool, rest: &str) -> String {
    let rest = js::trim(rest);
    match rest.strip_prefix("**") {
        Some(rest) if bold => js::trim(rest).into(),
        None if bold => format!("**{rest}"),
        _ => rest.into(),
    }
}

/// A title without the `**` around the whole of it (or the only one, at an end of it).
fn without_bold(title: &str) -> &str {
    let inner = title.strip_prefix("**").unwrap_or(title);
    let inner = inner.strip_suffix("**").unwrap_or(inner);
    if inner.contains("**") { title } else { js::trim(inner) }
}

#[cfg(all(test, unix))]
mod tests {
    use gasho_protocol::{TurnTitle, TurnTitleBy, TurnTitleState};

    use super::{TurnTitles, by_mark};

    fn title(text: &str, state: TurnTitleState, by: TurnTitleBy) -> Option<TurnTitle> {
        Some(TurnTitle {
            text: text.into(),
            state,
            by,
        })
    }

    #[test]
    fn a_reply_that_begins_with_a_mark_titles_itself() {
        use TurnTitleBy::Mark;
        use TurnTitleState::*;
        assert_eq!(
            by_mark("✅ 完了: PR を作った\n\n本文"),
            title("PR を作った", Done, Mark)
        );
        assert_eq!(
            by_mark("\n⏳ 途中：テストを流している"),
            title("テストを流している", Progress, Mark)
        );
        assert_eq!(
            by_mark("❓ 確認: どちらにしますか"),
            title("どちらにしますか", Ask, Mark)
        );
        assert_eq!(by_mark("**✅ 直した**"), title("直した", Done, Mark));
        // A colon further on is the title's.
        assert_eq!(
            by_mark("✅ 版を上げた: 1.51 にした"),
            title("版を上げた: 1.51 にした", Done, Mark)
        );
        // No mark, or nothing after it: Haiku makes it.
        assert_eq!(by_mark("直しました。"), None);
        assert_eq!(by_mark("✅ 完了:"), None);
        assert_eq!(by_mark(""), None);
    }

    // 4rtofl/Gasho.Epic#1586
    #[test]
    fn a_title_leaves_out_the_bold_around_its_label_and_around_itself() {
        for reply in [
            "✅ **完了:** PR を作った",
            "**✅ 完了:** PR を作った",
            "**✅ 完了**: PR を作った",
            "**✅** 完了: PR を作った",
            "✅ **完了**：PR を作った",
            "✅ **完了: PR を作った**",
            "**✅ 完了: PR を作った**",
            "✅ 完了: **PR を作った**",
            "✅ **完了:** **PR を作った**",
            "✅ **PR を作った**",
            "**✅ PR を作った",
        ] {
            assert_eq!(
                by_mark(reply),
                title("PR を作った", TurnTitleState::Done, TurnTitleBy::Mark),
                "{reply}"
            );
        }
        // What is bold in the title stays so.
        for text in [
            "PR を **Draft** で作った",
            "**PR** を作った",
            "作ったのは **PR**",
            "**PR** と **Issue**",
            "**版**は: 1.51",
        ] {
            assert_eq!(
                by_mark(&format!("✅ {text}")),
                title(text, TurnTitleState::Done, TurnTitleBy::Mark)
            );
        }
        // Nothing after the label.
        assert_eq!(by_mark("✅ **完了:**"), None);
    }

    const SESSION: &str = "0b5f7a4e-2a3b-4c5d-8e9f-0a1b2c3d4e5f";

    /// The titles kept in `dir`, as a gasho-daemon that starts reads them.
    fn titles_in(dir: &std::path::Path) -> TurnTitles {
        TurnTitles::new("claude".into(), dir.to_path_buf(), dir.join("x"))
    }

    fn done(text: &str) -> TurnTitle {
        title(text, TurnTitleState::Done, TurnTitleBy::Mark).unwrap()
    }

    /// A title is kept in a process that may write nothing into a file (`ulimit -f 0`): the write fails, or, where the
    /// signal it brings is not ignored, ends the process.
    #[test]
    fn a_save_that_fails_or_ends_on_the_way_leaves_the_titles_before() {
        const DIR: &str = "GASHO_TEST_TURN_TITLES";
        if let Some(dir) = std::env::var_os(DIR) {
            titles_in(dir.as_ref()).keep(SESSION, "u2", done("b"));
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let files = || -> Vec<String> {
            let all = std::fs::read_dir(dir.path()).unwrap();
            all.map(|f| f.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        };
        let only = [format!("{SESSION}.json")];
        titles_in(dir.path()).keep(SESSION, "u1", done("a"));
        let before = titles_in(dir.path()).of(SESSION);
        assert_eq!(before.get("u1"), Some(&done("a")));

        for (ignore, code) in [("trap '' XFSZ; ", Some(0)), ("", None)] {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!("{ignore}ulimit -f 0; exec \"$0\" \"$@\""))
                .arg(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "turn_titles::tests::a_save_that_fails_or_ends_on_the_way_leaves_the_titles_before",
                ])
                .env(DIR, dir.path())
                .output()
                .unwrap();
            assert_eq!(out.status.code(), code, "{out:?}");
            assert_eq!(titles_in(dir.path()).of(SESSION), before);
            if code.is_some() {
                assert_eq!(files(), only);
            }
        }
        // What the process that ended left is not in the way of the next save, which leaves nothing.
        titles_in(dir.path()).keep(SESSION, "u3", done("c"));
        assert_eq!(titles_in(dir.path()).of(SESSION).len(), 2);
        assert_eq!(files(), only);
    }

    #[test]
    fn the_titles_of_two_turns_kept_at_once_are_both_kept_and_saved() {
        let dir = tempfile::tempdir().unwrap();
        // They overlap for a moment only: over this many rounds, some do.
        for round in 0..200 {
            let session = format!("s{round}");
            let (titles, at_once) = (&titles_in(dir.path()), &std::sync::Barrier::new(2));
            std::thread::scope(|threads| {
                for uuid in ["u1", "u2"] {
                    let session = &session;
                    threads.spawn(move || {
                        at_once.wait();
                        titles.keep(session, uuid, done(uuid));
                    });
                }
            });
            for titles in [titles, &titles_in(dir.path())] {
                let kept = titles.of(&session);
                assert_eq!(kept.get("u1"), Some(&done("u1")), "round {round}");
                assert_eq!(kept.get("u2"), Some(&done("u2")), "round {round}");
            }
        }
    }

    /// A Claude Code that says how it was started, and answers as Haiku would with `result`.
    fn fake_claude(dir: &std::path::Path, result: &str) -> String {
        let script = dir.join("claude");
        let line = serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": result});
        crate::util::write_program(
            &script,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{0}/args\"\npwd > \"{0}/cwd\"\ncat > \"{0}/input\"\nprintf '%s\\n' '{1}'\n",
                dir.display(),
                line.to_string().replace('\'', "'\\''")
            ),
        );
        script.to_string_lossy().into()
    }

    // 4rtofl/Gasho.Daemon#637: a failure of Claude Code may say what it was asked.
    #[tokio::test]
    async fn what_claude_code_says_of_a_title_it_did_not_give_is_on_stdout_and_not_in_the_files_of_the_log() {
        const REPLY: &str = "Merger with Tailspin, to be titled";
        let dir = tempfile::tempdir().unwrap();
        let claude = dir.path().join("claude");
        let program = format!("#!/bin/sh\ngrep Tailspin >&2\n{}\nexit 41\n", crate::util::UNTIL_READ);
        crate::util::write_program(&claude, &program);
        let titles = TurnTitles::new(
            claude.to_string_lossy().into(),
            dir.path().join("titles"),
            dir.path().join("plugin-data/_titles"),
        );
        assert_eq!(titles.make(SESSION, "u1", "a", REPLY, &[]).await, None);
        let line = "Haiku gave no title for a turn (killed false, code Some(41), started) ";
        crate::util::assert_logged(&format!("{line}{REPLY}"), &format!("{line}…"));
        assert_eq!(crate::util::kept_with(REPLY), Vec::<String>::new());
    }

    #[tokio::test]
    async fn haiku_titles_a_reply_without_a_mark_and_the_title_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let claude = fake_claude(
            dir.path(),
            "```json\n{\"title\": \"PR を作るか確認。\", \"state\": \"ask\"}\n```",
        );
        let titles = TurnTitles::new(
            claude,
            dir.path().join("titles"),
            dir.path().join("plugin-data/_titles"),
        );
        let t = titles
            .make(SESSION, "u1", "PR を作って", "本文を書きました。作りますか？", &[])
            .await;
        assert_eq!(t, title("PR を作るか確認", TurnTitleState::Ask, TurnTitleBy::Haiku));

        // Haiku, without tools, hooks or a saved conversation, in the folder kept apart; it reads the turn on stdin.
        let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        for (flag, value) in [("--model", "haiku"), ("--tools", ""), ("--output-format", "json")] {
            let at = args.iter().position(|a| *a == flag).unwrap();
            assert_eq!(args[at + 1], value);
        }
        assert!(args.contains(&"--no-session-persistence"));
        assert!(args.contains(&r#"{"disableAllHooks":true}"#));
        let cwd = std::fs::read_to_string(dir.path().join("cwd")).unwrap();
        assert!(cwd.trim_end().ends_with("plugin-data/_titles"), "{cwd}");
        let input = std::fs::read_to_string(dir.path().join("input")).unwrap();
        assert!(
            input.contains("PR を作って") && input.contains("作りますか？"),
            "{input}"
        );

        // Kept, it is read back by another gasho-daemon.
        let again = TurnTitles::new("claude".into(), dir.path().join("titles"), dir.path().join("x"));
        assert_eq!(again.of(SESSION).get("u1"), t.as_ref());

        // A reply with a mark does not start Claude Code.
        std::fs::remove_file(dir.path().join("args")).unwrap();
        let t = titles.make(SESSION, "u1", "a", "✅ 完了: 直した", &[]).await;
        assert_eq!(t.map(|t| t.by), Some(TurnTitleBy::Mark));
        assert!(!dir.path().join("args").exists());

        // An answer without a title gives none.
        let claude = fake_claude(dir.path(), "I cannot.");
        let titles = TurnTitles::new(claude, dir.path().join("titles"), dir.path().join("t"));
        assert_eq!(titles.make(SESSION, "u1", "a", "b", &[]).await, None);
        // Nor one whose braces close before they open.
        let claude = fake_claude(dir.path(), "} or {");
        let titles = TurnTitles::new(claude, dir.path().join("titles"), dir.path().join("t"));
        assert_eq!(titles.make(SESSION, "u1", "a", "b", &[]).await, None);
    }
}
