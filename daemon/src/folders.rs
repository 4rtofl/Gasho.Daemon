// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Folders made from the Gasho screen before a session starts in them (folders.ts): a new folder, or a GitHub
// repository cloned with the working server's GitHub CLI (`gh repo clone`, with gh's own login, so Gasho never handles
// a GitHub token). Both are made inside a folder the person picked, and nothing that is already there is touched. The
// repositories gh can clone are listed with the same login (repo.cloneable).
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use gasho_protocol::CloneableRepo;
use regex::Regex;
use serde_json::Value;
use tokio::io::AsyncReadExt;

use crate::github::{ExecCode, ExecError, exec};
use crate::util::{js_len, resolve};

/// How long a clone may take before it is stopped.
pub const CLONE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// After SIGTERM, how long gh and git get to end (git removes what it cloned so far) before they are killed.
const KILL_GRACE: Duration = Duration::from_secs(5);
/// The longest name of a folder, in bytes, as file systems count them.
const MAX_NAME_BYTES: usize = 255;
const MAX_REPO: usize = 300;
/// The end of a clone's error output that is kept for its message.
const STDERR_KEPT: usize = 16 * 1024;

macro_rules! re {
    ($s:expr) => {{
        static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new($s).expect("a pattern"));
        &*RE
    }};
}

/// Why `name` cannot be the name of a new folder, or None. A name, not a path: one folder at a time.
pub fn folder_name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        return Some("フォルダーの名前を入れてください。");
    }
    if name != crate::js::trim(name) {
        return Some("フォルダーの名前の前後に空白は使えません。");
    }
    if name == "." || name == ".." {
        return Some("この名前は使えません。");
    }
    if name.contains('/') {
        return Some("フォルダーの名前に / は使えません。");
    }
    if re!(r"\p{Cc}").is_match(name) {
        return Some("フォルダーの名前に改行や制御文字は使えません。");
    }
    // gh and git would read it as an option.
    if name.starts_with('-') {
        return Some("「-」で始まる名前は使えません。");
    }
    if name.len() > MAX_NAME_BYTES {
        return Some("フォルダーの名前が長すぎます。");
    }
    None
}

/// Why `repo` cannot be cloned with `gh repo clone`, or None. What gh is given: "name", "owner/name" or
/// "host/owner/name", an https URL, or an SSH address.
pub fn repo_problem(repo: &str) -> Option<&'static str> {
    if crate::js::trim(repo).is_empty() {
        return Some("clone するリポジトリを入れてください。");
    }
    if js_len(repo) > MAX_REPO {
        return Some("リポジトリの指定が長すぎます。");
    }
    let forms = [
        re!(r"^[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+){0,2}$"),
        re!(r"^https://[A-Za-z0-9.-]+(?::[0-9]+)?/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/?$"),
        re!(r"^(?:ssh://)?git@[A-Za-z0-9.-]+[:/][A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$"),
    ];
    if repo.starts_with('-')
        || !forms.iter().any(|re| re.is_match(repo))
        || repo.split(['/', ':']).any(|p| p == "." || p == "..")
    {
        return Some("リポジトリは「owner/name」か、GitHub のリポジトリの URL で指定してください。");
    }
    None
}

/// The folder a clone of `repo` goes into unless another name is given: the repository's name, without ".git".
pub fn repo_folder_name(repo: &str) -> Option<String> {
    let trimmed = repo.trim_end_matches('/');
    let last = trimmed.rsplit(['/', ':']).next().unwrap_or("");
    let name = re!(r"(?i)\.git$").replace(last, "").into_owned();
    (!name.is_empty() && folder_name_problem(&name).is_none()).then_some(name)
}

/// `parent` as an absolute path, or why it cannot hold a new folder.
async fn parent_folder(parent: &str) -> Result<PathBuf, String> {
    if !Path::new(parent).is_absolute() {
        return Err("フォルダーを絶対パスで指定してください。".into());
    }
    let dir = resolve(Path::new(parent));
    if !tokio::fs::metadata(&dir).await.is_ok_and(|m| m.is_dir()) {
        return Err(format!("フォルダーがありません：{}", dir.display()));
    }
    Ok(dir)
}

/// Makes the folder `name` inside `parent`. A folder (or file) of that name that is already there is an error.
pub async fn create_folder(parent: &str, name: &str) -> Result<String, String> {
    if let Some(p) = folder_name_problem(name) {
        return Err(p.into());
    }
    let where_ = parent_folder(parent).await?;
    let dir = where_.join(name);
    match tokio::fs::create_dir(&dir).await {
        Ok(()) => Ok(dir.to_string_lossy().into_owned()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
            "同じ名前のフォルダーかファイルが、すでにあります：{}",
            dir.display()
        )),
        Err(e)
            if e.kind() == std::io::ErrorKind::PermissionDenied
                || matches!(e.raw_os_error(), Some(libc::EPERM | libc::EROFS)) =>
        {
            Err(format!(
                "このフォルダーの中には作れません（書き込めません）：{}",
                where_.display()
            ))
        }
        Err(e) => Err(format!("フォルダーを作れませんでした：{e}")),
    }
}

/// Clones going on, by the folder they make: a second clone into the same folder is refused while the first runs.
static CLONING: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

/// Clones `repo` into the folder `name` inside `parent` (by default, the repository's name) with `gh repo clone`. The
/// folder must not be there yet. gh and git run without a terminal, so they fail rather than wait for a password or a
/// host key that nobody can type; a clone that takes longer than `timeout` is stopped (git then removes what it had
/// cloned).
pub async fn clone_repo(
    gh: &str,
    parent: &str,
    repo: &str,
    name: Option<&str>,
    timeout: Duration,
) -> Result<String, String> {
    if let Some(p) = repo_problem(repo) {
        return Err(p.into());
    }
    let Some(folder) = name.map(String::from).or_else(|| repo_folder_name(repo)) else {
        return Err("clone 先のフォルダーの名前を入れてください。".into());
    };
    if let Some(p) = folder_name_problem(&folder) {
        return Err(p.into());
    }
    if !Path::new(parent).is_absolute() {
        return Err("フォルダーを絶対パスで指定してください。".into());
    }
    let dir = resolve(Path::new(parent)).join(&folder);
    // Taken before anything is awaited: a second clone asked for at the same moment (a double tap) finds it.
    if !CLONING.lock().unwrap().insert(dir.clone()) {
        return Err(format!(
            "このフォルダーへの clone は、すでに進めています：{}",
            dir.display()
        ));
    }
    let r = async {
        let where_ = parent_folder(parent).await?;
        if tokio::fs::symlink_metadata(&dir).await.is_ok() {
            return Err(format!(
                "同じ名前のフォルダーかファイルが、すでにあります：{}",
                dir.display()
            ));
        }
        // The folder is given, so that the clone goes nowhere but `dir`.
        let args = ["repo", "clone", repo, &folder];
        run_quietly(gh, &args, &where_, timeout)
            .await
            .map_err(|e| clone_error(&e, timeout))?;
        Ok(dir.to_string_lossy().into_owned())
    }
    .await;
    CLONING.lock().unwrap().remove(&dir);
    r
}

/// How a run of gh failed (the fields of the error runQuietly rejects with).
#[derive(Debug, Default)]
pub struct RunError {
    /// "ENOENT" when the command is not there; else its exit code or signal.
    pub code: Option<String>,
    pub stderr: String,
    pub timed_out: bool,
    pub message: String,
}

/// Runs `cmd` in `cwd` in a session of its own: without a controlling terminal, git and ssh cannot stop to ask for a
/// password or a host key, and its whole process group can be stopped at once. Fails with its error output when it
/// fails or takes longer than `timeout`.
async fn run_quietly(cmd: &str, args: &[&str], cwd: &Path, timeout: Duration) -> Result<(), RunError> {
    let mut c = tokio::process::Command::new(cmd);
    c.args(args)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("NO_COLOR", "1")
        .process_group(0);
    let mut child = c.spawn().map_err(|e| RunError {
        code: (e.kind() == std::io::ErrorKind::NotFound).then(|| "ENOENT".to_string()),
        message: e.to_string(),
        ..RunError::default()
    })?;
    let pid = child.id().map(|p| p as i32);
    let mut err = child.stderr.take();
    let reading = tokio::spawn(async move {
        let mut kept: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        while let Some(e) = err.as_mut() {
            match e.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    kept.extend_from_slice(&buf[..n]);
                    let over = kept.len().saturating_sub(STDERR_KEPT);
                    kept.drain(..over);
                }
            }
        }
        String::from_utf8_lossy(&kept).into_owned()
    });
    // Never the group 0, which is this daemon's own: a child that did not start has no pid.
    let signal_group = |sig: i32| {
        if let Some(p) = pid {
            // SAFETY: a signal to the child's own process group.
            unsafe {
                libc::kill(-p, sig);
            }
        }
    };
    let mut timed_out = false;
    let status = match tokio::time::timeout(timeout, child.wait()).await {
        Ok(s) => s,
        Err(_) => {
            timed_out = true;
            signal_group(libc::SIGTERM);
            match tokio::time::timeout(KILL_GRACE, child.wait()).await {
                Ok(s) => s,
                Err(_) => {
                    signal_group(libc::SIGKILL);
                    child.wait().await
                }
            }
        }
    };
    let stderr = reading.await.unwrap_or_default();
    let status = status.map_err(|e| RunError {
        message: e.to_string(),
        stderr: stderr.clone(),
        ..RunError::default()
    })?;
    if status.success() && !timed_out {
        return Ok(());
    }
    use std::os::unix::process::ExitStatusExt;
    let code = status
        .code()
        .map(|c| c.to_string())
        .or_else(|| status.signal().map(signal_name));
    Err(RunError {
        message: format!("{cmd} ended with {}", code.clone().unwrap_or_default()),
        code,
        stderr,
        timed_out,
    })
}

fn signal_name(sig: i32) -> String {
    match sig {
        libc::SIGTERM => "SIGTERM".into(),
        libc::SIGKILL => "SIGKILL".into(),
        libc::SIGINT => "SIGINT".into(),
        libc::SIGHUP => "SIGHUP".into(),
        _ => format!("signal {sig}"),
    }
}

pub(crate) const NO_GH: &str =
    "この working server に GitHub CLI（gh）がありません。gh を入れて、gh auth login でログインしてください。";

/// gh's error output says that it is not logged in.
pub(crate) fn gh_logged_out(text: &str) -> Option<String> {
    re!(r"(?i)gh auth login|not logged in|GH_TOKEN").is_match(text).then(|| {
        "この working server の GitHub CLI（gh）がログインしていません。working server で gh auth login を実行してください。".into()
    })
}

/// gh's error output says that GitHub could not be reached.
pub(crate) fn github_unreachable(text: &str) -> Option<String> {
    re!(r"(?i)Could not resolve host|unable to access|Connection timed out|Network is unreachable|Connection refused")
        .is_match(text)
        .then(|| "GitHub につなげませんでした。working server のネットワークを確かめてください。".into())
}

/// The last line of gh's error output that says something (not the progress of a clone), else `fallback`: at most the
/// first 300 UTF-16 units, as JavaScript slices.
pub(crate) fn last_said(text: &str, fallback: &str) -> String {
    let noise = re!(r"^(Cloning into|remote:|Receiving objects|Resolving deltas|Updating files)");
    let last = re!(r"[\r\n]+")
        .split(text)
        .map(str::trim)
        .filter(|l| !l.is_empty() && !noise.is_match(l))
        .collect::<Vec<_>>()
        .pop()
        .map(String::from);
    let why = last.unwrap_or_else(|| {
        if fallback.is_empty() {
            "原因が分かりません".into()
        } else {
            fallback.into()
        }
    });
    let mut out = String::new();
    let mut units = 0;
    for c in why.chars() {
        if units + c.len_utf16() > 300 {
            break;
        }
        units += c.len_utf16();
        out.push(c);
    }
    out
}

/// Why a clone failed, for the person who asked for it.
pub fn clone_error(e: &RunError, timeout: Duration) -> String {
    if e.code.as_deref() == Some("ENOENT") {
        return NO_GH.into();
    }
    if e.timed_out {
        return format!(
            "clone が {} 分で終わらなかったので、止めました。",
            (timeout.as_secs_f64() / 60.0).round()
        );
    }
    let text = &e.stderr;
    if let Some(m) = gh_logged_out(text) {
        return m;
    }
    if re!(r"(?i)Could not resolve to a Repository|HTTP 404|repository .*not found|Repository not found").is_match(text)
    {
        return "GitHub にこのリポジトリが見つかりません。名前を確かめてください。非公開のリポジトリなら、gh でログインしているアカウントに読む権限が要ります。".into();
    }
    if re!(r"(?i)already exists and is not an empty directory").is_match(text) {
        return "同じ名前のフォルダーが、すでにあります。".into();
    }
    if re!(r"(?i)Host key verification failed|Permission denied \(publickey").is_match(text) {
        return "SSH で GitHub につなげませんでした。gh が SSH で clone する設定（git_protocol が ssh）のときは、working server に SSH の鍵と known_hosts の設定が要ります。gh config set git_protocol https で、HTTPS に切り替えることもできます。".into();
    }
    if let Some(m) = github_unreachable(text) {
        return m;
    }
    format!("clone できませんでした：{}", last_said(text, &e.message))
}

/// How many pages of repositories repo.cloneable reads at most (100 a page, the most GitHub's GraphQL API gives), and
/// how long each may take. Past 300 the list is cut: a repository that is not in it can still be typed.
const CLONEABLE_PAGES: usize = 3;
pub const CLONEABLE_TIMEOUT: Duration = Duration::from_secs(20);
const CLONEABLE_BUFFER: usize = 4 * 1024 * 1024;

/// The account's repositories, those it collaborates on and those of its organizations: what `gh repo list` gives one
/// owner at a time, in one list.
const CLONEABLE_QUERY: &str = "query($after: String) { viewer { repositories(first: 100, after: $after, \
     ownerAffiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER], orderBy: {field: PUSHED_AT, direction: DESC}) { \
     pageInfo { hasNextPage endCursor } nodes { name owner { login } description primaryLanguage { name } } } } }";

/// The GitHub repositories that `gh repo clone` can clone with gh's login (repo.cloneable), the latest pushed first,
/// with GitHub's GraphQL API (`gh api graphql`), or why they cannot be read.
pub async fn cloneable_repos(gh: &str, timeout: Duration) -> Result<Vec<CloneableRepo>, String> {
    let mut repos = Vec::new();
    let mut after: Option<String> = None;
    for _ in 0..CLONEABLE_PAGES {
        let mut args = vec![
            "api".to_string(),
            "graphql".into(),
            "-f".into(),
            format!("query={CLONEABLE_QUERY}"),
        ];
        if let Some(a) = &after {
            args.extend(["-f".into(), format!("after={a}")]);
        }
        let out = exec(gh, &args, timeout, CLONEABLE_BUFFER)
            .await
            .map_err(|e| cloneable_error(&e))?;
        let page: Value = serde_json::from_str(&out.stdout).map_err(|_| {
            "GitHub のリポジトリの一覧を読めませんでした：gh の答えが JSON ではありません。".to_string()
        })?;
        let list = &page["data"]["viewer"]["repositories"];
        let Some(nodes) = list["nodes"].as_array() else {
            return Err("GitHub のリポジトリの一覧を読めませんでした：gh の答えに一覧がありません。".into());
        };
        repos.extend(nodes.iter().filter_map(|n| {
            let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(String::from);
            Some(CloneableRepo {
                owner: text(&n["owner"]["login"])?,
                name: text(&n["name"])?,
                description: text(&n["description"]),
                language: text(&n["primaryLanguage"]["name"]),
            })
        }));
        match list["pageInfo"]["endCursor"].as_str() {
            Some(cursor) if list["pageInfo"]["hasNextPage"] == Value::Bool(true) => after = Some(cursor.into()),
            _ => break,
        }
    }
    Ok(repos)
}

/// Why the repositories could not be read, for the person who opened the list.
fn cloneable_error(e: &ExecError) -> String {
    if e.code == Some(ExecCode::Name("ENOENT".into())) {
        return NO_GH.into();
    }
    if e.killed == Some(true) {
        return "GitHub のリポジトリの一覧を、時間内に読めませんでした。".into();
    }
    if let Some(m) = gh_logged_out(&e.stderr).or_else(|| github_unreachable(&e.stderr)) {
        return m;
    }
    format!(
        "GitHub のリポジトリの一覧を読めませんでした：{}",
        last_said(&e.stderr, &e.message)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of the test's own, by its real path (gh's $PWD is the real one).
    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::Builder::new().prefix("gasho-folders-").tempdir().unwrap();
        let dir = std::fs::canonicalize(t.path()).unwrap();
        (t, dir)
    }

    /// A fake `gh` that logs its arguments, folder and environment, then runs `body` (sh).
    fn fake_gh(dir: &Path, name: &str, body: &str) -> (String, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let gh = dir.join(name);
        let log = dir.join(format!("{name}.log"));
        std::fs::write(
            &gh,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" \"$PWD\" \"GH_PROMPT_DISABLED=$GH_PROMPT_DISABLED GIT_TERMINAL_PROMPT=$GIT_TERMINAL_PROMPT\" >> '{}'\n{body}\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        (gh.to_string_lossy().into_owned(), log)
    }

    fn err(r: Result<String, String>) -> String {
        r.err().unwrap_or_default()
    }

    /// Checks that `said` has `part` in it.
    #[track_caller]
    fn assert_says(said: &str, part: &str) {
        assert!(said.contains(part));
    }

    // 4rtofl/Gasho.Epic#1590: a test that failed now and then did not tell what had happened.
    #[test]
    #[should_panic(expected = "gh: Text file busy")]
    fn a_check_of_what_was_said_shows_it_when_it_fails() {
        assert_says("clone できませんでした：gh: Text file busy", "gh auth login");
    }

    #[test]
    fn a_folders_name_is_one_name_that_gh_git_and_the_shell_cannot_misread() {
        for ok in ["ws", "my-repo_2", "日本語のフォルダー", ".config", "a b"] {
            assert_eq!(folder_name_problem(ok), None, "{ok}");
        }
        let long = "x".repeat(256);
        let long_ja = "あ".repeat(86);
        for (bad, why) in [
            ("", "入れて"),
            (" ws", "空白"),
            ("ws ", "空白"),
            (".", "使えません"),
            ("..", "使えません"),
            ("a/b", "/"),
            ("-rf", "「-」"),
            ("a\nb", "改行"),
            (long.as_str(), "長すぎ"),
            (long_ja.as_str(), "長すぎ"),
        ] {
            assert!(folder_name_problem(bad).unwrap_or("").contains(why), "{bad:?}");
        }
    }

    #[test]
    fn a_repository_is_owner_name_a_name_or_a_github_url_its_folder_is_its_name() {
        for (repo, folder) in [
            ("4rtofl/Gasho", "Gasho"),
            ("Gasho", "Gasho"),
            ("github.com/cli/cli", "cli"),
            ("https://github.com/cli/cli", "cli"),
            ("https://github.com/cli/cli.git", "cli"),
            ("https://github.com/cli/cli/", "cli"),
            ("git@github.com:cli/go-gh.git", "go-gh"),
            ("ssh://git@github.com/cli/go-gh.git", "go-gh"),
        ] {
            assert_eq!(repo_problem(repo), None, "{repo}");
            assert_eq!(repo_folder_name(repo).as_deref(), Some(folder), "{repo}");
        }
        for bad in [
            "",
            "  ",
            "-c",
            "--upload-pack=x",
            "owner/repo extra",
            "https://github.com/cli",
            "http://github.com/cli/cli",
            "file:///etc/passwd",
            "a/b/c/d",
            "owner/..",
            "../x",
        ] {
            assert!(repo_problem(bad).is_some(), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn a_folder_is_made_inside_the_chosen_one_what_is_there_already_a_relative_or_missing_folder_is_refused() {
        let (_t, dir) = tmp();
        let d = dir.to_string_lossy().into_owned();
        assert_eq!(
            create_folder(&d, "ws").await,
            Ok(dir.join("ws").to_string_lossy().into_owned())
        );
        assert!(dir.join("ws").is_dir());
        // A trailing slash on the chosen folder is fine.
        assert_eq!(
            create_folder(&format!("{d}/ws/"), "inner").await,
            Ok(dir.join("ws").join("inner").to_string_lossy().into_owned())
        );
        assert!(err(create_folder(&d, "ws").await).contains("すでにあります"));
        std::fs::write(dir.join("file"), "").unwrap();
        assert!(err(create_folder(&d, "file").await).contains("すでにあります"));
        assert!(err(create_folder("relative/path", "x").await).contains("絶対パス"));
        assert!(err(create_folder(&format!("{d}/missing"), "x").await).contains("フォルダーがありません"));
        assert!(err(create_folder(&d, "a/b").await).contains('/'));
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["file", "ws"]);
    }

    #[tokio::test]
    async fn gh_repo_clone_runs_in_the_chosen_folder_with_the_folder_named_and_without_prompts() {
        let (_t, dir) = tmp();
        let (gh, log) = fake_gh(&dir, "gh", r#"mkdir "$4" && echo cloned > "$4/README.md""#);
        let parent = dir.join("repos");
        std::fs::create_dir(&parent).unwrap();
        let p = parent.to_string_lossy().into_owned();
        assert_eq!(
            clone_repo(&gh, &p, "cli/cli", None, CLONE_TIMEOUT).await,
            Ok(parent.join("cli").to_string_lossy().into_owned())
        );
        assert_eq!(
            std::fs::read_to_string(parent.join("cli").join("README.md")).unwrap(),
            "cloned\n"
        );
        assert_eq!(
            clone_repo(&gh, &p, "https://github.com/cli/cli.git", Some("gh-cli"), CLONE_TIMEOUT).await,
            Ok(parent.join("gh-cli").to_string_lossy().into_owned())
        );
        let lines: Vec<String> = std::fs::read_to_string(log)
            .unwrap()
            .trim()
            .split('\n')
            .map(String::from)
            .collect();
        assert_eq!(
            lines,
            [
                "repo clone cli/cli cli".to_string(),
                p.clone(),
                "GH_PROMPT_DISABLED=1 GIT_TERMINAL_PROMPT=0".into(),
                "repo clone https://github.com/cli/cli.git gh-cli".into(),
                p.clone(),
                "GH_PROMPT_DISABLED=1 GIT_TERMINAL_PROMPT=0".into(),
            ]
        );
    }

    #[tokio::test]
    async fn a_clone_into_a_folder_that_is_there_already_or_that_runs_already_does_not_start_gh() {
        let (_t, dir) = tmp();
        let (gh, log) = fake_gh(&dir, "gh", r#"sleep 0.5; mkdir "$4""#);
        let d = dir.to_string_lossy().into_owned();
        std::fs::create_dir(dir.join("taken")).unwrap();
        assert!(err(clone_repo(&gh, &d, "o/taken", None, CLONE_TIMEOUT).await).contains("すでにあります"));
        let (first, second) = tokio::join!(clone_repo(&gh, &d, "o/twice", None, CLONE_TIMEOUT), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            clone_repo(&gh, &d, "o/twice", None, CLONE_TIMEOUT).await
        });
        assert!(err(second).contains("すでに進めています"));
        assert_eq!(first, Ok(dir.join("twice").to_string_lossy().into_owned()));
        let clones = std::fs::read_to_string(log)
            .unwrap()
            .split('\n')
            .filter(|l| l.starts_with("repo clone"))
            .count();
        assert_eq!(clones, 1);
        assert!(err(clone_repo(&gh, &d, "o/x", Some("../escape"), CLONE_TIMEOUT).await).contains('/'));
        assert!(
            err(clone_repo(&gh, &d, "--upload-pack=touch /tmp/x", None, CLONE_TIMEOUT).await).contains("owner/name")
        );
    }

    #[tokio::test]
    async fn ghs_failures_are_put_in_words_not_found_not_logged_in_no_gh_too_slow() {
        let (_t, dir) = tmp();
        let d = dir.to_string_lossy().into_owned();
        let (not_found, _) = fake_gh(
            &dir,
            "nf",
            "echo \"GraphQL: Could not resolve to a Repository with the name 'o/nope'. (repository)\" >&2; exit 1",
        );
        assert!(err(clone_repo(&not_found, &d, "o/nope", None, CLONE_TIMEOUT).await).contains("見つかりません"));
        let (logged_out, _) = fake_gh(
            &dir,
            "lo",
            "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4",
        );
        assert!(err(clone_repo(&logged_out, &d, "o/r", None, CLONE_TIMEOUT).await).contains("gh auth login"));
        let no_gh = dir.join("no-gh").to_string_lossy().into_owned();
        assert!(err(clone_repo(&no_gh, &d, "o/r", None, CLONE_TIMEOUT).await).contains("GitHub CLI（gh）がありません"));
        let (slow, _) = fake_gh(&dir, "gh-slow", "sleep 30");
        let started = std::time::Instant::now();
        assert!(err(clone_repo(&slow, &d, "o/slow", None, Duration::from_millis(300)).await).contains("止めました"));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the clone was stopped (SIGTERM to its group)"
        );
        let with = |stderr: &str| {
            clone_error(
                &RunError {
                    stderr: stderr.into(),
                    ..RunError::default()
                },
                CLONE_TIMEOUT,
            )
        };
        assert!(
            with("git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.")
                .contains("SSH")
        );
        assert!(
            with("Cloning into 'x'...\nfatal: something odd\n")
                .contains("clone できませんでした：fatal: something odd")
        );
    }
    #[tokio::test]
    async fn the_repositories_gh_can_clone_are_read_a_page_at_a_time_the_latest_pushed_first() {
        let (_t, dir) = tmp();
        let page = |nodes: &str, next: Option<&str>| {
            let info = match next {
                Some(c) => format!(r#"{{"hasNextPage":true,"endCursor":"{c}"}}"#),
                None => r#"{"hasNextPage":false,"endCursor":"last"}"#.into(),
            };
            format!(r#"{{"data":{{"viewer":{{"repositories":{{"pageInfo":{info},"nodes":[{nodes}]}}}}}}}}"#)
        };
        let first = page(
            r#"{"name":"Gasho.Web","owner":{"login":"4rtofl"},"description":"画面","primaryLanguage":{"name":"TypeScript"}},
               {"name":"notes","owner":{"login":"me"},"description":null,"primaryLanguage":null},
               {"name":"broken","owner":null}"#,
            Some("c1"),
        );
        let second = page(
            r#"{"name":"cli","owner":{"login":"cli"},"description":"","primaryLanguage":{"name":"Go"}}"#,
            None,
        );
        let body =
            format!("case \"$*\" in *after=c1*) echo '{second}' ;; *after=*) exit 9 ;; *) echo '{first}' ;; esac");
        let (gh, log) = fake_gh(&dir, "gh", &body);
        let repos = cloneable_repos(&gh, CLONEABLE_TIMEOUT).await.unwrap();
        let named = |owner: &str, name: &str, description: Option<&str>, language: Option<&str>| CloneableRepo {
            owner: owner.into(),
            name: name.into(),
            description: description.map(String::from),
            language: language.map(String::from),
        };
        // One without an owner is left out; an empty description is none.
        assert_eq!(
            repos,
            [
                named("4rtofl", "Gasho.Web", Some("画面"), Some("TypeScript")),
                named("me", "notes", None, None),
                named("cli", "cli", None, Some("Go")),
            ]
        );
        let asked: Vec<String> = std::fs::read_to_string(log)
            .unwrap()
            .lines()
            .filter(|l| l.starts_with("api graphql"))
            .map(String::from)
            .collect();
        assert_eq!(asked.len(), 2);
        assert!(asked[0].contains("ownerAffiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER]"));
        assert!(asked[0].contains("orderBy: {field: PUSHED_AT, direction: DESC}"));
        assert!(!asked[0].contains("after="));
        assert!(asked[1].ends_with("-f after=c1"));

        // A list longer than three pages is cut there.
        let (endless, log) = fake_gh(&dir, "gh-endless", &format!("echo '{}'", page("", Some("more"))));
        assert_eq!(cloneable_repos(&endless, CLONEABLE_TIMEOUT).await, Ok(vec![]));
        assert_eq!(
            std::fs::read_to_string(log)
                .unwrap()
                .lines()
                .filter(|l| l.starts_with("api graphql"))
                .count(),
            3
        );
    }

    #[tokio::test]
    async fn listing_the_repositories_says_why_it_cannot_no_gh_not_logged_in_too_slow_an_answer_it_cannot_read() {
        let (_t, dir) = tmp();
        let listed = async |gh: &str, timeout| cloneable_repos(gh, timeout).await.err().unwrap_or_default();
        let no_gh = dir.join("no-gh").to_string_lossy().into_owned();
        assert!(
            listed(&no_gh, CLONEABLE_TIMEOUT)
                .await
                .contains("GitHub CLI（gh）がありません")
        );
        let (logged_out, _) = fake_gh(
            &dir,
            "lo",
            "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2; exit 4",
        );
        assert!(
            listed(&logged_out, CLONEABLE_TIMEOUT)
                .await
                .contains("ログインしていません")
        );
        let (offline, _) = fake_gh(
            &dir,
            "off",
            "echo 'error connecting to api.github.com' >&2; echo 'dial tcp: lookup api.github.com: Could not resolve host' >&2; exit 1",
        );
        assert!(
            listed(&offline, CLONEABLE_TIMEOUT)
                .await
                .contains("GitHub につなげませんでした")
        );
        let (slow, _) = fake_gh(&dir, "gh-slow", "sleep 30");
        let started = std::time::Instant::now();
        assert!(
            listed(&slow, Duration::from_millis(300))
                .await
                .contains("時間内に読めませんでした")
        );
        assert!(started.elapsed() < Duration::from_secs(5), "gh was stopped");
        let (odd, _) = fake_gh(&dir, "odd", "echo 'gh: Something went wrong (HTTP 502)' >&2; exit 1");
        assert_eq!(
            listed(&odd, CLONEABLE_TIMEOUT).await,
            "GitHub のリポジトリの一覧を読めませんでした：gh: Something went wrong (HTTP 502)"
        );
        let (not_json, _) = fake_gh(&dir, "nj", "echo 'not json'");
        assert!(
            listed(&not_json, CLONEABLE_TIMEOUT)
                .await
                .contains("JSON ではありません")
        );
        let (no_list, _) = fake_gh(&dir, "nl", r#"echo '{"data":null,"errors":[{"message":"x"}]}'"#);
        assert!(listed(&no_list, CLONEABLE_TIMEOUT).await.contains("一覧がありません"));
    }
}
