// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Logging in to an account that is listed already (4rtofl/Gasho.Epic#1446): its row's login is renewed, and no row is
// added.
use super::*;

/// The accounts of `agent` listed besides "home", in order.
fn added(t: &Setup, agent: Agent) -> Vec<String> {
    let listed = t.listed(agent);
    assert_eq!(listed.accounts[0].id, HOME);
    listed.accounts[1..].iter().map(|a| a.id.clone()).collect()
}

fn status(t: &Setup, agent: Agent, id: &str) -> AgentStatus {
    let listed = t.listed(agent);
    listed.accounts.iter().find(|a| a.id == id).unwrap().status
}

/// The folders kept for the accounts of `agent`, links left out.
fn folders(t: &Setup, agent: Agent) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(t.path("state/accounts").join(agent.name()))
        .unwrap()
        .flatten()
        .filter(|e| e.file_type().unwrap().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Logs in to Claude Code's account `account` of the organization `org`, always with the same email address.
async fn claude_in(t: &Setup, account: &str, org: &str, token: &str) -> Result<Agent, String> {
    let login = t.accounts.login_start(Agent::Claude).await.unwrap();
    t.accounts
        .login_code(&login.login_id, &format!("id:{account}:{org}:{token}"))
        .await
}

/// The login a session of Claude Code started now with the account `id` has, as its CLI finds it.
fn claude_login(t: &Setup, accounts: &Accounts, id: &str) -> String {
    let out = std::process::Command::new(t.path("bin/claude"))
        .args(["auth", "token"])
        .env_remove("CLAUDE_CONFIG_DIR")
        .envs(accounts.prepare(Agent::Claude, id))
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

/// "home" of Claude Code, logged in to the account `account` of the organization `org`.
fn claude_home_is(t: &Setup, account: &str, org: &str) {
    std::fs::write(
        t.path(".claude.json"),
        json!({ "oauthAccount": { "emailAddress": "same@example.com", "accountUuid": account, "organizationUuid": org } })
            .to_string(),
    )
    .unwrap();
}

/// Logs in to Codex with what `auth` holds, and waits until the login is over.
async fn codex_in(t: &Setup, auth: &Value) {
    let _ = std::fs::remove_file(t.path("bin/approve"));
    t.accounts.login_start(Agent::Codex).await.unwrap();
    // In one step: the fake reads it as soon as it is there.
    std::fs::write(t.path("bin/approving"), auth.to_string()).unwrap();
    std::fs::rename(t.path("bin/approving"), t.path("bin/approve")).unwrap();
    until("the login of Codex over", 15_000, || {
        t.listed(Agent::Codex).login.is_none_or(|l| l.error.is_some())
    })
    .await;
    assert_eq!(t.listed(Agent::Codex).login, None);
}

fn codex_auth(user: &str, workspace: &str, token: &str) -> Value {
    json!({ "token": token, "user": user, "workspace": workspace })
}

fn codex_login(t: &Setup, id: &str) -> String {
    let env = t.accounts.prepare(Agent::Codex, id);
    std::fs::read_to_string(Path::new(&env[0].1).join("auth.json")).unwrap()
}

fn agy_token(t: &Setup, id: &str) -> PathBuf {
    t.accounts
        .dir(Agent::Antigravity, id)
        .join(".gemini/antigravity-cli/antigravity-oauth-token")
}

/// The CLIs were never asked to log out: that could end the login of the row kept.
fn nothing_was_logged_out(t: &Setup) {
    let claude = claude_calls(t);
    assert!(!claude.iter().any(|c| c.starts_with("auth logout")), "{claude:?}");
    let agy = agy_calls(t);
    assert!(!agy.iter().any(|c| c.starts_with("logout")), "{agy:?}");
}

#[tokio::test]
async fn logging_in_again_to_an_added_claude_account_renews_its_login_and_adds_no_row() {
    let t = Setup::new();
    claude_in(&t, "acc-1", "org-1", "token-old").await.unwrap();
    let rows = added(&t, Agent::Claude);
    let id = rows[0].clone();
    // What sessions running since before have for a folder.
    let before = t.accounts.env(Agent::Claude, &id);

    claude_in(&t, "acc-1", "org-1", "token-new").await.unwrap();
    assert_eq!(added(&t, Agent::Claude), rows);
    assert_eq!(status(&t, Agent::Claude, &id), AgentStatus::Available);
    assert_eq!(t.listed(Agent::Claude).login, None);
    assert!(claude_login(&t, &t.accounts, &id).contains("token-new"));
    assert!(t.accounts.logged_in(Agent::Claude, &id).await);
    // They have the new login too, and their folder is there.
    let theirs = std::fs::read_to_string(Path::new(&before[0].1).join(".credentials.json")).unwrap();
    assert!(theirs.contains("token-new"), "{theirs}");
    assert_eq!(folders(&t, Agent::Claude), rows);
    nothing_was_logged_out(&t);

    // So it is once gasho-daemon starts again.
    let again = t.reload();
    assert!(claude_login(&t, &again, &id).contains("token-new"));
    assert!(again.logged_in(Agent::Claude, &id).await);
    assert_eq!(folders(&t, Agent::Claude), rows);
}

#[tokio::test]
async fn logging_in_again_keeps_the_default_the_cvp_setting_and_the_account_of_the_sessions() {
    let mut t = Setup::new();
    claude_in(&t, "acc-1", "org-1", "token-1").await.unwrap();
    claude_in(&t, "acc-2", "org-1", "token-2").await.unwrap();
    let rows = added(&t, Agent::Claude);
    let id = rows[0].clone();
    t.accounts.set_default(Agent::Claude, &id).await.unwrap();
    let mut saved = json_of(&t.path("state/accounts.json"));
    saved["claude"]["cvp"] = json!([id]);
    std::fs::write(t.path("state/accounts.json"), saved.to_string()).unwrap();
    t.accounts = t.reload();

    claude_in(&t, "acc-1", "org-1", "token-new").await.unwrap();
    for accounts in [&t.accounts, &t.reload()] {
        assert_eq!(accounts.default_id(Agent::Claude), id);
        assert!(accounts.cvp(&id) && !accounts.cvp(&rows[1]) && !accounts.cvp(HOME));
        // A session keeps its account by its id: the same one, still there, with a login that works.
        assert!(accounts.has(Agent::Claude, &id));
        assert_eq!(accounts.usable(Agent::Claude, &id), Ok(()));
        assert!(claude_login(&t, accounts, &id).contains("token-new"));
        assert!(claude_login(&t, accounts, &rows[1]).contains("token-2"));
    }
    assert_eq!(added(&t, Agent::Claude), rows);
}

#[tokio::test]
async fn logging_in_again_keeps_what_the_rows_claude_json_has_and_takes_the_plan_it_shows() {
    let t = Setup::new();
    claude_in(&t, "acc-1", "org-1", "token-old").await.unwrap();
    let id = added(&t, Agent::Claude).remove(0);
    let file = t.accounts.claude_json(&id);
    let mut own = json_of(&file);
    own["projects"] = json!({ "/work": { "hasTrustDialogAccepted": true } });
    own["oauthAccount"]["planDisplayName"] = json!("Max");
    std::fs::write(&file, own.to_string()).unwrap();

    claude_in(&t, "acc-1", "org-1", "token-new").await.unwrap();
    let now = json_of(&file);
    assert_eq!(now["projects"], own["projects"]);
    assert_eq!(now["oauthAccount"]["planDisplayName"], "Ultra");
    assert_eq!(mode(&file), 0o600);
}

#[tokio::test]
async fn logging_in_to_the_claude_account_of_home_adds_no_row_and_leaves_home_as_it_was() {
    let t = Setup::new();
    claude_home_is(&t, "acc-1", "org-1");
    let files = [t.path("claude-home/.credentials.json"), t.path(".claude.json")];
    let before = files.clone().map(|f| std::fs::read_to_string(f).unwrap());

    claude_in(&t, "acc-1", "org-1", "token-new").await.unwrap();
    assert!(added(&t, Agent::Claude).is_empty());
    assert_eq!(t.listed(Agent::Claude).login, None);
    assert_eq!(files.map(|f| std::fs::read_to_string(f).unwrap()), before);
    assert!(t.accounts.logged_in(Agent::Claude, HOME).await);
    assert!(folders(&t, Agent::Claude).is_empty());
    nothing_was_logged_out(&t);

    // Once home is logged out, the login is not thrown away: home is the person's, and is not written.
    std::fs::remove_file(t.path("claude-home/.credentials.json")).unwrap();
    claude_in(&t, "acc-1", "org-1", "token-new").await.unwrap();
    let rows = added(&t, Agent::Claude);
    assert_eq!(rows.len(), 1);
    assert!(claude_login(&t, &t.accounts, &rows[0]).contains("token-new"));
    assert!(!t.path("claude-home/.credentials.json").exists());
}

#[tokio::test]
async fn a_claude_account_of_another_organization_or_person_with_the_same_email_address_is_a_row_of_its_own() {
    let t = Setup::new();
    claude_home_is(&t, "acc-1", "org-home");
    claude_in(&t, "acc-1", "org-1", "token-1").await.unwrap();
    claude_in(&t, "acc-1", "org-2", "token-2").await.unwrap();
    claude_in(&t, "acc-2", "org-1", "token-3").await.unwrap();
    let rows = added(&t, Agent::Claude);
    assert_eq!(rows.len(), 3);
    let emails: Vec<_> = t.listed(Agent::Claude).accounts[1..]
        .iter()
        .map(|a| a.email.clone().unwrap())
        .collect();
    assert_eq!(emails, ["same@example.com"; 3]);
    for (id, token) in rows.iter().zip(["token-1", "token-2", "token-3"]) {
        assert!(claude_login(&t, &t.accounts, id).contains(token));
    }
}

#[tokio::test]
async fn a_login_whose_account_cannot_be_told_is_a_row_of_its_own() {
    let t = Setup::new();
    // Claude Code without the ids in its .claude.json, or with one of the two only.
    for code in ["good1", "good1", "id:acc-1::token", "id:acc-1::token"] {
        let login = t.accounts.login_start(Agent::Claude).await.unwrap();
        t.accounts.login_code(&login.login_id, code).await.unwrap();
    }
    assert_eq!(added(&t, Agent::Claude).len(), 4);
    // A row whose own .claude.json cannot be read, and which was saved without the account's ids.
    std::fs::write(t.path(".claude.json"), "not JSON").unwrap();
    claude_in(&t, "acc-1", "org-1", "token-1").await.unwrap();
    assert_eq!(added(&t, Agent::Claude).len(), 5);
    // Codex before it told the ids.
    codex_in(&t, &json!({ "token": "a" })).await;
    codex_in(&t, &json!({ "token": "b" })).await;
    assert_eq!(added(&t, Agent::Codex).len(), 2);
}

#[tokio::test]
async fn logging_in_again_to_an_added_codex_account_renews_its_login_and_adds_no_row() {
    let t = Setup::new();
    codex_in(&t, &codex_auth("user-1", "ws-1", "token-old")).await;
    let rows = added(&t, Agent::Codex);
    let id = rows[0].clone();
    t.accounts.set_default(Agent::Codex, &id).await.unwrap();

    codex_in(&t, &codex_auth("user-1", "ws-1", "token-new")).await;
    assert_eq!(added(&t, Agent::Codex), rows);
    assert_eq!(t.accounts.default_id(Agent::Codex), id);
    assert_eq!(status(&t, Agent::Codex, &id), AgentStatus::Available);
    assert!(codex_login(&t, &id).contains("token-new"));
    assert_eq!(folders(&t, Agent::Codex), rows);

    // Codex tells nothing of a login it no longer takes: the row is known by what it was logged in to.
    let expired = json!({ "token": "expired" }).to_string();
    std::fs::write(t.accounts.dir(Agent::Codex, &id).join("auth.json"), expired).unwrap();
    codex_in(&t, &codex_auth("user-1", "ws-1", "token-newer")).await;
    assert_eq!(added(&t, Agent::Codex), rows);
    assert!(codex_login(&t, &id).contains("token-newer"));

    // Another workspace of the same person, and another person of the same workspace, with the same email address.
    codex_in(&t, &codex_auth("user-1", "ws-2", "token-2")).await;
    codex_in(&t, &codex_auth("user-2", "ws-1", "token-3")).await;
    assert_eq!(added(&t, Agent::Codex).len(), 3);
    assert!(codex_login(&t, &id).contains("token-newer"));
}

#[tokio::test]
async fn logging_in_to_the_codex_account_of_home_adds_no_row_and_leaves_home_as_it_was() {
    let t = Setup::new();
    let home = codex_auth("user-1", "ws-1", "token-home").to_string();
    std::fs::write(t.path("codex-home/auth.json"), &home).unwrap();
    codex_in(&t, &codex_auth("user-1", "ws-1", "token-new")).await;
    assert!(added(&t, Agent::Codex).is_empty());
    assert_eq!(std::fs::read_to_string(t.path("codex-home/auth.json")).unwrap(), home);
    assert!(t.accounts.logged_in(Agent::Codex, HOME).await);
    assert!(folders(&t, Agent::Codex).is_empty());
}

#[tokio::test]
async fn logging_in_again_to_an_added_antigravity_account_renews_its_login_and_adds_no_row() {
    let t = Setup::new();
    let id = log_agy_in(&t, "good-one").await;
    let rows = added(&t, Agent::Antigravity);
    let old = r#"{"email":"good-one@example.com","token":"token-old"}"#;
    std::fs::write(agy_token(&t, &id), old).unwrap();

    assert_eq!(log_agy_in(&t, "good-one").await, id);
    assert_eq!(added(&t, Agent::Antigravity), rows);
    assert_eq!(status(&t, Agent::Antigravity, &id), AgentStatus::Available);
    assert!(std::fs::read_to_string(agy_token(&t, &id)).unwrap().contains(SECRET));
    assert_eq!(folders(&t, Agent::Antigravity), rows);

    // Its login gone, agy no longer tells whose it was.
    std::fs::remove_file(agy_token(&t, &id)).unwrap();
    assert_eq!(log_agy_in(&t, "good-one").await, id);
    assert!(t.accounts.logged_in(Agent::Antigravity, &id).await);
    nothing_was_logged_out(&t);
    assert_ne!(log_agy_in(&t, "good-two").await, id);
}

#[tokio::test]
async fn logging_in_to_the_antigravity_account_of_home_adds_no_row_and_leaves_home_as_it_was() {
    let t = Setup::new();
    let home = r#"{"email":"good-home@example.com","token":"token-home"}"#;
    std::fs::write(agy_token(&t, HOME), home).unwrap();
    assert_eq!(log_agy_in(&t, "good-home").await, HOME);
    assert!(added(&t, Agent::Antigravity).is_empty());
    assert_eq!(std::fs::read_to_string(agy_token(&t, HOME)).unwrap(), home);
    assert!(t.accounts.logged_in(Agent::Antigravity, HOME).await);
    assert!(folders(&t, Agent::Antigravity).is_empty());
    nothing_was_logged_out(&t);
}

/// accounts.json of an older gasho-daemon, which added a row for each login: two rows of one account.
#[tokio::test]
async fn with_two_rows_of_an_account_the_one_logged_out_is_renewed_else_the_default() {
    const A: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    const B: &str = "6f9619ff-8b86-d011-b42d-00c04fc964ff";
    let mut t = Setup::new();
    for id in [A, B] {
        let dir = t.path("state/accounts/claude").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let own = json!({ "oauthAccount": { "accountUuid": "acc-1", "organizationUuid": "org-1" } });
        std::fs::write(dir.join(".claude.json"), own.to_string()).unwrap();
        let login = json!({ "email": "same@example.com", "accessToken": format!("token-{id}") });
        std::fs::write(dir.join(".credentials.json"), login.to_string()).unwrap();
    }
    std::fs::write(
        t.path("state/accounts.json"),
        json!({ "claude": { "default": B, "accounts": [A, B] } }).to_string(),
    )
    .unwrap();
    t.accounts = t.reload();

    claude_in(&t, "acc-1", "org-1", "token-new").await.unwrap();
    assert_eq!(added(&t, Agent::Claude), [A, B]);
    assert!(claude_login(&t, &t.accounts, A).contains(&format!("token-{A}")));
    assert!(claude_login(&t, &t.accounts, B).contains("token-new"));

    std::fs::remove_file(t.path("state/accounts/claude").join(A).join(".credentials.json")).unwrap();
    claude_in(&t, "acc-1", "org-1", "token-newer").await.unwrap();
    assert_eq!(added(&t, Agent::Claude), [A, B]);
    assert!(claude_login(&t, &t.accounts, A).contains("token-newer"));
    assert!(claude_login(&t, &t.accounts, B).contains("token-new\""));
}

/// macOS: Claude Code keeps an account's login in a Keychain item named after the text of CLAUDE_CONFIG_DIR, not in its
/// folder.
#[tokio::test]
async fn a_claude_login_kept_out_of_its_folder_is_renewed_too_and_logging_out_takes_all_of_it_away() {
    let t = Setup::new();
    let keychain = t.path("bin/keychain");
    std::fs::create_dir(&keychain).unwrap();
    let items = || std::fs::read_dir(&keychain).unwrap().count();
    claude_in(&t, "acc-1", "org-1", "token-old").await.unwrap();
    let rows = added(&t, Agent::Claude);
    let id = rows[0].clone();
    let file = t.accounts.claude_json(&id);

    for token in ["token-new", "token-newer"] {
        claude_in(&t, "acc-1", "org-1", token).await.unwrap();
        assert_eq!(added(&t, Agent::Claude), rows);
        assert_eq!(status(&t, Agent::Claude, &id), AgentStatus::Available);
        assert!(claude_login(&t, &t.accounts, &id).contains(token));
        assert!(t.accounts.logged_in(Agent::Claude, &id).await);
        // The same folder, whatever it is called.
        let env = t.accounts.prepare(Agent::Claude, &id);
        assert_eq!(
            std::fs::canonicalize(Path::new(&env[0].1).join(".claude.json")).unwrap(),
            std::fs::canonicalize(&file).unwrap()
        );
        assert_eq!(folders(&t, Agent::Claude), rows);
        assert!(claude_login(&t, &t.reload(), &id).contains(token));
    }
    nothing_was_logged_out(&t);

    // Logged out, no login of it is left, nor any name of its folder.
    assert_eq!(items(), 3);
    t.accounts.logout(Agent::Claude, &id).await.unwrap();
    assert_eq!(items(), 0);
    let left: Vec<_> = std::fs::read_dir(t.path("state/accounts/claude")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_renewal_that_cannot_be_saved_leaves_the_row_its_login() {
    let t = Setup::new();
    std::fs::create_dir(t.path("bin/keychain")).unwrap();
    claude_in(&t, "acc-1", "org-1", "token-old").await.unwrap();
    let rows = added(&t, Agent::Claude);
    let id = rows[0].clone();
    // accounts.json cannot be written.
    std::fs::create_dir(t.path("state/accounts.json.tmp")).unwrap();
    assert!(claude_in(&t, "acc-1", "org-1", "token-new").await.is_err());
    assert_eq!(added(&t, Agent::Claude), rows);
    for accounts in [&t.accounts, &t.reload()] {
        assert!(claude_login(&t, accounts, &id).contains("token-old"));
        assert!(accounts.logged_in(Agent::Claude, &id).await);
    }
    let failed = t.listed(Agent::Claude).login.unwrap();
    assert!(failed.error.is_some());
    t.accounts.login_cancel(&failed.login_id).unwrap();
    assert_eq!(folders(&t, Agent::Claude), rows);
    assert!(claude_login(&t, &t.accounts, &id).contains("token-old"));
}

/// The account `id` added from Gasho is offered `models` from now on (None: Claude Code does not answer).
fn row_is_offered(t: &Setup, id: &str, models: Option<&str>) {
    // The fake finds them by the name its folder is given by now (on macOS, another one after a renewal).
    let dir = PathBuf::from(&t.accounts.env(Agent::Claude, id)[0].1);
    let file = dir.join(format!("models-{}.jsonl", dir.file_name().unwrap().display()));
    match models {
        Some(m) => std::fs::write(file, format!("{}\n", crate::model_catalog::tests::reply(m))).unwrap(),
        None => {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// How many times Claude Code was asked for the models of an account added from Gasho.
fn reads_of_rows(t: &Setup) -> usize {
    let calls = claude_calls(t);
    calls
        .iter()
        .filter(|c| c.starts_with("-p --input-format|") && !c.ends_with("|none"))
        .count()
}

// 4rtofl/Gasho.Epic#1442
#[tokio::test]
async fn logging_in_again_has_the_models_read_again_at_once_and_the_cvp_judged_by_them() {
    use crate::model_catalog::tests::MODELS_2_1_353;
    let t = Setup::new();
    claude_in(&t, "acc-1", "org-1", "token-old").await.unwrap();
    let id = added(&t, Agent::Claude).remove(0);
    row_is_offered(&t, &id, Some(WITHOUT_MYTHOS));
    read_models(&t.accounts, NOW).await;
    assert_eq!(told_cvp(&t.accounts, &id), Some(false));

    // The same email address and plan, a moment later.
    claude_in(&t, "acc-1", "org-1", "token-new").await.unwrap();
    row_is_offered(&t, &id, Some(MODELS_2_1_353));
    assert!(read_models(&t.accounts, NOW + 1).await);
    assert_eq!(told_cvp(&t.accounts, &id), Some(true));
    assert_eq!(saved_cvp(&t), json!([id]));
    // Once: then a day later, as before.
    let reads = reads_of_rows(&t);
    assert!(!read_models(&t.accounts, NOW + 2).await);
    assert_eq!(reads_of_rows(&t), reads);

    // Its login over, it is out; logged in again, it is judged again.
    let login = t.accounts.dir(Agent::Claude, &id).join(".credentials.json");
    std::fs::remove_file(login).unwrap();
    assert!(read_models(&t.accounts, NOW + 3).await);
    assert_eq!(told_cvp(&t.accounts, &id), Some(false));
    claude_in(&t, "acc-1", "org-1", "token-newer").await.unwrap();
    row_is_offered(&t, &id, Some(MODELS_2_1_353));
    assert!(read_models(&t.accounts, NOW + 4).await);
    assert_eq!(told_cvp(&t.accounts, &id), Some(true));
}

// 4rtofl/Gasho.Epic#1442
#[tokio::test]
async fn logging_in_again_keeps_the_cvp_of_the_same_person_while_the_models_cannot_be_read() {
    let t = Setup::new();
    claude_in(&t, "acc-1", "org-1", "token-old").await.unwrap();
    let id = added(&t, Agent::Claude).remove(0);
    // The email address the account had, which the person changed since.
    let login = t.accounts.dir(Agent::Claude, &id).join(".credentials.json");
    std::fs::write(login, r#"{"email":"before@example.com"}"#).unwrap();
    row_is_offered(&t, &id, Some(crate::model_catalog::tests::MODELS_2_1_353));
    read_models(&t.accounts, NOW).await;
    assert_eq!(told_cvp(&t.accounts, &id), Some(true));

    for (n, token) in ["token-new", "token-newer"].into_iter().enumerate() {
        claude_in(&t, "acc-1", "org-1", token).await.unwrap();
        row_is_offered(&t, &id, None);
        let reads = reads_of_rows(&t);
        read_models(&t.accounts, NOW + 1 + n as i64).await;
        assert_eq!(reads_of_rows(&t), reads + 1);
        let emails: Vec<_> = t.listed(Agent::Claude).accounts.into_iter().map(|a| a.email).collect();
        assert_eq!(emails[1].as_deref(), Some("same@example.com"));
        assert_eq!(told_cvp(&t.accounts, &id), Some(true));
        assert_eq!(saved_cvp(&t), json!([id]));
    }
}
