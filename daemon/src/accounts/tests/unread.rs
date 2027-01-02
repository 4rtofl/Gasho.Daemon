// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// An accounts.json that is empty, cut off or cannot be read, which tells of no account, and one that cannot be written
// (4rtofl/Gasho.Epic#2265).
use super::*;

const CLAUDE: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
const CODEX: &str = "1f8fad5b-d9cb-469f-a165-70867728950e";
const AGY: &str = "2f8fad5b-d9cb-469f-a165-70867728950e";
const STRAY: &str = "3f8fad5b-d9cb-469f-a165-70867728950e";

fn folder(t: &Setup, agent: Agent, id: &str) -> PathBuf {
    t.path("state/accounts").join(agent.name()).join(id)
}

fn key(t: &Setup, id: &str) -> PathBuf {
    t.path("state/accounts/api-keys").join(id)
}

/// An account of each agent and an API connection, all of them in accounts.json. Gives their logins, and the folder and
/// the key of the API connection.
async fn saved_accounts(t: &mut Setup) -> Vec<PathBuf> {
    let mut kept = Vec::new();
    for (agent, id) in [
        (Agent::Claude, CLAUDE),
        (Agent::Codex, CODEX),
        (Agent::Antigravity, AGY),
    ] {
        let login = folder(t, agent, id).join(agent.login_file());
        std::fs::create_dir_all(login.parent().unwrap()).unwrap();
        std::fs::write(&login, SECRET).unwrap();
        kept.push(login);
    }
    let listed = |id: &str| json!({ "default": id, "accounts": [id] });
    let saved = json!({ "claude": listed(CLAUDE), "codex": listed(CODEX), "antigravity": listed(AGY) });
    std::fs::write(t.path("state/accounts.json"), saved.to_string()).unwrap();
    t.accounts = t.reload();
    let api = t.accounts.add_api(api_conn(None), API_KEY).await.unwrap();
    kept.extend([folder(t, Agent::Claude, &api), key(t, &api)]);
    kept
}

/// What a gasho-daemon that stopped during a login of each agent, and while it saved an API connection, leaves.
fn strays(t: &Setup) -> Vec<PathBuf> {
    let mut strays = Agent::ALL.map(|agent| folder(t, agent, STRAY)).to_vec();
    for dir in &strays {
        std::fs::create_dir_all(dir).unwrap();
    }
    strays.push(key(t, STRAY));
    std::fs::write(key(t, STRAY), API_KEY).unwrap();
    strays
}

#[track_caller]
fn assert_there(files: &[PathBuf]) {
    for f in files {
        assert!(f.exists(), "{} is gone", f.display());
    }
}

#[track_caller]
fn assert_gone(files: &[PathBuf]) {
    for f in files {
        assert!(!f.exists(), "{} is there", f.display());
    }
}

/// Condition 1.
#[tokio::test]
async fn an_accounts_json_that_is_empty_cut_off_or_cannot_be_read_takes_no_folder_and_no_key_away() {
    let mut t = Setup::new();
    let kept = saved_accounts(&mut t).await;
    let file = t.path("state/accounts.json");
    let whole = std::fs::read(&file).unwrap();
    for broken in [&b""[..], &whole[..whole.len() / 2], b"\xff"] {
        std::fs::write(&file, broken).unwrap();
        t.reload();
        assert_there(&kept);
    }
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
    t.reload();
    assert_there(&kept);
}

/// Condition 2.
#[tokio::test]
async fn what_an_unread_accounts_json_listed_stays_after_another_is_saved_and_gasho_daemon_starts_again() {
    let mut t = Setup::new();
    let kept = saved_accounts(&mut t).await;
    std::fs::write(t.path("state/accounts.json"), "").unwrap();
    t.accounts = t.reload();
    // gasho-daemon saves it by itself, soon after its start.
    home_is_offered(&t, Some(crate::model_catalog::tests::MODELS_2_1_353));
    assert!(read_models(&t.accounts, NOW).await);
    assert_eq!(saved_cvp(&t), json!([HOME]));

    // What is left from then on is taken away as ever.
    let strays = strays(&t);
    for _ in 0..2 {
        t.accounts = t.reload();
        assert_there(&kept);
        assert_gone(&strays);
        t.accounts.save(|_| {}).await.unwrap();
    }
}

/// Condition 3: on a disk that is full.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_accounts_json_that_cannot_be_written_is_told_and_the_one_before_stays() {
    let mut t = Setup::new();
    saved_accounts(&mut t).await;
    let file = t.path("state/accounts.json");
    let before = std::fs::read_to_string(&file).unwrap();
    // It opens as any file does, and every write to it fails.
    std::os::unix::fs::symlink("/dev/full", t.path("state/accounts.json.tmp")).unwrap();
    let e = t.accounts.save(|s| s.claude.default = HOME.into()).await.unwrap_err();
    // ENOSPC.
    assert!(e.contains("(os error 28)"), "{e}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
}

/// Condition 4.
#[tokio::test]
async fn an_accounts_json_just_saved_has_all_that_was_saved() {
    let mut t = Setup::new();
    saved_accounts(&mut t).await;
    t.accounts.save(|s| s.codex.default = HOME.into()).await.unwrap();
    let text = std::fs::read_to_string(t.path("state/accounts.json")).unwrap();
    let read: Saved = serde_json::from_str(&text).unwrap();
    assert_eq!(read, *t.accounts.saved.lock().unwrap());
    assert_eq!((read.claude.accounts.len(), read.codex.default.as_str()), (2, HOME));
}

/// Condition 5.
#[tokio::test]
async fn an_accounts_json_that_is_read_has_the_folders_and_keys_it_does_not_list_taken_away() {
    let mut t = Setup::new();
    let kept = saved_accounts(&mut t).await;
    let strays = strays(&t);
    t.reload();
    assert_there(&kept);
    assert_gone(&strays);
}
