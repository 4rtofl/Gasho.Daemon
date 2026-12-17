// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// visual_check against the prototype's results (tests/fixtures/visuals/check.json, the fixtures of check.ts that
// Gasho.Web's check of the shape is held to too), each error and warning, and visual_guide.
use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::check::{CheckResult, check_visual, stringify, unfence};
use super::{CATALOG, RULE_TEXT, TABLE_RULE_TEXT, guide};

fn fixtures() -> Vec<Value> {
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/visuals/check.json");
    serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
}

fn paths(list: &[super::check::Issue]) -> BTreeSet<String> {
    list.iter().map(|i| i.path.clone()).collect()
}

fn fixture_paths(f: &Value, key: &str) -> BTreeSet<String> {
    f[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["path"].as_str().unwrap().to_string())
        .collect()
}

fn check(v: Value) -> CheckResult {
    check_visual(&v.to_string(), true)
}

fn warned(r: &CheckResult) -> BTreeSet<String> {
    paths(&r.warnings)
}

fn erred(r: &CheckResult) -> BTreeSet<String> {
    paths(&r.errors)
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}

#[test]
fn visual_check_gives_what_the_prototype_gives_for_each_of_its_fixtures() {
    let all = fixtures();
    assert_eq!(all.len(), 62);
    for f in all {
        let name = f["name"].as_str().unwrap();
        // A fixture checked with the Beta feature disabled says so ("off"); the others are checked with it enabled.
        let table = !f["off"]
            .as_array()
            .is_some_and(|off| off.iter().any(|id| id == "reply-data-table"));
        let r = check_visual(f["json"].as_str().unwrap(), table);
        assert_eq!(r.ok, f["ok"].as_bool().unwrap(), "{name}: {r:?}");
        assert_eq!(paths(&r.errors), fixture_paths(&f, "errors"), "{name}: {r:?}");
        assert_eq!(paths(&r.warnings), fixture_paths(&f, "warnings"), "{name}: {r:?}");
        assert_eq!(r.component.as_deref(), f["component"].as_str(), "{name}");
        // The same messages, but where JSON.parse's words are quoted.
        if !f["errors"][0]["message"]
            .as_str()
            .is_some_and(|m| m.contains("：") && m.starts_with("JSON として読めません"))
        {
            let messages =
                |list: &[super::check::Issue]| list.iter().map(|i| i.message.clone()).collect::<BTreeSet<_>>();
            let theirs = |key: &str| {
                f[key]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i["message"].as_str().unwrap().to_string())
                    .collect::<BTreeSet<_>>()
            };
            assert_eq!(messages(&r.errors), theirs("errors"), "{name}");
            assert_eq!(messages(&r.warnings), theirs("warnings"), "{name}");
        }
        // The tidied block, as JSON.stringify writes it.
        assert_eq!(r.block.as_deref(), f["block"].as_str(), "{name}");
    }
}

#[test]
fn visual_check_takes_the_block_with_its_fence_too() {
    let json = r#"{ "component": "stat-card", "source": "gh", "stats": [{ "label": "PR", "value": 3 }] }"#;
    assert_eq!(unfence(json), json);
    assert_eq!(unfence(&format!("```gasho-ui\n{json}\n```")), json);
    assert_eq!(unfence(&format!("\n```gasho-ui\n{json}\n```\n\n")), json);
    assert_eq!(unfence(&format!("```json\n{json}\n")), json);
    let r = check_visual(unfence(&format!("```gasho-ui\n{json}\n```")), true);
    assert!(r.ok, "{r:?}");
    assert_eq!(
        r.block.unwrap(),
        "```gasho-ui\n{\n  \"v\": 1,\n  \"component\": \"stat-card\",\n  \"source\": \"gh\",\n  \"stats\": [\n    { \"label\": \"PR\", \"value\": 3 }\n  ]\n}\n```"
    );
}

#[test]
fn visual_check_says_why_json_cannot_be_read() {
    let r = check_visual(r#"{ "component": "stat-card", "stats": [1, 2,] }"#, true);
    assert_eq!(
        r.errors[0].message,
        "JSON として読めません（最後の要素の後ろの「,」を消します）"
    );
    let r = check_visual("{ // 題\n \"component\": \"stat-card\" }", true);
    assert_eq!(
        r.errors[0].message,
        "JSON として読めません（JSON にコメントは書けません）"
    );
    let r = check_visual("{ \"component\": ", true);
    assert!(r.errors[0].message.starts_with("JSON として読めません："), "{r:?}");
    for not_object in ["[1]", "\"stat-card\"", "3", "null"] {
        assert_eq!(
            check_visual(not_object, true).errors[0].message,
            "JSON のオブジェクト（{ … }）で書きます"
        );
    }
    let r = check_visual(
        &format!("{{\"component\":\"stat-card\",\"x\":\"{}\"}}", "a".repeat(64 * 1024)),
        true,
    );
    assert_eq!(
        r.errors[0].message,
        "JSON が 64 KB を超えています。点を減らすか、まとめます"
    );
}

#[test]
fn visual_check_refuses_components_that_are_not_there_or_not_for_replies() {
    let r = check(json!({ "component": "pie" }));
    assert_eq!(erred(&r), set(&["component"]));
    assert!(
        r.errors[0]
            .message
            .starts_with("「pie」という部品はありません（stat-card・bar-chart")
    );
    for id in ["live-line-chart", "pull-to-refresh"] {
        let r = check(json!({ "component": id }));
        assert!(!r.ok);
        assert!(r.errors[0].message.starts_with(&format!("{id}：")), "{r:?}");
    }
    let r = check(json!({ "title": "x" }));
    assert!(r.errors[0].message.starts_with("部品の名前が要ります"));
}

#[test]
fn visual_check_finds_each_error_of_the_shape() {
    let stat = |stat: Value| check(json!({ "component": "stat-card", "source": "s", "stats": [stat] }));
    // A required item missing, a number written as a string, a string in place of a number.
    let r = stat(json!({ "value": 1 }));
    assert_eq!(
        (erred(&r), r.errors[0].message.as_str()),
        (set(&["stats[0].label"]), "文字列が要ります")
    );
    let r = stat(json!({ "label": "PR", "value": "12" }));
    assert_eq!(r.errors[0].message, "数を文字列で書いています（引用符を外す）");
    let r = stat(json!({ "label": "PR", "value": "たくさん" }));
    assert_eq!(r.errors[0].message, "数で書きます");
    let r = stat(json!({ "label": " ", "value": 1 }));
    assert_eq!(r.errors[0].message, "空でない文字列で書きます");
    let r = stat(json!({ "label": "PR", "value": 1, "trend": [1, "2"], "goodWhen": "better" }));
    assert_eq!(erred(&r), set(&["stats[0].trend", "stats[0].goodWhen"]));
    let r = stat(
        json!({ "label": "PR", "value": 1, "format": { "style": "money", "unit": "とても長い単位の名前", "currency": "yen", "compact": 1 } }),
    );
    assert_eq!(
        erred(&r),
        set(&[
            "stats[0].format.style",
            "stats[0].format.unit",
            "stats[0].format.currency",
            "stats[0].format.compact"
        ])
    );
    // The fixtures have more: 9 series and more, a key twice, a total of 0, negative values, the limits.
    let bar = check(json!({ "component": "bar-chart", "title": "t", "source": "s", "series": "feat", "data": [] }));
    assert_eq!(erred(&bar), set(&["series", "data"]));
    assert_eq!(
        bar.errors.iter().map(|e| e.message.as_str()).collect::<Vec<_>>(),
        ["配列で書きます", "1 個以上要ります"]
    );
    let funnel = check(
        json!({ "component": "funnel-chart", "title": "t", "source": "s", "stages": [{ "label": "a", "value": 1 }] }),
    );
    assert_eq!(funnel.errors[0].message, "2 個以上要ります");
    let candle = check(
        json!({ "component": "candlestick-chart", "source": "s", "symbol": "X", "bars": [
        { "time": "2026-12-01", "open": 10, "high": 9, "low": 8, "close": 9 },
        { "time": "2026-12-02", "open": 10, "high": 12, "low": 11, "close": 11 },
        { "time": "2026-12-03", "open": 10, "high": 9, "low": 8, "close": 9 },
        { "time": "2026-12-04", "open": 10, "high": 9, "low": 8, "close": 9 },
        { "time": "2026-12-05", "open": 10, "high": 9, "low": 8, "close": 9 },
        { "time": "2026/12/06", "open": 10, "high": 12, "low": 8, "close": 11 }
    ] }),
    );
    assert_eq!(
        erred(&candle),
        set(&["bars[0]", "bars[1]", "bars[2]", "bars", "bars[5].time"])
    );
    assert!(
        candle
            .errors
            .iter()
            .any(|e| e.message == "ほかにも 2 本、値の食い違う足があります")
    );
}

#[test]
fn visual_check_warns_of_each_use_that_is_not_advised() {
    // Neither a title nor a source; an item the component does not use.
    let r = check(
        json!({ "component": "donut-chart", "data": [{ "label": "a", "value": 1 }, { "label": "b", "value": 2 }], "colors": ["red"] }),
    );
    assert!(r.ok);
    assert_eq!(warned(&r), set(&["title", "source", "colors"]));
    // A funnel that grows on the way.
    let r = check(
        json!({ "component": "funnel-chart", "title": "t", "source": "s", "stages": [{ "label": "Issue", "value": 10 }, { "label": "PR", "value": 12 }] }),
    );
    assert_eq!(warned(&r), set(&["stages[1]"]));
    assert!(r.warnings[0].message.starts_with("前の段階（Issue）より多いので"));
    // A donut of 6 items and more.
    let items: Vec<Value> = (1..=6)
        .map(|i| json!({ "label": format!("項目{i}"), "value": i }))
        .collect();
    let r = check(json!({ "component": "donut-chart", "title": "t", "source": "s", "data": items }));
    assert_eq!(warned(&r), set(&["data"]));
    // Negative bars.
    let r = check(
        json!({ "component": "bar-chart", "title": "t", "source": "s", "series": [{ "key": "d", "label": "差" }], "data": [{ "label": "a", "d": -1 }, { "label": "b" }, { "label": "c", "d": 1, "e": 2 }] }),
    );
    assert_eq!(warned(&r), set(&["data", "data[1].d", "data[2].e"]));
    // A number worse when it goes up, without goodWhen: in a stat, in the title of an area chart and of earnings.
    let r = check(
        json!({ "component": "stat-card", "source": "s", "stats": [{ "label": "API の COST", "value": 3, "previous": 2 }] }),
    );
    assert_eq!(warned(&r), set(&["stats[0].goodWhen"]));
    let r = check(json!({ "component": "stat-card", "source": "s", "stats": [{ "label": "費用", "value": 3 }] }));
    assert!(r.warnings.is_empty(), "no warning without a value to compare with");
    let r = check(
        json!({ "component": "earnings", "title": "月の料金", "source": "s", "periods": [{ "id": "m", "label": "今月", "trend": [1, 2], "sources": [{ "id": "a", "label": "A", "amount": 3 }] }] }),
    );
    assert_eq!(warned(&r), set(&["goodWhen"]));
    // Dates put in order, and the same date twice.
    let r = check(
        json!({ "component": "interactive-area-chart", "title": "PR", "source": "s", "ranges": { "7D": [
        { "date": "2026-12-03", "value": 3 }, { "date": "2026-12-01", "value": 1 }, { "date": "2026-12-01", "value": 2 }
    ] } }),
    );
    assert_eq!(
        r.warnings.iter().map(|w| w.message.as_str()).collect::<Vec<_>>(),
        [
            "日付の順に並べ替えました",
            "同じ日付が 1 個あったので、後のほうを残しました"
        ]
    );
    assert!(
        r.block
            .as_deref()
            .unwrap()
            .contains(r#"{ "date": "2026-12-01", "value": 2 },"#),
        "{:?}",
        r.block
    );
    // A heatmap without its unit and of a few days.
    let r = check(
        json!({ "component": "activity-heatmap", "title": "t", "source": "s", "days": [{ "date": "2026-12-01", "value": 1 }] }),
    );
    assert_eq!(warned(&r), set(&["unit", "days"]));
}

#[test]
fn the_tidied_block_is_written_as_javascript_writes_it() {
    // Numbers as JSON.stringify writes them, keys of array indexes first, an empty object as the prototype writes it.
    let r = check(
        json!({ "component": "bar-chart", "title": "年ごと", "source": "s", "format": {},
        "series": [{ "key": "b", "label": "B" }, { "key": "2026", "label": "今年" }],
        "data": [{ "label": " 東京 ", "b": 1.50, "2026": 1e21 }] }),
    );
    assert!(r.ok, "{r:?}");
    let block = r.block.unwrap();
    assert!(block.contains("\"format\": {  },"), "{block}");
    assert!(
        block.contains(r#"{ "2026": 1e+21, "label": "東京", "b": 1.5 }"#),
        "{block}"
    );
    assert_eq!(stringify(&json!([]), ""), "[]");
    // An empty array is no leaf, as in check.ts.
    assert_eq!(stringify(&json!({ "a": [] }), ""), "{\n  \"a\": []\n}");
}

#[test]
fn visual_guide_gives_a_component_or_every_one_with_the_shape_and_the_rules() {
    let all = guide(None, true);
    for e in &CATALOG {
        assert!(all.contains(&format!("### {}（{}）", e.id, e.name)), "{}", e.id);
        assert!(all.contains(e.shape));
        assert!(all.contains(e.when));
        assert!(all.contains(e.not));
    }
    for common in [
        "\"v\": 1",
        "\"component\"",
        "title",
        "caption",
        "source",
        "format",
        "goodWhen",
        "64 KB",
        "2000 個",
        "8 個",
        "色は選べない",
        "確かめた値だけ",
        "visual_check",
    ] {
        assert!(all.contains(common), "{common}");
    }
    // One component, by its id or its name.
    for about in ["bar-chart", "Bar Chart", " BAR-CHART "] {
        let one = guide(Some(about), true);
        assert!(one.contains("### bar-chart（Bar Chart）"), "{about}");
        assert!(!one.contains("### donut-chart"), "{about}");
        assert!(one.contains("## 共通の形"));
    }
    // What is to be shown: every component, to choose from.
    let want = guide(Some("リポジトリ別の内訳"), true);
    assert!(want.starts_with("# 見せたいもの：リポジトリ別の内訳"));
    assert!(want.contains("### donut-chart") && want.contains("### traffic-card"));
    // One that a reply cannot use: why, and those it can.
    let live = guide(Some("live-line-chart"), true);
    assert!(live.contains("返答では使えません") && live.contains("interactive-area-chart"));
    assert_eq!(guide(Some("  "), true), all);
    // The rule names the tools.
    assert!(RULE_TEXT.contains("visual_guide") && RULE_TEXT.contains("visual_check") && RULE_TEXT.contains("gasho-ui"));
}

// 4rtofl/Gasho.Epic#851: data-table, and the rule on tables, only while the Beta feature reply-data-table is enabled.
#[test]
fn visual_guide_tells_of_data_table_only_with_the_tables() {
    let on = guide(None, true);
    let off = guide(None, false);
    assert!(on.contains("### data-table（Data Table）"));
    assert!(on.contains("列 8 つ・行 500・セル（行 × 列）2000"));
    assert!(on.contains("行が少なくても data-table で書く"));
    assert!(!off.contains("data-table"));
    for e in CATALOG.iter().filter(|e| e.id != "data-table") {
        assert!(off.contains(&format!("### {}（{}）", e.id, e.name)), "{}", e.id);
    }
    // Asked for by name while disabled: every component there is, to choose from.
    let asked = guide(Some("data-table"), false);
    assert!(asked.starts_with("# 見せたいもの：data-table") && !asked.contains("### data-table"));
    assert!(guide(Some("表"), false).contains("文か Markdown の表で書く"));
    assert!(guide(Some("表"), true).contains("表にするものは data-table で書く"));
    assert!(TABLE_RULE_TEXT.contains("data-table") && TABLE_RULE_TEXT.contains("Markdown"));
    assert!(!RULE_TEXT.contains("data-table"));

    // visual_check: a component that is not there.
    let table = json!({ "component": "data-table", "columns": [{ "key": "a", "label": "A", "type": "text" }], "rows": [{ "a": 1 }] });
    let r = check_visual(&table.to_string(), false);
    assert!(!r.ok);
    assert_eq!(erred(&r), set(&["component"]));
    assert!(!r.errors[0].message.contains("・data-table"), "{:?}", r.errors);
    assert!(check(table).ok);
}
