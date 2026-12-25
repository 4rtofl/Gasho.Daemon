// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// G2RUSL in a session (4rtofl/Gasho.Daemon#410), with the crate's own fixtures (g2rusl/fixtures).
use std::path::{Path, PathBuf};

use g2rusl::catalog::{Function, GITHUB, PARTS, SESSION};
use g2rusl::{Level, limits};
use gasho_protocol::{TranscriptBlock, TranscriptEntry, TranscriptEntryRole};
use serde_json::{Value, json};

use super::cards::{assistant_for_tests, is_check, tickets};
use super::check::{MAX_WORDS, answer, check};
use super::guide::{EXAMPLES, figure_of, guide};
use super::simplify::{TOLD, note, without_note};
use super::{CHECK, Cards, GUIDE, RULE_TEXT, line_of, placed};

/// A short text, and one of more than 2,000 characters: both pass.
pub(crate) const CHOOSE: &str = include_str!("../../../g2rusl/fixtures/good/choose.g2");
pub(crate) const BIKE: &str = include_str!("../../../g2rusl/fixtures/good/bike.g2");

/// What the agent says when it places the card of `source`.
pub(crate) fn reply(source: &str) -> String {
    format!("結論です。\n\n{}\n\n以上です。", line_of(source))
}

/// The cards of an entry's first text.
pub(crate) fn cards_of(e: &TranscriptEntry) -> Vec<(String, String)> {
    e.blocks
        .iter()
        .find_map(|b| match b {
            TranscriptBlock::Text { cards, .. } => Some(cards.iter().flatten()),
            _ => None,
        })
        .into_iter()
        .flatten()
        .map(|c| (c.source.clone(), c.words.clone()))
        .collect()
}

fn fixtures(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../g2rusl/fixtures")
        .join(name)
}

fn text(s: &str) -> TranscriptBlock {
    TranscriptBlock::Text {
        text: s.into(),
        cards: None,
    }
}

/// The cards `cards` gives a reply of `said`.
fn attached(cards: &mut Cards, said: &str) -> Vec<(String, String)> {
    let mut entries = [assistant_for_tests(vec![text(said)])];
    cards.attach(&mut entries);
    cards_of(&entries[0])
}

// ---- g2_guide ----

#[test]
fn the_guide_has_every_part_attribute_function_and_limit_of_the_crate_and_its_examples_pass() {
    let guide = guide();
    for p in PARTS {
        let line = guide
            .lines()
            .find(|l| l.starts_with(&format!("- <{}> ", p.name)))
            .unwrap_or_else(|| panic!("{} is not in the guide", p.name));
        for a in p.attributes() {
            let own = line.contains(&format!("{}: ", a.name)) || line.contains(&format!("{}*: ", a.name));
            let shared = guide
                .lines()
                .any(|l| l.starts_with("- 共通の属性：") && l.contains(&format!("{}: ", a.name)));
            assert!(own || shared, "{} of {}: {line}", a.name, p.name);
        }
    }
    for f in Function::NAMES {
        assert!(guide.contains(&format!("{f}(")), "{f}");
    }
    for (name, _) in GITHUB.iter().chain(SESSION) {
        assert!(guide.contains(&format!("{name}（")), "{name}");
    }
    for n in [limits::SOURCE / 1024, limits::NODES, limits::SENDS, limits::NOTES] {
        assert!(guide.contains(&n.to_string()), "{n}");
    }
    // The figures' shapes are visual_guide's.
    for p in PARTS.iter().filter(|p| p.group == g2rusl::catalog::Group::Figure) {
        let e = figure_of(p.name).unwrap_or_else(|| panic!("{} is no figure of gasho-ui", p.name));
        assert!(guide.contains(e.shape), "{}", p.name);
    }
    for example in EXAMPLES {
        assert!(guide.contains(example.trim_end()));
        assert!(check(example).is_ok(), "{example}");
    }
}

/// What the crate refuses or does while the card is used is said before the text is written, and as it does it.
#[test]
fn the_guide_says_what_cannot_be_sent_how_far_a_range_goes_and_what_a_checklist_keeps() {
    let guide = guide();
    let line = |has: &[&str]| guide.lines().any(|l| has.iter().all(|h| l.contains(h)));
    assert!(g2rusl::refused_send("!ls").is_some());
    assert!(line(&["Send", "「!」で始まる文は送れない", "シェルのコマンド"]));
    assert!(line(&["Slider", "Step", "9,007,199,254,740,991"]));
    assert_eq!(limits::RANGE, 9_007_199_254_740_991.0);
    assert!(line(&["Checklist", "消えた項目だけ"]));
}

#[test]
fn the_rule_says_when_and_in_what_order_and_leaves_the_language_to_the_guide() {
    for said in [GUIDE, CHECK, "[g2:", "ToolSearch", "1 枚だけ"] {
        assert!(RULE_TEXT.contains(said), "{said}");
    }
    assert!(RULE_TEXT.chars().count() < 700, "{}", RULE_TEXT.chars().count());
    assert!(!RULE_TEXT.contains("<Card"));
}

// ---- g2_check ----

#[test]
fn every_right_text_of_the_crate_gets_its_ticket_and_its_words() {
    let mut n = 0;
    for file in std::fs::read_dir(fixtures("good")).unwrap() {
        let file = file.unwrap().path();
        if file.extension().is_none_or(|e| e != "g2") {
            continue;
        }
        let source = std::fs::read_to_string(&file).unwrap();
        let (said, told) = answer(&source);
        assert_eq!(told["ok"], true, "{}: {said}", file.display());
        assert_eq!(told["ticket"], json!(g2rusl::ticket(&source)));
        assert!(said.contains(&placed(told["ticket"].as_str().unwrap())), "{said}");
        let words = told["words"].as_str().unwrap();
        assert!(!words.trim().is_empty() && words.chars().count() <= MAX_WORDS + 20);
        assert!(said.contains(words));
        n += 1;
    }
    assert!(n >= 10, "{n}");
}

#[test]
fn a_wrong_text_gets_the_line_and_column_of_what_is_wrong_how_to_put_it_right_and_no_ticket() {
    let bad: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(fixtures("bad.json")).unwrap()).unwrap();
    let mut n = 0;
    for case in &bad {
        let source = case["source"].as_str().unwrap();
        let errors: Vec<_> = g2rusl::check(source)
            .diagnostics
            .into_iter()
            .filter(|d| d.level == Level::Error)
            .collect();
        if errors.is_empty() {
            continue;
        }
        n += 1;
        let (said, told) = answer(source);
        assert_eq!(told["ok"], false, "{}", case["name"]);
        assert!(told.get("ticket").is_none() && !said.contains("[g2:"), "{said}");
        for d in &errors {
            assert!(said.contains(&d.report()), "{}: {said}", case["name"]);
            assert!(said.contains(&format!("{}:{}", d.line, d.column)) && said.contains(&d.hint));
        }
        assert_eq!(told["diagnostics"][0]["line"], json!(errors[0].line));
    }
    assert!(n >= 50, "{n}");
}

/// 4rtofl/Gasho.Epic#1460: what is sent goes to a session as the person's input, which runs one with "!" in the shell.
#[test]
fn a_text_that_sends_a_command_for_the_shell_is_told_and_gets_no_ticket() {
    for sent in ["\"!ls\"", "{\"!\" + \"ls\"}"] {
        let (said, told) = answer(&format!(
            "<Card title=\"t\">\n  <Send text={sent}>送る</Send>\n</Card>\n"
        ));
        assert_eq!(told["ok"], false, "{said}");
        assert_eq!(
            (&told["diagnostics"][0]["code"], &told["diagnostics"][0]["line"]),
            (&json!("D21"), &json!(2))
        );
        assert!(!said.contains("[g2:"), "{said}");
    }
}

/// A text that the crate stops reading is an answer as any other: soon, and an error.
#[test]
fn a_text_that_cannot_be_read_to_its_end_is_told_as_an_error_and_soon() {
    let start = std::time::Instant::now();
    for times in [25, 39, 1_000] {
        let (said, told) = answer(&format!("{}<A>", "<A x={/*}*/()=>".repeat(times)));
        assert_eq!(told["ok"], false, "{said}");
        assert!(told.get("ticket").is_none() && !said.contains("[g2:"), "{said}");
        assert_eq!(told["diagnostics"][0]["level"], "error", "{said}");
    }
    // Each `{ }` is wrong at its end, and is gone over to there: more than is read (limits::READING).
    let mut nested = format!("<Text>{}</Text>", "a".repeat(30_000));
    for _ in 0..35 {
        nested = format!("<A x={{()=>{nested} b}}/>");
    }
    let (said, told) = answer(&format!("<Card title=\"t\">{nested}</Card>"));
    assert_eq!(told["ok"], false, "{said}");
    let codes: Vec<&Value> = told["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| &d["code"])
        .collect();
    assert!(codes.contains(&&json!("D09")), "{said}");
    assert!(
        start.elapsed() < std::time::Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
}

/// Four numbers with a source: enough for a figure without a warning.
const BARS: &str = r#"[{ label: "月", n: 1 }, { label: "火", n: 2 }, { label: "水", n: 3 }, { label: "木", n: 4 }]"#;

#[test]
fn what_is_wrong_in_a_figure_is_told_at_its_tag_and_attribute_in_the_text() {
    let good = format!(r#"<BarChart title="上" series={{[{{ key: "n", label: "件" }}]}} data={{{BARS}}} />"#);
    let twice = format!(
        r#"<BarChart title="下" series={{[{{ key: "n", label: "件" }}, {{ key: "n", label: "本" }}]}} data={{{BARS}}} />"#
    );
    let source = format!("<Card title=\"件数\" source=\"見本の数\">\n  {good}\n  {twice}\n</Card>\n");
    let found = check(&source).unwrap_err();
    let wrong: Vec<_> = found.iter().filter(|d| d.level == Level::Error).collect();
    assert_eq!(wrong.len(), 1, "{found:?}");
    let column = 3 + twice.chars().take_while(|c| *c != 's').count();
    assert_eq!(
        (wrong[0].code, wrong[0].line, wrong[0].column),
        ("F01", 3, column as u32)
    );
    assert!(wrong[0].message.contains("series[1].key"), "{}", wrong[0].message);
    assert!(wrong[0].hint.contains("\"series\""), "{}", wrong[0].hint);
    let (said, told) = answer(&source);
    assert!(told["ok"] == false && said.contains(&format!("3:{column}")), "{said}");

    // The card says the title and the source: a figure without its own is not warned of. A warning keeps the ticket.
    let untitled = good.replace(r#"title="上" "#, "");
    let source = format!("<Card title=\"件数\" source=\"見本の数\">\n  {untitled}\n</Card>\n");
    assert_eq!(check(&source).unwrap().found, []);
    // A figure alone has no card to say what it is.
    let alone = untitled.replace("<BarChart ", "<BarChart source=\"見本の数\" ");
    assert_eq!(
        check(&alone).unwrap().found.iter().map(|d| d.code).collect::<Vec<_>>(),
        ["F02"]
    );
    let negative = source.replace("n: 4 }", r#"n: 4 }, { label: "金", n: 0 - 4 }"#);
    let passed = check(&negative).unwrap();
    assert_eq!(passed.found.iter().map(|d| d.code).collect::<Vec<_>>(), ["F02"]);
}

/// Comments, and strings in either quote, are gone over on the way to the attribute.
#[test]
fn what_is_wrong_in_a_figure_is_told_at_its_attribute_past_comments_and_strings() {
    for before in [
        r#"title={/* } " */ "下"}"#,
        "title={// }\n    \"下\"}",
        "title='a > b'",
        "/* > series */ title=\"下\"",
        "title=\"下\" // > series\n   ",
    ] {
        let source = format!(
            "<Card title=\"件数\" source=\"見本の数\">\n  <BarChart {before} series={{[{{ key: \"n\", label: \"件\" }}, {{ key: \"n\", label: \"本\" }}]}} data={{{BARS}}} />\n</Card>\n"
        );
        let at = source.find("series={").unwrap();
        let line = 1 + source[..at].matches('\n').count();
        let column = 1 + source[..at].rsplit('\n').next().unwrap().chars().count();
        let found = check(&source).unwrap_err();
        assert_eq!(
            found
                .iter()
                .map(|d| (d.code, d.line as usize, d.column as usize))
                .collect::<Vec<_>>(),
            [("F01", line, column)],
            "{before}: {found:?}"
        );
    }
}

// ---- the cards of a reply ----

#[test]
fn a_ticket_is_read_from_a_line_of_its_own_out_of_code() {
    let said = "前\n\n  [g2:abc123]  \n[g2:abc123]\n文の中の [g2:zzzzz1] は数えない\n```\n[g2:zzzzz2]\n```\n~~~~md\n```\n[g2:zzzzz3]\n~~~~\n[g2:ABC123]\n[g2:abc12]\n[g2:0a0a0a]";
    assert_eq!(tickets(said), ["abc123", "0a0a0a"]);
    assert!(tickets("札はありません").is_empty());
    // Code closed in its own line opens nothing; a fence of tildes may have a backtick after it.
    assert_eq!(tickets("```foo``` を使います\n[g2:abc123]"), ["abc123"]);
    assert_eq!(tickets("```rust\n[g2:abc123]\n```\n[g2:0a0a0a]"), ["0a0a0a"]);
    assert!(tickets("~~~ `md`\n[g2:abc123]\n~~~").is_empty());
}

#[test]
fn a_reply_gets_the_whole_text_its_session_passed_and_nothing_for_another_ticket() {
    let mut own = Cards::default();
    own.called("c1", Some(&json!({ "source": BIKE })));
    // Not before the check has ended.
    assert_eq!(attached(&mut own, &reply(BIKE)), []);
    own.answered("c1", false);
    let got = attached(&mut own, &reply(BIKE));
    assert!(BIKE.chars().count() > 2000);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].0, BIKE);
    assert_eq!(got[0].1, check(BIKE).unwrap().words);

    // Another session's ticket, and one of no text.
    assert_eq!(attached(&mut own, &reply(CHOOSE)), []);
    assert_eq!(attached(&mut Cards::default(), &reply(BIKE)), []);
    assert_eq!(attached(&mut own, "[g2:zzzzzz]"), []);
    // A text that did not pass, and a call that failed.
    let wrong = "<Card title=\"t\">{none}</Card>";
    own.add(wrong.into());
    assert!(check(wrong).is_err());
    assert_eq!(attached(&mut own, &reply(wrong)), []);
    own.called("c2", Some(&json!({ "source": CHOOSE })));
    own.answered("c2", true);
    assert_eq!(attached(&mut own, &reply(CHOOSE)), []);
}

#[test]
fn only_the_agents_own_words_get_cards() {
    let mut own = Cards::default();
    own.add(CHOOSE.into());
    let said = assistant_for_tests(vec![text(&reply(CHOOSE))]);
    let user = TranscriptEntry {
        role: TranscriptEntryRole::User,
        ..said.clone()
    };
    let aside = TranscriptEntry {
        is_sidechain: Some(true),
        ..said.clone()
    };
    let mut entries = [user, aside, said];
    own.attach(&mut entries);
    let got: Vec<usize> = entries.iter().map(|e| cards_of(e).len()).collect();
    assert_eq!(got, [0, 0, 1]);
}

#[test]
fn a_call_may_be_told_before_its_input_and_the_texts_are_kept_with_the_session() {
    let mut own = Cards::default();
    own.called("c1", None);
    own.called("c1", Some(&json!({ "source": CHOOSE })));
    own.called("c1", Some(&Value::Null));
    own.answered("c1", false);
    own.called("c2", Some(&json!({ "source": BIKE })));
    let mut again: Cards = serde_json::from_value(serde_json::to_value(&own).unwrap()).unwrap();
    again.answered("c2", false);
    assert_eq!(attached(&mut again, &reply(CHOOSE)).len(), 1);
    assert_eq!(attached(&mut again, &reply(BIKE)).len(), 1);
    // The record read again gives the older ones.
    let mut later = Cards::default();
    later.add(BIKE.into());
    later.add_older(own);
    assert_eq!(
        attached(&mut later, &format!("{}\n{}", reply(BIKE), reply(CHOOSE))).len(),
        2
    );
}

#[test]
fn a_reply_has_four_cards_at_most_and_a_session_its_latest_200_texts() {
    let made = |i: usize| CHOOSE.replace("この案で進める", &format!("案 {i} で進める"));
    let mut own = Cards::default();
    for i in 0..201 {
        own.add(made(i));
    }
    assert_eq!(attached(&mut own, &reply(&made(0))), []);
    let six: Vec<String> = (1..7).map(|i| reply(&made(i))).collect();
    let got = attached(&mut own, &six.join("\n"));
    assert_eq!(
        got.iter().map(|c| c.0.clone()).collect::<Vec<_>>(),
        [1, 2, 3, 4].map(made)
    );
}

#[test]
fn only_gashos_own_check_is_one() {
    assert!(is_check("mcp__gasho__g2_check"));
    for other in [
        "mcp__other__g2_check",
        "g2_check",
        "mcp__gasho__g2_guide",
        "mcp__gasho__g2_check2",
    ] {
        assert!(!is_check(other), "{other}");
    }
}

// ---- 「回答を簡略化」 ----

#[test]
fn the_note_is_taken_off_a_message_wherever_it_is() {
    let note = note();
    assert!(note.contains(TOLD));
    assert_eq!(without_note(&format!("発言\n\n{note}")), "発言");
    assert_eq!(without_note(&format!("発言{note}")), "発言");
    assert_eq!(without_note(&note), "");
    assert_eq!(
        without_note(&format!("一つめ\n{note}\n二つめ\n{note}")),
        "一つめ\n\n二つめ"
    );
    assert_eq!(without_note("  そのまま \n"), "  そのまま \n");
}
