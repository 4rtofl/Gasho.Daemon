// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The limits (`g2rusl::limits`): whatever a text is, it ends within them, and says which it meets.
mod common;

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use common::{card, errors, first, program, run, warnings, words};
use g2rusl::tree::{Form, Part};
use g2rusl::{Now, StopReason, check, limits};

/// Checks a text that goes over a limit: it is D09, and soon.
fn over(name: &str, source: &str) {
    let start = Instant::now();
    let checked = check(source);
    let took = start.elapsed();
    assert!(checked.program.is_none(), "{name}");
    let codes: Vec<&str> = checked.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.contains(&"D09"), "{name}: {}", checked.report());
    // Far more than it takes, for a debug build on a busy runner; what does not end takes longer than any.
    assert!(took < Duration::from_secs(10), "{name} took {took:?}");
}

fn drawing(shapes: &str) -> String {
    format!("<Canvas width={{400}} height={{200}} label=\"l\">{shapes}</Canvas>")
}

#[test]
fn a_text_over_32_kb_is_not_read() {
    let whole = |length: usize| {
        let empty = card("", "<Text></Text>").len();
        card("", &format!("<Text>{}</Text>", "a".repeat(length - empty)))
    };
    assert_eq!(errors(&whole(limits::SOURCE)), Vec::<&str>::new());
    assert_eq!(errors(&whole(limits::SOURCE + 1)), ["D09"]);
}

#[test]
fn deep_nesting_ends_in_an_error() {
    let deep = |open: &str, inner: &str, close: &str, times: usize| {
        let text = format!("{}{inner}{}", open.repeat(times), close.repeat(times));
        card(&format!("data a = {text}"), "<Text>{a}</Text>")
    };
    over("( )", &deep("(", "1", ")", 10_000));
    over("[ ]", &deep("[", "1", "]", 10_000));
    over("{ }", &deep("{a:", "1", "}", 5_000));
    over("`${ }`", &deep("`${", "1", "}`", 5_000));
    over("!", &deep("!", "1", "", 20_000));
    over("-", &deep("- ", "1", "", 10_000));
    over(
        "+",
        &card(&format!("data a = 1{}", " + 1".repeat(5_000)), "<Text>{a}</Text>"),
    );
    over("? :", &deep("1 ? 1 : ", "1", "", 3_000));
    over(
        ".",
        &card(&format!("data a = 1{}", ".a".repeat(10_000)), "<Text>{a}</Text>"),
    );
    over(
        "tags",
        &card(
            "",
            &format!("{}<Text>a</Text>{}", "<Stack>".repeat(2_000), "</Stack>".repeat(2_000)),
        ),
    );
    let stacks = limits::DEPTH;
    over(
        "parts",
        &card(
            "",
            &format!(
                "{}<Text>a</Text>{}",
                "<Stack>".repeat(stacks),
                "</Stack>".repeat(stacks)
            ),
        ),
    );
}

/// Where a `{ }` that cannot be read ends is not always where its reading stopped: what is between is not read again,
/// or each part in another would double the work.
#[test]
fn a_text_is_not_read_over_and_over() {
    let ends = |name: &str, source: &str| {
        let start = Instant::now();
        let checked = check(source);
        let took = start.elapsed();
        assert!(checked.program.is_none(), "{name}");
        assert!(took < Duration::from_secs(10), "{name} took {took:?}");
        assert!(checked.diagnostics.len() <= 40, "{name}: {}", checked.diagnostics.len());
    };
    for piece in [
        // A brace in a comment, in words, and in strings.
        "<A x={/*}*/()=>",
        "<A x={//}\n()=>",
        "<A x={()=><B>}>",
        "<A x={()=><B>'}'>",
        "<A x={()=><B>`}>",
        "<A x={()=><B y=\"}\">}>",
        "<A x={()=>(<B>/*}*/}>",
        "<A x={f(`${/*`}*/()=>",
        "<A>{/*}*/f(()=><B>}",
        "{()=><A>}",
    ] {
        for times in [1, 2, 13, 20, 25, 39, 60, 1_000] {
            let text = piece.repeat(times);
            ends(piece, &format!("{text}<A>"));
            ends(piece, &card("", &text));
            ends(
                piece,
                &format!("let f = {text}\n<Card title=\"t\"><Text>a</Text></Card>"),
            );
        }
    }

    // Each `{ }` is wrong at its end, and is gone over to there: many times the text, together.
    let mut nested = format!("<Text>{}</Text>", "a".repeat(30_000));
    for _ in 0..35 {
        nested = format!("<A x={{()=>{nested} b}}/>");
    }
    over("wrong at each end", &card("", &nested));
    // One is only a wrong text, as any.
    let one = card("", &format!("<Text x={{()=><Text>{}</Text> b}}/>", "a".repeat(30_000)));
    assert!(!errors(&one).contains(&"D09"), "{}", check(&one).report());
}

/// What is not a calculation of its own takes steps too, however often a text has it done: looking for a name among
/// many, comparing attributes, and following what is given.
#[test]
fn a_text_is_checked_soon_whatever_it_repeats() {
    let ends = |name: &str, source: &str| {
        assert!(source.len() <= limits::SOURCE, "{name}: {}", source.len());
        let start = Instant::now();
        let checked = check(source);
        let took = start.elapsed();
        assert!(took < Duration::from_secs(10), "{name} took {took:?}");
        checked
    };
    // 2^16 calls of the last one, in what is checked and what is calculated.
    let twice = |first: &str| {
        let mut out = format!("let f0 = {first}\n");
        for i in 1..=16 {
            writeln!(out, "let f{i} = x => f{0}(x) + f{0}(x)", i - 1).unwrap();
        }
        out
    };
    let many = |count: usize, of: &str| (0..count).map(|i| of.replace('#', &i.to_string())).collect::<String>();
    let calls = |body: &str, declarations: &str| {
        card(
            &format!("{declarations}let part = () => <Stack>{body}</Stack>"),
            &"{part()}".repeat(200),
        )
    };

    let functions = many(1_200, "let abcdefg# = x => 1\n");
    let source = card(
        &format!("{functions}{}", twice("x => abcdefh(x)")),
        "<Text>{f16(1)}</Text>",
    );
    assert!(ends("a function there is not", &source).program.is_none());
    let long = "a".repeat(20_000);
    let source = card(&twice(&format!("x => {long}(x)")), "<Text>{f16(1)}</Text>");
    assert!(ends("a long name there is not", &source).program.is_none());

    let source = card(
        &many(1_300, "let abcd# = 1\n"),
        &format!("<Text>{}</Text>", many(1_000, "{abce#}")),
    );
    assert!(ends("names there are not", &source).program.is_none());

    let source = calls(&"<Text abc=\"1\">a</Text>".repeat(500), "");
    assert!(ends("attributes there are not", &source).program.is_none());
    let source = calls(&format!("<Text {}>a</Text>", "a ".repeat(12_000)), "");
    assert!(ends("an attribute many times", &source).program.is_none());
    let source = calls(&"<Slidr />".repeat(2_000), "");
    assert!(ends("parts there are not", &source).program.is_none());
    let source = calls(
        &"<Slider bind={n} label=\"n\" min={0} max={9} />".repeat(400),
        "state n = 1\n",
    );
    assert!(ends("inputs of one state", &source).program.is_none());
    let source = calls(
        &"<Send text={long}>a</Send>".repeat(300),
        &format!("data long = \"{long}\"\n"),
    );
    assert!(ends("a long text to send", &source).program.is_none());

    // Many given at once: each of them is looked for among all.
    let names: Vec<String> = (0..1_500).map(|i| format!("p{i}")).collect();
    let given = vec!["1"; names.len()].join(",");
    let sum = names.iter().rev().take(1_000).cloned().collect::<Vec<_>>().join(",");
    let source = card(
        &format!("let f = ({}) => count([{sum}])\n", names.join(",")),
        &format!("<Text>{}</Text>", format!("{{f({given})}}").repeat(3)),
    );
    ends("many names in a function", &source);
    ends("states", &card(&many(1_500, "state a# = 1\n"), "<Text>a</Text>"));
    ends("data", &card(&many(1_500, "data a# = [1]\n"), "<Text>a</Text>"));

    // Each value sent hangs on the one before it, twice.
    let mut texts = String::from("let t0 = \"\"\n");
    for i in 1..=700 {
        writeln!(texts, "let t{i} = 1 > 2 ? `${{t{0}}}${{t{0}}}` : \"a\"", i - 1).unwrap();
    }
    let checked = ends("a text that may be empty", &card(&texts, "<Send text={t700}>a</Send>"));
    assert!(checked.program.is_some(), "{}", checked.report());
}

/// The comments and strings in a `{ }` that cannot be read are not where it ends: what is after it is read as it is.
#[test]
fn what_is_after_a_wrong_value_is_still_checked() {
    for wrong in ["1 + /*}*/", "1 + // }\n", "\"}\" +", "`}` +", "f(/* \" */ 1 +"] {
        let text = card("", &format!("<Text>{{{wrong}}}</Text><Buton>a</Buton>"));
        assert_eq!(errors(&text), ["S03", "T08"], "{wrong}: {}", check(&text).report());
    }
}

/// A text wrong all over keeps no more problems than it can say, and an error is not lost among warnings.
#[test]
fn a_text_wrong_all_over_is_told_soon() {
    let wrong = "<A b c=1 />".repeat(2_900);
    let checked = check(&card("", &wrong));
    assert!(checked.program.is_none());
    assert_eq!(checked.diagnostics.len(), 40);

    // Each data is not used (D11); the last line is wrong.
    let unused: String = (0..1_500).map(|i| format!("data a{i} = 1\n")).collect();
    let text = card(&unused, "<Text color=\"red\">a</Text>");
    assert_eq!(errors(&text), ["T09"]);
}

#[test]
fn calculations_that_would_not_end_do() {
    // Each calls the one before it twice: 2^40 calls.
    let mut doubling = String::from("let f0 = x => x + 1\n");
    for i in 1..=40 {
        writeln!(doubling, "let f{i} = x => f{0}(x) + f{0}(x)", i - 1).unwrap();
    }
    over("functions", &card(&doubling, "<Text>{f40(1)}</Text>"));

    let nested =
        "count(range(0, 1000).map(a => count(range(0, 1000).map(b => count(range(0, 1000).map(c => a + b + c))))))";
    over("lists of lists", &card("", &format!("<Text>{{{nested}}}</Text>")));

    let mut text = String::from("data t0 = \"0123456789\"\n");
    let mut list = String::from("data l0 = [1]\n");
    let mut other = String::from("data m0 = [1]\n");
    for i in 1..=40 {
        writeln!(text, "let t{i} = `${{t{0}}}${{t{0}}}`", i - 1).unwrap();
    }
    for i in 1..=14 {
        writeln!(list, "let l{i} = [{}]", vec![format!("l{}", i - 1); 12].join(", ")).unwrap();
        writeln!(other, "let m{i} = [{}]", vec![format!("m{}", i - 1); 12].join(", ")).unwrap();
    }
    over("a text that doubles", &card(&text, "<Text>{t40}</Text>"));
    over("a list in words", &card(&list, "<Text>{join(l14)}</Text>"));
    over(
        "lists compared",
        &card(&format!("{list}{other}"), "<If test={l14 == m14}><Text>a</Text></If>"),
    );
    over(
        "a list as JSON",
        &card(&list, "<DataTable source=\"s\" columns={l14} rows={[]} />"),
    );

    over("range", &card("", "<Text>{count(range(0, 1e9))}</Text>"));
    over("a small step", &card("", "<Text>{count(range(0, 1, 1e-300))}</Text>"));
    over(
        "values in values",
        &card(
            "let l = range(0, 40).scan([], (a, i) => [a])",
            "<Text>{count(l)}</Text>",
        ),
    );
}

/// Whether a shape is the chosen one is asked as `==` is: step by step.
#[test]
fn what_a_shape_gives_is_compared_within_the_steps() {
    let mut lists = String::from("data l0 = [1]\ndata m0 = [1]\n");
    for i in 1..=14 {
        for name in ["l", "m"] {
            let inner = vec![format!("{name}{}", i - 1); 12].join(", ");
            writeln!(lists, "data {name}{i} = [{inner}]").unwrap();
        }
    }
    let circle = drawing("<Circle x={9} y={9} r={1} bind={s} value={m13} />");
    let text = card(
        &format!("{lists}state s = l14"),
        &format!("{circle}<Text>{{count(s)}}</Text>"),
    );
    over("a list of lists that is pressed", &text);
}

/// A unit is copied for each number: only a short one is taken, wherever it is given.
#[test]
fn a_long_unit_is_not_copied_for_each_number() {
    let long = format!("data u = \"{}\"", "あ".repeat(10_000));
    let many = "count(range(0, 1000).map(i => range(0, 60).map(j => format(j, u))))";
    over("format", &card(&long, &format!("<Text>{{{many}}}</Text>")));
    let many = many.replace("format(j, u)", "format(j, { style: \"currency\", currency: u })");
    over("a currency", &card(&long, &format!("<Text>{{{many}}}</Text>")));
    over("a Value", &card(&long, "<Value label=\"v\" value={1} format={u} />"));
    over(
        "a Value's record",
        &card(&long, "<Value label=\"v\" value={1} format={{ unit: u }} />"),
    );
    let slider = "<Slider bind={n} label=\"n\" min={0} max={9} unit={u} /><Text>{n}</Text>";
    over("a Slider", &card(&format!("{long}\nstate n = 1"), slider));

    let unit = |length: usize| {
        errors(&card(
            "",
            &format!("<Text>{{format(1, \"{}\")}}</Text>", "あ".repeat(length)),
        ))
    };
    assert_eq!(unit(limits::UNIT), Vec::<&str>::new());
    assert_eq!(unit(limits::UNIT + 1), ["D09"]);
}

/// Texts are shared in a tree, but whoever shows it copies each: together they stay within TEXT.
#[test]
fn a_text_shown_over_and_over_is_an_error() {
    let long = format!("data t = \"{}\"", "あ".repeat(9_000));
    let each = |inner: &str| format!("<Each of={{range(0, 200)}} as=\"i\">{inner}</Each>");
    let shown = |name: &str, body: &str| over(name, &card(&long, body));
    shown("texts", &each("<Text>{t}</Text>"));
    shown("words side by side", &format!("<Text>{}</Text>", "{t}".repeat(200)));
    shown("a node of words", &"{t}".repeat(200));
    shown("labels", &each("<Badge>{t}</Badge>"));
    shown("shapes", &drawing(&each("<Label x={9} y={9}>{t}</Label>")));
    let table = "<DataTable source=\"s\" columns={[{ key: \"a\" }]} rows={range(0, 200).map(i => ({ a: t }))} />";
    shown("a table", table);
    let options = each("<Option value={i} label={`${i}`} note={t} />");
    let select = format!("<Select bind={{n}} label=\"n\">{options}</Select><Text>{{n}}</Text>");
    over("options", &card(&format!("{long}\nstate n = 0"), &select));
}

/// What the person writes counts too, and leaves the values as they were.
#[test]
fn what_is_written_is_not_shown_over_and_over() {
    let text = card(
        "state t = \"\"",
        "<Field bind={t} label=\"t\" /><Each of={range(0, 100)} as=\"i\"><Text>{i}{t}</Text></Each>",
    );
    let program = program(&text);
    let mut state = program.start();
    state.set("t", "a".repeat(limits::STATE_TEXT).as_str()).unwrap();
    let stopped = program.run(&mut state, &Now::default()).unwrap_err();
    assert_eq!(stopped.reason, StopReason::Text { most_kb: 256 });
    state.set("t", "a").unwrap();
    run(&program, &mut state);
}

/// Near the limit, the words are about as long as what the tree has.
#[test]
fn the_words_of_a_tree_are_as_short_as_its_texts() {
    let long = format!("data t = \"{}\"", "あ".repeat(9_000));
    // Each of 1000 columns is the same one.
    let table = "<DataTable source=\"s\" columns={range(0, 1000).map(i => ({ key: \"a\" }))} rows={range(0, 5).map(i => ({ a: t }))} />";
    for body in [table, "<Each of={range(0, 5)} as=\"i\"><Text>{t}</Text></Each>"] {
        let source = card(&long, body);
        let checked = check(&source);
        let Some(program) = checked.program else {
            panic!("{}", checked.report())
        };
        let said = words(&run(&program, &mut program.start()));
        assert!(said.len() < 2 * limits::TEXT, "{}", said.len());
    }
}

/// A warning says which words it is of, and not all of them.
#[test]
fn a_message_does_not_repeat_a_long_text() {
    let label = format!("<Label x={{9}} y={{9}}>{}</Label>", "あ".repeat(5_000));
    let checked = check(&card("", &drawing(&label)));
    assert!(checked.program.is_some(), "{}", checked.report());
    assert!(
        checked.diagnostics.iter().any(|d| d.code == "D13"),
        "{}",
        checked.report()
    );
    for d in &checked.diagnostics {
        assert!(d.message.chars().count() < 200, "{}", d.message);
    }
}

/// Records of many fields are compared as the checker reads them, too.
#[test]
fn records_of_many_fields_are_checked_soon() {
    let record = |name: &str| {
        let fields: Vec<String> = (0..900).map(|i| format!("{name}{i}:1")).collect();
        format!("data {name} = {{ {} }}", fields.join(","))
    };
    let list = "a,b,".repeat(1_500);
    let source = card(
        &format!("{}\n{}\ndata l = [{list}]", record("a"), record("b")),
        "<Text>{count(l)}</Text>",
    );
    over("records", &source);
}

#[test]
fn a_function_cannot_call_itself() {
    let text = card("let f = x => x > 0 ? f(x - 1) : 0", "<Text>{f(3)}</Text>");
    assert_eq!(errors(&text), ["T04"]);
    let two = card("let f = x => g(x)\nlet g = x => f(x)", "<Text>{f(3)}</Text>");
    assert!(errors(&two).contains(&"T04"));
}

#[test]
fn trees_over_the_limits_are_errors() {
    let each = |count: usize, inner: &str| format!("<Each of={{range(0, {count})}} as=\"i\">{inner}</Each>");
    over("parts", &card("", &each(200, "<Text>a</Text><Text>b</Text>")));
    over(
        "shapes",
        &card("", &drawing(&each(200, &"<Circle x={9} y={9} r={1} />".repeat(5)))),
    );
    let dot = "let dot = i => <Text>a</Text>";
    over("functions in a repetition", &card(dot, &each(150, "{dot(i)}{dot(i)}")));
    let sound = |notes: &str| {
        card(
            "state p = false",
            &format!("<Sound bind={{p}} label=\"a\">{notes}</Sound>"),
        )
    };
    over("a long sound", &sound("<Note pitch=\"C4\" at={29} length={2} />"));
    over(
        "many notes",
        &sound(&each(200, &"<Note pitch=\"C4\" length={0.1} />".repeat(3))),
    );
    let sends = card("", &each(3, "<Send text={`${i}`} style=\"secondary\">a</Send>"));
    over("buttons in a repetition", &sends);
}

/// At its limits a text is still shown.
#[test]
fn trees_at_the_limits_are_shown() {
    let shapes = format!(
        "<Each of={{range(0, 200)}} as=\"i\">{}</Each>",
        "<Circle x={9} y={9} r={1} />".repeat(4)
    );
    let tree = first(&card("", &drawing(&shapes)));
    let Part::Canvas(canvas) = &tree.nodes[0].part else {
        panic!("{tree:?}")
    };
    assert_eq!(canvas.shapes.len(), limits::SHAPES);
    // 399 and the card.
    let texts = "<Each of={range(0, 199)} as=\"i\"><Text>a</Text><Text>b</Text></Each><Text>c</Text>";
    assert_eq!(first(&card("", texts)).nodes.len(), limits::NODES);
}

/// A limit that only some value of the person's meets is found when the text is checked.
#[test]
fn what_a_value_makes_too_large_is_found_by_the_check() {
    let path = drawing("<Path points={range(0, n * 2).map(i => ({ x: i, y: i }))} />");
    let slider = "<Slider bind={n} label=\"数\" min={1} max={900} />";
    let text = card("state n = 1", &format!("{slider}{path}"));
    let checked = check(&text);
    assert!(checked.program.is_none());
    let found = &checked.diagnostics[0];
    assert_eq!(found.code, "D09");
    assert!(found.message.contains("数が 900 のとき"), "{}", found.message);
}

#[test]
fn what_is_left_out_of_a_repetition_is_said() {
    let list = card(
        "data all = range(0, 250)",
        "<Each of={all} as=\"i\"><Text>{i}</Text></Each>",
    );
    let checked = check(&list);
    let warned = checked.diagnostics.iter().find(|d| d.code == "D18").expect("a warning");
    assert!(warned.message.contains("50 件"), "{}", warned.message);
    let tree = first(&list);
    assert_eq!(tree.nodes.len(), limits::ITEMS + 2);
    let said = words(&tree);
    assert!(said.ends_with("199\nほか 50 件は省いています"), "{said}");

    let shapes = card(
        "",
        &drawing(
            "<Each of={range(0, 2)} as=\"a\"><Each of={range(0, 203)} as=\"i\"><Circle x={9} y={9} r={1} /></Each></Each>",
        ),
    );
    assert_eq!(warnings(&shapes), ["D18"]);
    let tree = first(&shapes);
    let Part::Canvas(canvas) = &tree.nodes[0].part else {
        panic!("{tree:?}")
    };
    assert_eq!((canvas.shapes.len(), canvas.omitted), (400, 6));
    assert!(words(&tree).contains("ほか 6 件は省いています"));

    let select = card(
        "state n = 0",
        "<Select bind={n} label=\"n\"><Each of={range(0, 230)} as=\"i\"><Option value={i} /></Each></Select><Text>{n}</Text>",
    );
    assert_eq!(warnings(&select), ["D18"]);
    let program = program(&select);
    let mut state = program.start();
    // One that is left out is not gone.
    state.set("n", 220.0).unwrap();
    let tree = run(&program, &mut state);
    let Part::Select(choices) = &tree.nodes[0].part else {
        panic!("{tree:?}")
    };
    assert_eq!((choices.options.len(), choices.omitted), (200, 30));
    assert_eq!(state.get("n").and_then(g2rusl::Value::as_number), Some(220.0));
}

/// Sizes and places an app would overflow on are held.
#[test]
fn numbers_of_a_drawing_are_finite_and_held() {
    let shape = "<Circle x={1e300} y={0 / 0} r={-5} opacity={9} />";
    let tree = first(&card("", &drawing(shape)));
    let Part::Canvas(canvas) = &tree.nodes[0].part else {
        panic!("{tree:?}")
    };
    let Form::Circle { x, y, r, .. } = canvas.shapes[0].form else {
        panic!("{canvas:?}")
    };
    assert_eq!((x, y, r, canvas.shapes[0].opacity), (1e7, 0.0, 0.0, 1.0));
}

/// A calculation that a value makes too long stops, and leaves the values as they were.
#[test]
fn a_run_that_stops_leaves_the_state_as_it_was() {
    let text = card(
        "state n = 1\nstate pick = \"a\"\nstate m = 1\nlet long = range(0, n).map(a => count(range(0, n)))",
        "<Field bind={n} label=\"n\" /><Field bind={m} label=\"m\" /><Text>{sum(long)}{m}{pick}</Text>
         <Select bind={pick} label=\"p\">
           <Option value=\"a\" /><Each of={m == 1 ? [\"b\"] : []} as=\"o\"><Option value={o} /></Each>
         </Select>",
    );
    let program = program(&text);
    let mut state = program.start();
    state.set("pick", "b").unwrap();
    run(&program, &mut state);
    // Now "b" is gone, which the run would mend; but it stops.
    state.set("m", 2.0).unwrap();
    state.set("n", 1000.0).unwrap();
    let before = serde_json::to_value(&state).unwrap();
    let stopped = program.run(&mut state, &Now::default()).unwrap_err();
    assert_eq!(stopped.reason, StopReason::Steps { most: 200_000 });
    assert_eq!(serde_json::to_value(&state).unwrap(), before);
    assert_eq!(state.get("pick").and_then(g2rusl::Value::as_text), Some("b"));
    // And with a value it can calculate with, it goes on.
    state.set("n", 2.0).unwrap();
    run(&program, &mut state);
    assert_eq!(state.get("pick").and_then(g2rusl::Value::as_text), Some("a"));
}

/// An app says why a card stands in the person's language: by its kind and what goes into the words. The agent is told
/// the same in words.
#[test]
fn why_a_run_stops_is_told_by_its_kind() {
    let stops = |declarations: &str, body: &str, n: f64, reason: StopReason, code: &str, message: &str| {
        let text = card(
            &format!("state n = 1\n{declarations}"),
            &format!("<Field bind={{n}} label=\"n\" />{body}"),
        );
        let program = program(&text);
        let mut state = program.start();
        run(&program, &mut state);
        state.set("n", n).unwrap();
        let stopped = program.run(&mut state, &Now::default()).unwrap_err();
        assert_eq!(stopped.reason, reason);
        assert_eq!((stopped.diagnostic.code, &*stopped.diagnostic.message), (code, message));
    };
    let count = |list: &str| format!("<Text>{{count({list})}}</Text>");
    let each = |inner: &str| format!("<Each of={{range(0, n)}} as=\"i\">{inner}</Each>");

    let squares = count("range(0, n).map(a => count(range(0, n)))");
    let reason = StopReason::Steps { most: 200_000 };
    stops(
        "",
        &squares,
        1000.0,
        reason,
        "D09",
        "計算が多すぎます（200,000 歩まで）。",
    );

    // As deep as the check lets through: 128, two for each function.
    let mut deep = String::from("let f0 = x => x\n");
    for i in 1..=63 {
        writeln!(deep, "let f{i} = x => f{}(x) + 0", i - 1).unwrap();
    }
    let call = "<Text>{n > 1 ? f63(1) : 0}</Text>";
    stops(&deep, call, 2.0, StopReason::Calls, "D09", "式が込み入りすぎています。");

    let reason = StopReason::Range { most: 1000 };
    let message = "range( ) で作れるのは 1000 個までです。";
    stops("", &count("range(0, n)"), 1001.0, reason, "D09", message);

    // The first gives one more than it goes over.
    let twice = count("range(0, n).scan(0, (a, i) => a + i).scan(0, (a, i) => a + i)");
    let reason = StopReason::Scan { most: 1000 };
    let message = ".scan( ) でくり返せるのは 1000 回までです。";
    stops("", &twice, 1000.0, reason, "D09", message);

    let nested = count("range(0, n).scan([], (a, i) => [a])");
    let reason = StopReason::Nesting { most: 16 };
    stops(
        "",
        &nested,
        40.0,
        reason,
        "D09",
        "値の入れ子が深すぎます（16 段まで）。",
    );

    let unit = "<Text>{format(1, join(range(0, n)))}</Text>";
    let reason = StopReason::Unit { most: 40 };
    stops("", unit, 100.0, reason, "D09", "単位が長すぎます（40 字まで）。");

    let long = format!("data t = \"{}\"", "a".repeat(9_000));
    let reason = StopReason::Text { most_kb: 256 };
    let message = "画面に出す文字が多すぎます（合わせて 256 KB まで）。";
    stops(&long, &each("<Text>{t}</Text>"), 100.0, reason, "D09", message);

    let texts = each("<Text>a</Text><Text>b</Text>");
    let reason = StopReason::Parts { most: 400 };
    stops("", &texts, 200.0, reason, "D09", "部品が多すぎます（400 個まで）。");

    let calls = each("{dot(i)}{dot(i)}");
    let reason = StopReason::PartCalls { most: 200 };
    let message = "部品を返す関数を使いすぎています（200 回まで）。";
    stops("let dot = i => <Text>a</Text>", &calls, 150.0, reason, "D09", message);

    let sends = each("<Send text={`${i}`} style=\"secondary\">a</Send>");
    let reason = StopReason::Sends { most: 2 };
    stops("", &sends, 3.0, reason, "D09", "会話に送るボタンは 2 つまでです。");

    let slider = "<Slider bind={m} label=\"m\" min={0} max={n} /><Text>{m}</Text>";
    let reason = StopReason::Bounds { most: limits::RANGE };
    let message = "範囲が大きすぎます（-9,007,199,254,740,991〜9,007,199,254,740,991 まで）。";
    stops("state m = 1", slider, 1e16, reason, "D09", message);

    let boxes = format!("{}<Text>{{on}}</Text>", each("<Checkbox bind={on} label=\"on\" />"));
    let reason = StopReason::SharedInput { name: "on".into() };
    let message = "「on」に 2 つの部品がつながっています。";
    stops("state on = false", &boxes, 2.0, reason, "T10", message);

    let shapes = drawing(&each(&"<Circle x={9} y={9} r={1} />".repeat(5)));
    let reason = StopReason::Shapes { most: 800 };
    stops("", &shapes, 200.0, reason, "D09", "絵の形が多すぎます（800 個まで）。");

    let sound = "<Sound bind={p} label=\"a\"><Note pitch=\"C4\" at={n} length={2} /></Sound>";
    let reason = StopReason::Sound {
        notes: 400,
        seconds: 30.0,
    };
    let message = "音が長すぎます（400 音、30 秒まで）。";
    stops("state p = false", sound, 29.0, reason, "D09", message);
}

/// A function takes a few names, each once.
#[test]
fn a_function_takes_a_few_names() {
    let of = |names: &[String]| {
        let given = vec!["1"; names.len()].join(", ");
        let text = card(
            &format!("let f = ({}) => p0", names.join(", ")),
            &format!("<Text>{{f({given})}}</Text>"),
        );
        errors(&text)
    };
    let names = |count: usize| (0..count).map(|i| format!("p{i}")).collect::<Vec<_>>();
    assert_eq!(of(&names(limits::PARAMETERS)), Vec::<&str>::new());
    assert!(of(&names(limits::PARAMETERS + 1)).contains(&"D09"));
    assert_eq!(of(&["p0".into(), "p0".into()]), ["T05"]);
}

/// The options of an input and the series of a plot are no more than the items of a repetition, however they are
/// repeated: the rest is counted.
#[test]
fn a_part_holds_no_more_than_the_items_of_a_repetition() {
    let each = |inner: &str| {
        format!("<Each of={{range(0, 50)}} as=\"i\"><Each of={{range(0, 50)}} as=\"j\">{inner}</Each></Each>")
    };
    let options = each("<Option value={i * 50 + j} />");
    for part in ["Select", "Segment", "Checklist"] {
        let first = if part == "Checklist" { "[]" } else { "0" };
        let text = card(
            &format!("state n = {first}"),
            &format!("<{part} bind={{n}} label=\"n\">{options}</{part}><Text>{{join([n])}}</Text>"),
        );
        assert!(warnings(&text).contains(&"D18"), "{part}");
        let tree = first_of(&text);
        let (count, omitted) = match &tree {
            Part::Select(p) | Part::Segment(p) => (p.options.len(), p.omitted),
            Part::Checklist(p) => (p.options.len(), p.omitted),
            other => panic!("{other:?}"),
        };
        assert_eq!((count, omitted), (limits::ITEMS, 2_500 - limits::ITEMS), "{part}");
    }
    let series = each("<Series points={[{ x: 1, y: 2 }]} />");
    let Part::Plot(plot) = first_of(&card("", &format!("<Plot label=\"l\">{series}</Plot>"))) else {
        panic!()
    };
    assert_eq!(
        (plot.series.len(), plot.omitted),
        (limits::ITEMS, 2_500 - limits::ITEMS)
    );
}

/// The first part of the tree a text starts with.
fn first_of(text: &str) -> Part {
    first(text).nodes.swap_remove(0).part
}
