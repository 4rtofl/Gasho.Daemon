// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The rows of one account of Claude Code made one (4rtofl/Gasho.Epic#2156): which of them are one, what becomes of
// their folders, and where it may stop. The sessions are asleep/tests/merge.rs's.
use super::super::merge::signed_in_with_claude_ai;
use super::*;

const A: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const B: &str = "6f9619ff-8b86-d011-b42d-00c04fc964ff";
/// The ids of the account of most rows, which nothing Gasho logs or tells may hold.
const WHO: &str = "acc-2156-not-told";
const ORG: &str = "org-2156-not-told";

fn who(account: &str, org: &str) -> String {
    json!({ "oauthAccount": { "emailAddress": "same@example.com", "accountUuid": account, "organizationUuid": org } })
        .to_string()
}

fn row_dir(t: &Setup, id: &str) -> PathBuf {
    t.path("state/accounts/claude").join(id)
}

/// The folder of a row logged in, whose .claude.json is `own`.
fn row(t: &Setup, id: &str, own: &str) {
    let dir = row_dir(t, id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".claude.json"), own).unwrap();
    let login = json!({ "email": "same@example.com", "accessToken": format!("token-{id}") });
    std::fs::write(dir.join(".credentials.json"), login.to_string()).unwrap();
}

/// Where what a row had, and the one kept could not take, is kept.
fn aside(t: &Setup) -> PathBuf {
    t.path("state/accounts/merged")
}

fn save_rows(t: &mut Setup, default: &str, rows: &[&str]) {
    let saved = json!({ "claude": { "default": default, "accounts": rows } });
    std::fs::write(t.path("state/accounts.json"), saved.to_string()).unwrap();
    t.accounts = t.reload();
}

/// "home" and the row A, both logged in to one account.
fn home_and_a() -> Setup {
    let mut t = Setup::new();
    std::fs::write(t.path(".claude.json"), who(WHO, ORG)).unwrap();
    row(&t, A, &who(WHO, ORG));
    save_rows(&mut t, HOME, &[A]);
    t
}

fn rows(accounts: &Accounts) -> Vec<String> {
    let listed = accounts.machine(true, false, false).claude.unwrap().accounts;
    listed.into_iter().map(|a| a.id).collect()
}

fn pair(row: &str, keep: &str) -> (String, String) {
    (row.into(), keep.into())
}

fn text(p: impl AsRef<Path>) -> String {
    std::fs::read_to_string(p.as_ref()).unwrap_or_else(|e| panic!("{}: {e}", p.as_ref().display()))
}

/// Condition 1 and 13.
#[tokio::test]
async fn home_and_a_row_of_its_account_become_home_whose_login_stays_and_nothing_is_logged_out() {
    let t = home_and_a();
    let logins = [t.path("claude-home/.credentials.json"), t.path(".claude.json")];
    let before = logins.clone().map(text);
    assert_eq!(t.accounts.same_claude_accounts().await, [pair(A, HOME)]);
    // Both are listed until it is done; what is asked to start with the row starts with home.
    assert_eq!(rows(&t.accounts), [HOME, A]);
    assert_eq!(t.accounts.kept(A), HOME);

    t.accounts.finish_merge(A, HOME).await.unwrap();
    assert!(!row_dir(&t, A).exists());
    for accounts in [&t.accounts, &t.reload()] {
        assert_eq!(rows(accounts), [HOME]);
        // An id a screen still has leads to the one kept.
        assert_eq!(accounts.kept(A), HOME);
        assert_eq!(accounts.merged(), [pair(A, HOME)]);
        assert!(accounts.same_claude_accounts().await.is_empty());
    }
    assert_eq!(logins.map(text), before);
    let calls = claude_calls(&t);
    assert!(!calls.iter().any(|c| c.starts_with("auth logout")), "{calls:?}");
}

/// Condition 6.
#[tokio::test]
async fn of_two_rows_added_the_default_is_kept_else_the_first_and_home_of_another_account_is_left_alone() {
    for (default, keep, goes) in [(B, B, A), (HOME, A, B)] {
        let mut t = Setup::new();
        std::fs::write(t.path(".claude.json"), who("acc-home", ORG)).unwrap();
        row(&t, A, &who(WHO, ORG));
        row(&t, B, &who(WHO, ORG));
        save_rows(&mut t, default, &[A, B]);
        assert_eq!(t.accounts.same_claude_accounts().await, [pair(goes, keep)]);
        std::fs::create_dir(row_dir(&t, goes).join("plans")).unwrap();
        std::fs::write(row_dir(&t, goes).join("plans/p.md"), "a plan").unwrap();
        t.accounts.finish_merge(goes, keep).await.unwrap();
        assert_eq!(rows(&t.reload()), [HOME, keep]);
        assert_eq!(t.reload().default_id(Agent::Claude), default);
        assert_eq!(text(row_dir(&t, keep).join("plans/p.md")), "a plan");
        assert!(text(row_dir(&t, keep).join(".credentials.json")).contains(keep));
    }
}

/// Conditions 8 and 9.
#[tokio::test]
async fn another_organization_ids_that_cannot_be_read_and_an_api_connection_are_never_the_same_account() {
    for own in [
        who(WHO, "org-other"),
        who("acc-other", ORG),
        who(WHO, ""),
        json!({ "oauthAccount": { "emailAddress": "same@example.com", "accountUuid": WHO } }).to_string(),
        "{}".into(),
        "not JSON".into(),
    ] {
        let t = home_and_a();
        std::fs::write(row_dir(&t, A).join(".claude.json"), &own).unwrap();
        assert!(t.accounts.same_claude_accounts().await.is_empty(), "{own}");
        assert_eq!(t.accounts.kept(A), A);
        assert!(t.accounts.finish_merge(A, HOME).await.is_err(), "{own}");
        assert_eq!(rows(&t.reload()), [HOME, A]);
        assert!(row_dir(&t, A).join(".credentials.json").is_file());
    }
    // Two whose ids cannot be read are not each other's either; nor is what accounts.json has of a row gone by.
    let mut t = home_and_a();
    std::fs::write(t.path(".claude.json"), "{}").unwrap();
    std::fs::write(row_dir(&t, A).join(".claude.json"), "{}").unwrap();
    let saved =
        json!({ "claude": { "default": HOME, "accounts": [A, B], "identities": { A: [WHO, ORG], B: [WHO, ORG] } } });
    row(&t, B, "{}");
    std::fs::write(t.path("state/accounts.json"), saved.to_string()).unwrap();
    t.accounts = t.reload();
    assert!(t.accounts.same_claude_accounts().await.is_empty());

    let t = home_and_a();
    t.accounts.finish_merge(A, HOME).await.unwrap();
    let api = t.accounts.add_api(api_conn(None), "sk-not-real").await.unwrap();
    std::fs::write(row_dir(&t, &api).join(".claude.json"), who(WHO, ORG)).unwrap();
    assert!(t.accounts.same_claude_accounts().await.is_empty());
    assert!(t.accounts.finish_merge(&api, HOME).await.is_err());
    assert!(t.accounts.is_api(&api));
}

/// Condition 10.
#[tokio::test]
async fn while_the_one_to_keep_is_logged_out_or_its_state_cannot_be_read_nothing_changes() {
    // The fake says something that is no JSON of the last.
    for login in [None, Some(r#"{"no":"address"}"#)] {
        let mut t = home_and_a();
        row(&t, B, &who(WHO, ORG));
        save_rows(&mut t, A, &[A, B]);
        let file = t.path("claude-home/.credentials.json");
        match login {
            None => std::fs::remove_file(&file).unwrap(),
            Some(l) => std::fs::write(&file, l).unwrap(),
        }
        // Not the rows with one another either: home is the one of them that stays.
        assert!(t.accounts.same_claude_accounts().await.is_empty(), "{login:?}");
        assert_eq!(t.accounts.kept(A), A);
        assert!(t.accounts.finish_merge(B, HOME).await.is_err());
        let again = t.reload();
        assert_eq!(rows(&again), [HOME, A, B]);
        assert_eq!(again.default_id(Agent::Claude), A);
        assert!(claude_login_file(&t, A).is_file() && claude_login_file(&t, B).is_file());
    }
}

fn claude_login_file(t: &Setup, id: &str) -> PathBuf {
    row_dir(t, id).join(".credentials.json")
}

#[test]
fn only_a_login_of_claude_ai_takes_the_place_of_another() {
    assert!(signed_in_with_claude_ai(r#"{"loggedIn":true}"#));
    assert!(signed_in_with_claude_ai(
        r#"{"loggedIn":true,"authMethod":"claude.ai"}"#
    ));
    // Its .claude.json may still name an account that it does not run with.
    assert!(!signed_in_with_claude_ai(r#"{"loggedIn":true,"authMethod":"api_key"}"#));
    assert!(!signed_in_with_claude_ai(
        r#"{"loggedIn":false,"authMethod":"claude.ai"}"#
    ));
    assert!(!signed_in_with_claude_ai("oops"));
}

/// Condition 12.
#[tokio::test]
async fn what_a_row_does_not_share_is_kept_beside_what_the_one_kept_has_and_links_are_not_followed() {
    let t = home_and_a();
    let (home, dir) = (t.path("claude-home"), row_dir(&t, A));
    std::fs::write(home.join("projects/conversation.jsonl"), "said").unwrap();
    // As a session's start leaves it.
    t.accounts.prepare(Agent::Claude, A);
    assert!(dir.join("projects").is_symlink() && dir.join("settings.json").is_symlink());
    let write = |p: PathBuf, text: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    // Made in the row when "home" had none: in a folder that only the row has, and in one that both have by now.
    write(dir.join("todos/deep/er.json"), "todo");
    write(dir.join("plans/only-here.md"), "the row's");
    write(dir.join("plans/both.md"), "the row's");
    write(dir.join("plans/sub/one.md"), "the row's");
    write(home.join("plans/both.md"), "home's");
    write(home.join("plans/sub/two.md"), "home's");
    write(dir.join("notes"), "a file");
    write(home.join("notes/here.md"), "a folder");
    // The CLI's own of that folder: a lock would hold up the login of "home".
    write(dir.join(".oauth_refresh.lock"), "1");
    write(dir.join(".last-update-result.json"), "{}");
    write(dir.join(".credentials.json.tmp.1"), SECRET);
    // Links of the person's, to elsewhere.
    write(t.path("elsewhere/skill.md"), "skill");
    std::os::unix::fs::symlink(t.path("elsewhere"), dir.join("my-skills")).unwrap();
    std::os::unix::fs::symlink(t.path("elsewhere/skill.md"), dir.join("plans/linked.md")).unwrap();
    let own = text(dir.join(".claude.json"));

    t.accounts.same_claude_accounts().await;
    t.accounts.finish_merge(A, HOME).await.unwrap();
    assert!(!dir.exists());
    // Not in ~/.claude, which people share as their dotfiles: a .claude.json may hold what MCP servers are given.
    assert!(!home.join(".claude.json").exists());
    let aside = aside(&t).join(A);
    for (file, said) in [
        (home.join("projects/conversation.jsonl"), "said"),
        (home.join("settings.json"), "{}"),
        (home.join("todos/deep/er.json"), "todo"),
        (home.join("plans/only-here.md"), "the row's"),
        (home.join("plans/both.md"), "home's"),
        (aside.join("plans/both.md"), "the row's"),
        (home.join("plans/sub/one.md"), "the row's"),
        (home.join("plans/sub/two.md"), "home's"),
        (home.join("notes/here.md"), "a folder"),
        (aside.join("notes"), "a file"),
        (aside.join(".oauth_refresh.lock"), "1"),
        (aside.join(".last-update-result.json"), "{}"),
        (aside.join(".claude.json"), own.as_str()),
        (home.join("my-skills/skill.md"), "skill"),
        (home.join("plans/linked.md"), "skill"),
        (t.path("elsewhere/skill.md"), "skill"),
    ] {
        assert_eq!(text(&file), said, "{}", file.display());
    }
    assert!(home.join("my-skills").is_symlink());
    // No login is left behind, and what is may be read by its owner alone.
    let names: Vec<_> = std::fs::read_dir(&aside).unwrap().flatten().collect();
    assert!(
        !names
            .iter()
            .any(|e| e.file_name().to_string_lossy().starts_with(".credentials"))
    );
    assert!(!home.join(".oauth_refresh.lock").exists());
    assert_eq!(mode(&aside), 0o700);
}

/// Condition 11: stopped after the row was taken off the list, with its folder still there. gasho-daemon takes away the
/// folders of accounts it does not list as it starts.
#[tokio::test]
async fn stopped_before_the_folder_is_gone_the_next_start_keeps_its_files_and_takes_it_away() {
    let t = home_and_a();
    let dir = row_dir(&t, A);
    std::fs::create_dir(dir.join("plans")).unwrap();
    std::fs::write(dir.join("plans/late.md"), "late").unwrap();
    t.accounts.prepare(Agent::Claude, A);
    let saved = json!({ "claude": { "default": HOME, "accounts": [], "merged": { A: { "into": HOME, "identity": [WHO, ORG] } } } });
    std::fs::write(t.path("state/accounts.json"), saved.to_string()).unwrap();

    // Not while they cannot be kept: neither they nor the folder go.
    let blocked = aside(&t);
    std::fs::write(&blocked, "in the way").unwrap();
    assert_eq!(rows(&t.reload()), [HOME]);
    assert!(dir.join(".claude.json").is_file());
    std::fs::remove_file(&blocked).unwrap();

    let again = t.reload();
    assert_eq!(
        (rows(&again), again.kept(A)),
        (vec![HOME.to_string()], HOME.to_string())
    );
    assert!(!dir.exists());
    assert_eq!(text(t.path("claude-home/plans/late.md")), "late");
    assert!(blocked.join(A).join(".claude.json").is_file());
}

/// Conditions 11 and 12: what fails on the way leaves the row as it was, and it is gone on with later.
#[tokio::test]
async fn a_file_that_cannot_be_moved_and_a_list_that_cannot_be_saved_leave_the_row_and_its_login() {
    let t = home_and_a();
    let dir = row_dir(&t, A);
    std::fs::create_dir(dir.join("plans")).unwrap();
    std::fs::write(dir.join("plans/p.md"), "a plan").unwrap();
    t.accounts.same_claude_accounts().await;
    let still_there = || {
        for accounts in [&t.accounts, &t.reload()] {
            assert_eq!(rows(accounts), [HOME, A]);
            assert!(accounts.merged().is_empty());
        }
        assert!(claude_login_file(&t, A).is_file());
        // Whose it is can still be told: it is gone on with.
        assert_eq!(text(dir.join(".claude.json")), who(WHO, ORG));
    };

    let blocked = aside(&t);
    std::fs::write(&blocked, "in the way").unwrap();
    assert!(t.accounts.finish_merge(A, HOME).await.is_err());
    still_there();
    std::fs::remove_file(&blocked).unwrap();

    let tmp = t.path("state/accounts.json.tmp");
    std::fs::create_dir(&tmp).unwrap();
    assert!(t.accounts.finish_merge(A, HOME).await.is_err());
    still_there();
    assert_eq!(text(t.path("claude-home/plans/p.md")), "a plan");
    std::fs::remove_dir(&tmp).unwrap();

    // A folder of the one kept that leads back into the row's: what is there would be taken away with it.
    std::fs::create_dir(dir.join("loop")).unwrap();
    std::fs::write(dir.join("loop/x"), "x").unwrap();
    std::os::unix::fs::symlink(dir.join("loop"), t.path("claude-home/loop")).unwrap();
    assert!(t.accounts.finish_merge(A, HOME).await.is_err());
    still_there();
    assert_eq!(text(dir.join("loop/x")), "x");
    std::fs::remove_file(t.path("claude-home/loop")).unwrap();

    t.accounts.finish_merge(A, HOME).await.unwrap();
    assert_eq!(rows(&t.reload()), [HOME]);
    assert_eq!(text(t.path("claude-home/loop/x")), "x");
}

/// Condition 5: the row is not taken away while it is the default, and is not made it again meanwhile.
#[tokio::test]
async fn the_default_goes_to_the_one_kept_first_and_does_not_go_back() {
    let mut t = home_and_a();
    save_rows(&mut t, A, &[A]);
    assert_eq!(t.accounts.same_claude_accounts().await, [pair(A, HOME)]);
    assert!(t.accounts.finish_merge(A, HOME).await.is_err());
    assert!(t.accounts.set_default(Agent::Claude, HOME).await.unwrap());
    // A screen that still lists both.
    assert!(!t.accounts.set_default(Agent::Claude, A).await.unwrap());
    assert_eq!(t.accounts.default_id(Agent::Claude), HOME);
    t.accounts.finish_merge(A, HOME).await.unwrap();
    assert_eq!(t.reload().default_id(Agent::Claude), HOME);
}

/// A row kept that becomes one with "home" later: the first one gone leads to "home" too.
#[tokio::test]
async fn an_id_of_long_ago_leads_to_the_one_kept_now_until_that_is_logged_out() {
    let mut t = Setup::new();
    row(&t, A, &who(WHO, ORG));
    row(&t, B, &who(WHO, ORG));
    save_rows(&mut t, HOME, &[A, B]);
    t.accounts.finish_merge(B, A).await.unwrap();
    std::fs::write(t.path(".claude.json"), who(WHO, ORG)).unwrap();
    assert_eq!(t.accounts.same_claude_accounts().await, [pair(A, HOME)]);
    t.accounts.finish_merge(A, HOME).await.unwrap();
    for accounts in [&t.accounts, &t.reload()] {
        assert_eq!((accounts.kept(A), accounts.kept(B)), (HOME.into(), HOME.into()));
    }

    let mut t = Setup::new();
    row(&t, A, &who(WHO, ORG));
    row(&t, B, &who(WHO, ORG));
    save_rows(&mut t, HOME, &[A, B]);
    t.accounts.finish_merge(B, A).await.unwrap();
    t.accounts.logout(Agent::Claude, A).await.unwrap();
    assert_eq!(t.accounts.kept(B), B);
    assert_eq!(rows(&t.reload()), [HOME]);
}

/// macOS: the other names of the row's folder go with it.
#[tokio::test]
async fn the_other_names_of_the_folder_go_with_it() {
    let mut t = home_and_a();
    let saved = json!({ "claude": { "default": HOME, "accounts": [A], "names": { A: [B] } } });
    std::fs::write(t.path("state/accounts.json"), saved.to_string()).unwrap();
    t.accounts = t.reload();
    assert!(row_dir(&t, B).is_symlink());
    t.accounts.finish_merge(A, HOME).await.unwrap();
    let left: Vec<_> = std::fs::read_dir(t.path("state/accounts/claude")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

/// The one kept may be logged in to as another person since ("home", from a terminal): an id gone is not theirs.
#[tokio::test]
async fn an_id_gone_leads_to_the_one_kept_only_while_that_is_the_same_account() {
    let t = home_and_a();
    t.accounts.finish_merge(A, HOME).await.unwrap();
    for own in [
        who("acc-other", ORG),
        who(WHO, "org-other"),
        "{}".into(),
        "not JSON".into(),
    ] {
        std::fs::write(t.path(".claude.json"), &own).unwrap();
        for accounts in [&t.accounts, &t.reload()] {
            // As one that is not saved here.
            assert_eq!(accounts.kept(A), A, "{own}");
            assert!(!accounts.has(Agent::Claude, A));
            assert!(accounts.merged().is_empty(), "{own}");
            assert!(accounts.set_default(Agent::Claude, A).await.is_err());
        }
    }
    std::fs::remove_file(t.path(".claude.json")).unwrap();
    assert_eq!(t.accounts.kept(A), A);
    std::fs::write(t.path(".claude.json"), who(WHO, ORG)).unwrap();
    assert_eq!(t.reload().kept(A), HOME);
}

/// What the person answered Claude Code about a folder with the row's account.
#[test]
fn a_folder_counts_as_trusted_only_where_the_rows_own_claude_json_says_so() {
    let t = home_and_a();
    let (repo, worktree, sub) = (t.path("repo"), t.path("worktree"), t.path("repo/sub"));
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::create_dir_all(repo.join(".git/worktrees/w")).unwrap();
    std::fs::create_dir_all(&worktree).unwrap();
    // As git names them.
    let [repo, worktree, sub] = [repo, worktree, sub].map(|p| std::fs::canonicalize(p).unwrap());
    let own = repo.join(".git/worktrees/w");
    std::fs::write(worktree.join(".git"), format!("gitdir: {}\n", own.display())).unwrap();
    std::fs::write(own.join("commondir"), "../..\n").unwrap();
    std::fs::write(own.join("gitdir"), format!("{}\n", worktree.join(".git").display())).unwrap();
    let trusted = |of: &Path, cwd: &Path, said: Value| {
        let own = json!({ "projects": { of.to_str().unwrap(): said } }).to_string();
        std::fs::write(row_dir(&t, A).join(".claude.json"), own).unwrap();
        t.accounts.trusted_folder(A, cwd)
    };
    let yes = json!({ "hasTrustDialogAccepted": true });
    assert!(trusted(&repo, &repo, yes.clone()));
    assert!(trusted(&worktree, &worktree, yes.clone()));
    // A worktree, by the repository it is of.
    assert!(trusted(&repo, &worktree, yes.clone()));
    for (of, cwd, said) in [
        (&repo, &repo, json!({ "hasTrustDialogAccepted": false })),
        (&repo, &repo, json!({})),
        (&repo, &repo, json!({ "hasTrustDialogAccepted": "true" })),
        (&worktree, &repo, yes.clone()),
        (&t.path("other"), &worktree, yes.clone()),
        // A folder's says nothing of those in it.
        (&repo.parent().unwrap().to_path_buf(), &repo, yes.clone()),
        (&repo, &sub, yes.clone()),
    ] {
        assert!(!trusted(of, cwd, said.clone()), "{} {said}", of.display());
    }
    std::fs::write(row_dir(&t, A).join(".claude.json"), "not JSON").unwrap();
    assert!(!t.accounts.trusted_folder(A, &repo));
    std::fs::remove_file(row_dir(&t, A).join(".claude.json")).unwrap();
    assert!(!t.accounts.trusted_folder(A, &repo));
}

/// Condition 14: they are in accounts.json alone, as those of the rows are.
#[tokio::test]
async fn the_ids_of_an_account_are_neither_logged_nor_told() {
    let t = home_and_a();
    t.accounts.refresh(Agent::Claude).await;
    t.accounts.same_claude_accounts().await;
    std::fs::write(aside(&t), "in the way").unwrap();
    let failed = t.accounts.finish_merge(A, HOME).await.unwrap_err();
    std::fs::remove_file(aside(&t)).unwrap();
    t.accounts.finish_merge(A, HOME).await.unwrap();
    let told = serde_json::to_string(&t.accounts.machine(true, true, true)).unwrap();
    let logged = crate::util::LOGGED.lock().unwrap().join("\n");
    for said in [&failed, &told, &logged] {
        assert!(!said.contains(WHO) && !said.contains(ORG), "{said}");
    }
    assert!(
        logged.contains(&format!("{A} of Claude Code is now {HOME}")),
        "{logged}"
    );
    assert_eq!(mode(&t.path("state/accounts.json")), 0o600);
}
