// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The screens of background.test.ts, permission-dialog.test.ts and managed.test.ts (4rtofl/Gasho.Legacy 91a86d8) that
// dialogs.rs reads.
use super::*;
use crate::screen::tests::PICKER_DEFAULT_SONNET;
use crate::screen::{dialog_open, plain_screen, read_screen, typed_in_box};

pub(crate) fn rule() -> String {
    "─".repeat(50)
}

pub(crate) fn dashes() -> String {
    "╌".repeat(50)
}

pub(crate) const FIRST: &str = "touch first-aaa.txt";
pub(crate) const SECOND: &str = "touch second-bbb.txt";

/// The question and choices at the bottom of the screen, with the cursor on one: long choices wrap.
pub(crate) fn bottom(question: &[&str], choices: &[&[&str]], cursor: usize) -> Vec<String> {
    let mut out: Vec<String> = question.iter().map(|q| q.to_string()).collect();
    for (i, lines) in choices.iter().enumerate() {
        for (j, l) in lines.iter().enumerate() {
            out.push(if j == 0 {
                format!("{}{l}", if i == cursor { " ❯ " } else { "   " })
            } else {
                format!("   {l}")
            });
        }
    }
    out.push(" Esc to cancel · Tab to amend".into());
    out.push(String::new());
    out
}

pub(crate) const COMMAND_CHOICES: &[&[&str]] = &[
    &["1. Yes"],
    &[
        "2. Yes, and always allow access to",
        "   /home/rg/repos/Gasho from this project",
    ],
    &[
        "3. Yes, and switch to auto mode · auto mode",
        "   handles these prompts for you",
    ],
    &["4. No"],
];

pub(crate) const FILE_CHOICES: &[&[&str]] = &[
    &["1. Yes"],
    &[
        "2. Yes, and switch to accept edits",
        "   (auto-approve file edits and common file",
        "   commands) for this session (shift+tab)",
    ],
    &["3. No"],
];

/// Claude Code 2.1.326's dialog for a command, in a pane 50 columns wide, while Claude has made two at once.
pub(crate) fn dialog(cursor: usize, command: &str) -> String {
    let mut lines = vec![
        " ▐▛███▛█   Claude Code v2.1.326".to_string(),
        format!("⏺ Bash({FIRST})"),
        "  ⎿  Waiting…".into(),
        format!("⏺ Bash({SECOND})"),
        "  ⎿  Waiting…".into(),
        rule(),
        " Bash command".into(),
        " Tip: auto mode handles these prompts for you —".into(),
        " choose \"switch to auto mode\" below".into(),
        " Create a file".into(),
        dashes(),
        format!(" {command}"),
        dashes(),
    ];
    lines.extend(bottom(&[" Do you want to proceed?"], COMMAND_CHOICES, cursor));
    lines.join("\n")
}

#[test]
fn the_dialogs_choices_are_read_from_the_bottom_of_the_screen_whatever_the_tool() {
    let options = permission_dialog(&dialog(0, FIRST)).unwrap();
    let got: Vec<(usize, &str, bool)> = options.iter().map(|o| (o.n, o.label.as_str(), o.selected)).collect();
    assert_eq!(
        got,
        [
            (1, "Yes", true),
            (2, "Yes, and always allow access to", false),
            (3, "Yes, and switch to auto mode · auto mode", false),
            (4, "No", false),
        ]
    );
    assert!(permission_dialog(&dialog(3, FIRST)).unwrap()[3].selected);
    let edit = dialog(0, FIRST).replace(
        " Do you want to proceed?",
        " Do you want to make this edit to managed.ts?",
    );
    assert!(permission_dialog(&edit).is_some());
    // An edit's dialog keeps typed input away like a command's.
    assert!(dialog_open(&edit.replace("Bash", "Edit")));
    // A list in Claude's reply, above the prompt box, is no dialog.
    let reply = [
        " ▐▛███▛█   Claude Code v2.1.325".to_string(),
        "● 1. Yes".into(),
        "  2. No".into(),
        rule(),
        "❯ ".into(),
        rule(),
        "  ⏵⏵ auto mode on".into(),
        String::new(),
    ]
    .join("\n");
    assert_eq!(permission_dialog(&reply), None);
    // Nor a question whose first choice is not "Yes".
    assert_eq!(permission_dialog(&dialog(0, FIRST).replace("1. Yes", "1. Opus")), None);
}

#[test]
fn the_dialogs_text_is_what_is_drawn_below_the_rule_above_it_down_to_the_question() {
    let t = permission_dialog_text(&dialog(0, FIRST)).unwrap();
    assert!(t.top);
    assert_eq!(t.lines.first().map(String::as_str), Some(" Bash command"));
    assert_eq!(t.lines.last().map(String::as_str), Some(" Do you want to proceed?"));
    assert!(t.lines.contains(&format!(" {FIRST}")));
    assert_eq!(permission_dialog_text(&screen_with_box()), None);
}

fn screen_with_box() -> String {
    [rule(), "❯ ".into(), rule(), "  ⏵⏵ auto mode on".into()].join("\n")
}

// ---- the list of background tasks (background.test.ts) ----

fn list_two_groups() -> String {
    [
        "● launched".to_string(),
        "✻ Waiting for 1 background agent to finish".into(),
        rule(),
        "  Background".into(),
        "  1 active shell · 1 active agent".into(),
        "    Shells (1)".into(),
        "  ❯ ● sleep 900          running".into(),
        "    Local agents (1)".into(),
        "    ● copyright reader   running · Haiku 5.5".into(),
        "      Earlier in this session (2)".into(),
        "  ↑/↓ to select · Enter to view · x to stop ·".into(),
        "  Esc to close".into(),
    ]
    .join("\n")
}

fn row(label: &str, state: &str, selected: bool, group: &str) -> TaskRow {
    TaskRow {
        label: label.into(),
        state: state.into(),
        selected,
        group: group.into(),
    }
}

fn list(screen: &str) -> (String, Vec<TaskRow>, bool) {
    match tasks_dialog(screen) {
        Some(TasksDialog::List {
            summary,
            rows,
            cursor_away,
        }) => (summary, rows, cursor_away),
        other => panic!("no list: {other:?}"),
    }
}

#[test]
fn the_list_of_background_tasks_rows_groups_the_cursor_and_the_view_of_one_task() {
    let (summary, rows, away) = list(&list_two_groups());
    assert_eq!(summary, "1 active shell · 1 active agent");
    assert_eq!(
        rows,
        [
            row("sleep 900", "running", true, "Shells"),
            row("copyright reader", "running", false, "Local agents"),
        ]
    );
    assert_eq!(
        rows.iter().map(task_row_kind).collect::<Vec<_>>(),
        [Some(BackgroundTaskKind::Shell), Some(BackgroundTaskKind::Agent)]
    );
    assert!(!away);

    let (_, rows, away) = list(
        &[
            rule(),
            "  Background".into(),
            "  1 active shell".into(),
            "    ● until [ -f /nonexistent/flag ];…   running".into(),
            "  ❯   Earlier in this session (4)".into(),
            "  ↑/↓ to select · Enter to show · Esc to close".into(),
        ]
        .join("\n"),
    );
    assert!(away);
    assert_eq!(task_row_kind(&rows[0]), Some(BackgroundTaskKind::Shell));
    assert!(task_row_shows(
        &rows[0],
        &[Some("until [ -f /nonexistent/flag ]; do\n  sleep 30; done; echo never")]
    ));
    assert!(!task_row_shows(&rows[0], &[Some("until [ -f /other ]")]));

    let (_, rows, _) = list(
        &[
            rule(),
            "  Background".into(),
            "  No tasks currently running".into(),
            "    Completed (1)".into(),
            "  ❯ ✔ slow helper   done · Haiku 5.5".into(),
            "      Earlier in this session (0)".into(),
            "  ↑/↓ to select · Enter to view · x to stop ·".into(),
            "  Esc to close".into(),
        ]
        .join("\n"),
    );
    assert!(rows.iter().all(|r| !task_row_active(r)));

    let details = [
        "  Shell details",
        "  Status:   running",
        "  Command:  sleep 240; echo finished",
        "  ← to go back · Esc/Enter/Space to close · x to",
        "  stop",
    ]
    .join("\n");
    assert_eq!(tasks_dialog(&details), Some(TasksDialog::Details));
    // A conversation that quotes the hints is no list: only the bottom counts.
    let quoted = format!("{}\n{}\n❯ \n{}\n  ⏵⏵ auto mode on", list_two_groups(), rule(), rule());
    assert_eq!(tasks_dialog(&quoted), None);
}

#[test]
fn the_list_of_background_tasks_of_claude_code_2_1_331() {
    let panel = "▔".repeat(50);
    let lines = |l: &[&str]| l.join("\n");
    let (summary, rows, _) = list(&lines(&[
        "● started",
        "",
        &panel,
        "  Background",
        "  1 shell",
        "",
        "  ❯ ● sleep 900   running",
        "",
        "      Earlier in this session (0)",
        "",
        "  x to stop · Enter to view · Esc to close",
    ]));
    assert_eq!(summary, "1 shell");
    assert_eq!(rows, [row("sleep 900", "running", true, "1 shell")]);
    assert_eq!(task_row_kind(&rows[0]), Some(BackgroundTaskKind::Shell));

    let (_, rows, away) = list(&lines(&[
        &panel,
        "  Background",
        "  1 shell",
        "",
        "    ● sleep 900   running",
        "",
        "  ❯   Earlier in this session (0)",
        "",
        "  ↑/↓ to navigate · Esc to close",
    ]));
    assert!(away);
    assert_eq!(rows.len(), 1);

    let (_, rows, _) = list(&lines(&[
        "✻ Waiting for 1 background agent to finish",
        &panel,
        "  Background",
        "  1 background agent",
        "",
        "    Background agents",
        "  ❯ ● slow helper   running · Haiku 5.5",
        "",
        "    Completed",
        "    ✔ slow helper   done · Haiku 5.5",
        "",
        "      Earlier in this session (0)",
        "",
        "  x to stop · f to foreground · Enter to view ·",
        "  Esc to close",
    ]));
    assert_eq!(
        rows,
        [
            row("slow helper", "running", true, "Background agents"),
            row("slow helper", "done", false, "Completed"),
        ]
    );
    assert_eq!(
        rows.iter().map(task_row_kind).collect::<Vec<_>>(),
        [Some(BackgroundTaskKind::Agent), None]
    );
    assert_eq!(rows.iter().filter(|r| task_row_active(r)).count(), 1);

    // Once the agent is stopped: no summary, and Claude Code holds its notice back while the list is open.
    let (summary, rows, _) = list(&lines(&[
        "Background update waiting while this panel is open",
        &panel,
        "  Background",
        "",
        "    Completed",
        "  ❯ ✔ slow helper   done · Haiku 5.5",
        "",
        "      Earlier in this session (0)",
        "",
        "  ↑/↓ to navigate · Enter to view · Esc to close",
    ]));
    assert_eq!(summary, "");
    assert!(rows.iter().all(|r| !task_row_active(r)));

    let (_, rows, away) = list(&lines(&[
        &panel,
        "  Background",
        "",
        "  No tasks currently running",
        "",
        "  ❯ Earlier in this session (0)",
        "",
        "  Esc to close",
    ]));
    assert!(rows.is_empty());
    assert!(away);

    let details = lines(&[
        &panel,
        "  Sleep for 900 seconds in background",
        "  shell",
        "",
        "  Status:   running",
        "  Command:  sleep 900",
        "",
        "  ← to go back · x to stop · Enter/Space to",
        "  close · Esc to close",
    ]);
    assert_eq!(tasks_dialog(&details), Some(TasksDialog::Details));
    // Another screen that ends in "Esc to close" is no list of background tasks.
    assert_eq!(
        tasks_dialog(&lines(&[
            "  Help",
            "",
            "  /tasks  List background tasks",
            "",
            "  Esc to close"
        ])),
        None
    );
    assert_eq!(
        tasks_dialog(&lines(&[
            "  Background",
            "",
            &panel,
            "  Help",
            "  /tasks  List background tasks",
            "",
            "  Esc to close"
        ])),
        None
    );
}

#[test]
fn the_list_of_background_tasks_of_claude_code_2_1_345_with_its_lowercase_hints() {
    let panel = "▔".repeat(50);
    let lines = |l: &[&str]| l.join("\n");
    let (summary, rows, _) = list(&lines(&[
        &panel,
        "  Background",
        "  1 shell",
        "",
        "  ❯ ● sleep 300   running",
        "",
        "      Earlier in this session (0)",
        "",
        "  ↑/↓ to navigate · x to stop · enter to view · esc to close",
    ]));
    assert_eq!(summary, "1 shell");
    assert_eq!(rows, [row("sleep 300", "running", true, "1 shell")]);
    let details = lines(&[
        &panel,
        "  Start a background sleep for 300 seconds",
        "  shell",
        "",
        "  Status:   running",
        "  Command:  sleep 300",
        "",
        "  ← to go back · x to stop · enter/space to close · esc to close",
    ]);
    assert_eq!(tasks_dialog(&details), Some(TasksDialog::Details));
}

#[test]
fn the_item_for_the_background_tasks_has_the_keys_when_it_is_reversed_down_can_go_to_the_row_of_subagents_instead() {
    let prompt = |footer: &str, more: &[&str]| {
        let mut l = vec![
            rule(),
            "❯ \x1b[2mstop the polling loop\x1b[22m".into(),
            rule(),
            footer.to_string(),
        ];
        l.extend(more.iter().map(|m| m.to_string()));
        l.join("\n")
    };
    assert!(!tasks_item_focused(&read_screen(&prompt(
        "  ⏵⏵ auto mode on · 1 shell · ↓ to manage",
        &[]
    ))));
    assert!(tasks_item_focused(&read_screen(&prompt(
        "  ⏵⏵ auto mode on · \x1b[7m1 shell\x1b[27m · Enter to view tas…",
        &[]
    ))));
    // The cursor in the box is reversed too, but it is no item of the footer.
    let cursor = [rule(), "❯ \x1b[7m \x1b[27m".into(), rule(), "  ⏵⏵ auto mode on".into()].join("\n");
    assert!(!tasks_item_focused(&read_screen(&cursor)));
    let strip = prompt(
        "  ↑/↓ to select",
        &["❯ ● main", "  ◯ general-purpose  copyri… 6s · ↓ 47.1k tokens"],
    );
    assert!(agent_row_focused(&strip));
    assert!(!agent_row_focused(&prompt(
        "  ⏵⏵ auto mode on · ↓ to m…",
        &["  ● main", "  ◯ general-purpose  copyri… 5s"]
    )));
    assert_eq!(typed_in_box(&read_screen(&strip)).as_deref(), Some(""));
}

#[test]
fn claude_waits_for_its_subagents_once_its_turn_has_ended() {
    let screen = |l: &[&str]| l.join("\n");
    let r = rule();
    assert!(waiting_for_background(&screen(&[
        "● launched",
        "✻ Waiting for 1 background agent to finish",
        &r,
        "❯ ",
        &r,
        "  ⏵⏵ auto mode on"
    ])));
    assert!(!waiting_for_background(&screen(&[
        "✻ Architecting… (1m 22s · ↓ 7.5k tokens)",
        &r,
        "❯ ",
        &r,
        "  ⏵⏵ auto mode on · 1 shell · esc to interrupt …"
    ])));
    assert!(!waiting_for_background(
        &plain_screen("✻ Waiting for 1 background agent to finish").plain
    ));
}

// 4rtofl/Gasho.Daemon#512: the lines as https://code.claude.com/docs/en/interactive-mode has them.
#[test]
fn claude_waits_for_its_usage_limit_to_be_reset_where_esc_cancels_that() {
    const REACHED: &str = "  Usage limit reached · limit resets 3:45pm";
    let r = rule();
    let screen = |under: &[&str]| {
        let said = "● Continuing automatically at 3:45pm · esc to cancel";
        let mut lines = vec![said, r.as_str(), "❯ ", r.as_str()];
        lines.extend(under);
        lines.join("\n")
    };
    assert!(waits_for_reset(&screen(&[
        REACHED,
        "  Continuing automatically at 3:45pm · esc to cancel"
    ])));
    // Wrapped in a narrow terminal, and once the limit is reset.
    assert!(waits_for_reset(&screen(&[
        REACHED,
        "  Continuing automatically at",
        "  3:45pm · esc to cancel"
    ])));
    assert!(waits_for_reset(&screen(&["  Continuing shortly · esc to cancel"])));
    // Cancelled; what the conversation says is no wait.
    let below = ["  a", "  b", "  c", "  d", "  e"];
    assert!(!waits_for_reset(&screen(&[&[REACHED][..], &below[..]].concat())));
}

// ---- the /model picker and its output (managed.test.ts) ----

#[test]
fn the_model_picker_gives_the_effort_level_only_from_the_picker_at_the_bottom() {
    assert_eq!(picker_effort(PICKER_DEFAULT_SONNET), Some(EffortLevel::Xhigh));
    let keys = "   Enter to set as default · s to use this\n   session only · Esc to cancel";
    assert_eq!(
        picker_effort(&format!(
            "   Select model\n   ◐ Medium effort (default) ←/→ to adjust ·\n{keys}"
        )),
        Some(EffortLevel::Medium)
    );
    // Only the picker counts, not the conversation above it.
    assert_eq!(
        picker_effort(&format!(
            "     session only with medium effort\n   Select model\n   ● High effort ←/→ to adjust\n{keys}"
        )),
        Some(EffortLevel::High)
    );
    assert_eq!(picker_effort("     session only with medium effort"), None);
    // 2.1.345 writes the key help in lowercase.
    assert_eq!(
        picker_effort(
            "  Select model\n  ◐ Medium effort (default) ←/→ to adjust\n\n  s to use this session only · enter to save ·\n  esc to cancel"
        ),
        Some(EffortLevel::Medium)
    );
    // Without its key help at the bottom, it is not the picker.
    assert_eq!(picker_effort("   Select model\n   ● High effort ←/→ to adjust"), None);
    assert_eq!(
        serde_json::to_value(EFFORT_LEVELS).unwrap(),
        serde_json::json!(["low", "medium", "high", "xhigh", "max"])
    );
    let labels: Vec<String> = crate::screen::model_picker_options(PICKER_DEFAULT_SONNET)
        .into_iter()
        .map(|o| o.label)
        .collect();
    let at = |m: &str| labels.iter().position(|l| picker_matches(l, &SessionModel(m.into())));
    assert_eq!(at("default"), Some(0));
    assert_eq!(at("opus"), Some(1));
    assert_eq!(at("fable"), Some(2));
    assert_eq!(at("sonnet"), Some(3));
    assert_eq!(at("haiku"), Some(4));
    assert!(!picker_matches("Opusx 5", &SessionModel("opus".into())));
    // Another of Claude Code's models is no alias: it is found by its name in the account's list (picker_option).
    assert_eq!(at("claude-opus-5-5"), None);
}

// 4rtofl/Gasho.Epic#1159
#[test]
fn a_model_is_found_in_the_picker_by_its_alias_or_by_its_name_in_the_accounts_list_whatever_its_family() {
    use crate::model_catalog::tests::catalog_2_1_353;
    use crate::screen::tests::PICKER_OTHERS_2_1_353;
    let options = crate::screen::model_picker_options(PICKER_OTHERS_2_1_353);
    let mut catalog = catalog_2_1_353();
    let model = |v: &str| SessionModel(v.into());
    let at = |v: &str, catalog: Option<&[gasho_protocol::CatalogModel]>| picker_option(&options, &model(v), catalog);
    // The five by their alias, with or without the list.
    assert_eq!(at("opus", None), Some(1));
    assert_eq!(at("haiku", Some(catalog.as_slice())), Some(4));
    // The others by the name the list gives their value.
    assert_eq!(at("claude-mythos-5-2", Some(catalog.as_slice())), Some(13));
    assert_eq!(at("claude-mythos-5-1", Some(catalog.as_slice())), Some(14));
    assert_eq!(at("claude-opus-4-8", Some(catalog.as_slice())), Some(10));
    assert_eq!(at("claude-haiku-4-5-20251001", Some(catalog.as_slice())), Some(6));
    // Not without the list, nor one the list does not have.
    assert_eq!(at("claude-mythos-5-2", None), None);
    assert_eq!(at("claude-mythos-9", Some(catalog.as_slice())), None);
    // A family Gasho does not know, as the list names it.
    catalog.push(gasho_protocol::CatalogModel {
        description: None,
        display_name: "Zephyr 9.1".into(),
        effort_levels: None,
        fast: None,
        overflow: Some(true),
        resolved_model: None,
        value: "claude-zephyr-9-1".into(),
    });
    let mut screen = PICKER_OTHERS_2_1_353.lines().map(String::from).collect::<Vec<_>>();
    let last = screen.iter().position(|l| l.contains("15.")).unwrap();
    screen.insert(last + 1, "    16. Zephyr 9.1               New".into());
    let options = crate::screen::model_picker_options(&screen.join("\n"));
    assert_eq!(
        picker_option(&options, &model("claude-zephyr-9-1"), Some(catalog.as_slice())),
        Some(15)
    );
    // A label with what Claude Code adds after the name ("(1M context)") is its model when no line has the name alone.
    let options = crate::screen::model_picker_options(
        &PICKER_OTHERS_2_1_353.replace("13. Opus 4.6   ", "13. Opus 4.6 (1M context)"),
    );
    assert_eq!(
        picker_option(&options, &model("claude-opus-4-6"), Some(catalog.as_slice())),
        Some(12)
    );
}

#[test]
fn only_the_latest_model_output_counts_as_switched_for_this_session() {
    let switched = [
        "❯ /model",
        "  ⎿  Set model to Haiku 5.5 for this session only",
        "     with high effort",
        "❯ 「はい」",
        "● はい",
    ]
    .join("\n");
    assert!(!switched_for_session(&format!(
        "{switched}\n❯ /model\n  ⎿  Kept model as Haiku 5.5"
    )));
    assert!(switched_for_session(&switched));
}

#[test]
fn a_name_taken_from_claude_codes_title_is_one_line_clipped_to_60_characters_without_cutting_a_character_in_half() {
    assert_eq!(
        title_name("セッション名の自動設定").as_deref(),
        Some("セッション名の自動設定")
    );
    assert_eq!(
        title_name("  一行目\n二行目\tと\u{7}  ").as_deref(),
        Some("一行目 二行目 と")
    );
    assert_eq!(title_name(" \n "), None);
    assert_eq!(title_name(&"x".repeat(80)), Some("x".repeat(MAX_SESSION_NAME)));
    // An emoji is two UTF-16 units: one that would go past 60 is left out whole.
    assert_eq!(
        title_name(&format!("{}😀", "x".repeat(MAX_SESSION_NAME - 1))),
        Some("x".repeat(MAX_SESSION_NAME - 1))
    );
    // A space left at the end by the clipping goes.
    assert_eq!(
        title_name(&format!("{} yy", "x".repeat(MAX_SESSION_NAME - 1))),
        Some("x".repeat(MAX_SESSION_NAME - 1))
    );
    for t in ["x".repeat(80), format!("{}😀", "あ".repeat(59))] {
        assert!(crate::managed::session_name(&title_name(&t).unwrap_or_default()).is_ok());
    }
}
