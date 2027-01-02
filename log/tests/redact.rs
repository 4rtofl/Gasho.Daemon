// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The examples that gasho-log, Gasho.Hub's hublog and Gasho.iOS's RunLog share (testdata/redact.json): each gives what
// it says, and gives it again when it is hidden twice.
use std::time::{Duration, Instant};

use gasho_log::Redactor;
use serde_json::Value;

fn hidden(secrets: &[&str], text: &str) -> String {
    let r = Redactor::new();
    for s in secrets {
        r.add_secret(s);
    }
    let once = r.redact(text).into_owned();
    assert_eq!(r.redact(&once), once, "hidden twice: {text}");
    once
}

#[test]
fn every_shared_example_gives_what_it_says() {
    let all: Vec<Value> = serde_json::from_str(include_str!("../testdata/redact.json")).unwrap();
    assert!(all.len() >= 15);
    let mut wrong = Vec::new();
    for e in &all {
        let of = |k: &str| e[k].as_str().unwrap();
        let secrets: Vec<&str> = e["secrets"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let out = hidden(&secrets, of("in"));
        if out != of("out") {
            wrong.push(format!("{}:\n  wanted {}\n  gave   {out}", of("name"), of("out")));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// Made here, not kept in a file: what looks like a real key would have GitHub's scan of secrets tell of it.
#[test]
fn a_key_is_told_by_its_beginning() {
    let keys = [
        format!("ghp_{}", "a1B2".repeat(9)),
        format!("github_pat_{}", "a1B2_".repeat(8)),
        format!("xoxb-{}", "123-456-abc"),
        format!("AKIA{}", "ABCDEFGH23456789"),
        format!("AIza{}", "aB3-_".repeat(7)),
        format!("ya29.{}", "a0Af-b_c.d"),
        format!("sk-proj-{}", "x".repeat(20)),
    ];
    for k in keys {
        assert_eq!(hidden(&[], &format!("key {k} rejected")), "key … rejected");
        assert_eq!(hidden(&[], &format!("/tmp/{k}/x")), "/tmp/…/x");
    }
    for word in ["sk-learn", "ghp_", "AKIA", "ya29", "task-0123456789-0123456789", "xoxo"] {
        assert_eq!(hidden(&[], word), word);
    }
}

#[test]
fn a_secret_within_another_does_not_leave_the_rest_of_it() {
    assert_eq!(
        hidden(&["secret-one", "secret-one-and-two"], "secret-one-and-two, secret-one"),
        "…, …"
    );
}

#[test]
fn an_address_of_ipv6_keeps_its_host() {
    assert_eq!(
        hidden(&[], "http://me:pw@[::1]:7742/ws?token=x (again)"),
        "http://…@[::1]:7742/ws?… (again)"
    );
    assert_eq!(hidden(&[], "[http://[fe80::1]/a]"), "[http://[fe80::1]/a]");
}

// A line often goes on right after a URL: "not handed over to http://host:7740: why".
#[test]
fn a_port_keeps_its_host_whatever_mark_is_after_it() {
    for url in ["http://host:7740", "ws://127.0.0.1:1", "https://[::1]:7740"] {
        for mark in ["", ":", ",", ".", ";", ")", "]", "}", "'", ").", "}',", ")]:"] {
            for after in ["", " refused", "/a", "ws://b:2", ",ws://b:2/c"] {
                let text = format!("to {url}{mark}{after}");
                assert_eq!(hidden(&[], &text), text);
            }
        }
    }
    // None of these is a port.
    for (text, want) in [
        ("http://u:12:x", "http://…"),
        ("http://u:12)x: refused", "http://… refused"),
        ("http://u:: refused", "http://… refused"),
        ("http://u:/a", "http://…/a"),
    ] {
        assert_eq!(hidden(&[], text), want);
    }
}

// What cannot be told from a URL without a password, as docs/logs.md says.
#[test]
fn of_a_password_with_a_slash_this_is_left() {
    for (text, want) in [
        ("https://u:p@q/ss@host/x", "https://…@q/ss@host/x"),
        ("https://u:12/ss@host/x", "https://u:12/ss@host/x"),
        ("https://u:12)/ss@host/x", "https://u:12)/ss@host/x"),
        ("https://u:pa/ss?x@host/y", "https://…/ss?…"),
    ] {
        assert_eq!(hidden(&[], text), want);
    }
}

#[test]
fn a_secret_told_later_is_hidden_by_every_clone() {
    let r = Redactor::new();
    let other = r.clone();
    other.add_secret("told-later");
    assert_eq!(r.redact("it is told-later"), "it is …");
}

#[test]
fn a_url_within_another_hides_its_user_too() {
    assert_eq!(
        hidden(&[], "via https://proxy.example/https://user:pw@hub.example/a?b=c now"),
        "via https://proxy.example/https://…@hub.example/a?… now"
    );
}

// What one of them hides is not passed over by the next: it may be the name of another key, whose value follows.
#[test]
fn a_secret_is_hidden_whatever_keys_and_schemes_are_before_it() {
    const MARK: &str = "MARKprivate";
    let keys = [
        "Bearer ",
        "bearer  ",
        "Basic ",
        "token: ",
        "token=",
        "Cookie: ",
        "Authorization: ",
        "api_key => ",
    ];
    let quoted = [
        "Bearer \"",
        "password=\"",
        "secret='",
        "{\"secret\":\"",
        "{\\\"token\\\":\\\"",
        "\"passwd\" :\n\"",
    ];
    let r = Redactor::new();
    let mut wrong = Vec::new();
    for a in keys.iter().chain(&["", "bad ", "(", "x; "]) {
        for b in keys.iter().chain(&["", "bad ", "("]) {
            for c in keys.iter().chain(&quoted) {
                for after in ["", " and more", "\"", "'", ", x", "\"}", "\nnext"] {
                    let text = [a, b, c, MARK, after].concat();
                    let once = r.redact(&text);
                    let twice = r.redact(&once);
                    if once.contains(MARK) || twice != once {
                        wrong.push(format!("{text:?}: {once:?}, then {twice:?}"));
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of them:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(20)].join("\n")
    );
}

#[test]
fn a_secret_that_was_told_is_hidden_with_its_percent_codes_in_any_case_and_no_other_letter() {
    let secrets = ["é@b/c-told", "ab12-told"];
    for (text, want) in [
        ("x%C3%A9%40b%2Fc-toldx", "x…x"),
        ("x%c3%A9%40b%2fc-toldx", "x…x"),
        ("x%c3%a9%40b%2fc-toldx", "x…x"),
        ("%c3%a9%40B%2fc-told", "%c3%a9%40B%2fc-told"),
        ("%c3%a9%40b%2fc-Told", "%c3%a9%40b%2fc-Told"),
        // What is before it is no part of a code of its own.
        ("%ab12-told", "%…"),
    ] {
        assert_eq!(hidden(&secrets, text), want);
    }
}

// Wherever a secret is in the user, the query or the fragment of a URL, and whatever is around the URL.
#[test]
fn a_secret_of_a_url_is_hidden_wherever_it_is() {
    const MARK: &str = "MARKprivate";
    let around = [
        "",
        " ",
        "(",
        ")",
        "[",
        "](",
        "'",
        ",",
        "x",
        "…",
        "/",
        "@",
        "/p@q",
        ":1/",
        "?q",
        "#f",
        "あ",
        "](https://a/x)",
        ",ws://u:p@b/",
        "https://a?b=",
        "http://a:1",
    ];
    let before = [
        "u:", "u:x", "u:x/", "u:/", "u:(", "u:[x]", "u:'", "u:%40", "u:あ", "u:12:", "u:12).",
    ];
    let after = ["", ":", "/", "x/y", "@", "(", "]", "'", "?x", "あ"];
    let mut urls: Vec<String> = Vec::new();
    for b in before {
        // What is between a "/" and a "?" is not told from a path.
        let after = after.iter().filter(|a| !(b.contains('/') && a.contains('?')));
        urls.extend(after.map(|a| format!("http://{b}{MARK}{a}@host")));
    }
    urls.extend(["", ":", "(", "'"].map(|a| format!("https://{MARK}{a}@host")));
    for b in ["?", "#", "?a=b&c=", "/x?next=https://", "/x?a@b/", "#("] {
        urls.extend(["", "/", "@x", "?", ")"].map(|a| format!("wss://host{b}{MARK}{a}")));
    }
    let r = Redactor::new();
    let mut wrong = Vec::new();
    for url in &urls {
        for before in around {
            for after in around {
                let text = [before, url, after].concat();
                let once = r.redact(&text);
                let twice = r.redact(&once);
                if once.contains(MARK) || twice != once {
                    wrong.push(format!("{text}: {once}, then {twice}"));
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of them:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(20)].join("\n")
    );
}

// What hides a part must not open another to what hides the rest, whichever is found first: each part next to each.
#[test]
fn what_is_hidden_twice_is_the_same_whatever_is_side_by_side() {
    let parts = [
        "password=",
        "Cookie: ",
        "\"token\":",
        "Bearer ",
        "https://u:",
        "pw@h/a",
        "?q=1",
        "told-one",
        "one two",
        "\"",
        "'",
        "\\\"",
        " x ",
        "\n",
        ";",
        "…",
    ];
    let r = Redactor::new();
    for s in ["told-one", "one two", "password"] {
        r.add_secret(s);
    }
    let mut wrong = Vec::new();
    for a in parts {
        for b in parts {
            for c in parts {
                for d in parts {
                    let text = [a, b, c, d].concat();
                    let once = r.redact(&text);
                    let twice = r.redact(&once);
                    if twice != once {
                        wrong.push(format!("{text:?}: {once:?}, then {twice:?}"));
                    }
                }
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of them:\n{}",
        wrong.len(),
        wrong[..wrong.len().min(20)].join("\n")
    );
}

// A line is hidden before it is cut, so a long one must take no longer than its length has it take. Secrets that start
// alike are compared one after another, so there are only 100: 1000 took 12 s on Windows, not optimized and beside other
// tests.
#[test]
fn a_long_line_of_what_looks_like_secrets_is_done_soon() {
    let r = Redactor::new();
    for i in 0..100 {
        r.add_secret(&format!("told-secret-{i}"));
    }
    for part in [
        "Bearer.",
        "Bearer ",
        "Bearer \"",
        "'cookie: a",
        "'cookie: a'",
        "password=\"",
        "token:",
        "token: ",
        "token=\\'",
        "cookie: ",
        "Bearer token: ",
        "http://",
        "http://a?",
        "https://a@",
        "\\\"token\\\":",
        "told-secret-",
        "eyJa.",
        "ya29.",
    ] {
        let text = part.repeat(300_000 / part.len());
        let started = Instant::now();
        r.redact(&text);
        let took = started.elapsed();
        assert!(took < Duration::from_secs(10), "{part}: {took:?}");
    }
}
