// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// HTML in the replies of the mock agents (4rtofl/Gasho.Daemon#521): a step Html writes sample pages (the .html files of
// scenarios/) into the session's folder and hands them over with html_show, which it calls as the screen tools are
// called (screen.rs): gasho-daemon copies them and answers with the line to put in the reply, which takes the place of
// LINE in the texts after it.
use std::path::{Component, Path};
use std::time::Duration;

use serde_json::{Value, json};

use super::scenario::FILES;
use super::screen::{self, Called, ScreenEnv};
use crate::reply_html::tools::HTML_SHOW;

/// What a text after a step Html has replaced with the line that html_show gave.
pub const LINE: &str = "{html}";

/// The pages of a step Html.
#[derive(Clone, Debug, PartialEq)]
pub struct Pages {
    /// Where they are written, in the session's folder: a file (.html), or a folder with a list of them (views.json).
    pub path: String,
    /// Their names among FILES, in the order of the list.
    pub files: Vec<String>,
    /// How many times the pace (GASHO_MOCK_AGENTS_DELAY_MS) the call takes, to look at it while it runs.
    pub hold: u64,
    /// The copy is lost once it was made: the page cannot be opened.
    pub lose: bool,
}

impl Pages {
    /// Why they are not a step; `files` are those of scenarios/.
    pub fn check(&self, files: &[(&str, &str)]) -> Result<(), String> {
        let path = Path::new(&self.path);
        let inside = path.components().all(|c| matches!(c, Component::Normal(_)));
        if self.path.trim().is_empty() || !inside {
            return Err(format!(
                "html の歩みには、セッションのフォルダーの中の相対パスを書きます：{:?}",
                self.path
            ));
        }
        if self.files.is_empty() || (self.is_file() && self.files.len() > 1) {
            return Err("html の files には、ページのファイルを書きます（.html に書くときは 1 つだけ）".into());
        }
        let known = |f: &String| f.ends_with(".html") && files.iter().any(|(n, _)| n == f);
        match self.files.iter().find(|f| !known(f)) {
            Some(f) => Err(format!("html の {f} が scenarios/ にありません（.html だけ）")),
            None => Ok(()),
        }
    }

    fn is_file(&self) -> bool {
        self.path.ends_with(".html")
    }

    /// The call's input.
    pub fn input(&self) -> Value {
        json!({ "path": self.path })
    }

    /// Writes them in the session's folder `cwd`.
    pub fn write(&self, cwd: &str) -> std::io::Result<()> {
        let to = Path::new(cwd).join(&self.path);
        let text = |name: &String| FILES.iter().find(|(n, _)| n == name).map_or("", |(_, t)| *t);
        let folder = if self.is_file() {
            to.parent().unwrap_or(&to)
        } else {
            &to
        };
        std::fs::create_dir_all(folder)?;
        if self.is_file() {
            return std::fs::write(&to, text(&self.files[0]));
        }
        for f in &self.files {
            std::fs::write(to.join(f), text(f))?;
        }
        let views: Vec<Value> = self.files.iter().map(|f| json!({ "file": f })).collect();
        std::fs::write(to.join("views.json"), json!({ "views": views }).to_string())
    }
}

/// Calls the tool of a step Screen, or that of a step Html once its pages are written in `cwd`. Blocks. None as
/// screen::call.
pub fn call(
    env: Option<&ScreenEnv>,
    pages: Option<&Pages>,
    cwd: &str,
    pace: Duration,
    tool: &str,
    input: &Value,
) -> Option<Called> {
    let Some(p) = pages else {
        return screen::call(env, tool, input);
    };
    env?;
    // One that cannot be written is told by the tool: there is none.
    let _ = p.write(cwd);
    std::thread::sleep(pace.saturating_mul(p.hold.try_into().unwrap_or(u32::MAX)));
    let called = screen::call(env, HTML_SHOW, input)?;
    if p.lose
        && let (Some(line), Some(home)) = (line_of(&called), super::mock_home())
    {
        lose(&home, &line);
    }
    Some(called)
}

/// The line that html_show gave.
pub fn line_of(called: &Called) -> Option<String> {
    let text = called.text();
    let line = text.lines().find(|l| l.starts_with("[html:") && l.ends_with(']'));
    line.filter(|_| !called.error()).map(str::to_string)
}

/// Takes the files of the copy away (reply_html/store.rs), but not what says whose it is. `home` is the mocks' folder,
/// in the state folder.
fn lose(home: &Path, line: &str) {
    let ticket = line.trim_start_matches("[html:").trim_end_matches(']');
    let Some(state) = home.parent() else { return };
    let copy = state.join("html").join("tickets").join(ticket);
    for f in std::fs::read_dir(copy).into_iter().flatten().flatten() {
        if f.file_name() != "ticket.json" {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(path: &str, files: &[&str]) -> Pages {
        Pages {
            path: path.into(),
            files: files.iter().map(|f| f.to_string()).collect(),
            hold: 0,
            lose: false,
        }
    }

    #[test]
    fn pages_go_into_the_sessions_folder_and_nowhere_else() {
        for path in ["/a", "../a", "a/../../b", "", "./a"] {
            assert!(pages(path, &["html-plan.html"]).check(FILES).is_err(), "{path}");
        }
        for files in [&[][..], &["nope.html"], &["figures.md"]] {
            assert!(pages("a", files).check(FILES).is_err(), "{files:?}");
        }
        assert!(
            pages("a.html", &["html-plan.html", "html-blocked.html"])
                .check(FILES)
                .is_err()
        );

        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_str().unwrap();
        let folder = pages("x/all", &["html-plan.html", "html-explain-1.html"]);
        folder.check(FILES).unwrap();
        folder.write(cwd).unwrap();
        let list = std::fs::read_to_string(dir.path().join("x/all/views.json")).unwrap();
        assert_eq!(
            list,
            r#"{"views":[{"file":"html-plan.html"},{"file":"html-explain-1.html"}]}"#
        );
        assert!(dir.path().join("x/all/html-explain-1.html").is_file());
        pages("x/one.html", &["html-plan.html"]).write(cwd).unwrap();
        assert!(dir.path().join("x/one.html").is_file());
    }

    #[test]
    fn a_lost_copy_has_its_ticket_alone() {
        let state = tempfile::tempdir().unwrap();
        let copy = state.path().join("html/tickets/k3v9x0q27mwd");
        std::fs::create_dir_all(&copy).unwrap();
        for f in ["0", "ticket.json"] {
            std::fs::write(copy.join(f), "x").unwrap();
        }
        lose(&state.path().join("mock-agents"), "[html:k3v9x0q27mwd]");
        assert!(!copy.join("0").exists() && copy.join("ticket.json").exists());
    }
}
