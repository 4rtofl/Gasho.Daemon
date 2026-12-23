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
