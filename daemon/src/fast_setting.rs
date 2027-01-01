// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Claude Code's fast mode, kept to the session Gasho switches it in (4rtofl/Gasho.Epic#780). Gasho starts its sessions
// with fastModePerSessionOptIn, so each starts with fast mode off; but `/fast on` still saves the person's preference
// (`fastMode` in the user's settings, Claude Code's documentation says), which every session started outside Gasho
// would start with. So the key is read right before Gasho types /fast, and put back as it was once Claude Code has
// written it: only that key, and only when it changed. The file is the settings of the session's account (its
// CLAUDE_CONFIG_DIR, ~/.claude for "home"), written through a link as `hooks install` writes it.
use std::path::Path;

use serde_json::{Map, Value};

use crate::hooks::write_whole;

/// The key Claude Code saves fast mode to.
const KEY: &str = "fastMode";

/// `fastMode` in a settings file as it was before /fast: None when the key (or the file) is not there.
#[derive(Clone, Debug, PartialEq)]
pub struct Remembered(Option<Value>);

/// The settings in `file` as an object; an empty one when there is no file.
fn read(file: &Path) -> Result<Map<String, Value>, String> {
    let shown = file.display();
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(format!("{shown}: {e}")),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err(format!("{shown}: not a JSON object")),
        Err(e) => Err(format!("{shown}: {e}")),
    }
}

/// Reads `fastMode` before /fast is typed. An error (a file that cannot be read) leaves the file alone afterwards.
pub fn remember(file: &Path) -> Result<Remembered, String> {
    read(file).map(|o| Remembered(o.get(KEY).cloned()))
}

/// Puts `fastMode` back as it was remembered, when it is not so now: the key is set again, or taken away when there was
/// none. The rest of the file is kept as it is. Returns whether the file was written.
pub fn put_back(file: &Path, before: &Remembered) -> Result<bool, String> {
    let mut settings = read(file)?;
    if settings.get(KEY) == before.0.as_ref() {
        return Ok(false);
    }
    match &before.0 {
        Some(v) => {
            settings.insert(KEY.into(), v.clone());
        }
        None => {
            settings.remove(KEY);
        }
    }
    let text = format!("{}\n", crate::js::stringify_pretty(&Value::Object(settings)));
    write_whole(file, &text).map_err(|e| format!("{}: {e}", file.display()))?;
    Ok(true)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(file: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
    }

    #[test]
    fn a_fast_mode_claude_code_saved_is_put_back_and_the_other_keys_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        std::fs::write(&file, r#"{"theme": "dark", "fastMode": false, "hooks": {"Stop": []}}"#).unwrap();
        let before = remember(&file).unwrap();
        // /fast on saves it.
        std::fs::write(&file, r#"{"theme": "dark", "fastMode": true, "hooks": {"Stop": []}}"#).unwrap();
        assert_eq!(put_back(&file, &before), Ok(true));
        assert_eq!(
            settings(&file),
            json!({"theme": "dark", "fastMode": false, "hooks": {"Stop": []}})
        );
        // The keys keep their order.
        assert!(
            std::fs::read_to_string(&file).unwrap().find("theme")
                < std::fs::read_to_string(&file).unwrap().find("fastMode")
        );
    }

    #[test]
    fn a_key_that_was_not_there_is_taken_away_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        std::fs::write(&file, r#"{"theme": "dark"}"#).unwrap();
        let before = remember(&file).unwrap();
        assert_eq!(before, Remembered(None));
        std::fs::write(&file, r#"{"theme": "dark", "fastMode": true}"#).unwrap();
        assert_eq!(put_back(&file, &before), Ok(true));
        assert_eq!(settings(&file), json!({"theme": "dark"}));
    }

    #[test]
    fn a_file_claude_code_did_not_change_is_not_written() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        let text = "{\n    \"fastMode\": true,  \"theme\": \"dark\"\n}";
        std::fs::write(&file, text).unwrap();
        let before = remember(&file).unwrap();
        assert_eq!(put_back(&file, &before), Ok(false));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        // No file before or after: nothing is made.
        let none = dir.path().join("none.json");
        let before = remember(&none).unwrap();
        assert_eq!(put_back(&none, &before), Ok(false));
        assert!(!none.exists());
    }

    #[test]
    fn a_linked_settings_file_is_written_through_the_link() {
        // An account's folder links its settings to those of "home" (accounts.rs).
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("home-settings.json");
        std::fs::write(&real, r#"{"theme": "dark"}"#).unwrap();
        let link = dir.path().join("settings.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let before = remember(&link).unwrap();
        std::fs::write(&real, r#"{"theme": "dark", "fastMode": true}"#).unwrap();
        assert_eq!(put_back(&link, &before), Ok(true));
        assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(settings(&real), json!({"theme": "dark"}));
    }

    #[test]
    fn a_file_that_is_not_json_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        std::fs::write(&file, "{ not json").unwrap();
        assert!(remember(&file).is_err());
    }
}
