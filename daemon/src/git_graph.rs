// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The branches and the history of a session's repository, for the git graph of the Gasho screen (the branch graph of
// git.ts).
use std::collections::HashMap;
use std::path::Path;

use gasho_protocol::{GitBranch, GitCommit, GitGraph, GitGraphChanges, GitRef, GitRefKind, Int};

use crate::git::{git, git_of_nested};
use crate::util::RunError;

/// Commits sent per graph, newest first.
pub const GRAPH_LIMIT: usize = 300;
const REF_FORMAT: &str =
    "%(refname)%00%(objectname)%00%(*objectname)%00%(upstream:short)%00%(upstream:track,nobracket)";
const LOG_FORMAT: &str = "%H%x00%P%x00%an%x00%at%x00%s";

/// `%(upstream:track,nobracket)`: "ahead 2, behind 1", "ahead 2", "gone" or "": (ahead, behind, gone).
pub fn parse_track(track: &str) -> (Option<Int>, Option<Int>, Option<bool>) {
    if track.trim() == "gone" {
        return (None, None, Some(true));
    }
    let count = |word: &str| -> Option<Int> {
        let at = track.find(word)? + word.len();
        let digits: String = track[at..].chars().take_while(char::is_ascii_digit).collect();
        // Number("…") of digits: big ones lose precision, as there.
        digits.parse::<f64>().ok().and_then(Int::from_f64)
    };
    (count("ahead "), count("behind "), None)
}

/// Branches, and the branches and tags that point at each commit, from `git for-each-ref --format=REF_FORMAT`.
pub fn parse_refs(out: &str) -> (Vec<GitBranch>, HashMap<String, Vec<GitRef>>) {
    let mut branches = Vec::new();
    let mut tips: HashMap<String, Vec<GitRef>> = HashMap::new();
    let mut tip = |hash: &str, name: &str, kind: GitRefKind| {
        tips.entry(hash.into()).or_default().push(GitRef {
            name: name.into(),
            kind,
        });
    };
    for line in out.split('\n') {
        let mut f = line.split('\0');
        let (refname, hash, peeled, upstream, track) = (
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
        );
        if hash.is_empty() {
            continue;
        }
        if let Some(name) = refname.strip_prefix("refs/heads/") {
            let (ahead, behind, upstream_gone) = parse_track(track);
            branches.push(GitBranch {
                name: name.into(),
                remote: false,
                hash: hash.into(),
                upstream: (!upstream.is_empty()).then(|| upstream.into()),
                ahead,
                behind,
                upstream_gone,
            });
            tip(hash, name, GitRefKind::Local);
        } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
            // origin/HEAD only names the default branch.
            if name.ends_with("/HEAD") {
                continue;
            }
            branches.push(GitBranch {
                name: name.into(),
                remote: true,
                hash: hash.into(),
                upstream: None,
                ahead: None,
                behind: None,
                upstream_gone: None,
            });
            tip(hash, name, GitRefKind::Remote);
        } else if let Some(name) = refname.strip_prefix("refs/tags/") {
            // An annotated tag points at a tag object; the commit is the peeled object.
            tip(if peeled.is_empty() { hash } else { peeled }, name, GitRefKind::Tag);
        }
    }
    (branches, tips)
}

fn is_hash(h: &str) -> bool {
    (40..=64).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Commits from `git log --format=LOG_FORMAT`. Subjects and names cannot contain newlines.
pub fn parse_log(out: &str, tips: &HashMap<String, Vec<GitRef>>) -> Vec<GitCommit> {
    let mut commits = Vec::new();
    for line in out.split('\n') {
        let mut f = line.split('\0');
        let (hash, parents, author, at, subject) = (
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
            f.next().unwrap_or(""),
            f.next().unwrap_or("0"),
            f.next().unwrap_or(""),
        );
        if !is_hash(hash) {
            continue;
        }
        // Number(at) * 1000: an empty field is 0.
        let secs = if at.trim().is_empty() {
            Some(0.0)
        } else {
            at.trim().parse::<f64>().ok()
        };
        commits.push(GitCommit {
            hash: hash.into(),
            parents: if parents.is_empty() {
                Vec::new()
            } else {
                parents.split(' ').map(str::to_string).collect()
            },
            subject: subject.into(),
            author: author.into(),
            at: secs.and_then(|s| Int::from_f64(s * 1000.0)).unwrap_or(Int(0)),
            refs: tips.get(hash).cloned().unwrap_or_default(),
        });
    }
    commits
}

/// Counts from `git status --porcelain=v2`: staged and unstaged changes, untracked files.
pub fn parse_status(out: &str) -> GitGraphChanges {
    let (mut staged, mut unstaged, mut untracked) = (0, 0, 0);
    for line in out.split('\n') {
        let b = line.as_bytes();
        if line.starts_with("? ") {
            untracked += 1;
        } else if b.len() >= 2 && matches!(b[0], b'1' | b'2' | b'u') && b[1] == b' ' {
            if b.get(2) != Some(&b'.') {
                staged += 1;
            }
            if b.get(3) != Some(&b'.') {
                unstaged += 1;
            }
        }
    }
    GitGraphChanges {
        staged: Int(staged),
        unstaged: Int(unstaged),
        untracked: Int(untracked),
    }
}

fn trimmed(s: Result<String, RunError>) -> Option<String> {
    s.ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The branches and the latest GRAPH_LIMIT commits of every branch, for the repository that contains `cwd`.
pub async fn read_git_graph(cwd: &Path) -> Result<GitGraph, RunError> {
    read_graph(cwd, false).await
}

/// `read_git_graph` of a repository inside a session's folder, read so that no command of its config runs: without
/// the counts of changes (git status runs such commands, under names the config picks), and without checking
/// signatures.
pub async fn read_nested_git_graph(cwd: &Path) -> Result<GitGraph, RunError> {
    read_graph(cwd, true).await
}

/// git of `read_graph`: of a repository inside a session's folder when `nested`.
async fn git_in(cwd: &Path, nested: bool, args: &[&str]) -> Result<String, RunError> {
    if nested {
        git_of_nested(cwd, args).await
    } else {
        git(cwd, args).await
    }
}

async fn read_graph(cwd: &Path, nested: bool) -> Result<GitGraph, RunError> {
    let root = git_in(cwd, nested, &["rev-parse", "--show-toplevel"])
        .await?
        .trim()
        .to_string();
    let format = format!("--format={REF_FORMAT}");
    let for_each_ref = ["for-each-ref", &format, "refs/heads", "refs/remotes", "refs/tags"];
    let (head, head_hash, refs, changes) = tokio::join!(
        git_in(cwd, nested, &["symbolic-ref", "--quiet", "--short", "HEAD"]),
        git_in(cwd, nested, &["rev-parse", "--verify", "--quiet", "HEAD"]),
        git_in(cwd, nested, &for_each_ref),
        async {
            if nested {
                None
            } else {
                git_in(cwd, nested, &["status", "--porcelain=v2"]).await.ok()
            }
        },
    );
    let (head, head_hash) = (trimmed(head), trimmed(head_hash));
    let (branches, tips) = parse_refs(&refs?);
    let mut commits = Vec::new();
    if head_hash.is_some() || !branches.is_empty() {
        let max = format!("--max-count={}", GRAPH_LIMIT + 1);
        let log_format = format!("--format={LOG_FORMAT}");
        let mut args = vec!["log", "--topo-order", max.as_str(), log_format.as_str()];
        // log.showSignature would have git run the program the config names.
        if nested {
            args.push("--no-show-signature");
        }
        if head_hash.is_some() {
            args.push("HEAD");
        }
        // Without "--" git refuses "HEAD" in a folder that has something of that name.
        args.extend(["--branches", "--remotes", "--"]);
        commits = parse_log(&git_in(cwd, nested, &args).await?, &tips);
    }
    let truncated = commits.len() > GRAPH_LIMIT;
    commits.truncate(GRAPH_LIMIT);
    Ok(GitGraph {
        root,
        head,
        head_hash,
        branches,
        commits,
        truncated,
        changes: changes.map(|s| parse_status(&s)),
        github: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks() {
        assert_eq!(parse_track("ahead 2, behind 1"), (Some(Int(2)), Some(Int(1)), None));
        assert_eq!(parse_track("behind 3"), (None, Some(Int(3)), None));
        assert_eq!(parse_track("gone"), (None, None, Some(true)));
        assert_eq!(parse_track(""), (None, None, None));
    }

    #[test]
    fn refs_and_log() {
        let h1 = "a".repeat(40);
        let h2 = "b".repeat(40);
        let tag = "c".repeat(40);
        let out = format!(
            "refs/heads/main\0{h1}\0\0origin/main\0ahead 1\nrefs/remotes/origin/HEAD\0{h1}\0\0\0\nrefs/remotes/origin/main\0{h2}\0\0\0\nrefs/tags/v1\0{tag}\0{h2}\0\0\n"
        );
        let (branches, tips) = parse_refs(&out);
        assert_eq!(branches.len(), 2);
        assert_eq!(
            (branches[0].upstream.as_deref(), branches[0].ahead),
            (Some("origin/main"), Some(Int(1)))
        );
        assert!(branches[1].remote);
        let refs: Vec<(&str, GitRefKind)> = tips[&h2].iter().map(|r| (r.name.as_str(), r.kind)).collect();
        assert_eq!(refs, [("origin/main", GitRefKind::Remote), ("v1", GitRefKind::Tag)]);
        let log = format!("{h1}\0{h2}\0Ann\01700000000\0Fix: a\n{h2}\0\0Bob\01600000000\0Start\nnot a commit\n");
        let commits = parse_log(&log, &tips);
        assert_eq!(commits.len(), 2);
        assert_eq!(
            (commits[0].parents.clone(), commits[0].at.0),
            (vec![h2.clone()], 1_700_000_000_000)
        );
        assert!(commits[1].parents.is_empty());
        assert_eq!(commits[1].refs.len(), 2);
    }

    #[test]
    fn status_counts() {
        let out =
            "1 .M N... 100644 100644 100644 a b f\n1 M. N... x\n2 RM N... y\n? new\nu UU N... z\n# branch.oid x\n";
        let c = parse_status(out);
        assert_eq!((c.staged.0, c.unstaged.0, c.untracked.0), (3, 3, 1));
    }

    // git.test.ts:74
    #[test]
    fn parse_log_and_parse_status_read_gits_machine_readable_output() {
        let a = "a".repeat(40);
        let b = "b".repeat(40);
        let commits = parse_log(
            &format!("{a}\0{b}\0Ama\x001700000000\0マージする\n{b}\0\0Ama\x001600000000\0最初\n"),
            &HashMap::new(),
        );
        let got: Vec<(String, Vec<String>, String, i64)> = commits
            .into_iter()
            .map(|c| (c.hash, c.parents, c.subject, c.at.0))
            .collect();
        assert_eq!(
            got,
            [
                (a.clone(), vec![b.clone()], "マージする".to_string(), 1_700_000_000_000),
                (b, vec![], "最初".to_string(), 1_600_000_000_000),
            ]
        );
        let status = [
            "# branch.oid x",
            "1 M. N... 100644 100644 100644 x y a.ts",
            "1 .M N... 100644 100644 100644 x y b.ts",
            "1 MM N... x",
            "? new.txt",
            "",
        ]
        .join("\n");
        let c = parse_status(&status);
        assert_eq!((c.staged.0, c.unstaged.0, c.untracked.0), (2, 2, 1));
    }

    #[tokio::test]
    async fn graph_of_a_repository() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let run = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(["-c", "user.name=T", "-c", "user.email=t@example.com", "-C"])
                .arg(d)
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "{args:?}");
        };
        run(&["init", "-q", "-b", "main"]);
        std::fs::write(d.join("a"), "1").unwrap();
        run(&["add", "a"]);
        run(&["commit", "-q", "-m", "one"]);
        run(&["tag", "-a", "v1", "-m", "v1"]);
        std::fs::write(d.join("b"), "2").unwrap();
        let g = read_git_graph(d).await.unwrap();
        assert_eq!(g.head.as_deref(), Some("main"));
        assert_eq!(g.commits.len(), 1);
        assert_eq!(g.commits[0].subject, "one");
        let refs: Vec<&str> = g.commits[0].refs.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(refs, ["main", "v1"]);
        assert_eq!(g.changes.map(|c| c.untracked.0), Some(1));
        assert!(!g.truncated);
        // A folder named as the revision ("head" too, on macOS) does not keep the commits from being read.
        std::fs::create_dir(d.join("HEAD")).unwrap();
        assert_eq!(read_git_graph(d).await.unwrap().commits, g.commits);
        let outside = tempfile::tempdir().unwrap();
        let e = read_git_graph(outside.path()).await.unwrap_err();
        assert!(e.stderr.to_lowercase().contains("not a git repository"), "{}", e.stderr);
    }
}
