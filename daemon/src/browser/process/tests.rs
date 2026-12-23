// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use super::*;

// 4rtofl/Gasho.Daemon#429, 7: why it did not start
#[tokio::test]
async fn one_that_does_not_start_says_why() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("chromium");
    for (body, part) in [
        (
            "echo 'chromium: error while loading shared libraries: libnss3.so: cannot open' >&2; exit 127",
            "libnss3.so がありません",
        ),
        (
            "echo '[1] No usable sandbox! Update your kernel' >&2; exit 1",
            "sandbox",
        ),
        ("echo 'something else' >&2; exit 1", "something else"),
        ("exit 1", "起動できませんでした"),
    ] {
        std::fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = IndexMap::from([("PATH".to_string(), "/usr/bin:/bin".to_string())]);
        let r = start(&program, &dir.path().join("data"), &dir.path().join("shim"), &env).await;
        let e = r.err().unwrap();
        assert!(e.contains(part), "{e}");
    }
    let env = IndexMap::new();
    let r = start(&dir.path().join("none"), &dir.path().join("data"), dir.path(), &env).await;
    assert!(r.is_err());
}

// 6
#[test]
fn the_setting_against_mail_programs_leaves_the_others_as_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("Default/Preferences");
    let read = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&file).unwrap()).unwrap();
    let barred = json!({ "url_blocklist": ["mailto:*"] });
    // None yet, those of an earlier run, and a file that is broken, which Chromium does not read either.
    bar_mail(dir.path()).unwrap();
    assert_eq!(read(), json!({ "policy": barred }));
    std::fs::write(&file, r#"{"a":{"b":[1]},"policy":{"c":true}}"#).unwrap();
    bar_mail(dir.path()).unwrap();
    let all = json!({ "a": { "b": [1] }, "policy": { "c": true, "url_blocklist": ["mailto:*"] } });
    assert_eq!(read(), all);
    bar_mail(dir.path()).unwrap();
    assert_eq!(read(), all);
    std::fs::write(&file, "{").unwrap();
    bar_mail(dir.path()).unwrap();
    assert_eq!(read(), json!({ "policy": barred }));
    assert_eq!(std::fs::read_dir(dir.path().join("Default")).unwrap().count(), 1);
}
