// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use gasho_log::{Level, Log, Options, install_panic_hook, set_global};

use crate::common::{again, child, lines, names, output, quiet};

#[test]
fn a_panic_leaves_where_and_why_with_the_time_and_the_next_start_goes_on_after_it() {
    if let Some(dir) = child() {
        assert!(set_global(Log::open(Options::new(dir))));
        install_panic_hook();
        panic!("no way with token=abcdef");
    }
    let tmp = tempfile::tempdir().unwrap();
    let out = output(&mut again(
        "panic::a_panic_leaves_where_and_why_with_the_time_and_the_next_start_goes_on_after_it",
        tmp.path(),
    ));
    assert!(!out.status.success());
    // The hook before it still says it on stderr.
    let said = String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("no way with token=abcdef"), "{said}");

    let _quiet = quiet();
    Log::open(Options::new(tmp.path())).start("again");
    let all: Vec<_> = names(tmp.path()).iter().flat_map(|n| lines(tmp.path(), n)).collect();
    assert_eq!(all.len(), 2);
    assert_eq!((all[0].level, all[0].from.as_str()), (Level::Error, "panic"));
    assert!(all[0].text.contains("panic.rs:"), "{}", all[0].text);
    assert!(all[0].text.ends_with("no way with token=…"), "{}", all[0].text);
    assert!(all[0].at.len() == 24 && all[0].at <= all[1].at);
    assert_eq!(all[1].text, "again");
}
