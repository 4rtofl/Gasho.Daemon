// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What the tests of the plugins share.

/// A gh that prints its arguments, and fails (4) when the first is "fail".
#[cfg(unix)]
pub fn fake_gh(dir: &std::path::Path) -> String {
    let gh = dir.join("gh");
    crate::util::write_program(
        &gh,
        "#!/bin/sh\nif [ \"$1\" = fail ]; then echo bad >&2; exit 4; fi\nprintf '%s ' \"$@\"\n",
    );
    gh.to_string_lossy().into_owned()
}

/// Waits until `f` is true, for at most 10 s.
pub async fn until(mut f: impl FnMut() -> bool) {
    for _ in 0..200 {
        if f() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("did not happen within 10 s");
}
