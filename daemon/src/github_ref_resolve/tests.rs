// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::path::Path;

use gasho_protocol::{GitHubRefContextTurn, GitHubRefContextTurnRole, GitHubRefRepo, Int, ResolvedGitHubRef};

use super::{GitHubRefResolver, MAX_NUMBERS, ResolveRequest};

const SESSION: &str = "0b5f7a4e-2a3b-4c5d-8e9f-0a1b2c3d4e5f";

/// A fake Claude Code script that records its arguments, cwd, stdin, and invocation count, and replies with `result`.
fn fake_claude(dir: &Path, result: &str) -> String {
    let script = dir.join("claude");
    let line = serde_json::json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": result,
    });
    crate::util::write_program(
        &script,
        &format!(
            "#!/bin/sh\n\
             count=$(cat \"{0}/count\" 2>/dev/null || echo 0)\n\
             printf '%s' $((count + 1)) > \"{0}/count\"\n\
             printf '%s\\n' \"$@\" > \"{0}/args\"\n\
             pwd > \"{0}/cwd\"\n\
             cat > \"{0}/input\"\n\
             printf '%s\\n' '{1}'\n",
            dir.display(),
            line.to_string().replace('\'', "'\\''")
        ),
    );
    script.to_string_lossy().into_owned()
}

fn repo(owner: &str, name: &str) -> GitHubRefRepo {
    GitHubRefRepo {
        owner: owner.into(),
        repo: name.into(),
    }
}

fn turn(role: GitHubRefContextTurnRole, text: &str) -> GitHubRefContextTurn {
    GitHubRefContextTurn {
        role,
        text: text.into(),
    }
}

// 4rtofl/Gasho.Daemon#588 condition 1: bare `#number` references are resolved from preceding context and known repos.
#[tokio::test]
async fn haiku_resolves_bare_numbers_from_context_and_known_repos() {
    let dir = tempfile::tempdir().unwrap();
    let claude = fake_claude(
        dir.path(),
        r#"```json
{"results":{"123":{"owner":"4rtofl","repo":"Gasho.GPUI"},"456":{"owner":"4rtofl","repo":"Gasho.Hub"}}}
```"#,
    );
    let resolver = GitHubRefResolver::new(dir.path().join("cache"), dir.path().join("plugin-data/_ref_resolve"));
    let context = [
        turn(GitHubRefContextTurnRole::User, "Gasho.GPUI の画面を直して"),
        turn(GitHubRefContextTurnRole::Assistant, "Gasho.Hub の中継も確認します。"),
    ];
    let default_repo = repo("4rtofl", "Gasho.Epic");
    let repos = [repo("4rtofl", "Gasho.GPUI"), repo("4rtofl", "Gasho.Hub")];
    let numbers = [Int(123), Int(456)];
    let req = ResolveRequest {
        session_id: SESSION,
        message_key: "m1",
        text: "#123 と #456 を確認した",
        numbers: &numbers,
        context: &context,
        default_repo: Some(&default_repo),
        repos: &repos,
    };
    let resolved = resolver.resolve(&claude, &req, &[]).await.unwrap();
    assert_eq!(
        resolved,
        vec![
            ResolvedGitHubRef {
                number: Int(123),
                repo: Some(repo("4rtofl", "Gasho.GPUI")),
            },
            ResolvedGitHubRef {
                number: Int(456),
                repo: Some(repo("4rtofl", "Gasho.Hub")),
            },
        ]
    );
    let input = std::fs::read_to_string(dir.path().join("input")).unwrap();
    assert!(input.contains("4rtofl/Gasho.Epic"), "{input}");
    assert!(input.contains("4rtofl/Gasho.GPUI"), "{input}");
    assert!(input.contains("Gasho.GPUI の画面を直して"), "{input}");
    assert!(input.contains("#123 と #456 を確認した"), "{input}");
}

// 4rtofl/Gasho.Daemon#588 condition 2: numbers that are not issues/PRs or cannot be identified return null.
#[tokio::test]
async fn non_issue_or_unknown_numbers_return_null() {
    let dir = tempfile::tempdir().unwrap();
    let claude = fake_claude(
        dir.path(),
        r#"{"results":{"1":null,"2":{"owner":"bad owner","repo":"x"},"123":{"owner":"4rtofl","repo":"Gasho.GPUI"}}}"#,
    );
    let resolver = GitHubRefResolver::new(dir.path().join("cache"), dir.path().join("cwd"));
    let numbers = [Int(1), Int(2), Int(99), Int(123)];
    let req = ResolveRequest {
        session_id: SESSION,
        message_key: "m2",
        text: "手順 #1、#2、#99、#123",
        numbers: &numbers,
        context: &[],
        default_repo: None,
        repos: &[],
    };
    let resolved = resolver.resolve(&claude, &req, &[]).await.unwrap();
    assert_eq!(
        resolved,
        vec![
            ResolvedGitHubRef {
                number: Int(1),
                repo: None,
            },
            ResolvedGitHubRef {
                number: Int(2),
                repo: None,
            },
            ResolvedGitHubRef {
                number: Int(99),
                repo: None,
            },
            ResolvedGitHubRef {
                number: Int(123),
                repo: Some(repo("4rtofl", "Gasho.GPUI")),
            },
        ]
    );
}

// 4rtofl/Gasho.Daemon#588 condition 3: a repeated request for the same message hits memory and session file cache.
#[tokio::test]
async fn cached_resolution_reuses_memory_and_session_file_without_rerunning_haiku() {
    let dir = tempfile::tempdir().unwrap();
    let claude = fake_claude(
        dir.path(),
        r#"{"results":{"123":{"owner":"4rtofl","repo":"Gasho.GPUI"}}}"#,
    );
    let cache_dir = dir.path().join("cache");
    let resolver = GitHubRefResolver::new(cache_dir.clone(), dir.path().join("cwd"));
    let numbers = [Int(123)];
    let req = ResolveRequest {
        session_id: SESSION,
        message_key: "m-cache",
        text: "#123 を直す",
        numbers: &numbers,
        context: &[],
        default_repo: None,
        repos: &[],
    };
    let first = resolver.resolve(&claude, &req, &[]).await.unwrap();
    let second = resolver.resolve(&claude, &req, &[]).await.unwrap();
    assert_eq!(first, second);
    assert_eq!(std::fs::read_to_string(dir.path().join("count")).unwrap(), "1");

    // Another resolver reading the same session cache directory reuses the saved result without running Haiku.
    let reloaded = GitHubRefResolver::new(cache_dir, dir.path().join("cwd"));
    let third = reloaded.resolve("/no/such/claude", &req, &[]).await.unwrap();
    assert_eq!(third, first);
    assert_eq!(std::fs::read_to_string(dir.path().join("count")).unwrap(), "1");
}

// 4rtofl/Gasho.Daemon#588 condition 4: Haiku is invoked with safe arguments and credentials are not leaked.
#[tokio::test]
async fn haiku_runs_with_safe_arguments_and_keeps_credentials_internal() {
    let dir = tempfile::tempdir().unwrap();
    let claude = fake_claude(
        dir.path(),
        r#"{"results":{"42":{"owner":"4rtofl","repo":"Gasho.Daemon"}}}"#,
    );
    let resolver = GitHubRefResolver::new(dir.path().join("cache"), dir.path().join("plugin-data/_ref_resolve"));
    let numbers = [Int(42)];
    let req = ResolveRequest {
        session_id: SESSION,
        message_key: "m-args",
        text: "#42",
        numbers: &numbers,
        context: &[],
        default_repo: None,
        repos: &[],
    };
    let env = vec![("ANTHROPIC_API_KEY".into(), "secret-token-value".into())];
    let resolved = resolver.resolve(&claude, &req, &env).await.unwrap();
    assert_eq!(resolved[0].repo, Some(repo("4rtofl", "Gasho.Daemon")));

    let args = std::fs::read_to_string(dir.path().join("args")).unwrap();
    let args: Vec<&str> = args.lines().collect();
    for (flag, value) in [("--model", "haiku"), ("--tools", ""), ("--output-format", "json")] {
        let at = args.iter().position(|a| *a == flag).unwrap();
        assert_eq!(args[at + 1], value);
    }
    assert!(args.contains(&"--no-session-persistence"));
    assert!(args.contains(&"--strict-mcp-config"));
    assert!(args.contains(&r#"{"disableAllHooks":true}"#));
    let cwd = std::fs::read_to_string(dir.path().join("cwd")).unwrap();
    assert!(cwd.trim_end().ends_with("plugin-data/_ref_resolve"), "{cwd}");
    // Secret environment values do not leak into the resolved payload or saved cache file.
    let saved = std::fs::read_to_string(dir.path().join("cache").join(format!("{SESSION}.json"))).unwrap();
    assert!(!saved.contains("secret-token-value"), "{saved}");
}

// 4rtofl/Gasho.Daemon#588 condition 5: missing Claude Code or Haiku failure returns an error without crashing.
#[tokio::test]
async fn missing_claude_or_haiku_failure_returns_error() {
    let dir = tempfile::tempdir().unwrap();
    let resolver = GitHubRefResolver::new(dir.path().join("cache"), dir.path().join("cwd"));
    let numbers = [Int(10)];
    let req = ResolveRequest {
        session_id: SESSION,
        message_key: "m-err",
        text: "#10",
        numbers: &numbers,
        context: &[],
        default_repo: None,
        repos: &[],
    };
    let missing = resolver
        .resolve(dir.path().join("no-claude").to_str().unwrap(), &req, &[])
        .await;
    assert!(missing.is_err(), "{missing:?}");

    let bad = fake_claude(dir.path(), "not json at all");
    let invalid = resolver.resolve(&bad, &req, &[]).await;
    assert!(invalid.is_err(), "{invalid:?}");

    let err_script = dir.path().join("claude-err");
    let program = format!("#!/bin/sh\ngrep Wingtip >&2\n{}\nexit 42\n", crate::util::UNTIL_READ);
    crate::util::write_program(&err_script, &program);
    const TEXT: &str = "#10 of the merger with Wingtip";
    let asked = ResolveRequest { text: TEXT, ..req };
    let failed = resolver.resolve(err_script.to_str().unwrap(), &asked, &[]).await;
    assert!(failed.is_err(), "{failed:?}");
    // What it said may be of the conversation: the files of the log have how it ended (4rtofl/Gasho.Daemon#637).
    let line = "Haiku could not resolve github refs (killed false, code Some(42), started) ";
    let shown = crate::util::shown_with(line);
    assert!(shown.iter().any(|l| l.contains("Wingtip")), "{shown:?}");
    assert_eq!(crate::util::kept_with(line), [format!("{line}…")]);

    // Empty or too many numbers are rejected before running Haiku.
    let empty_req = ResolveRequest { numbers: &[], ..req };
    assert!(resolver.resolve(&bad, &empty_req, &[]).await.is_err());
    let many: Vec<Int> = (1..=(MAX_NUMBERS as i64 + 1)).map(Int).collect();
    let many_req = ResolveRequest { numbers: &many, ..req };
    assert!(resolver.resolve(&bad, &many_req, &[]).await.is_err());
}

// Review fixes: accepts `#123` keys from Haiku and hashes the trailing MAX_CONTEXT_TURNS turns (matching the prompt).
#[tokio::test]
async fn hash_prefixed_keys_are_parsed_and_cache_key_tracks_trailing_context() {
    let dir = tempfile::tempdir().unwrap();
    let claude = fake_claude(
        dir.path(),
        r##"{"results":{"#123":{"owner":"4rtofl","repo":"Gasho.GPUI"},"#1":null}}"##,
    );
    let resolver = GitHubRefResolver::new(dir.path().join("cache"), dir.path().join("cwd"));
    let mut ctx_a: Vec<GitHubRefContextTurn> = (0..12)
        .map(|i| turn(GitHubRefContextTurnRole::User, &format!("turn-{i}")))
        .collect();
    let mut ctx_b = ctx_a.clone();
    // Changing only the oldest turn (outside the trailing 10 turns sent to Haiku) hits the same cache key.
    ctx_a[0].text = "old-a".into();
    ctx_b[0].text = "old-b".into();
    let numbers = [Int(123), Int(1)];
    let req_a = ResolveRequest {
        session_id: SESSION,
        message_key: "m-hash-key",
        text: "#123 と #1",
        numbers: &numbers,
        context: &ctx_a,
        default_repo: None,
        repos: &[],
    };
    let first = resolver.resolve(&claude, &req_a, &[]).await.unwrap();
    assert_eq!(
        first,
        vec![
            ResolvedGitHubRef {
                number: Int(123),
                repo: Some(repo("4rtofl", "Gasho.GPUI")),
            },
            ResolvedGitHubRef {
                number: Int(1),
                repo: None,
            },
        ]
    );
    let req_b = ResolveRequest {
        context: &ctx_b,
        ..req_a
    };
    let second = resolver.resolve(&claude, &req_b, &[]).await.unwrap();
    assert_eq!(second, first);
    assert_eq!(std::fs::read_to_string(dir.path().join("count")).unwrap(), "1");
}
