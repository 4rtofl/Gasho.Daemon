// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use gasho_log::{Level, Log, Mirror, Options};
use tempfile::tempdir;

use crate::common::{again, child, names, texts};

fn lines_with(all: bool, name: &str) -> (Vec<String>, Vec<String>) {
    if let Some(dir) = child() {
        let mirror = Mirror::Stdout { prefix: "[me]", all };
        let log = Log::open(Options {
            mirror,
            ..Options::new(dir)
        });
        log.start("1.2.3 started");
        log.write(Level::Info, "a", "an info");
        log.write(Level::Warn, "a", "a warning with token=abcdef");
        log.write_as(
            Level::Info,
            "a",
            "s1 has a name",
            "s1 has the name Plans with token=abcdef",
        );
        log.only_mirror(Level::Info, "a plugin says token=abcdef");
        log.only_mirror(Level::Warn, "a plugin warns");
        std::process::exit(0);
    }
    let tmp = tempdir().unwrap();
    let out = again(name, tmp.path()).output().unwrap();
    let shown = String::from_utf8(out.stdout).unwrap();
    // What the test harness itself prints is not the log's.
    let shown = shown
        .lines()
        .filter_map(|l| l.split_once(" [me] ").map(|(at, text)| (at, text.to_string())))
        .inspect(|(at, _)| assert!(at.ends_with('Z'), "{at}"))
        .map(|(_, text)| text)
        .collect();
    let written = names(tmp.path()).iter().flat_map(|n| texts(tmp.path(), n)).collect();
    (shown, written)
}

const WRITTEN: [&str; 4] = ["1.2.3 started", "an info", "a warning with token=…", "s1 has a name"];

#[test]
fn a_mirror_shows_every_line_and_what_is_not_to_be_kept_is_not_in_the_file() {
    let name = "mirror::a_mirror_shows_every_line_and_what_is_not_to_be_kept_is_not_in_the_file";
    let (shown, written) = lines_with(true, name);
    assert_eq!(
        shown,
        [
            "1.2.3 started",
            "an info",
            "a warning with token=…",
            "s1 has the name Plans with token=…",
            "a plugin says token=…",
            "a plugin warns",
        ]
    );
    assert_eq!(written, WRITTEN);
}

#[test]
fn a_mirror_that_is_a_file_shows_the_start_and_the_failures_only() {
    let name = "mirror::a_mirror_that_is_a_file_shows_the_start_and_the_failures_only";
    let (shown, written) = lines_with(false, name);
    assert_eq!(shown, ["1.2.3 started", "a warning with token=…", "a plugin warns"]);
    assert_eq!(written, WRITTEN);
}
