// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

fn registration(dir: &Path) -> PathBuf {
    let file = dir.join("daemon.json");
    let c = Credentials {
        server: "http://hub.test".into(),
        machine_id: "m1".into(),
        token: "secret".into(),
        name: "box".into(),
    };
    config::save_credentials(&file, &c).unwrap();
    file
}

fn kept(enabled: bool) -> Record {
    Record {
        enabled,
        machine_id: "own".into(),
        ..Record::default()
    }
}

// 4rtofl/Gasho.Daemon#615, 1, 8 and 9
#[test]
fn it_starts_directly_until_it_is_registered_and_has_handed_over() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("daemon.json");
    assert!(matches!(start_of(&file), Ok(Start::Direct(id)) if !id.is_empty()));
    record::write(dir.path(), &kept(true)).unwrap();
    assert!(matches!(start_of(&file), Ok(Start::Direct(id)) if id == "own"));
    registration(dir.path());
    assert!(matches!(start_of(&file), Ok(Start::Direct(id)) if id == "own"));
    record::write(dir.path(), &kept(false)).unwrap();
    assert!(matches!(start_of(&file), Ok(Start::Registered(c)) if c.machine_id == "m1"));
    std::fs::write(&file, "{}").unwrap();
    assert!(start_of(&file).is_err());
}

#[test]
fn a_record_that_cannot_be_read_does_not_keep_a_registered_machine_from_its_gasho_server() {
    let dir = tempfile::tempdir().unwrap();
    let file = registration(dir.path());
    std::fs::write(record::file_of(dir.path()), "{").unwrap();
    assert!(matches!(start_of(&file), Ok(Start::Registered(_))));
}

#[tokio::test]
async fn the_command_writes_for_the_next_start_when_no_gasho_daemon_runs() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("daemon.json");
    let run = async |what: &str| command(&file, &[what.to_string()]).await;
    assert_eq!(run("status").await.unwrap().1, "disabled (gasho-daemon does not run)");
    assert!(run("enable").await.unwrap().0);
    assert!(enabled(dir.path()));
    assert!(run("disable").await.is_ok());
    assert!(!enabled(dir.path()));
    registration(dir.path());
    assert!(run("enable").await.unwrap_err().contains("登録済み"));
    assert!(run("other").await.is_err());
}
