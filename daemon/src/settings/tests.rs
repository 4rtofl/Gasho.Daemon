// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

fn words(w: &[&str]) -> Vec<String> {
    w.iter().map(|s| s.to_string()).collect()
}

#[test]
fn where_nothing_was_set_the_relay_is_on_and_codex_acp_is_off() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(read(dir.path()), Settings::default());
    assert_eq!(read(dir.path()).get(CODEX_ACP), Some(false));
    assert_eq!(read(dir.path()).get(ACP_RELAY), Some(true));
    let listed = command(dir.path(), &words(&["list"])).unwrap();
    assert!(listed.contains("codex-acp\toff"), "{listed}");
    assert!(listed.contains("acp-relay\ton"), "{listed}");
    // Nothing is written by reading.
    assert!(!dir.path().join(FILE).exists());
}

#[test]
fn a_relay_turned_off_stays_off_and_one_turned_on_where_nothing_was_set_was_on_already() {
    let dir = tempfile::tempdir().unwrap();
    let said = command(dir.path(), &words(&["on", ACP_RELAY])).unwrap();
    assert!(said.contains("すでに On"), "{said}");
    let said = command(dir.path(), &words(&["off", ACP_RELAY])).unwrap();
    assert!(said.contains("Off にしました"), "{said}");
    assert_eq!(read(dir.path()).get(ACP_RELAY), Some(false));
    let listed = command(dir.path(), &words(&["list"])).unwrap();
    assert!(listed.contains("acp-relay\toff"), "{listed}");
    // Another setting changed leaves it off.
    set(dir.path(), CODEX_ACP, true).unwrap();
    assert_eq!(read(dir.path()).get(ACP_RELAY), Some(false));
}

#[test]
fn a_setting_turned_on_and_off_by_the_command_is_kept_in_the_state_folder_over_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    command(dir.path(), &words(&["on", CODEX_ACP])).unwrap();
    command(dir.path(), &words(&["on", ACP_RELAY])).unwrap();
    // gasho-daemon started again reads the file again: nothing is kept in memory.
    assert_eq!(
        read(dir.path()),
        Settings {
            codex_acp: true,
            acp_relay: true
        }
    );
    let text = std::fs::read_to_string(dir.path().join(FILE)).unwrap();
    let kept: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(kept, serde_json::json!({ "codex-acp": true, "acp-relay": true }));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.path().join(FILE)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(!dir.path().join("settings.json.tmp").exists());

    let said = command(dir.path(), &words(&["off", CODEX_ACP])).unwrap();
    assert!(said.contains("Off にしました"), "{said}");
    assert_eq!(
        read(dir.path()),
        Settings {
            codex_acp: false,
            acp_relay: true
        }
    );
    let again = command(dir.path(), &words(&["off", CODEX_ACP])).unwrap();
    assert!(again.contains("すでに Off"), "{again}");
    let listed = command(dir.path(), &words(&["list"])).unwrap();
    assert!(listed.contains("codex-acp\toff"), "{listed}");
    assert!(listed.contains("acp-relay\ton"), "{listed}");
}

#[test]
fn a_setting_it_does_not_know_is_refused_and_what_else_the_file_has_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), r#"{"later": 3}"#).unwrap();
    assert!(
        command(dir.path(), &words(&["on", "codex"]))
            .unwrap_err()
            .contains("codex-acp")
    );
    assert!(command(dir.path(), &words(&["on"])).is_err());
    assert!(command(dir.path(), &words(&["toggle", CODEX_ACP])).is_err());
    set(dir.path(), CODEX_ACP, true).unwrap();
    let kept: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join(FILE)).unwrap()).unwrap();
    assert_eq!(kept, serde_json::json!({ "later": 3, "codex-acp": true }));
    // A file that is not JSON leaves each setting as where nothing was set, and is not written over.
    std::fs::write(dir.path().join(FILE), "not json").unwrap();
    assert_eq!(read(dir.path()), Settings::default());
    assert!(set(dir.path(), ACP_RELAY, true).is_err());
}
