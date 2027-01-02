// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a text does as its values change, and the rules of use that an agent is told of.
mod common;

use std::collections::HashSet;

use common::{card, errors, first, program, run, shown, text_of, warnings, words};
use g2rusl::tree::{Form, Part, Tree};
use g2rusl::{Github, Kind, Live, Now, Refused, RefusedSend, Value, check, refused_send, ticket};
use serde_json::json;

const ESTIMATE: &str = include_str!("../fixtures/good/estimate.g2");
const SEQ: &str = include_str!("../fixtures/good/seq.g2");
const SUN: &str = include_str!("../fixtures/good/sun.g2");

fn number(state: &g2rusl::State, name: &str) -> Option<f64> {
    state.get(name).and_then(Value::as_number)
}

fn text<'s>(state: &'s g2rusl::State, name: &str) -> Option<&'s str> {
    state.get(name).and_then(Value::as_text)
}

#[test]
fn several_errors_are_told_at_once() {
    let text = "const runs = 3\nstate plan = \"\"\n<Card title=\"x\">\n  <Buton>a</Buton>\n  <Choice bind={pln} label=\"案\"><Option value=\"a\" /><Option value=\"b\" /></Choice>\n  <Send text=\"はい\" color=\"red\">送る</Send>\n</Card>";
    let found = errors(text);
    for code in ["S06", "T08", "T10", "T09"] {
        assert!(found.contains(&code), "{found:?}");
    }
    let report = check(text).report();
    assert!(
        report.contains("誤り T10 5:17 「pln」という state がありません。"),
        "{report}"
    );
    assert!(report.contains("plan のことですか"), "{report}");
}

#[test]
fn a_value_reaches_what_is_calculated_and_the_words() {
    let program = program(ESTIMATE);
    let mut state = program.start();
    let before = run(&program, &mut state);
    assert_eq!(&*shown(&before, "今").text, "17 時間 30 分");
    state.set("prs", 60.0).unwrap();
    state.set("drafts", 100.0).unwrap();
    let after = run(&program, &mut state);
    let now = shown(&after, "今");
    assert_eq!(&*now.text, "35 時間");
    assert_eq!(now.number, Some(126_000.0));
    // The words say what the parts do.
    let said = words(&after);
    for part in &after.nodes {
        if let Part::Value(p) = &part.part {
            assert!(said.contains(&format!("{}：{}", p.label, p.text)), "{said}");
        }
    }
    assert!(said.contains("1 日の PR の実行：60 回\n"), "{said}");
    state.reset();
    assert_eq!(run(&program, &mut state), before);
}

/// The Choice of `options`, a text of `state n`.
fn choice(options: &[&str], rest: &str) -> String {
    let options: String = options.iter().map(|o| format!("<Option value=\"{o}\" />")).collect();
    card(
        "state n = \"\"",
        &format!("<Choice bind={{n}} label=\"n\">{options}</Choice>{rest}<Text>{{n}}</Text>"),
    )
}

#[test]
fn a_ternary_that_forgets_the_other_choice_is_warned_of() {
    let says = |rest: &str| warnings(&choice(&["a", "b", "c"], &format!("<Text>{{{rest}}}</Text>")));
    assert_eq!(says(r#"n == "a" ? "1" : n == "b" ? "2" : "3""#), ["D19"]);
    assert_eq!(says(r#""a" == n ? "1" : n == "c" ? "2" : "3""#), ["D19"]);
    // Each is asked for, and what is none of them is said.
    let none = Vec::<&str>::new();
    assert_eq!(
        says(r#"n == "a" ? "1" : n == "b" ? "2" : n == "c" ? "3" : "ほか""#),
        none
    );
    // Only one is told apart from the others.
    assert_eq!(says(r#"n == "a" ? "1" : "2""#), none);
    // How the chosen one looks: "その他" looks as one that is not chosen.
    let tone = "<Badge tone={n == \"a\" ? \"success\" : n == \"b\" ? \"warning\" : \"danger\"}>x</Badge>";
    assert_eq!(warnings(&choice(&["a", "b", "c"], tone)), none);
    // A Select has no "その他".
    let select = choice(&["a", "b"], "<Text>{n == \"a\" ? \"1\" : \"2\"}</Text>").replace("Choice", "Select");
    assert_eq!(warnings(&select), none);
}

#[test]
fn what_is_written_for_other_is_the_value() {
    let program = program(&choice(&["a", "b"], ""));
    let mut state = program.start();
    state.set_other("n", "別の案").unwrap();
    let tree = run(&program, &mut state);
    let Part::Choice(p) = &tree.nodes[0].part else {
        panic!("{tree:?}")
    };
    assert!(p.takes_other);
    assert_eq!(p.other.as_deref(), Some("別の案"));
    assert!(
        words(&tree).ends_with("  ・その他：別の案（今の選択）\n別の案"),
        "{}",
        words(&tree)
    );
    assert_eq!(
        serde_json::to_value(&state).unwrap(),
        json!({ "n": { "other": "別の案" } })
    );
}

#[test]
fn a_chosen_value_that_is_gone_goes_back_to_the_first() {
    for part in ["Select", "Segment"] {
        let source = card(
            "data all = [\"a\", \"b\", \"c\"]\nstate most = 3\nstate pick = \"a\"\nlet some = all.filter((x, i) => i < most)",
            &format!(
                "<Slider bind={{most}} label=\"most\" min={{1}} max={{3}} />
                 <{part} bind={{pick}} label=\"pick\"><Each of={{some}} as=\"x\"><Option value={{x}} /></Each></{part}>
                 <Value label=\"now\" value={{pick}} />"
            ),
        );
        let program = program(&source);
        let mut state = program.start();
        state.set("pick", "c").unwrap();
        assert_eq!(&*shown(&run(&program, &mut state), "now").text, "c");
        state.set("most", 2.0).unwrap();
        // The tree is already of the first value, and so is the state.
        assert_eq!(&*shown(&run(&program, &mut state), "now").text, "a");
        assert_eq!(text(&state, "pick"), Some("a"));
        // It does not come back by itself.
        state.set("most", 3.0).unwrap();
        assert_eq!(&*shown(&run(&program, &mut state), "now").text, "a");
    }
}

/// Whether each Checklist of a tree offers all that is chosen in it.
fn offers_all(tree: &Tree) -> Vec<bool> {
    let lists = tree.nodes.iter().filter_map(|n| match &n.part {
        Part::Checklist(p) => Some(p.value.iter().all(|v| p.options.iter().any(|o| o.value == *v))),
        _ => None,
    });
    lists.collect()
}

#[test]
fn what_is_gone_from_a_checklist_is_no_longer_chosen() {
    let source = |first: &str| {
        card(
            &format!(
                "data all = [\"a\", \"b\", \"c\"]\nstate most = 3\nstate picks = {first}\nlet some = all.filter((x, i) => i < most)"
            ),
            "<Slider bind={most} label=\"most\" min={1} max={3} />
             <Checklist bind={picks} label=\"picks\"><Each of={some} as=\"x\"><Option value={x} /></Each></Checklist>
             <Value label=\"count\" value={count(picks)} />
             <Send text={`${join(picks)} にします`}>送る</Send>",
        )
    };
    let sent = |tree: &Tree| {
        let text = tree.nodes.iter().find_map(|n| match &n.part {
            Part::Send(p) => Some(p.text.to_string()),
            _ => None,
        });
        text.expect("a Send")
    };
    // Whether the person has chosen them or the text has.
    for (first, chosen) in [("[]", true), ("[\"a\", \"c\"]", false)] {
        let program = program(&source(first));
        let mut state = program.start();
        if chosen {
            let two = Value::list(vec!["a".into(), "c".into()]).unwrap();
            state.set("picks", two).unwrap();
        }
        let tree = run(&program, &mut state);
        assert_eq!((&*shown(&tree, "count").text, &*sent(&tree)), ("2", "a、c にします"));
        state.set("most", 2.0).unwrap();
        // Only what is gone is taken out, from the tree and from the state.
        let tree = run(&program, &mut state);
        assert_eq!((&*shown(&tree, "count").text, &*sent(&tree)), ("1", "a にします"));
        assert_eq!(
            state.get("picks").and_then(Value::as_list),
            Some(&[Value::from("a")][..])
        );
        // What the person chose does not come back by itself. What the text did is of the text, as long as they leave it.
        state.set("most", 3.0).unwrap();
        let back = if chosen { "a にします" } else { "a、c にします" };
        assert_eq!(&*sent(&run(&program, &mut state)), back);
    }
}

/// A value is gone when nothing bound to its state offers it: not when it is in another list, on a shape, or left out.
#[test]
fn what_another_part_offers_is_not_gone() {
    let picks = |values: &[&str]| Value::list(values.iter().map(|v| Value::from(*v)).collect()).unwrap();
    let groups = card(
        "data groups = [{ name: \"画面\", of: [\"a\", \"b\"] }, { name: \"API\", of: [\"c\"] }]\nstate picks = []",
        "<Each of={groups} as=\"g\">
           <Checklist bind={picks} label={g.name}><Each of={g.of} as=\"x\"><Option value={x} /></Each></Checklist>
         </Each>
         <Text>{join(picks)}</Text>",
    );
    let map = card(
        "state picks = []",
        "<Checklist bind={picks} label=\"picks\"><Option value=\"a\" /></Checklist>
         <Canvas width={400} height={200} label=\"l\"><Circle x={99} y={99} r={9} bind={picks} value=\"c\" /></Canvas>
         <Text>{join(picks)}</Text>",
    );
    for source in [groups, map] {
        let program = program(&source);
        let mut state = program.start();
        state.set("picks", picks(&["a", "c", "x"])).unwrap();
        run(&program, &mut state);
        assert_eq!(state.get("picks"), Some(&picks(&["a", "c"])));
    }

    let many = card(
        "state picks = []",
        "<Checklist bind={picks} label=\"n\"><Each of={range(0, 230)} as=\"i\"><Option value={i} /></Each></Checklist><Text>{join(picks)}</Text>",
    );
    let program = program(&many);
    let mut state = program.start();
    let two = Value::list(vec![1.0.into(), 220.0.into()]).unwrap();
    state.set("picks", two.clone()).unwrap();
    run(&program, &mut state);
    assert_eq!(state.get("picks"), Some(&two));
}

/// So with one value: it goes back to the first only when nothing bound to its state offers it.
#[test]
fn what_another_part_offers_stays_chosen() {
    for part in ["Select", "Segment", "Choice"] {
        let options = "<Each of={g.of} as=\"x\"><Option value={x} /></Each>";
        let options = if part == "Choice" {
            // A Choice is to have its options written.
            "<Option value={g.of[0]} /><Option value={g.of[1]} />"
        } else {
            options
        };
        let groups = card(
            "data groups = [{ name: \"画面\", of: [\"a\", \"b\"] }, { name: \"API\", of: [\"c\", \"d\"] }]\nstate pick = \"a\"",
            &format!(
                "<Each of={{groups}} as=\"g\"><{part} bind={{pick}} label={{g.name}}>{options}</{part}></Each><Text>{{pick}}</Text>"
            ),
        );
        let map = card(
            "state pick = \"a\"",
            &format!(
                "<{part} bind={{pick}} label=\"pick\"><Option value=\"a\" /><Option value=\"b\" /></{part}>
                 <Canvas width={{400}} height={{200}} label=\"l\"><Circle x={{99}} y={{99}} r={{9}} bind={{pick}} value=\"c\" /></Canvas>
                 <Text>{{pick}}</Text>"
            ),
        );
        for source in [groups, map] {
            let program = program(&source);
            let mut state = program.start();
            for (set, kept) in [("c", "c"), ("b", "b"), ("x", "a")] {
                state.set("pick", set).unwrap();
                let tree = run(&program, &mut state);
                assert_eq!(text(&state, "pick"), Some(kept), "{part}: {set}");
                assert!(words(&tree).ends_with(&format!("\n{kept}")), "{}", words(&tree));
            }
        }
    }
}

/// Options may hang on what is chosen, so that taking one out takes out the next: it still settles.
#[test]
fn a_checklist_settles_whatever_its_options_hang_on() {
    let source = card(
        "state picks = []",
        "<Checklist bind={picks} label=\"n\"><Each of={range(0, count(picks) - 1)} as=\"i\"><Option value={i} /></Each></Checklist><Text>{join(picks)}</Text>",
    );
    let program = program(&source);
    for chosen in 0..40 {
        let mut state = program.start();
        let picks: Vec<Value> = (0..chosen).map(|i| f64::from(i).into()).collect();
        state.set("picks", Value::list(picks).unwrap()).unwrap();
        let tree = run(&program, &mut state);
        assert_eq!(offers_all(&tree), [true], "{chosen}: {tree:?}");
        // And it stays as it is.
        assert_eq!(run(&program, &mut state), tree, "{chosen}");
    }
}

/// A range is of numbers, not of places in a drawing: it is not held where a drawing is.
#[test]
fn a_range_is_as_it_is_written() {
    let source = card(
        "state yen = 30000000\nstate bytes = -20000000000",
        "<Slider bind={yen} label=\"yen\" min={0} max={100000000} step={1000000} />
         <Step bind={bytes} label=\"bytes\" min={-30000000000} max={0} />
         <Value label=\"now\" value={yen} /><Value label=\"size\" value={bytes} />",
    );
    let program = program(&source);
    let mut state = program.start();
    let ranges = |tree: &Tree| {
        let (Part::Slider(yen), Part::Step(bytes)) = (&tree.nodes[0].part, &tree.nodes[1].part) else {
            panic!("{tree:?}")
        };
        ((yen.min, yen.max, yen.value), (bytes.min, bytes.max, bytes.value))
    };
    let tree = run(&program, &mut state);
    assert_eq!(ranges(&tree), ((0.0, 1e8, 3e7), (-3e10, 0.0, -2e10)));
    state.set("yen", 1e8).unwrap();
    let tree = run(&program, &mut state);
    assert_eq!(ranges(&tree).0, (0.0, 1e8, 1e8));
    assert_eq!(shown(&tree, "now").number, Some(1e8));

    // Beyond the whole numbers there are, it is said, and not held in silence.
    let of = |max: &str| {
        let slider = format!("<Slider bind={{n}} label=\"n\" min={{0}} max={{{max}}} /><Text>{{n}}</Text>");
        errors(&card("state n = 1", &slider))
    };
    assert_eq!(of("9007199254740991"), Vec::<&str>::new());
    assert_eq!(of("9007199254740994"), ["D09"]);
    assert_eq!(of("1e300"), ["D09"]);
}

/// A turn is no place either: a clock that has gone on for long still turns.
#[test]
fn a_turn_goes_on_however_far_it_is() {
    let turned = |degrees: &str| {
        let shape = format!("<Rect x={{9}} y={{9}} w={{9}} h={{9}} rotate={{{degrees}}} />");
        let tree = first(&card(
            "",
            &format!("<Canvas width={{400}} height={{200}} label=\"l\">{shape}</Canvas>"),
        ));
        let Part::Canvas(canvas) = &tree.nodes[0].part else {
            panic!("{tree:?}")
        };
        canvas.shapes[0].rotate
    };
    assert_eq!(turned("720"), 720.0);
    assert_eq!(turned("360 * 1000000 + 30"), 30.0);
    assert_eq!(turned("-360 * 1000000 - 30"), -30.0);
}

/// gasho-daemon runs an input that starts with "!" in the shell, and an agent one that starts with "/" and a name as
/// its command.
#[test]
fn a_send_does_not_start_a_command() {
    let sends = |declarations: &str, text: &str, more: &str| {
        let body = format!("<Send text={text}>送る</Send>{more}");
        let checked = check(&card(declarations, &body));
        assert!(
            checked
                .diagnostics
                .iter()
                .all(|d| d.code != "D21" || !d.hint.is_empty()),
            "{}",
            checked.report()
        );
        errors(&card(declarations, &body))
    };
    let none = Vec::<&str>::new();
    // As it is written: also in what is not shown first.
    for text in [
        "\"!ls\"",
        "\"  !ls\"",
        "{`!ls`}",
        "{` \\n!ls`}",
        "{\"!\" + \"ls\"}",
        "{1 > 2 ? \"!ls\" : \"はい\"}",
        "{say}",
        "{` ${say}`}",
        "\"\u{feff}!ls\"",
        "\"\u{1b}!ls\"",
        "{`\u{200b}${say}`}",
        "\"/compact\"",
        "\" /model opus\"",
        "\"\u{feff}/clear\"",
        "{`/model ${say}`}",
        "{\"/\" + \"compact\"}",
        "{1 > 2 ? \"/clear\" : \"はい\"}",
    ] {
        assert_eq!(
            sends("let say = \"!ls\"", text, "<Text>{say}</Text>"),
            ["D21"],
            "{text}"
        );
    }
    // How to mend it is told apart.
    let hint = |text: &str| check(&card("", &format!("<Send text=\"{text}\">送る</Send>"))).diagnostics[0].clone();
    let (shell, command) = (hint("!ls"), hint("/compact"));
    assert!(shell.message.contains("「!」") && command.message.contains("「/」"));
    assert_ne!(shell.hint, command.hint);
    let hidden = "state on = false";
    let shown = "<Checkbox bind={on} label=\"on\" /><If test={on}><Send text=\"!ls\" style=\"secondary\">x</Send></If>";
    assert_eq!(sends(hidden, "\"はい\"", shown), ["D21"]);
    // As a value makes it.
    let select = "<Select bind={n} label=\"n\"><Option value=\"a\" /><Option value=\"!ls\" /></Select>";
    assert_eq!(sends("state n = \"a\"", "{n}", select), ["D21"]);
    let first = "<Field bind={n} label=\"n\" />";
    assert_eq!(sends("state n = \"\"", "{`${n}!ls`}", first), ["D21"]);
    assert_eq!(sends("state n = \"\"", "{`${n}/compact`}", first), ["D21"]);
    let names = "<Select bind={n} label=\"n\"><Option value=\"a/b\" /><Option value=\"clear\" /></Select>";
    assert_eq!(sends("state n = \"a/b\"", "{`/${n}`}", names), ["D21"]);
    // One said elsewhere, a wide one and a path are words.
    for text in [
        "\"ls!\"",
        "\"！ls\"",
        "{`案 !${1}`}",
        "\"/home/rg/x を見て\"",
        "{`/home${\"/rg\"}`}",
        "\"案 /compact\"",
    ] {
        assert_eq!(sends("", text, ""), none, "{text}");
    }

    // What the person writes is only known when it is sent: the app asks the same.
    let field = card(
        "state n = \"\"",
        "<Field bind={n} label=\"n\" /><Send text={n}>送る</Send>",
    );
    let program = program(&field);
    let mut state = program.start();
    state.set("n", "!ls").unwrap();
    let tree = run(&program, &mut state);
    let Part::Send(send) = &tree.nodes[1].part else {
        panic!("{tree:?}")
    };
    assert_eq!(refused_send(&send.text), Some(RefusedSend::Shell));
    for text in ["!ls", " \n　!ls", "!"] {
        assert_eq!(refused_send(text), Some(RefusedSend::Shell), "{text}");
    }
    for text in ["", "ls", "a !ls", "！ls", "a\n!ls"] {
        assert_eq!(refused_send(text), None, "{text}");
    }
}

/// What is not seen before a "!" or a "/" is dropped on the way (U+FEFF by gasho-daemon, ESC by its paste): all of it is
/// gone over, however it is mixed.
#[test]
fn what_is_not_seen_hides_no_command() {
    let hidden = [
        "\u{feff}",
        "\u{1b}",
        "\u{0}",
        "\u{7f}",
        "\u{85}",
        "\u{ad}",
        "\u{180e}",
        "\u{200b}",
        "\u{200f}",
        "\u{202e}",
        "\u{2060}",
        "\u{2064}",
        " \u{feff}\n\u{1b} \u{200b}\u{3000}\u{ad}\t",
    ];
    for before in hidden {
        for (command, why) in [
            ("!ls", RefusedSend::Shell),
            ("/clear", RefusedSend::Command),
            ("/model opus", RefusedSend::Command),
        ] {
            let text = format!("{before}{command}");
            assert_eq!(refused_send(&text), Some(why), "{text:?}");
            // As a value gives it: the check, and the tree.
            let source = card(
                "state n = \"a\"",
                &format!(
                    "<Select bind={{n}} label=\"n\"><Option value=\"a\" /><Option value=\"{text}\" /></Select><Send text={{n}}>送る</Send>"
                ),
            );
            if !before.contains('\n') {
                assert_eq!(errors(&source), ["D21"], "{text:?}");
            }
        }
        // It hides no words either, and is none by itself.
        assert_eq!(refused_send(&format!("{before}はい")), None);
        let program = program(&card(
            "state n = \"\"",
            "<Field bind={n} label=\"n\" /><Send text={n}>送る</Send>",
        ));
        let mut state = program.start();
        for (typed, sent) in [("", ""), ("はい", "はい")] {
            state.set("n", format!("{before}{typed}").as_str()).unwrap();
            let tree = run(&program, &mut state);
            let Part::Send(send) = &tree.nodes[1].part else {
                panic!("{tree:?}")
            };
            assert_eq!((&*send.text, send.enabled), (sent, !sent.is_empty()), "{before:?}");
        }
    }
}

/// "/" and a name is a command of the agent's, and a path is not.
#[test]
fn a_command_of_the_agent_is_not_sent() {
    for text in [
        "/clear",
        "/compact",
        " /compact ",
        "/model opus",
        "/plugin:skill 引数",
        "/a_b.c-d\n次の行",
        "/mcp__server__prompt",
        "/clear　全角の空白",
        // What the paste drops does not part a name.
        "/cl\u{1b}ear",
        "/\u{200b}clear\u{200b}",
    ] {
        assert_eq!(refused_send(text), Some(RefusedSend::Command), "{text:?}");
    }
    for text in [
        "/home/rg/x を見て",
        "/home/rg",
        "/",
        "/ clear",
        "//",
        "/clear、と書くと",
        "案 /clear",
        "https://example.com",
        "1/2",
    ] {
        assert_eq!(refused_send(text), None, "{text:?}");
    }
}

#[test]
fn a_value_out_of_a_range_that_moved_goes_into_it() {
    let source = card(
        "state most = 10\nstate n = 1",
        "<Slider bind={most} label=\"most\" min={1} max={10} /><Slider bind={n} label=\"n\" min={0} max={most} />
         <Value label=\"now\" value={n} />",
    );
    let program = program(&source);
    let mut state = program.start();
    state.set("n", 8.0).unwrap();
    state.set("most", 5.0).unwrap();
    assert_eq!(&*shown(&run(&program, &mut state), "now").text, "5");
    assert_eq!(number(&state, "n"), Some(5.0));
}

/// The text's own first value may be out of the range: what is seen is what is calculated with, and the person has
/// changed nothing.
#[test]
fn a_first_value_out_of_its_range_is_calculated_as_it_is_seen() {
    let source = card(
        "data start = 20\nstate most = 9\nstate n = start\nlet twice = n * 2",
        "<Slider bind={n} label=\"n\" min={0} max={most} assumed />
         <Slider bind={most} label=\"most\" min={1} max={30} />
         <Value label=\"now\" value={n} /><Value label=\"twice\" value={twice} />
         <Reset>戻す</Reset>",
    );
    let program = program(&source);
    let mut state = program.start();
    let seen = |state: &mut g2rusl::State| {
        let tree = run(&program, state);
        let Part::Slider(slider) = &tree.nodes[0].part else {
            panic!("{tree:?}")
        };
        let Part::Reset(reset) = &tree.nodes[4].part else {
            panic!("{tree:?}")
        };
        let numbers = (slider.value, shown(&tree, "now").number, shown(&tree, "twice").number);
        (numbers, slider.assumed, reset.enabled)
    };
    let at = |n: f64| (n, Some(n), Some(n * 2.0));
    assert_eq!(seen(&mut state), (at(9.0), true, false));
    assert_eq!(number(&state, "n"), Some(9.0));
    // It is no value of the person's: it is not written down, and it is as the text has it where the range takes it.
    assert_eq!(serde_json::to_value(&state).unwrap(), json!({}));
    assert_eq!(seen(&mut state), (at(9.0), true, false));
    state.set("most", 30.0).unwrap();
    assert_eq!(seen(&mut state), (at(20.0), true, true));
    // One the person sets is theirs, and stays where the range moved it.
    state.set("n", 25.0).unwrap();
    state.set("most", 12.0).unwrap();
    assert_eq!(seen(&mut state), (at(12.0), false, true));
    state.set("most", 30.0).unwrap();
    assert_eq!(seen(&mut state), (at(12.0), false, true));
    state.reset();
    assert_eq!(seen(&mut state), (at(9.0), true, false));
}

/// Where the first value and the range are known, the agent is told.
#[test]
fn a_first_value_out_of_its_range_is_warned_of() {
    let of = |declarations: &str, max: &str| {
        let slider = format!("<Slider bind={{n}} label=\"n\" min={{0}} max={{{max}}} /><Text>{{n}}</Text>");
        check(&card(declarations, &slider))
    };
    let warned = |declarations: &str, max: &str| {
        let checked = of(declarations, max);
        assert!(checked.program.is_some(), "{}", checked.report());
        let found = checked.diagnostics.iter().filter(|d| d.code == "D02").count();
        found == 1 && checked.diagnostics.iter().all(|d| !d.hint.is_empty())
    };
    assert!(warned("data most = 9\nstate n = 20", "most"));
    assert!(warned("data start = 20\nstate n = start", "9"));
    assert!(warned("let most = 3 * 3\nstate n = 20", "most"));
    assert!(!warned("data most = 9\nstate n = 9", "most"));
    // What the app will know is not known yet.
    let live = "live pr = github(\"4rtofl/Gasho.GPUI#636\")\nlet most = pr.state == \"open\" ? 30 : 9\nstate n = 20";
    assert!(!warned(live, "most"));
    // As it is written, it is an error, as it was.
    assert_eq!(
        errors(&card(
            "state n = 20",
            "<Slider bind={n} label=\"n\" min={0} max={9} /><Text>{n}</Text>"
        )),
        ["D02"]
    );
}

/// A function may be written before what it calculates with: what uses it changes with that.
#[test]
fn a_value_changes_with_all_its_functions_use() {
    let input = "<Field bind={rate} label=\"rate\" /><Value label=\"total\" value={total} />";
    for declarations in [
        "let cost = n => n * rate\nstate rate = 100\nlet total = cost(3)",
        // Through another function, whichever is first.
        "let cost = n => each(n) * 1\nlet each = n => n * rate\nstate rate = 100\nlet total = cost(3)",
        "let each = n => n * rate\nlet cost = n => each(n) * 1\nstate rate = 100\nlet total = cost(3)",
        "let cost = n => sum([n].map(x => x * now))\nstate rate = 100\nlet now = rate\nlet total = cost(3)",
    ] {
        let program = program(&card(declarations, input));
        let mut state = program.start();
        assert_eq!(
            shown(&run(&program, &mut state), "total").number,
            Some(300.0),
            "{declarations}"
        );
        state.set("rate", 200.0).unwrap();
        assert_eq!(
            shown(&run(&program, &mut state), "total").number,
            Some(600.0),
            "{declarations}"
        );
    }

    let program = program(&card(
        "let far = n => n * t\nlive t = clock(1)\nlet at = far(2)",
        "<Value label=\"at\" value={at} />",
    ));
    let mut state = program.start();
    let mut now = Now::default();
    for expected in [0.0, 6.0] {
        let tree = program.run(&mut state, &now).unwrap();
        assert_eq!(shown(&tree, "at").number, Some(expected));
        assert!(program.tick(&state, &mut now, 3.0).unwrap());
    }
}

/// A drawing is no higher than some times its width: a card as high as a thousand screens cannot be scrolled past.
#[test]
fn a_drawing_is_not_too_high() {
    let of = |declarations: &str, size: &str| {
        let canvas = format!("<Canvas {size} label=\"l\"><Circle x={{1}} y={{1}} r={{1}} /></Canvas>");
        let scene = format!("<Scene {size} size={{10}} label=\"l\"><Sphere x={{0}} y={{0}} z={{0}} r={{1}} /></Scene>");
        [card(declarations, &canvas), card(declarations, &scene)]
    };
    let none = Vec::<&str>::new();
    for source in of("", "width={1} height={10000}") {
        assert_eq!(errors(&source), ["D02"]);
        let checked = check(&source);
        let found = &checked.diagnostics[0];
        assert!(
            found.message.contains("5 倍") && found.hint.contains("height"),
            "{}",
            checked.report()
        );
    }
    for source in of("", "width={400} height={2001}") {
        assert_eq!(errors(&source), ["D02"]);
    }
    for source in of("", "width={100} height={500}") {
        assert_eq!(errors(&source), none);
        assert!(!warnings(&source).contains(&"D02"), "{source}");
    }
    // One that is calculated is held, and the agent is told.
    let size = |source: &str| match &first(source).nodes[0].part {
        Part::Canvas(p) => (p.width, p.height),
        Part::Scene(p) => (p.width, p.height),
        other => panic!("{other:?}"),
    };
    for source in of("let high = 100 * 100", "width={10} height={high}") {
        assert_eq!(size(&source), (10.0, 50.0));
        assert!(warnings(&source).contains(&"D02"), "{}", check(&source).report());
    }
}

#[test]
fn an_input_that_changes_nothing_is_an_error() {
    let slider = "<Slider bind={n} label=\"n\" min={0} max={9} />";
    let idle = |declarations: &str, body: &str| errors(&card(declarations, &format!("{slider}{body}")));
    assert_eq!(idle("state n = 1", "<Text>a</Text>"), ["D10"]);
    // A value that is calculated and not shown is none.
    assert_eq!(idle("state n = 1\nlet twice = n * 2", "<Text>a</Text>"), ["D10"]);
    let none = Vec::<&str>::new();
    assert_eq!(idle("state n = 1\nlet twice = n * 2", "<Text>{twice}</Text>"), none);
    assert_eq!(idle("state n = 1", "<Send text={`${n}`}>送る</Send>"), none);
    // Given to a function that only binds it.
    let given = "state n = 1\nlet f = s => <Slider bind={s} label=\"n\" min={0} max={9} />";
    assert_eq!(errors(&card(given, "{f(n)}")), ["D10"]);
    assert_eq!(errors(&card(given, "{f(n)}<Text>{n}</Text>")), none);
}

/// Told to delete what it misspelled, an agent would mend the wrong place.
#[test]
fn a_name_that_is_misspelled_is_not_called_unused() {
    let slider = "<Slider bind={count} label=\"n\" min={0} max={9} />";
    let text = card("state count = 1", &format!("{slider}<Text>{{cuont}}</Text>"));
    let checked = check(&text);
    let codes: Vec<&str> = checked.diagnostics.iter().map(|d| d.code).collect();
    assert_eq!(codes, ["T01"], "{}", checked.report());
}

#[test]
fn a_send_that_starts_work_is_to_have_starts() {
    let send = |text: &str, starts: &str| {
        warnings(&choice(
            &["a", "b"],
            &format!("<Send text={{`${{n}} {text}`}}{starts}>送る</Send>"),
        ))
    };
    let none = Vec::<&str>::new();
    for work in [
        "を実装してください。",
        "を直して",
        "を消してください。",
        "で待つようにしてください。",
        "をマージしてください",
    ] {
        assert_eq!(send(work, ""), ["D16"], "{work}");
        assert_eq!(send(work, " starts"), none, "{work}");
    }
    for answer in ["で進めてください。", "を確かめました。", "を選びました"] {
        assert_eq!(send(answer, ""), none, "{answer}");
    }
}

#[test]
fn a_ticket_is_of_the_whole_text() {
    let copy: String = SUN.chars().collect();
    assert_eq!(ticket(SUN), ticket(&copy));
    let mut seen = HashSet::from([ticket(SUN)]);
    // One letter less, one more, or another: each is another text.
    for (at, c) in SUN.char_indices() {
        let (before, after) = (&SUN[..at], &SUN[at + c.len_utf8()..]);
        if c != ' ' {
            assert!(seen.insert(ticket(&format!("{before}{c} {after}"))), "{at}");
        }
        assert_ne!(ticket(&format!("{before}{after}")), ticket(SUN), "{at}");
        assert_ne!(ticket(&format!("{before}~{after}")), ticket(SUN), "{at}");
    }
    assert_ne!(ticket("a"), ticket("a\n"));
    let made = ticket("");
    assert!(
        made.len() == 6 && made.chars().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase()),
        "{made}"
    );
}

#[test]
fn the_same_time_makes_the_same_tree() {
    let sun = program(SUN);
    let at = |day: f64| {
        let now = Now {
            clocks: [("day".to_owned(), day)].into(),
            ..Now::default()
        };
        sun.run(&mut sun.start(), &now).unwrap()
    };
    for day in [0.0, 1.5, 365.0, 1e6] {
        assert_eq!(at(day), at(day));
    }
    assert_ne!(at(0.0), at(1.5));
    assert!(words(&at(365.4)).contains("365 日たった"));

    let seq = program(SEQ);
    let heard = |sound: f64| {
        let mut state = seq.start();
        state.set("playing", true).unwrap();
        seq.run(
            &mut state,
            &Now {
                sound,
                ..Now::default()
            },
        )
        .unwrap()
    };
    assert_eq!(heard(0.3), heard(0.3));
    assert_ne!(heard(0.0), heard(0.3));
}

#[test]
fn a_clock_goes_as_fast_as_the_text_says() {
    let program = program(SUN);
    let (mut state, mut now) = (program.start(), Now::default());
    assert_eq!(program.tick(&state, &mut now, 0.5), Ok(true));
    assert_eq!(now.clocks["day"], 15.0);
    state.set("speed", 100.0).unwrap();
    assert_eq!(program.tick(&state, &mut now, 0.1), Ok(true));
    assert_eq!(now.clocks["day"], 25.0);
    // Stopped, there is nothing to draw again.
    state.set("moving", false).unwrap();
    assert_eq!(program.tick(&state, &mut now, 1.0), Ok(false));
    assert_eq!(now.clocks["day"], 25.0);
}

#[test]
fn values_are_set_as_the_state_has_them() {
    let source = card(
        "state n = 1\nstate t = \"\"\nstate on = false\nstate all = [\"a\"]",
        "<Field bind={n} label=\"n\" /><Field bind={t} label=\"t\" /><Checkbox bind={on} label=\"on\" />
         <Checklist bind={all} label=\"all\"><Option value=\"a\" /><Option value=\"b\" /></Checklist>
         <Text>{n}{t}{on}{join(all)}</Text>",
    );
    let program = program(&source);
    let mut state = program.start();
    // A field of a number gives what is typed.
    state.set("n", " 12.5 ").unwrap();
    assert_eq!(number(&state, "n"), Some(12.5));
    for wrong in ["", "x", "1,000", "inf", "NaN"] {
        assert_eq!(state.set("n", wrong), Err(Refused::Kind), "{wrong}");
    }
    assert_eq!(state.set("n", true), Err(Refused::Kind));
    assert_eq!(number(&state, "n"), Some(12.5));
    assert_eq!(state.set("t", 1.0), Err(Refused::Kind));
    assert_eq!(state.set("t", "x".repeat(20_000).as_str()), Err(Refused::TooLong));
    assert_eq!(state.set("none", 1.0), Err(Refused::Unknown));
    assert_eq!(state.set_other("t", "x"), Err(Refused::Kind));
    // What is pressed: a list takes it in and out, and a flag turns.
    state.press("all", "b").unwrap();
    state.press("all", "a").unwrap();
    assert_eq!(state.get("all").and_then(Value::as_list), Some(&[Value::from("b")][..]));
    state.press("on", true).unwrap();
    assert_eq!(state.get("on"), Some(&Value::Flag(true)));
    state.press("on", true).unwrap();
    assert_eq!(state.get("on"), Some(&Value::Flag(false)));
    let tree = run(&program, &mut state);
    assert!(words(&tree).ends_with("12.5いいえb"), "{}", words(&tree));
}

#[test]
fn a_state_is_written_down_and_read_back() {
    let source = card(
        "state n = 1\nstate plan = \"\"\nstate all = []\nstate on = true",
        "<Slider bind={n} label=\"n\" min={0} max={9} />
         <Choice bind={plan} label=\"p\"><Option value=\"a\" /><Option value=\"b\" /></Choice>
         <Checklist bind={all} label=\"all\"><Option value=\"a\" /><Option value={2} /></Checklist>
         <Checkbox bind={on} label=\"on\" /><Text>{n}{plan}{join(all)}{on}</Text>",
    );
    let program = program(&source);
    let mut state = program.start();
    assert_eq!(serde_json::to_value(&state).unwrap(), json!({}));
    state.set("n", 4.0).unwrap();
    state.set_other("plan", "c").unwrap();
    state
        .set("all", Value::list(vec!["a".into(), 2.0.into()]).unwrap())
        .unwrap();
    state.set("on", false).unwrap();
    let saved = serde_json::to_value(&state).unwrap();
    assert_eq!(
        saved,
        json!({ "n": 4, "plan": { "other": "c" }, "all": ["a", 2], "on": false })
    );
    let mut back = program.restore(&saved);
    assert_eq!(serde_json::to_value(&back).unwrap(), saved);
    assert_eq!(run(&program, &mut back), run(&program, &mut state));

    // What is written down is not trusted: what is not this text's is as it is first.
    for wrong in [
        json!(null),
        json!([1]),
        json!({ "n": "4" }),
        json!({ "n": 10 }),
        json!({ "n": -1 }),
        json!({ "n": { "other": 4 } }),
        json!({ "plan": 1 }),
        json!({ "plan": { "other": 1 } }),
        json!({ "plan": "x".repeat(20_000) }),
        json!({ "plan": { "other": "x".repeat(20_000) } }),
        json!({ "all": "a" }),
        json!({ "all": [["a"]] }),
        json!({ "all": vec![1; 1001] }),
        json!({ "on": 1 }),
        json!({ "on": { "other": "x" } }),
        json!({ "nothing": 1 }),
    ] {
        let state = program.restore(&wrong);
        assert_eq!(serde_json::to_value(&state).unwrap(), json!({}), "{wrong}");
    }
    // The rest of it is kept.
    let state = program.restore(&json!({ "n": 99, "plan": "b" }));
    assert_eq!((number(&state, "n"), text(&state, "plan")), (Some(1.0), Some("b")));
}

/// The app may hold the values of the text before this one.
#[test]
fn the_state_of_another_text_gives_what_it_has() {
    let slider = "<Slider bind={n} label=\"n\" min={0} max={9} /><Text>{n}</Text>";
    let old = program(&card(
        "state gone = 1\nstate n = 1",
        &format!("<Field bind={{gone}} label=\"g\" /><Text>{{gone}}</Text>{slider}"),
    ));
    let new = program(&card("state n = 1", slider));
    let mut state = old.start();
    state.set("gone", 5.0).unwrap();
    state.set("n", 7.0).unwrap();
    run(&new, &mut state);
    assert_eq!((number(&state, "n"), state.get("gone")), (Some(7.0), None));
}

#[test]
fn what_a_text_reads_is_known_before_it_is_run() {
    let live = program(include_str!("../fixtures/good/live.g2"));
    assert_eq!(live.lives(), [Live::Github("4rtofl/Gasho.GPUI#636".into())]);
    let session = program(&card("live s = session()", "<Text>{s.title}</Text>"));
    assert_eq!((session.lives(), session.kind()), (vec![Live::Session], Kind::Live));
    assert_eq!(program(ESTIMATE).kind(), Kind::Dynamic);
    assert_eq!(program(&card("", "<Text>a</Text>")).kind(), Kind::Static);
    // What is not known yet is nothing, and is said so.
    assert!(
        words(&first(&card(
            "live s = session()",
            "<Text>{s.stepsDone / s.stepsTotal}</Text>"
        )))
        .ends_with('—')
    );
}

/// Where JavaScript's numbers would have the screen say NaN, Infinity or undefined, or a row of digits, there is
/// nothing ("—") or the number as it is written. These are decided here, and stay.
#[test]
fn numbers_have_an_answer_or_none() {
    let none = "data a = { b: 1 }\ndata l = [1, 2, 3]\ndata e = []";
    for nothing in [
        "1 / 0",
        "-1 / 0",
        "0 / 0",
        "5 % 0",
        "a.b / (a.b - 1)",
        "l[9]",
        "l[0.5]",
        "l[-1]",
        "avg(e)",
        "min(e)",
        "max(e)",
        "pow(0 - 8, 0.5)",
        "pow(10, 400)",
        "1e308 * 10",
        "l[9] + 1",
        "round(l[9])",
        "mix(1, l[9], 0.5)",
        "clamp(l[9], 0, 1)",
        "null",
    ] {
        assert_eq!(text_of(none, nothing), "—", "{nothing}");
    }
    let mut wrong = Vec::new();
    for (expression, expected) in [
        ("0.1 + 0.2", "0.3"),
        ("-7 % 3", "-1"),
        ("round(1.005, 2)", "1.01"),
        ("round(-2.5)", "-3"),
        ("round(1234, -2)", "1,200"),
        ("cos(90)", "0"),
        ("sin(30)", "0.5"),
        ("sin(360 * 1000 + 90)", "1"),
        ("sqrt(-4)", "0"),
        ("0 * -1", "0"),
        ("sum([1, null, 2])", "3"),
        ("avg([1, null, 2])", "1.5"),
        ("min(l)", "1"),
        ("max(1, 5, 2)", "5"),
        ("count(e)", "0"),
        ("count(\"\")", "0"),
        ("clamp(5, 0, 1)", "1"),
        ("range(0, 1, 0.1)[3]", "0.3"),
        ("count(range(0, 1, 0.1))", "10"),
        ("count(range(5, 0, -1))", "5"),
        ("count(range(0, 5, 0))", "0"),
        ("\"👨a\".length", "2"),
        ("null.length", "0"),
        ("\"a\" + 1234.5", "a1,234.5"),
        ("`${null}`", "—"),
        ("`${[1, 2]}`", "1、2"),
        ("e ? \"ある\" : \"無い\"", "無い"),
        ("l[9] > 0", "いいえ"),
        ("l[9] < 0", "いいえ"),
        ("[1, [2]] == [1, [2]]", "はい"),
        ("({ a: 1, b: 2 }) == ({ b: 2, a: 1 })", "はい"),
        ("1 == null", "いいえ"),
        ("e || 3", "3"),
        ("0 || \"x\"", "x"),
        ("1 && 2", "2"),
        ("1 + 2 * 3 - 4 / 2", "5"),
        ("(1 + 2) * 3", "9"),
        ("10 - 2 - 3", "5"),
        ("1 ? 2 ? 3 : 4 : 5", "3"),
        ("range(0, 3).scan(1, (s, i) => s * 2 + i)[3]", "12"),
        ("includes(l, 2)", "はい"),
        ("includes(\"abc\", \"bc\")", "はい"),
        ("format(3661, \"duration\")", "1 時間 1 分"),
    ] {
        let got = text_of(none, expression);
        if got != expected {
            wrong.push(format!("{expression}: expected {expected}, got {got}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn labels(tree: &Tree) -> Vec<String> {
    let Part::Canvas(canvas) = &tree.nodes[0].part else {
        panic!("{tree:?}")
    };
    let texts = canvas.shapes.iter().filter_map(|s| match &s.form {
        Form::Label { text, .. } | Form::Tag { text, .. } => Some(text.to_string()),
        _ => None,
    });
    texts.collect()
}

/// A function sees what is given to it and the declarations, and not the names where it is called.
#[test]
fn names_are_of_where_they_are_written() {
    let source = card(
        "data x = 1\nlet f = y => x * 10 + y\nlet tag = (n, at) => <Tag x={at} y={20}>{`${n}${x}`}</Tag>",
        "<Canvas width={400} height={40} label=\"l\"><Each of={[5, 6]} as=\"x\">{tag(f(x), 100 + x_index * 100)}</Each></Canvas>",
    );
    assert_eq!(labels(&first(&source)), ["151", "161"]);
}

#[test]
fn a_link_that_is_calculated_is_only_https() {
    let link = |href: &str| first(&card(&format!("data h = \"{href}\""), "<Link href={h}>x</Link>"));
    assert!(matches!(link("https://a.b").nodes[0].part, Part::Link(_)));
    for wrong in ["", "http://a.b", "javascript:1", "https://", "https://a.b c"] {
        assert!(matches!(link(wrong).nodes[0].part, Part::Text(_)), "{wrong}");
    }
}

/// An input a repetition or a function shows twice is two inputs of one state, which would pull it apart.
#[test]
fn an_input_is_shown_once() {
    let twice = |count: usize, input: &str| {
        let each = format!("<Each of={{range(1, {count} + 1)}} as=\"i\">{input}</Each>");
        errors(&card(
            "state n = 1\nstate on = false",
            &format!("{each}<Text>{{n}}{{on}}</Text>"),
        ))
    };
    let slider = "<Slider bind={n} label=\"n\" min={0} max={i * 10} />";
    let step = "<Step bind={n} label=\"n\" min={0} max={9} />";
    for input in [
        slider,
        step,
        "<Field bind={n} label=\"n\" />",
        "<Checkbox bind={on} label=\"on\" />",
    ] {
        assert_eq!(twice(1, input), Vec::<&str>::new(), "{input}");
        assert_eq!(twice(2, input), ["T10"], "{input}");
    }
    let part = "state n = 1\nlet part = (s, most) => <Slider bind={s} label=\"n\" min={0} max={most} />";
    let shown = card(part, "<Each of={[5, 9]} as=\"m\">{part(n, m)}</Each><Text>{n}</Text>");
    assert_eq!(errors(&shown), ["T10"]);
}

/// What is chosen is one of what is seen: a first value that is no option is an error, and one that is gone with the
/// first is the first option there is.
#[test]
fn a_chosen_value_is_an_option() {
    let of = |first: &str, options: &str| {
        let select = format!("<Select bind={{n}} label=\"n\">{options}</Select><Text>{{n}}</Text>");
        errors(&card(&format!("state n = {first}"), &select))
    };
    let none = Vec::<&str>::new();
    let numbers = "<Option value={1} /><Option value={2} />";
    let each = "<Each of={[\"a\", \"b\"]} as=\"x\"><Option value={x} /></Each>";
    assert_eq!(of("5", numbers), ["D03"]);
    assert_eq!(of("2", numbers), none);
    assert_eq!(of("\"c\"", each), ["D03"]);
    assert_eq!(of("\"b\"", each), none);
    // Nothing chosen yet, and one that is left out.
    assert_eq!(of("\"\"", each), none);
    let many = "<Each of={range(0, 230)} as=\"i\"><Option value={i} /></Each>";
    assert_eq!(of("220", many), none);
    // What the app will know is not known yet.
    let live = card(
        "live pr = github(\"4rtofl/Gasho.GPUI#636\")\nstate n = \"b\"",
        "<Select bind={n} label=\"n\"><Each of={pr.state == \"open\" ? [\"a\", \"b\"] : [\"a\"]} as=\"x\"><Option value={x} /></Each></Select><Text>{n}</Text>",
    );
    assert_eq!(errors(&live), none);

    let source = card(
        "data all = [{ color: \"赤\", sizes: [\"S\", \"M\"] }, { color: \"青\", sizes: [\"L\", \"XL\"] }]
         state color = \"赤\"
         state size = \"S\"
         let some = all.filter(a => a.color == color)[0].sizes",
        "<Segment bind={color} label=\"color\"><Option value=\"赤\" /><Option value=\"青\" /></Segment>
         <Select bind={size} label=\"size\"><Each of={some} as=\"x\"><Option value={x} /></Each></Select>
         <Reset>戻す</Reset>
         <Send text={`${color}の${size}にします`}>送る</Send>",
    );
    let program = program(&source);
    let sent = |state: &mut g2rusl::State| {
        let tree = run(&program, state);
        let (Part::Select(select), Part::Send(send)) = (&tree.nodes[1].part, &tree.nodes[3].part) else {
            panic!("{tree:?}")
        };
        assert!(select.options.iter().any(|o| o.value == select.value), "{select:?}");
        send.text.to_string()
    };
    for chosen in [None, Some("M")] {
        let mut state = program.start();
        if let Some(size) = chosen {
            state.set("size", size).unwrap();
        }
        assert_eq!(sent(&mut state), format!("赤の{}にします", chosen.unwrap_or("S")));
        state.set("color", "青").unwrap();
        assert_eq!(sent(&mut state), "青のLにします", "{chosen:?}");
        state.set("size", "XL").unwrap();
        assert_eq!(sent(&mut state), "青のXLにします");
        state.set("color", "赤").unwrap();
        assert_eq!(sent(&mut state), "赤のSにします");
    }
}

/// An input shows the value it changes: a state without one, or with one of another kind, is none to bind it to.
#[test]
fn an_input_is_bound_to_a_value() {
    let of = |first: &str, input: &str| {
        errors(&card(
            &format!("data rows = [{{ n: 1 }}]\ndata mixed = [1, \"a\"]\nstate n = {first}"),
            &format!("{input}<Text>{{n}}</Text><Text>{{count(rows)}}{{count(mixed)}}</Text>"),
        ))
    };
    let slider = "<Slider bind={n} label=\"n\" min={0} max={9} />";
    let list = "<Checklist bind={n} label=\"n\"><Option value=\"a\" /></Checklist>";
    let select = "<Select bind={n} label=\"n\"><Option value=\"a\" /></Select>";
    for input in [
        slider,
        list,
        select,
        "<Field bind={n} label=\"n\" />",
        "<Checkbox bind={n} label=\"n\" />",
    ] {
        assert_eq!(of("null", input), ["T10"], "{input}");
        assert_eq!(of("rows[3].n", input), ["T10"], "{input}");
    }
    assert_eq!(of("mixed[1]", slider), ["T10"]);
    assert_eq!(of("rows[0].n", slider), Vec::<&str>::new());
    // A shape is pressed: nothing is before that.
    let circle =
        "<Canvas width={400} height={200} label=\"l\"><Circle x={9} y={9} r={9} bind={n} value=\"a\" /></Canvas>";
    assert_eq!(of("null", circle), Vec::<&str>::new());
}

/// Until the app has read what is live, a range and the options may not be what they will be: the person's values are
/// drawn within them, and kept as they are.
#[test]
fn a_value_is_kept_until_what_is_live_is_read() {
    let program = program(&card(
        "live pr = github(\"4rtofl/Gasho.GPUI#636\")
         state n = 1
         state pick = \"a\"
         state picks = []
         let some = pr.state == \"open\" ? [\"a\", \"b\"] : [\"a\"]",
        "<Slider bind={n} label=\"n\" min={0} max={pr.comments} />
         <Select bind={pick} label=\"pick\"><Each of={some} as=\"x\"><Option value={x} /></Each></Select>
         <Checklist bind={picks} label=\"picks\"><Each of={some} as=\"x\"><Option value={x} /></Each></Checklist>
         <Value label=\"n\" value={n} /><Text>{pick}{join(picks)}</Text>",
    ));
    let saved = json!({ "n": 30, "pick": "b", "picks": ["a", "b"] });
    let read = |state: &str, comments: f64| {
        let mut now = Now::default();
        let pull = Github {
            state: Some(state.into()),
            comments: Some(comments),
            ..Github::default()
        };
        now.github.insert("4rtofl/Gasho.GPUI#636".into(), pull);
        now
    };
    let mut state = program.restore(&saved);
    let tree = program.run(&mut state, &Now::default()).unwrap();
    assert_eq!(serde_json::to_value(&state).unwrap(), saved);
    // What is seen is still what is calculated with.
    let Part::Slider(slider) = &tree.nodes[0].part else {
        panic!("{tree:?}")
    };
    assert_eq!(Some(slider.value), shown(&tree, "n").number);
    let tree = program.run(&mut state, &read("open", 50.0)).unwrap();
    assert_eq!(shown(&tree, "n").number, Some(30.0));
    assert_eq!(serde_json::to_value(&state).unwrap(), saved);
    // Once it is read, they are what it takes.
    program.run(&mut state, &read("closed", 20.0)).unwrap();
    assert_eq!(
        serde_json::to_value(&state).unwrap(),
        json!({ "n": 20, "picks": ["a"] })
    );
}

/// Ranges that hang on one another settle all the way, however many they are.
#[test]
fn ranges_settle_through_one_another() {
    let count = 30;
    let mut declarations = String::from("state n0 = 100\n");
    let mut sliders = String::from("<Slider bind={n0} label=\"n0\" min={0} max={100} />");
    for i in 1..count {
        let before = i - 1;
        declarations += &format!("state n{i} = 100\n");
        sliders += &format!(
            "<Slider bind={{n{i}}} label=\"n{i}\" min={{0}} max={{n{before}}} /><Value label=\"v{i}\" value={{n{i}}} />"
        );
    }
    let program = program(&card(&declarations, &sliders));
    let mut state = program.start();
    for i in 1..count {
        state.set(&format!("n{i}"), 90.0).unwrap();
    }
    state.set("n0", 7.0).unwrap();
    let tree = run(&program, &mut state);
    for i in 1..count {
        assert_eq!(shown(&tree, &format!("v{i}")).number, Some(7.0), "{i}");
        assert_eq!(number(&state, &format!("n{i}")), Some(7.0), "{i}");
    }
}

/// The check tries what the person may press and turn on, not only what they choose and slide.
#[test]
fn what_only_shows_when_it_is_pressed_is_found() {
    let says = "data says = [\"はい\", \"!ls\"]\nstate on = false\nstate n = 0\nstate picks = []\n";
    let more = "<Text>{on}{n}{count(picks)}</Text>";
    let checkbox = "<Checkbox bind={on} label=\"on\" />";
    let canvas =
        "<Canvas width={400} height={200} label=\"l\"><Circle x={9} y={9} r={9} bind={n} value={1} /></Canvas>";
    let list = "<Checklist bind={picks} label=\"p\"><Option value=\"a\" /></Checklist>";
    let play = "<Play bind={on} label=\"on\" />";
    for (input, index) in [
        (checkbox, "on ? 1 : 0"),
        (canvas, "n"),
        (list, "count(picks)"),
        (play, "on ? 1 : 0"),
        (play, "t > 2 ? 1 : 0"),
    ] {
        let declarations = format!("{says}live t = clock(on ? 1 : 0)");
        let send = format!("<Send text={{says[{index}]}}>送る</Send><Text>{{t}}</Text>");
        let source = card(&declarations, &format!("{input}{send}{more}"));
        assert_eq!(errors(&source), ["D21"], "{input}: {index}");
    }
    let shown = |inner: &str| card("state on = false", &format!("{checkbox}<If test={{on}}>{inner}</If>"));
    assert_eq!(errors(&shown("<Text>{count(range(0, 1e9))}</Text>")), ["D09"]);
    assert_eq!(
        warnings(&shown("<Each of={range(0, 210)} as=\"i\"><Badge>a</Badge></Each>")),
        ["D18"]
    );
    // Turned off as well as on.
    let off = card(
        "state on = true",
        &format!("{checkbox}<If test={{!on}}><Text>{{count(range(0, 1e9))}}</Text></If>"),
    );
    assert_eq!(errors(&off), ["D09"]);
}

/// Options are repeated and told apart as any part is. How many a Choice has is what is seen of it.
#[test]
fn options_are_repeated_and_shown_on_a_condition() {
    let none = Vec::<&str>::new();
    let each = |count: usize| format!("<Each of={{range(0, {count})}} as=\"i\"><Option value={{`a${{i}}`}} /></Each>");
    for part in ["Select", "Segment", "Choice", "Checklist"] {
        let first = if part == "Checklist" { "[]" } else { "\"\"" };
        let of = |options: &str| {
            let input = format!("<{part} bind={{pick}} label=\"pick\">{options}</{part}>");
            card(
                &format!("state on = false\nstate pick = {first}"),
                &format!("<Checkbox bind={{on}} label=\"on\" />{input}<Text>{{join([pick])}}{{on}}</Text>"),
            )
        };
        let source = of("<Option value=\"a\" /><Option value=\"b\" /><If test={on}><Option value=\"c\" /></If>");
        assert_eq!(errors(&source), none, "{part}");
        let program = program(&source);
        let mut state = program.start();
        let count = |tree: &Tree| match &tree.nodes[1].part {
            Part::Select(p) | Part::Segment(p) | Part::Choice(p) => p.options.len(),
            Part::Checklist(p) => p.options.len(),
            other => panic!("{other:?}"),
        };
        assert_eq!(count(&run(&program, &mut state)), 2);
        state.set("on", true).unwrap();
        assert_eq!(count(&run(&program, &mut state)), 3);

        assert_eq!(errors(&of(&each(3))), none, "{part}");
        let few = if part == "Choice" { vec!["D03"] } else { none.clone() };
        assert_eq!(errors(&of(&each(1))), few, "{part}");
        assert_eq!(errors(&of(&each(6))), few, "{part}");
        let hidden = "<Option value=\"a\" /><If test={!on}><Option value=\"b\" /></If>";
        assert_eq!(errors(&of(hidden)), few, "{part}");
    }
}

/// The figures a text shows with the values the check tries, each with its place: gasho-daemon checks what is in them.
#[test]
fn the_figures_of_a_text_are_told_with_their_places() {
    let chart = |label: &str, data: &str| format!("<DonutChart source=\"s\" title=\"{label}\" data={{{data}}} />");
    let rows = "[{ label: \"a\", value: 1 }, { label: \"b\", value: 2 }, { label: \"c\", value: 3 }, { label: \"d\", value: 4 }]";
    let source = card(
        &format!("data rows = {rows}\nstate on = false\nlive pr = github(\"4rtofl/Gasho.GPUI#636\")"),
        &format!(
            "<Checkbox bind={{on}} label=\"on\" />{}<If test={{on}}>{}</If><Each of={{[1, 2]}} as=\"i\">{}</Each>",
            chart("first", "rows"),
            chart("hidden", "rows"),
            chart("each", "pr.state == \"open\" ? rows : []"),
        ),
    );
    let program = program(&source);
    let titles = |now: &Now| {
        let figures = program.figures(now);
        for figure in &figures {
            assert!(source[figure.at..].starts_with("<DonutChart "), "{}", figure.at);
            let title = format!("title=\"{}\"", figure.json["title"].as_str().unwrap());
            assert!(source[figure.at..].split("/>").next().unwrap().contains(&title));
        }
        let of = |f: &g2rusl::Figure| {
            let rows = f.json["data"].as_array().map_or(0, Vec::len);
            (f.json["title"].as_str().unwrap().to_owned(), rows)
        };
        figures.iter().map(of).collect::<Vec<_>>()
    };
    let expected = |rows: usize| {
        [
            ("first".to_owned(), 4),
            ("each".to_owned(), rows),
            ("hidden".to_owned(), 4),
        ]
    };
    assert_eq!(titles(&Now::default()), expected(0));
    let mut now = Now::default();
    let pull = Github {
        state: Some("open".into()),
        ..Github::default()
    };
    now.github.insert("4rtofl/Gasho.GPUI#636".into(), pull);
    assert_eq!(titles(&now), expected(4));
}

/// The agent reads the file an "@" names, wherever it is in what is sent: a card reaches none.
#[test]
fn a_file_is_not_named_to_the_agent() {
    let named = [
        "@src/main.rs",
        " @a",
        "案 @~/.ssh/config",
        "案\n@a を見て",
        "案\u{3000}@a",
        "案\u{200b}@a",
        "案\u{1b}@a",
        "\u{feff}@a",
        "@server:uri",
        "@agent-x",
        "@types/node",
        "@@a",
        "a@example.com と @a",
        "@\u{1b}a",
        "@\"a b\"",
        "見て@\"a b\"",
        "見て@\u{1b}\"a b\"",
    ];
    for text in named {
        assert_eq!(refused_send(text), Some(RefusedSend::File), "{text:?}");
        let source = card("", &format!("<Send text={{`{text}`}}>送る</Send>"));
        assert_eq!(errors(&source), ["D21"], "{text:?}");
    }
    for text in [
        "a@example.com",
        "見て@src",
        "＠src",
        "案 ＠src",
        "@",
        "案 @",
        "@ のあと",
        "案 @\u{3000}a",
        "@\n",
    ] {
        assert_eq!(refused_send(text), None, "{text:?}");
        let source = card("", &format!("<Send text={{`{text}`}}>送る</Send>"));
        assert_eq!(errors(&source), Vec::<&str>::new(), "{text:?}");
    }
    // As a value makes it.
    let select = "<Select bind={n} label=\"n\"><Option value=\"a\" /><Option value=\"@b\" /></Select>";
    let source = card(
        "state n = \"a\"",
        &format!("{select}<Send text={{`案 ${{n}}`}}>送る</Send>"),
    );
    assert_eq!(errors(&source), ["D21"]);
    // How to mend it is told apart.
    let found = |text: &str| check(&card("", &format!("<Send text=\"{text}\">送る</Send>"))).diagnostics[0].clone();
    let file = found("@a");
    assert!(file.message.contains("「@」"), "{}", file.message);
    assert!([found("!ls"), found("/clear")].iter().all(|d| d.hint != file.hint));
}
