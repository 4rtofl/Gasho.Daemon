// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The issues and pull requests that the cards of a reply's numbers show (github.refs; 4rtofl/Gasho.Epic#1156), read
// with the working server's GitHub CLI (`gh api graphql`, with gh's own login) in one query.

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicI64, Ordering};

    /// A folder of the test's own.
    fn tmp() -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::Builder::new().prefix("gasho-refs-").tempdir().unwrap();
        let dir = std::fs::canonicalize(t.path()).unwrap();
        (t, dir)
    }

    /// A fake `gh` (as GASHO_GH_BIN names it) that logs each run's arguments on one line, then runs `body` (sh).
    fn fake_gh(dir: &Path, name: &str, body: &str) -> (String, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let gh = dir.join(name);
        let log = dir.join(format!("{name}.log"));
        std::fs::write(
            &gh,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" | tr '\\n' ' ' >> '{}'\necho >> '{}'\n{body}\n",
                log.display(),
                log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        (gh.to_string_lossy().into_owned(), log)
    }

    /// The runs of a fake gh, each its arguments.
    fn runs(log: &Path) -> Vec<String> {
        std::fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .filter(|l| !l.is_empty())
            .map(String::from)
            .collect()
    }

    fn key(owner: &str, repo: &str, number: i64) -> GitHubRefKey {
        GitHubRefKey {
            owner: owner.into(),
            repo: repo.into(),
            number: Int(number),
        }
    }

    /// A clock the test moves (ms since the epoch).
    fn clock() -> (Arc<AtomicI64>, GitHubRefs) {
        let at = Arc::new(AtomicI64::new(1_000_000));
        let a = at.clone();
        (at, GitHubRefs::with_clock(Arc::new(move || a.load(Ordering::SeqCst))))
    }

    /// What GitHub answers for o/r#1 (an issue), o/r#2 (a merged pull request), o/r#9999 (none) and gone/x (a repository
    /// that does not exist): gh prints the answer and ends with 1, as it does when GraphQL says an error.
    const MIXED: &str = r#"cat <<'EOF'
{"data":{"r0":{"n1":{"__typename":"Issue","title":"カードを出す","url":"https://github.com/o/r/issues/1","issueState":"CLOSED","stateReason":"COMPLETED","createdAt":"2026-12-01T00:00:00Z","closedAt":"2026-12-02T00:00:00Z","author":{"__typename":"User","login":"alice","avatarUrl":"https://avatars.githubusercontent.com/u/1?v=4"},"labels":{"nodes":[{"name":"beta"},{"name":"ui-ux"}]},"comments":{"totalCount":3},"subIssuesSummary":{"total":3,"completed":2}},"n2":{"__typename":"PullRequest","title":"github.refs を足す","url":"https://github.com/o/r/pull/2","prState":"MERGED","isDraft":false,"createdAt":"2026-12-03T00:00:00Z","closedAt":"2026-12-04T00:00:00Z","mergedAt":"2026-12-04T00:00:00Z","author":{"__typename":"Bot","login":"gasho-bot","avatarUrl":"https://avatars.githubusercontent.com/in/2?v=4"},"labels":{"nodes":[]},"comments":{"totalCount":0},"additions":120,"deletions":7,"changedFiles":5,"headRefName":"feat/335-github-refs","baseRefName":"main"},"n9999":null},"r1":null},"errors":[{"type":"NOT_FOUND","path":["r0","n9999"],"message":"Could not resolve to an issue or pull request with the number of 9999."},{"type":"NOT_FOUND","path":["r1"],"message":"Could not resolve to a Repository with the name 'gone/x'."}]}
EOF
echo 'gh: Could not resolve to an issue or pull request with the number of 9999.' >&2
exit 1"#;

    #[tokio::test]
    async fn the_issues_and_pull_requests_asked_are_read_in_one_query_and_those_not_there_are_null() {
        let (_t, dir) = tmp();
        let (gh, log) = fake_gh(&dir, "gh", MIXED);
        let (_, refs) = clock();
        let got = refs
            .read(
                &gh,
                &[
                    key("o", "r", 1),
                    key("o", "r", 2),
                    key("o", "r", 9999),
                    key("gone", "x", 5),
                    key("o", "r", 1),
                ],
            )
            .await
            .unwrap();
        // Each number once, in the order asked, as it was asked.
        let asked: Vec<_> = got
            .iter()
            .map(|r| (r.owner.as_str(), r.repo.as_str(), r.number.0))
            .collect();
        assert_eq!(
            asked,
            [("o", "r", 1), ("o", "r", 2), ("o", "r", 9999), ("gone", "x", 5)]
        );

        let issue = got[0].item.clone().unwrap();
        assert_eq!(issue.kind, GitHubRefItemKind::Issue);
        assert_eq!(issue.title, "カードを出す");
        assert_eq!(issue.url, "https://github.com/o/r/issues/1");
        assert_eq!(issue.state, GitHubRefItemState::Closed);
        assert_eq!(issue.state_reason, Some(GitHubRefItemStateReason::Completed));
        assert!(!issue.draft);
        let alice = issue.author.clone().unwrap();
        assert_eq!((alice.login.as_str(), alice.bot), ("alice", false));
        assert_eq!(alice.avatar_url, "https://avatars.githubusercontent.com/u/1?v=4");
        assert_eq!(issue.created_at, "2026-12-01T00:00:00Z");
        assert_eq!(issue.closed_at.as_deref(), Some("2026-12-02T00:00:00Z"));
        assert_eq!(issue.merged_at, None);
        assert_eq!(issue.labels, ["beta", "ui-ux"]);
        assert_eq!(issue.comments, Int(3));
        let sub = issue.sub_issues.clone().unwrap();
        assert_eq!((sub.completed, sub.total), (Int(2), Int(3)));
        assert_eq!((issue.additions, issue.head_ref_name), (None, None));

        let pr = got[1].item.clone().unwrap();
        assert_eq!(pr.kind, GitHubRefItemKind::Pr);
        assert_eq!(pr.state, GitHubRefItemState::Merged);
        assert_eq!(pr.state_reason, None);
        assert!(!pr.draft);
        assert!(pr.author.as_ref().unwrap().bot);
        assert_eq!(pr.merged_at.as_deref(), Some("2026-12-04T00:00:00Z"));
        assert_eq!(pr.labels, Vec::<String>::new());
        assert_eq!(pr.comments, Int(0));
        assert_eq!(pr.sub_issues, None);
        assert_eq!(
            (pr.additions, pr.deletions, pr.changed_files),
            (Some(Int(120)), Some(Int(7)), Some(Int(5)))
        );
        assert_eq!(pr.head_ref_name.as_deref(), Some("feat/335-github-refs"));
        assert_eq!(pr.base_ref_name.as_deref(), Some("main"));

        // No such number, no such repository: null, and written as null.
        assert_eq!(got[2].item, None);
        assert_eq!(got[3].item, None);
        let json = serde_json::to_value(&got[3]).unwrap();
        assert_eq!(json["item"], serde_json::Value::Null);

        // One run of gh, one query: a repository each, the owner and the name given as variables.
        let runs = runs(&log);
        assert_eq!(runs.len(), 1, "{runs:?}");
        let run = &runs[0];
        assert!(run.starts_with("api graphql"), "{run}");
        assert!(run.contains("r0: repository(owner: $o0, name: $r0)"), "{run}");
        assert!(run.contains("r1: repository(owner: $o1, name: $r1)"), "{run}");
        assert!(run.contains("n9999: issueOrPullRequest(number: 9999)"), "{run}");
        assert_eq!(run.matches("n1: issueOrPullRequest").count(), 1, "{run}");
        for v in ["o0=o", "r0=r", "o1=gone", "r1=x"] {
            assert!(run.contains(v), "{v}: {run}");
        }
    }

    #[tokio::test]
    async fn a_number_read_within_60_seconds_is_not_asked_of_github_again_nor_one_being_read() {
        let (_t, dir) = tmp();
        let (gh, log) = fake_gh(&dir, "gh", &format!("sleep 0.3\n{MIXED}"));
        let (at, refs) = clock();

        // Asked twice at once: one run of gh.
        let (a, b) = tokio::join!(refs.read(&gh, &[key("o", "r", 1)]), refs.read(&gh, &[key("o", "r", 1)]));
        assert_eq!(a.unwrap()[0].item.as_ref().unwrap().title, "カードを出す");
        assert_eq!(b.unwrap()[0].item.as_ref().unwrap().title, "カードを出す");
        assert_eq!(runs(&log).len(), 1);

        // Again within 60 s, also by another case of its name: not asked. A number not there is kept as well.
        at.fetch_add(59_000, Ordering::SeqCst);
        let again = refs.read(&gh, &[key("O", "R", 1)]).await.unwrap();
        assert_eq!(again[0].item.as_ref().unwrap().title, "カードを出す");
        assert_eq!(again[0].owner, "O");
        assert_eq!(runs(&log).len(), 1);

        // With one not read yet: only that one is asked.
        refs.read(&gh, &[key("o", "r", 1), key("o", "r", 2)]).await.unwrap();
        let all = runs(&log);
        assert_eq!(all.len(), 2, "{all:?}");
        assert!(
            all[1].contains("n2: issueOrPullRequest") && !all[1].contains("n1: issueOrPullRequest"),
            "{}",
            all[1]
        );

        // Past 60 s: asked again.
        at.fetch_add(2_000, Ordering::SeqCst);
        refs.read(&gh, &[key("o", "r", 1)]).await.unwrap();
        assert_eq!(runs(&log).len(), 3);
    }

    #[tokio::test]
    async fn why_github_could_not_be_read_no_gh_not_logged_in_the_limit_reached() {
        let (_t, dir) = tmp();
        let one = [key("o", "r", 1)];

        let (_, refs) = clock();
        let no_gh = dir.join("no-gh").to_string_lossy().into_owned();
        let e = refs.read(&no_gh, &one).await.unwrap_err();
        assert_eq!(e.kind, GitHubRefsError::GhMissing);
        assert!(e.message.contains("GitHub CLI（gh）がありません"), "{}", e.message);

        let (logged_out, _) = fake_gh(
            &dir,
            "lo",
            "echo 'To get started with GitHub CLI, please run:  gh auth login' >&2\necho 'Alternatively, populate the GH_TOKEN environment variable with a GitHub API authentication token.' >&2\nexit 4",
        );
        let e = refs.read(&logged_out, &one).await.unwrap_err();
        assert_eq!(e.kind, GitHubRefsError::GhAuth);
        assert!(e.message.contains("ログインしていません"), "{}", e.message);

        let (bad_token, _) = fake_gh(
            &dir,
            "bad",
            "echo 'HTTP 401: Bad credentials (https://api.github.com/graphql)' >&2\nexit 1",
        );
        assert_eq!(
            refs.read(&bad_token, &one).await.unwrap_err().kind,
            GitHubRefsError::GhAuth
        );

        let (other, other_log) = fake_gh(&dir, "other", "echo 'something odd' >&2\nexit 1");
        let e = refs.read(&other, &one).await.unwrap_err();
        assert_eq!(e.kind, GitHubRefsError::Failed);
        assert!(e.message.contains("something odd"), "{}", e.message);
        // What failed is not kept: asked again.
        refs.read(&other, &one).await.unwrap_err();
        assert_eq!(runs(&other_log).len(), 2);

        // GitHub's limit: said in GraphQL's errors, or by the REST API's 403.
        let (limited, limited_log) = fake_gh(
            &dir,
            "limited",
            r#"echo '{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded for user ID 1."}]}'
echo 'gh: API rate limit exceeded for user ID 1.' >&2
exit 1"#,
        );
        let (_, refs) = clock();
        let e = refs.read(&limited, &one).await.unwrap_err();
        assert_eq!(e.kind, GitHubRefsError::RateLimit);
        assert!(e.message.contains("上限"), "{}", e.message);
        // Once GitHub said so, it is not asked for a while.
        assert_eq!(
            refs.read(&limited, &[key("o", "r", 2)]).await.unwrap_err().kind,
            GitHubRefsError::RateLimit
        );
        assert_eq!(runs(&limited_log).len(), 1);

        let (secondary, _) = fake_gh(
            &dir,
            "secondary",
            "echo 'HTTP 403: You have exceeded a secondary rate limit. Please wait a few minutes before you try again.' >&2\nexit 1",
        );
        let (_, refs) = clock();
        assert_eq!(
            refs.read(&secondary, &one).await.unwrap_err().kind,
            GitHubRefsError::RateLimit
        );
    }

    #[tokio::test]
    async fn from_1_to_20_numbers_are_asked_and_those_that_cannot_be_github_s_are_null_without_asking() {
        let (_t, dir) = tmp();
        let (gh, log) = fake_gh(&dir, "gh", MIXED);
        let (_, refs) = clock();
        assert_eq!(refs.read(&gh, &[]).await.unwrap_err().kind, GitHubRefsError::Failed);
        let many: Vec<_> = (1..=21).map(|n| key("o", "r", n)).collect();
        assert_eq!(refs.read(&gh, &many).await.unwrap_err().kind, GitHubRefsError::Failed);
        assert_eq!(runs(&log).len(), 0);

        let odd = refs
            .read(
                &gh,
                &[
                    key("o", "r", 0),
                    key("o\"x", "r", 1),
                    key("o", "r/../x", 1),
                    key("", "r", 1),
                ],
            )
            .await
            .unwrap();
        assert!(odd.iter().all(|r| r.item.is_none()), "{odd:?}");
        assert_eq!(runs(&log).len(), 0);
    }
}
