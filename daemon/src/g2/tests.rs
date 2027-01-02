// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// G2RUSL in a session (4rtofl/Gasho.Daemon#410), with the crate's own fixtures (g2rusl/fixtures).
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use g2rusl::catalog::{Function, GITHUB, Holds, PARTS, SESSION, Within};
use g2rusl::tree::Part;
use g2rusl::{Level, Now, limits};
use gasho_protocol::{TranscriptBlock, TranscriptEntry, TranscriptEntryRole};
use serde_json::{Value, json};

use super::cards::{Order, assistant_for_tests, is_check, tickets};
use super::check::{MAX_WORDS, answer, check, remembered};
use super::guide::{ALL, EXAMPLES, TOPICS, figure_of, guide, read};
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

/// What g2_guide says of each topic, by its name.
fn topics() -> Vec<(&'static str, String)> {
    TOPICS.iter().map(|t| (t.name, read(Some(t.name)))).collect()
}

/// Whether `said` has the list of what `about` may be.
fn lists_the_topics(said: &str) -> bool {
    TOPICS.iter().map(|t| t.name).chain([ALL]).all(|name| {
        said.lines()
            .any(|l| l.starts_with(&format!("- {name}：")) && l.chars().count() > 10)
    })
}

#[test]
fn the_guide_without_about_is_short_and_lists_the_topics() {
    let short = read(None);
    let length = short.chars().count();
    assert!(length <= 7_000, "{length}");
    assert!(lists_the_topics(&short), "{short}");
    assert_eq!(
        TOPICS.iter().map(|t| t.name).chain([ALL]).collect::<Vec<_>>(),
        ["絵", "立体", "音", "live", "図", "すべて"]
    );
    for heading in ["宣言", "式", "関数", "上限", "決まり", "例"] {
        assert!(short.lines().any(|l| l == format!("## {heading}")), "{heading}");
    }
    for part in ["Card", "Slider", "Send", "Each", "If"] {
        assert!(short.contains(&format!("- <{part}> ")), "{part}");
    }
    // `live` is named, and what it gives is left to its topic.
    for source in ["github(", "session()", "clock(", "sound()"] {
        assert!(short.contains(source), "{source}");
    }
    assert!(!short.contains("checksDone（"));
    for nothing in ["", "  ", "、", "\u{3000}"] {
        assert_eq!(read(Some(nothing)), short, "{nothing:?}");
    }
}

#[test]
fn every_part_function_and_line_of_the_whole_guide_is_in_the_short_one_or_in_a_topic() {
    let (whole, short, topics) = (guide(), read(None), topics());
    let said = |line: &str| {
        std::iter::once(&short)
            .chain(topics.iter().map(|(_, t)| t))
            .any(|t| t.lines().any(|l| l == line))
    };
    for p in PARTS {
        let line = whole
            .lines()
            .find(|l| l.starts_with(&format!("- <{}> ", p.name)))
            .unwrap_or_else(|| panic!("{} is not in the guide", p.name));
        assert!(said(line), "{line}");
    }
    for f in Function::NAMES {
        assert!(
            short.contains(&format!("{f}(")) || topics.iter().any(|(_, t)| t.contains(&format!("{f}("))),
            "{f}"
        );
    }
    let (written, _) = whole.split_once("\n## 例\n").expect("the examples");
    for line in written.lines() {
        assert!(said(line), "{line}");
    }
}

#[test]
fn all_is_the_whole_guide() {
    assert_eq!(read(Some("すべて")), guide());
    assert_eq!(read(Some("絵、すべて")), guide());
}

#[test]
fn a_topic_that_is_not_there_is_said_with_the_list_of_those_that_are() {
    for unknown in ["地図", "Canvas", "絵 立体"] {
        let said = read(Some(unknown));
        assert!(said.contains(&format!("「{unknown}」")), "{said}");
        assert!(lists_the_topics(&said), "{said}");
        assert!(!said.contains("- <"), "{said}");
    }
    // Those that are there are still told.
    let said = read(Some("地図、音"));
    assert!(said.contains("「地図」") && !said.contains("「音」"), "{said}");
    assert!(lists_the_topics(&said) && said.contains("- <Note> "), "{said}");
}

#[test]
fn several_topics_are_told_at_once_however_they_are_written() {
    let both = read(Some("絵、立体"));
    for part in ["- <Canvas> ", "- <Plot> ", "- <Scene> "] {
        assert!(both.contains(part), "{part}");
    }
    assert!(!both.contains("- <Note> "));
    for same in ["絵,立体", "絵・立体", " 絵 、 立体 ", "絵、立体、絵", "立体、絵"] {
        assert_eq!(read(Some(same)), both, "{same}");
    }
    assert_eq!(read(Some(" LIVE ")), read(Some("live")));
    // What moves a drawing is told with it, and once.
    for topic in ["絵", "立体", "絵、立体、live"] {
        assert_eq!(read(Some(topic)).matches("- clock(速さ)：").count(), 1, "{topic}");
    }
    assert!(read(Some("音")).contains("- sound()："));
}

#[test]
fn the_examples_of_the_short_guide_and_of_each_topic_pass() {
    let short = read(None);
    assert!(short.contains(CHOOSE.trim_end()));
    assert_eq!(answer(CHOOSE).1["ok"], true);
    for t in &TOPICS {
        assert!(read(Some(t.name)).contains(t.example.trim_end()), "{}", t.name);
        let (said, told) = answer(t.example);
        assert_eq!(told["ok"], true, "{}: {said}", t.name);
    }
}

/// What the crate refuses or does while the card is used is said before the text is written, and as it does it.
#[test]
fn the_guide_says_what_cannot_be_sent_how_far_a_range_goes_and_what_a_checklist_keeps() {
    let guide = guide();
    let line = |has: &[&str]| guide.lines().any(|l| has.iter().all(|h| l.contains(h)));
    assert!(line(&["Send", "「!」か「/」で始まる文は送れない", "/clear", "/home/"]));
    assert!(line(&["Send", "「@」で始まる言葉", "@src/main.rs"]));
    for (sent, refused) in [
        ("!ls", true),
        ("/clear", true),
        ("/home/me/a.txt を読む", false),
        ("案は @src/main.rs", true),
        ("案は src/main.rs", false),
    ] {
        assert_eq!(g2rusl::refused_send(sent).is_some(), refused, "{sent}");
    }
    assert!(line(&["Slider", "Step", "9,007,199,254,740,991"]));
    assert_eq!(limits::RANGE, 9_007_199_254_740_991.0);
    assert!(line(&["Checklist", "消えた項目だけ"]));
    let sizes = guide
        .lines()
        .find(|l| l.starts_with("文 "))
        .expect("the line on the limits");
    for said in [
        format!(
            "くり返しと、1 つの部品の選択肢と、Plot の線はそれぞれ {}",
            limits::ITEMS
        ),
        format!("関数の引数 {} 個", limits::PARAMETERS),
        format!("絵と立体の高さは幅の {} 倍", limits::TALL),
    ] {
        assert!(sizes.contains(&said), "{said}: {sizes}");
    }
    for (inner, more) in [
        ("<Select bind={n} label=\"番号\">@</Select>", "<Option value={i} />"),
        ("<Plot label=\"線\">@</Plot>", "<Series points={[{ x: 1, y: 2 }]} />"),
    ] {
        // Two repetitions, neither of them too long by itself.
        let each =
            |from: usize, count: usize| format!("<Each of={{range({from}, {})}} as=\"i\">{more}</Each>", from + count);
        let left_out = |second: usize| {
            let both = each(0, limits::ITEMS - 1) + &each(limits::ITEMS - 1, second);
            let source = format!(
                "state n = 0\n<Card title=\"t\">{}<Text>{{n}}</Text></Card>",
                inner.replace('@', &both)
            );
            let program = g2rusl::check(&source).program.expect(inner);
            let tree = program.run(&mut program.start(), &Now::default()).expect("a tree");
            tree.nodes
                .iter()
                .find_map(|n| match &n.part {
                    Part::Select(p) => Some(p.omitted),
                    Part::Plot(p) => Some(p.omitted),
                    _ => None,
                })
                .expect(inner)
        };
        assert_eq!((left_out(1), left_out(2)), (0, 1), "{inner}");
    }
}

/// `inner` in the part `name`, that part where it may be. What else the parts need is left out.
fn inside(name: &str, inner: &str) -> String {
    let own = format!("<{name}>{inner}</{name}>");
    match g2rusl::catalog::find(name).unwrap().within {
        Within::Root => own,
        Within::Canvas => inside("Canvas", &own),
        Within::Scene => inside("Scene", &own),
        Within::Only(of) => inside(of[0], &own),
        _ => inside("Card", &own),
    }
}

#[test]
fn the_guide_says_where_a_repetition_and_a_condition_may_be_as_the_check_has_it() {
    let guide = guide();
    let holders: Vec<&str> = PARTS
        .iter()
        .filter(|p| p.within != Within::Anywhere && !matches!(p.holds, Holds::Nothing | Holds::Words))
        .map(|p| p.name)
        .collect();
    assert!(holders.len() > 10, "{holders:?}");
    for (name, tag) in [("Each", "<Each of={[1]} as=\"p\" />"), ("If", "<If test={true} />")] {
        let start = format!("- <{name}> を置ける所：");
        let line = guide.lines().find(|l| l.starts_with(&start)).expect(name);
        let except: Vec<&str> = line
            .split_once('（')
            .and_then(|(_, rest)| rest.split_once(" の中には置けない"))
            .map_or_else(Vec::new, |(names, _)| names.split('・').collect());
        for holder in &holders {
            let refused = format!("<{holder}> の中に <{name}> は置けません");
            let found = g2rusl::check(&inside(holder, tag)).diagnostics;
            assert_eq!(
                found.iter().any(|d| d.message.contains(&refused)),
                except.contains(holder),
                "{line}: {found:?}"
            );
        }
    }
}

/// What the guide writes as an example in a sentence, put in a text: its words replaced, and the text around it (`@`
/// is where it goes).
#[test]
fn what_the_guide_writes_in_its_sentences_passes_as_it_is() {
    type Case = (&'static str, &'static [(&'static str, &'static str)], &'static str);
    let cases: [Case; 15] = [
        (
            "<Text>合わせて {count(slow)} 本です。</Text>",
            &[],
            "data slow = [1, 2]\n<Card title=\"t\">@</Card>",
        ),
        (
            "<Each of={並び} as=\"p\">…</Each>",
            &[("並び", "[1, 2]"), ("…", "<Text>{p_index} {p}</Text>")],
            "<Card title=\"t\">@</Card>",
        ),
        (
            "<If test={条件}>…</If>",
            &[("条件", "n > 1"), ("…", "<Text>多い</Text>")],
            "data n = 2\n<Card title=\"t\">@</Card>",
        ),
        (
            "`文 ${式}`",
            &[("式", "n")],
            "data n = 2\n<Card title=\"t\"><Text>{@}</Text></Card>",
        ),
        (
            ".filter(x => 条件)",
            &[("条件", "x > 1")],
            "data all = [1, 2]\n<Card title=\"t\"><Text>{count(all@)}</Text></Card>",
        ),
        (
            ".map((x, i) => 値)",
            &[("値", "x + i")],
            "data all = [1, 2]\n<Card title=\"t\"><Text>{sum(all@)}</Text></Card>",
        ),
        (
            "let gear = (x, n) => <Group x={x}>…</Group>",
            &[("…", "<Label x={0} y={20}>{n}</Label>")],
            "@\n<Card title=\"t\"><Canvas width={400} height={100} label=\"l\">{gear(100, 12)}</Canvas></Card>",
        ),
        (
            "{gear(100, 12)}",
            &[],
            "let gear = (x, n) => <Label x={x} y={20}>{n}</Label>\n<Card title=\"t\"><Canvas width={400} height={100} label=\"l\">@</Canvas></Card>",
        ),
        (
            "range(0, 回数).scan(初めの値, (前, i) => 次の値)",
            &[("回数", "3"), ("初めの値", "1"), ("前", "p"), ("次の値", "p * 2 + i")],
            "<Card title=\"t\"><Text>{sum(@)}</Text></Card>",
        ),
        (
            "live t = clock(moving ? 1 : 0)",
            &[],
            "state moving = false\n@\n<Card title=\"t\"><Play bind={moving} label=\"動かす\" /><Canvas width={400} height={100} label=\"l\"><Circle x={100 + t} y={50} r={10} /></Canvas></Card>",
        ),
        (
            "<Each of={groups} as=\"g\"><Checklist bind={picks} label={g.name}>…</Checklist></Each>",
            &[("…", "<Each of={g.items} as=\"x\"><Option value={x} /></Each>")],
            "data groups = [{ name: \"画面\", items: [\"a\", \"b\"] }, { name: \"API\", items: [\"c\", \"d\"] }]\nstate picks = []\n<Card title=\"t\">@<Send text={`直すもの：${join(picks)}`}>送る</Send></Card>",
        ),
        (
            "stats={[ … ]}",
            &[("…", "{ label: \"件\", value: 3 }")],
            "<Card title=\"t\" source=\"見本\"><StatCard @ /></Card>",
        ),
        (
            "<Text style=\"small\">",
            &[],
            "<Card title=\"t\">@合計 = 1 + 2</Text></Card>",
        ),
        (
            "state port = \"8080\"",
            &[],
            "@\n<Card title=\"t\"><Field bind={port} label=\"ポート\" kind=\"text\" /><Send text={`ポートは ${port}`}>送る</Send></Card>",
        ),
        (
            "<Field bind={port} label=\"ポート\" kind=\"text\" />",
            &[],
            "state port = \"8080\"\n<Card title=\"t\">@<Send text={`ポートは ${port}`}>送る</Send></Card>",
        ),
    ];
    let guide = guide();
    for (written, with, around) in cases {
        assert!(guide.contains(written), "{written}");
        let snippet = with
            .iter()
            .fold(written.to_string(), |s, (from, to)| s.replace(from, to));
        let source = around.replace('@', &snippet);
        let found = check(&source);
        assert!(found.is_ok(), "{source}\n{found:?}");
    }
}

/// What the guide says is wrong is what the check refuses.
#[test]
fn what_the_guide_says_cannot_be_written_is_an_error() {
    const TWO: &str = "<Option value=\"a\" /><Option value=\"b\" />";
    let choice = |options: &str, after: &str| {
        format!("state n = \"\"\n<Card title=\"t\"><Choice bind={{n}} label=\"案\">{options}</Choice>{after}</Card>")
    };
    let card = |inner: &str| format!("<Card title=\"t\">{inner}</Card>");
    let bound = |first: &str, input: &str| {
        format!("state n = {first}\n<Card title=\"t\">{input}<Send text={{`値は ${{n}}`}}>送る</Send></Card>")
    };
    let slider = "<Slider bind={n} label=\"量\" min={0} max={9} />";
    let step = "<Step bind={n} label=\"番号\" min={0} max={9} />";
    let select = format!("<Select bind={{n}} label=\"案\">{TWO}</Select>");
    let names: Vec<String> = (0..=limits::PARAMETERS).map(|i| format!("p{i}")).collect();
    let guide = guide();
    for (said, source, code) in [
        (
            "Choice は 2〜5 個",
            choice("<Option value=\"a\" />", "<Send text={n}>送る</Send>"),
            "D03",
        ),
        (
            "描いたあとの数",
            choice(
                "<Each of={range(0, 6)} as=\"i\"><Option value={`案 ${i}`} /></Each>",
                "<Send text={n}>送る</Send>",
            ),
            "D03",
        ),
        ("つなぐ state には値が要る", bound("null", &select), "T10"),
        ("初めの値は、選択肢か範囲の中にする", bound("\"c\"", &select), "D03"),
        ("初めの値は、選択肢か範囲の中にする", bound("20", slider), "D02"),
        ("同じ state につなげる入力は 1 つ", bound("1", &format!("{slider}{step}")), "T10"),
        (
            "同じ state につなげる入力は 1 つ",
            bound("1", &format!("<Each of={{[1, 2]}} as=\"i\">{slider}</Each>")),
            "T10",
        ),
        (
            "関数の引数",
            format!(
                "let f = ({}) => p0\n<Card title=\"t\"><Text>{{f({})}}</Text></Card>",
                names.join(", "),
                vec!["1"; names.len()].join(", ")
            ),
            "D09",
        ),
        (
            "絵と立体の高さ",
            card("<Canvas width={100} height={501} label=\"絵\"><Circle x={9} y={9} r={9} /></Canvas>"),
            "D02",
        ),
        (
            "「@」で始まる言葉",
            card("<Send text=\"案は @src/main.rs\">送る</Send>"),
            "D21",
        ),
        (
            "主の Send は 1 つ",
            card("<Send text=\"はい\">はい</Send><Send text=\"いいえ\">いいえ</Send>"),
            "D04",
        ),
        (
            "引いて送る形になる。1 枚に 1 つ",
            card("<Send text=\"はい\" starts>はい</Send><Send text=\"いいえ\" style=\"secondary\" starts>いいえ</Send>"),
            "D04",
        ),
        ("どちらも無いと誤りになる", choice(TWO, ""), "D10"),
        ("Link は https だけ", card("<Link href=\"http://a.b\">x</Link>"), "D05"),
        (
            "Sound の bind は false から始まる state",
            "state p = true\n<Card title=\"t\"><Sound bind={p} label=\"音\"><Note pitch=\"C4\" length={1} /></Sound></Card>"
                .into(),
            "D17",
        ),
        ("className は書けない", card("<Text className=\"a\">x</Text>"), "T09"),
        ("イベント（onClick など）", card("<Text onClick=\"a\">x</Text>"), "T09"),
        ("「!」か「/」で始まる文は送れない", card("<Send text=\"!ls\">送る</Send>"), "D21"),
        ("「!」か「/」で始まる文は送れない", card("<Send text=\"/clear\">送る</Send>"), "D21"),
    ] {
        assert!(guide.contains(said), "{said}");
        let found = check(&source).unwrap_err();
        assert!(
            found.iter().any(|d| d.level == Level::Error && d.code == code),
            "{source}\n{found:?}"
        );
    }
}

/// A number in a text is written to be read, in what is sent as well: one that is to stay as it is, is a text.
#[test]
fn the_guide_says_how_a_number_is_written_in_a_text_and_what_keeps_its_digits() {
    let guide = guide();
    let source = "state port = \"8080\"\ndata many = 1234567\ndata fine = 3.14159\n<Card title=\"t\"><Field bind={port} label=\"ポート\" kind=\"text\" /><Send text={`${many}・${fine}・${port}`}>送る</Send></Card>";
    let program = g2rusl::check(source).program.expect("a right text");
    let tree = program.run(&mut program.start(), &Now::default()).expect("a tree");
    let sent: Vec<&str> = tree
        .nodes
        .iter()
        .filter_map(|n| match &n.part {
            Part::Send(s) => Some(&*s.text),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["1,234,567・3.14・8080"]);
    let line = guide
        .lines()
        .find(|l| l.contains("桁区切り") && l.contains("Send"))
        .expect("the line on numbers");
    for said in [
        "1234567 は 1,234,567",
        "3.14159 は 3.14",
        "ID",
        "ポート番号",
        "文字列の state",
    ] {
        assert!(line.contains(said), "{said}: {line}");
    }
}

/// Where `said` is in the rule.
fn at(said: &str) -> usize {
    RULE_TEXT
        .find(said)
        .unwrap_or_else(|| panic!("no {said:?}: {RULE_TEXT}"))
}

/// 4rtofl/Gasho.Epic#2226: it tells to place a card, and when by examples, not that one may be placed.
#[test]
fn the_rule_tells_to_place_a_card_and_gives_examples_of_when() {
    assert!(at("1 枚だけ置く。") < at("(a) "), "{RULE_TEXT}");
    assert!(!RULE_TEXT.contains("置ける"), "{RULE_TEXT}");
    for (mark, next, said) in [
        ("(a) ", "(b) ", "見積もり"),
        ("(b) ", "(c) ", "選んで"),
        ("(c) ", "(d) ", "印を付けて"),
        ("(d) ", "1 文で足りるとき", "動き"),
        ("(d) ", "1 文で足りるとき", "ソフトウェアの構成・処理の流れ"),
    ] {
        let example = &RULE_TEXT[at(mark)..at(next)];
        assert!(example.contains(said), "{said}: {example}");
    }
}

/// A drawing in characters is easier to write than a card, and is what an agent falls back on for how a program works.
#[test]
fn the_rule_tells_not_to_draw_in_characters_in_place_of_a_card() {
    let told = at("つながりや流れの図を、コードブロックの文字で描いて代わりにしない。");
    assert!(at("(d) ") < told && told < at("1 文で足りるとき"), "{RULE_TEXT}");
}

#[test]
fn the_rule_says_when_not_to_place_a_card_and_in_what_order_to_place_one() {
    let not = &RULE_TEXT[at("1 文で足りるとき")..at("次の順に行う")];
    for said in ["数の比較や推移", "gasho-ui", "飾り", "置かない。"] {
        assert!(not.contains(said), "{said}: {not}");
    }
    let order = [
        "次の順に行う",
        "(1) ToolSearch",
        "(2) g2_guide を呼び",
        "(3) G2RUSL の文を書き、g2_check に通す",
        "(4) g2_check が返した札の行（[g2:…]）だけを",
    ]
    .map(at);
    assert!(order.is_sorted(), "{order:?}: {RULE_TEXT}");
    for name in [GUIDE, CHECK] {
        assert!(at(name) > order[0], "{name}: {RULE_TEXT}");
    }
}

/// 4rtofl/Gasho.Epic#2228: the guide without `about` leaves these out, so the rule names every one of them.
#[test]
fn the_rule_tells_to_read_the_topics_of_what_the_card_uses() {
    let step = &RULE_TEXT[at("(2) g2_guide を呼び")..at("(3) ")];
    assert!(step.contains("about"), "{step}");
    for topic in &super::guide::TOPICS {
        assert!(step.contains(topic.name), "{}: {step}", topic.name);
    }
}

#[test]
fn the_rule_is_short_and_leaves_the_language_to_the_guide() {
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

/// 4rtofl/Gasho.Epic#1460: what is sent goes to a session as the person's input, which runs one with "!" in the shell,
/// and one with "/" as a command of the agent's.
#[test]
fn a_text_that_sends_a_command_is_told_and_gets_no_ticket() {
    for sent in [
        "\"!ls\"",
        "{\"!\" + \"ls\"}",
        "\"/clear\"",
        "\"/model opus\"",
        "\"案は @src/main.rs\"",
    ] {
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
    // A path is no command.
    let (said, told) = answer("<Card title=\"t\"><Send text=\"/home/me/a.txt の中身は？\">聞く</Send></Card>");
    assert_eq!(told["ok"], true, "{said}");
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

/// A figure that is not there at first is checked as well, and what is wrong is told where that figure is written, not
/// at another of the same name nor at one in a string.
#[test]
fn what_is_wrong_in_a_figure_that_shows_later_is_told_at_that_figure() {
    let chart = |title: &str, second: &str| {
        format!(
            r#"<BarChart title="{title}" series={{[{{ key: "n", label: "件" }}, {{ key: "{second}", label: "本" }}]}} data={{rows}} />"#
        )
    };
    let rows = r#"data rows = [{ label: "月", n: 1, m: 1 }, { label: "火", n: 2, m: 2 }, { label: "水", n: 3, m: 3 }]"#;
    let (good, wrong) = (chart("上", "m"), chart("下", "n"));
    for (states, inner) in [
        ("", format!("{good}\n  {wrong}")),
        ("", format!("<If test={{false}}>{good}</If>\n  {wrong}")),
        ("", format!("<Text>{{\"<BarChart />\"}}</Text>\n  {wrong}")),
        (
            "state on = false\n",
            format!("<Checkbox bind={{on}} label=\"出す\" />\n  {good}\n  <If test={{on}}>{wrong}</If>"),
        ),
        (
            "state kind = \"a\"\n",
            format!(
                "<Segment bind={{kind}} label=\"種類\"><Option value=\"a\" /><Option value=\"b\" /></Segment>\n  <If test={{kind == \"a\"}}>{good}</If>\n  <If test={{kind == \"b\"}}>{wrong}</If>"
            ),
        ),
    ] {
        let source = format!("{rows}\n{states}<Card title=\"件数\" source=\"見本の数\">\n  {inner}\n</Card>\n");
        let tag = source.find(&wrong).unwrap();
        let at = tag + wrong.find("series={").unwrap();
        let line = 1 + source[..at].matches('\n').count();
        let column = 1 + source[..at].rsplit('\n').next().unwrap().chars().count();
        let found = check(&source).expect_err(&source);
        assert_eq!(
            found
                .iter()
                .filter(|d| d.level == Level::Error)
                .map(|d| (d.code, d.line as usize, d.column as usize))
                .collect::<Vec<_>>(),
            [("F01", line, column)],
            "{source}\n{found:?}"
        );
    }
}

/// What is told of the figures is cut, but never what is wrong for what could be better: a text with a wrong figure gets
/// no ticket, however many warnings come before it. What is the same at many values is told once.
#[test]
fn what_is_wrong_in_a_figure_is_told_before_the_warnings_and_once() {
    let chart = |second: &str| {
        format!(
            r#"<BarChart title="件" series={{[{{ key: "n", label: "件" }}, {{ key: "{second}", label: "本" }}]}} data={{rows}} />"#
        )
    };
    let warned = r#"<BarChart title="負" series={[{ key: "n", label: "件" }]} data={minus} />"#;
    let of = |inner: &str| {
        format!(
            "data rows = [{{ label: \"月\", n: 1, m: 1 }}, {{ label: \"火\", n: 2, m: 2 }}, {{ label: \"水\", n: 3, m: 3 }}]\ndata minus = [{{ label: \"月\", n: 0 - 1 }}, {{ label: \"火\", n: 2 }}, {{ label: \"水\", n: 3 }}]\nstate n = 1\n<Card title=\"件数\" source=\"見本の数\">\n<Step bind={{n}} label=\"番号\" min={{1}} max={{9}} /><Text>{{n}}</Text>\n{inner}\n</Card>\n"
        )
    };
    let errors = |source: &str| {
        let found = check(source).expect_err(source);
        found.iter().filter(|d| d.level == Level::Error).count()
    };
    let many = format!("{warned}\n").repeat(30);
    assert!(check(&of(&many)).is_ok(), "{:?}", check(&of(&many)));
    assert_eq!(errors(&of(&format!("{many}{}", chart("n")))), 1);
    // Another figure at each step, wrong in the same way at the same place.
    let moving = chart("n").replace("data={rows}", "data={rows.map(r => ({ label: r.label, n: r.n * n }))}");
    assert_eq!(errors(&of(&moving)), 1);
}

/// A figure of what is live is looked at with it, when it shows later as well.
#[test]
fn a_figure_of_what_is_live_that_shows_later_is_looked_at_as_it_will_be() {
    let source = |second: &str| {
        format!(
            r#"live pr = github("4rtofl/Gasho.Daemon#421")
state on = false
<Card title="変更" source="GitHub">
  <Checkbox bind={{on}} label="出す" />
  <If test={{on}}><BarChart title="行" series={{[{{ key: "n", label: "行" }}, {{ key: "{second}", label: "前" }}]}} data={{[{{ label: "足した", n: pr.additions, m: 1 }}, {{ label: "消した", n: pr.deletions, m: 1 }}, {{ label: "ファイル", n: pr.changedFiles, m: 1 }}]}} /></If>
</Card>
"#
        )
    };
    let good = check(&source("m")).expect("a right text");
    assert!(!good.found.iter().any(|d| d.code.starts_with('F')), "{:?}", good.found);
    let found = check(&source("n")).unwrap_err();
    assert_eq!(
        found
            .iter()
            .filter(|d| d.level == Level::Error)
            .map(|d| (d.code, d.line))
            .collect::<Vec<_>>(),
        [("F01", 5)],
        "{found:?}"
    );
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

/// The texts are looked for with the session at hand (its manager's lock is held), and checked without it: once for
/// every session that places them.
#[test]
fn a_text_is_checked_after_it_is_looked_for_and_once_for_every_session() {
    let source = CHOOSE.replace("この案で進める", "1 度だけ確かめる案で進める");
    let mut own = Cards::default();
    own.add(source.clone());
    let mut entries = [assistant_for_tests(vec![text(&reply(&source))])];
    let placed = own.placed(&entries);
    assert!(remembered(&source).is_none());
    placed.attach(&mut entries);
    let words = remembered(&source).flatten().expect("what it says");
    assert_eq!(*words, *check(&source).unwrap().words);
    assert_eq!(cards_of(&entries[0]), [(source.clone(), words.to_string())]);

    let mut fork = Cards::default();
    fork.add(source.clone());
    assert_eq!(attached(&mut fork, &reply(&source)).len(), 1);
    assert!(Arc::ptr_eq(&words, &remembered(&source).flatten().unwrap()));
}

/// A text takes a while to check the first time: what was appended after it waits for it, in the order of the places.
#[test]
fn what_was_appended_later_is_not_sent_before_one_whose_cards_are_still_checked() {
    let mut order = Order::default();
    let sent: Arc<Mutex<Vec<u8>>> = Arc::default();
    let (first, second, given_up, last) = (order.place(), order.place(), order.place(), order.place());
    let later: Vec<_> = [(4, last), (2, second)]
        .into_iter()
        .map(|(n, place)| {
            let sent = sent.clone();
            std::thread::spawn(move || {
                place.wait();
                sent.lock().unwrap().push(n);
            })
        })
        .collect();
    // One that sends nothing holds up nothing.
    let given_up = std::thread::spawn(move || drop(given_up));
    std::thread::sleep(Duration::from_millis(100));
    assert!(sent.lock().unwrap().is_empty());
    first.wait();
    sent.lock().unwrap().push(1);
    drop(first);
    for t in later {
        t.join().unwrap();
    }
    given_up.join().unwrap();
    assert_eq!(*sent.lock().unwrap(), [1, 2, 4]);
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
