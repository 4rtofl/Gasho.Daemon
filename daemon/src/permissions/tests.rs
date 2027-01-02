// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// permissions.test.ts and the part of permission-dialog.test.ts that tells which call a dialog is about
// (4rtofl/Gasho.Legacy 91a86d8).
use super::*;
use crate::dialogs::permission_dialog_text;
use crate::dialogs::tests::{COMMAND_CHOICES, FILE_CHOICES, FIRST, SECOND, bottom, dashes, dialog, rule};

fn request(extra: Value) -> Value {
    let mut r = json!({
        "hook_event_name": "PermissionRequest",
        "session_id": "s1",
        "tool_name": "Bash",
        "tool_input": { "command": "npm test", "description": "Run tests" },
        "permission_suggestions": [
            { "type": "addRules", "rules": [{ "toolName": "Bash", "ruleContent": "npm test:*" }], "behavior": "allow", "destination": "localSettings" },
        ],
    });
    for (k, v) in extra.as_object().unwrap() {
        if v.is_null() {
            r.as_object_mut().unwrap().remove(k);
        } else {
            r[k] = v.clone();
        }
    }
    r
}

/// The requests, and the replies their hooks were given so far (in the order given).
struct Setup {
    p: PermissionRequests,
    replies: Vec<oneshot::Receiver<Option<Value>>>,
}

impl Setup {
    fn new() -> Setup {
        Setup {
            p: PermissionRequests::default(),
            replies: Vec::new(),
        }
    }

    fn add(&mut self, payload: Value) -> String {
        let (tx, rx) = oneshot::channel();
        self.replies.push(rx);
        self.p.add(&payload, tx, 5).0.unwrap_or_default()
    }

    /// The replies given so far, oldest first: Some(body) for each one answered.
    fn given(&mut self) -> Vec<Option<Value>> {
        self.replies.iter_mut().filter_map(|rx| rx.try_recv().ok()).collect()
    }
}

fn answers(picked: &[&[i64]]) -> AnswerDetails {
    AnswerDetails {
        answers: Some(
            picked
                .iter()
                .map(|p| QuestionAnswer {
                    picked: p.iter().map(|k| Int(*k)).collect(),
                    text: None,
                })
                .collect(),
        ),
        ..AnswerDetails::default()
    }
}

#[test]
fn a_request_is_held_listed_with_its_input_and_what_always_allows_and_answered_with_claude_codes_decision() {
    let mut s = Setup::new();
    let id = s.add(request(json!({})));
    let info = &s.p.of("s1").unwrap()[0];
    assert_eq!(info.tool_name, "Bash");
    assert_eq!(
        info.input,
        "{\n  \"command\": \"npm test\",\n  \"description\": \"Run tests\"\n}"
    );
    assert_eq!(info.summary.as_deref(), Some("npm test"));
    assert_eq!(info.at, Int(5));
    assert_eq!(info.always.as_deref(), Some("Bash(npm test:*)"));
    assert_eq!(info.questions, None);
    assert!(s.given().is_empty());
    assert_eq!(
        s.p.answer("s1", &id, PermissionDecision::Always, AnswerDetails::default()),
        Ok(())
    );
    assert_eq!(
        s.given(),
        [Some(json!({
            "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow", "updatedPermissions": request(json!({}))["permission_suggestions"] } }
        }))]
    );
    assert_eq!(s.p.of("s1"), None);
    // Answered already: the second answer is an error.
    assert!(
        s.p.answer("s1", &id, PermissionDecision::Allow, AnswerDetails::default())
            .is_err()
    );
}

#[test]
fn allow_and_deny() {
    let mut s = Setup::new();
    let a = s.add(request(json!({})));
    let d = s.add(request(json!({})));
    assert!(
        s.p.answer("other-session", &a, PermissionDecision::Allow, AnswerDetails::default())
            .is_err(),
        "only the session's own requests"
    );
    s.p.answer("s1", &a, PermissionDecision::Allow, AnswerDetails::default())
        .unwrap();
    s.p.answer("s1", &d, PermissionDecision::Deny, AnswerDetails::default())
        .unwrap();
    let given = s.given();
    assert_eq!(
        given[0],
        Some(
            json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow" } } })
        )
    );
    let deny = &given[1].as_ref().unwrap()["hookSpecificOutput"]["decision"];
    assert_eq!(deny["behavior"], "deny");
    assert_eq!(deny["interrupt"], true);
    // A decision this version does not know allows, as permissions.ts does (anything but "deny"; "always" alone
    // applies the suggestions).
    let u = s.add(request(json!({})));
    s.p.answer("s1", &u, PermissionDecision::Unrecognized, AnswerDetails::default())
        .unwrap();
    assert_eq!(
        s.given(),
        [Some(
            json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": { "behavior": "allow" } } })
        )]
    );
}

#[test]
fn always_cannot_be_answered_without_a_suggestion() {
    let mut s = Setup::new();
    let id = s.add(request(json!({ "permission_suggestions": null })));
    assert_eq!(s.p.of("s1").unwrap()[0].always, None);
    assert!(
        s.p.answer("s1", &id, PermissionDecision::Always, AnswerDetails::default())
            .is_err()
    );
    assert_eq!(s.p.of("s1").unwrap().len(), 1);
}

#[test]
fn answered_elsewhere_the_calls_post_tool_use_the_end_of_the_turn_or_the_dialog_closing_let_go_of_it_with_no_decision()
{
    let mut s = Setup::new();
    s.add(request(json!({})));
    s.add(request(json!({ "tool_input": { "command": "ls" } })));
    // Another call of the same tool does not settle it.
    assert!(!s.p.observe(
        &json!({ "hook_event_name": "PostToolUse", "session_id": "s1", "tool_name": "Bash", "tool_input": { "command": "pwd" } })
    ));
    assert_eq!(s.p.of("s1").unwrap().len(), 2);
    assert!(s.p.observe(
        &json!({ "hook_event_name": "PostToolUse", "session_id": "s1", "tool_name": "Bash", "tool_input": { "command": "ls" } })
    ));
    let left: Vec<Option<String>> = s.p.of("s1").unwrap().into_iter().map(|r| r.summary).collect();
    assert_eq!(left, [Some("npm test".to_string())]);
    assert_eq!(s.given(), [None]);
    s.p.observe(&json!({ "hook_event_name": "Stop", "session_id": "s1" }));
    assert_eq!(s.p.of("s1"), None);
    assert_eq!(s.given(), [None]);

    // The status settles a request only once it has been seen waiting.
    s.add(request(json!({})));
    assert!(!s.p.status("s1", SessionStatus::Busy));
    assert_eq!(s.p.of("s1").unwrap().len(), 1);
    s.p.status("s1", SessionStatus::Waiting);
    assert!(s.p.status("s1", SessionStatus::Busy));
    assert_eq!(s.p.of("s1"), None);
}

#[test]
fn a_request_whose_connection_closed_is_dropped() {
    let mut s = Setup::new();
    let id = s.add(request(json!({})));
    // Its hook's connection is still open: nothing changes.
    assert!(s.p.dropped(&id).is_none());
    s.replies.clear();
    let d = s.p.dropped(&id).unwrap();
    assert_eq!(
        (d.session_id.as_str(), d.tool_name.as_str(), d.expired),
        ("s1", "Bash", false)
    );
    assert_eq!(s.p.of("s1"), None);
    assert!(s.p.dropped(&id).is_none());
}

/// Claude Code ends the question's hook at its timeout and asks the question in its own dialog in the terminal
/// (4rtofl/Gasho.Daemon#148): the question stays, to be answered there from Gasho, until the session says it was
/// answered. With two hooks for it (the person's own and the session's), it expires once both have ended.
#[test]
fn a_question_whose_hooks_ended_stays_as_expired_and_is_answered_on_its_dialog() {
    let mut s = Setup::new();
    let id = s.add(ask());
    assert_eq!(s.add(ask()), id);
    s.replies.remove(0);
    assert!(s.p.dropped(&id).is_none());
    assert_eq!(s.p.of("s1").unwrap()[0].answer_as_message, None);
    s.replies.clear();
    let d = s.p.dropped(&id).unwrap();
    assert!(d.expired);
    assert_eq!(d.summary, "Which color do you like?");
    assert!(s.p.dropped(&id).is_none());
    let info = &s.p.of("s1").unwrap()[0];
    assert_eq!(info.id, id);
    assert_eq!(info.answer_as_message, Some(true));
    // Its hook is gone: it is not answered through it.
    assert!(
        s.p.answer("s1", &id, PermissionDecision::Allow, answers(&[&[0], &[1]]))
            .is_err()
    );
    assert_eq!(
        s.p.expired_question("s1", &id).unwrap().get("questions"),
        Some(&questions())
    );
    assert_eq!(s.p.expired_question("s2", &id), None);

    // Where Gasho cannot reach the dialog, it is the terminal's only.
    assert!(!s.p.terminal_only("s1", &id));
    assert!(s.p.mark_terminal_only(&id));
    assert!(!s.p.mark_terminal_only(&id));
    assert!(s.p.terminal_only("s1", &id));
    assert_eq!(s.p.of("s1").unwrap()[0].answer_as_message, None);

    // Answered in the terminal: the session goes on.
    s.p.status("s1", SessionStatus::Waiting);
    assert!(s.p.status("s1", SessionStatus::Busy));
    assert_eq!(s.p.of("s1"), None);

    // Answered from Gasho on its dialog.
    let id = s.add(ask());
    s.replies.clear();
    s.p.dropped(&id);
    assert!(s.p.forget(&id));
    assert_eq!(s.p.of("s1"), None);
}

#[test]
fn always_applies_only_the_allow_rules_claude_code_suggests() {
    let mut s = Setup::new();
    let rule = json!({ "type": "addRules", "rules": [{ "toolName": "Bash", "ruleContent": "git log:*" }], "behavior": "allow", "destination": "localSettings" });
    let mut deny_rule = rule.clone();
    deny_rule["behavior"] = json!("deny");
    // As Claude Code sent them for a mkdir: a folder for the session and the edit mode. Neither is offered.
    let folder_and_mode = vec![
        json!({ "type": "addDirectories", "directories": ["/tmp/x"], "destination": "session" }),
        json!({ "type": "setMode", "mode": "acceptEdits", "destination": "session" }),
    ];
    s.add(request(json!({ "permission_suggestions": folder_and_mode })));
    assert_eq!(s.p.of("s1").unwrap()[0].always, None);
    s.p.settle_session("s1");
    let mut all = folder_and_mode.clone();
    all.push(rule.clone());
    all.push(deny_rule);
    let id = s.add(request(json!({ "permission_suggestions": all })));
    assert_eq!(s.p.of("s1").unwrap()[0].always.as_deref(), Some("Bash(git log:*)"));
    s.p.answer("s1", &id, PermissionDecision::Always, AnswerDetails::default())
        .unwrap();
    let given = s.given();
    assert_eq!(
        given.last().unwrap().as_ref().unwrap()["hookSpecificOutput"]["decision"]["updatedPermissions"],
        json!([rule])
    );
    assert_eq!(
        always_label(&[
            json!({ "type": "addRules", "rules": [{ "toolName": "Read" }, { "toolName": "Bash", "ruleContent": "ls:*" }], "behavior": "allow", "destination": "session" })
        ])
        .as_deref(),
        Some("Read、Bash(ls:*)（このセッションのみ）")
    );
    assert_eq!(always_label(&[]), None);
}

/// AskUserQuestion's input as Claude Code sent it (2.1.325): the questions, without answers.
fn questions() -> Value {
    json!([
        {
            "question": "Which color do you like?",
            "header": "Color",
            "options": [
                { "label": "Red", "description": "warm" },
                { "label": "Blue", "description": "cool", "preview": "■ blue" },
            ],
            "multiSelect": false,
        },
        {
            "question": "Which fruits do you eat?",
            "header": "Fruits",
            "options": [
                { "label": "Apple", "description": "Apple" },
                { "label": "Banana", "description": "Banana" },
                { "label": "Cherry", "description": "Cherry" },
            ],
            "multiSelect": true,
        },
    ])
}

fn ask() -> Value {
    request(
        json!({ "tool_name": "AskUserQuestion", "tool_input": { "questions": questions() }, "permission_suggestions": null }),
    )
}

#[test]
fn claudes_questions_are_listed_as_such_and_answered_with_the_answers_in_the_tools_input() {
    let mut s = Setup::new();
    let id = s.add(ask());
    let info = s.p.of("s1").unwrap()[0].clone();
    assert_eq!(info.summary.as_deref(), Some("Which color do you like?"));
    assert_eq!(
        serde_json::to_value(&info.questions).unwrap(),
        json!([
            {
                "question": "Which color do you like?",
                "header": "Color",
                "options": [
                    { "label": "Red", "description": "warm" },
                    { "label": "Blue", "description": "cool", "preview": "■ blue" },
                ],
            },
            // A description that only repeats the label is left out.
            { "question": "Which fruits do you eat?", "header": "Fruits", "options": [{ "label": "Apple" }, { "label": "Banana" }, { "label": "Cherry" }], "multiSelect": true },
        ])
    );
    // "allow" alone would leave Claude Code's dialog open: it is refused, and the request stays.
    let refused = |s: &mut Setup, d: AnswerDetails| s.p.answer("s1", &id, PermissionDecision::Allow, d).unwrap_err();
    assert!(refused(&mut s, AnswerDetails::default()).contains("すべての質問に答えて"));
    assert!(refused(&mut s, answers(&[&[1]])).contains("すべての質問に答えて"));
    assert!(refused(&mut s, answers(&[&[0, 1], &[0]])).contains("質問に合っていません"));
    assert!(refused(&mut s, answers(&[&[2], &[0]])).contains("質問に合っていません"));
    assert!(
        s.p.answer("s1", &id, PermissionDecision::Always, AnswerDetails::default())
            .is_err()
    );
    assert!(s.given().is_empty());
    assert_eq!(s.p.of("s1").unwrap().len(), 1);

    let mut d = answers(&[&[1], &[2, 0]]);
    d.answers.as_mut().unwrap()[1].text = Some(" and plums ".into());
    assert_eq!(s.p.answer("s1", &id, PermissionDecision::Allow, d), Ok(()));
    assert_eq!(
        s.given(),
        [Some(json!({
            "hookSpecificOutput": {
                "hookEventName": "PermissionRequest",
                "decision": {
                    "behavior": "allow",
                    "updatedInput": { "questions": questions(), "answers": { "Which color do you like?": "Blue", "Which fruits do you eat?": "Apple, Cherry, and plums" } },
                },
            },
        }))]
    );
    assert_eq!(s.p.of("s1"), None);
}

#[test]
fn a_question_asked_twice_through_two_hooks_is_one_card_and_its_answer_goes_to_both() {
    let mut s = Setup::new();
    let a = s.add(ask());
    let b = s.add(ask());
    assert_eq!(a, b);
    assert_eq!(s.p.of("s1").unwrap().len(), 1);
    s.p.answer("s1", &a, PermissionDecision::Deny, AnswerDetails::default())
        .unwrap();
    assert_eq!(s.given().len(), 2);
}

#[test]
fn an_answer_is_the_options_chosen_and_what_was_written_by_the_questions_and_labels_as_claude_code_sent_them() {
    let long = "x".repeat(5000);
    let input = json!({ "questions": [{ "question": long, "options": [{ "label": long }, { "label": "B" }] }] });
    let input = input.as_object().unwrap();
    let a = |picked: &[i64], text: Option<&str>| {
        vec![QuestionAnswer {
            picked: picked.iter().map(|k| Int(*k)).collect(),
            text: text.map(String::from),
        }]
    };
    // Gasho shows them clipped; the answer still names them whole.
    let mut whole = Map::new();
    whole.insert(long.clone(), json!(long));
    assert_eq!(question_answers(input, Some(&a(&[0], None))), Ok(whole));
    let mut neither = Map::new();
    neither.insert(long.clone(), json!("neither"));
    assert_eq!(question_answers(input, Some(&a(&[], Some("  neither  ")))), Ok(neither));
    // A question that takes one answer: one option, or what was written.
    assert!(question_answers(input, Some(&a(&[0], Some("and B")))).is_err());
    assert!(question_answers(input, Some(&a(&[], Some("  ")))).is_err());
    assert!(question_answers(input, Some(&a(&[-1], None))).is_err());
    assert!(question_answers(input, Some(&[])).is_err());
}

#[test]
fn questions_that_are_not_as_claude_code_sends_them_are_a_plain_request_which_cannot_be_allowed_from_gasho() {
    let mut s = Setup::new();
    let id = s.add(request(
        json!({ "tool_name": "AskUserQuestion", "tool_input": { "questions": [{ "question": "?" }] }, "permission_suggestions": null }),
    ));
    assert_eq!(s.p.of("s1").unwrap()[0].questions, None);
    assert!(
        s.p.answer("s1", &id, PermissionDecision::Allow, answers(&[&[0]]))
            .unwrap_err()
            .contains("ターミナルか公式アプリ")
    );
    // Denying still works: Claude stops.
    assert_eq!(
        s.p.answer("s1", &id, PermissionDecision::Deny, AnswerDetails::default()),
        Ok(())
    );
}

#[test]
fn a_plan_is_listed_with_its_title_approved_with_the_plan_as_claude_code_sent_it_and_the_mode_to_go_on_in_or_sent_back()
{
    let mut s = Setup::new();
    // As Claude Code sent it (2.1.325): the plan and its file are put into the input; no suggestions.
    let input = json!({ "plan": "# Plan: create hello.txt\n\n1. Create `hello.txt`.\n", "planFilePath": "/home/u/.claude/plans/x.md" });
    let plan = || request(json!({ "tool_name": "ExitPlanMode", "tool_input": input, "permission_suggestions": null }));
    let a = s.add(plan());
    assert_eq!(
        s.p.of("s1").unwrap()[0].summary.as_deref(),
        Some("Plan: create hello.txt")
    );
    assert_eq!(s.p.of("s1").unwrap()[0].plan.as_deref(), input["plan"].as_str());
    let mode = |m: Option<PlanMode>| AnswerDetails {
        mode: m,
        ..AnswerDetails::default()
    };
    s.p.answer("s1", &a, PermissionDecision::Allow, mode(Some(PlanMode::Auto)))
        .unwrap();
    // Without a mode (an older Gasho screen, or one this version does not know), Claude Code picks the mode.
    let b = s.add(plan());
    s.p.answer("s1", &b, PermissionDecision::Allow, mode(Some(PlanMode::Unrecognized)))
        .unwrap();
    // Sent back with what to change: Claude is told it and plans again, instead of stopping.
    let c = s.add(plan());
    let say = |m: &str| AnswerDetails {
        message: Some(m.into()),
        ..AnswerDetails::default()
    };
    s.p.answer("s1", &c, PermissionDecision::Deny, say(" Name it farewell.txt "))
        .unwrap();
    let d = s.add(plan());
    s.p.answer("s1", &d, PermissionDecision::Deny, say("   ")).unwrap();
    let decision = |v: Value| json!({ "hookSpecificOutput": { "hookEventName": "PermissionRequest", "decision": v } });
    assert_eq!(
        s.given(),
        [
            Some(decision(
                json!({ "behavior": "allow", "updatedInput": input, "updatedPermissions": [{ "type": "setMode", "mode": "auto", "destination": "session" }] })
            )),
            Some(decision(json!({ "behavior": "allow", "updatedInput": input }))),
            Some(decision(
                json!({ "behavior": "deny", "message": "The user declined this in Gasho and said:\nName it farewell.txt", "interrupt": false })
            )),
            Some(decision(
                json!({ "behavior": "deny", "message": "The user denied this in Gasho.", "interrupt": true })
            )),
        ]
    );
}

#[test]
fn a_question_or_a_plan_answered_in_the_terminal_is_let_go_of_at_its_post_tool_use_which_carries_the_answers_or_no_input()
 {
    let mut s = Setup::new();
    s.add(ask());
    s.add(request(
        json!({ "tool_name": "ExitPlanMode", "tool_input": { "plan": "# P", "planFilePath": "/p.md" }, "permission_suggestions": null }),
    ));
    // Another question does not settle it.
    s.p.observe(&json!({ "hook_event_name": "PostToolUse", "session_id": "s1", "tool_name": "AskUserQuestion", "tool_input": { "questions": [questions()[0]], "answers": {} } }));
    assert_eq!(s.p.of("s1").unwrap().len(), 2);
    s.p.observe(&json!({ "hook_event_name": "PostToolUse", "session_id": "s1", "tool_name": "AskUserQuestion", "tool_input": { "questions": questions(), "answers": { "Which color do you like?": "Red" } } }));
    let left: Vec<String> = s.p.of("s1").unwrap().into_iter().map(|r| r.tool_name).collect();
    assert_eq!(left, ["ExitPlanMode"]);
    s.p.observe(
        &json!({ "hook_event_name": "PostToolUse", "session_id": "s1", "tool_name": "ExitPlanMode", "tool_input": {} }),
    );
    assert_eq!(s.p.of("s1"), None);
    assert_eq!(s.given(), [None, None]);
    assert_eq!(
        call_key(Some("Bash"), Some(&json!({ "command": "ls" }))),
        "{\"command\":\"ls\"}"
    );
}

#[test]
fn a_question_shown_from_the_transcript_is_a_request_answered_as_a_message_by_the_questions_as_claude_wrote_them() {
    let input = json!({ "questions": questions() }).as_object().unwrap().clone();
    let r = open_question_request(&Question {
        tool_use_id: "toolu_9".into(),
        input: input.clone(),
        at: Some(7),
    })
    .unwrap();
    assert_eq!(r.id, "question:toolu_9");
    assert_eq!(r.tool_name, "AskUserQuestion");
    assert_eq!(r.answer_as_message, Some(true));
    assert_eq!(r.at, Int(7));
    assert_eq!(r.questions.map(|q| q.len()), Some(2));
    assert_eq!(
        open_question_request(&Question {
            tool_use_id: "x".into(),
            input: json!({ "questions": [{ "question": "?" }] })
                .as_object()
                .unwrap()
                .clone(),
            at: None,
        }),
        None
    );
    let given = vec![
        QuestionAnswer {
            picked: vec![Int(1)],
            text: None,
        },
        QuestionAnswer {
            picked: vec![Int(0)],
            text: Some("梨も".into()),
        },
    ];
    let a = question_answers(&input, Some(&given)).unwrap();
    assert_eq!(
        answers_message(&a, false),
        [
            "さきほどの質問への答えです（Gasho から答えたため、質問の画面は閉じました）。",
            "- 「Which color do you like?」→ Blue",
            "- 「Which fruits do you eat?」→ Apple, 梨も",
        ]
        .join("\n")
    );
}

// ---- which call a dialog is about (permission-dialog.test.ts) ----

fn call(id: &str, name: &str, input: Value) -> OpenCall {
    OpenCall {
        tool_use_id: id.into(),
        name: name.into(),
        input: input.as_object().unwrap().clone(),
        at: None,
        cwd: Some("/w".into()),
    }
}

fn text(screen: &str) -> DialogText {
    permission_dialog_text(screen).expect("no dialog on the screen")
}

fn shown_id(calls: &[OpenCall], screen: &str) -> Option<String> {
    shown_call(Some(calls), &text(screen)).map(|c| c.tool_use_id.clone())
}

fn lines(l: Vec<String>) -> String {
    l.join("\n")
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

#[test]
fn the_dialogs_text_tells_which_of_the_calls_without_a_result_it_is_about_or_nothing_is() {
    let calls = vec![
        call("toolu_3", "Bash", json!({ "command": FIRST })),
        call("toolu_4", "Bash", json!({ "command": SECOND })),
    ];
    // Claude Code asks about calls made at once in their order; the card follows the screen once it has been read.
    assert_eq!(dialog_call(Some(&calls), None).unwrap().tool_use_id, "toolu_3");
    assert_eq!(
        dialog_call(Some(&calls), Some(&text(&dialog(0, SECOND))))
            .unwrap()
            .tool_use_id,
        "toolu_4"
    );
    assert_eq!(shown_id(&calls, &dialog(0, FIRST)).as_deref(), Some("toolu_3"));
    assert_eq!(shown_id(&calls, &dialog(0, "touch third.txt")), None);
    // The command on the screen is the whole command: one that only starts like it is another.
    assert_eq!(
        shown_id(
            &[call(
                "toolu_5",
                "Bash",
                json!({ "command": format!("{FIRST} && rm -rf build") })
            )],
            &dialog(0, FIRST)
        ),
        None
    );
    // The same call twice is one; calls that differ and both fit are none.
    let mut twice = calls.clone();
    twice.push(call("toolu_5", "Bash", json!({ "command": FIRST })));
    assert_eq!(shown_id(&twice, &dialog(0, FIRST)).as_deref(), Some("toolu_3"));
    // Spaces within a line are compared: only where a line wraps may one be left out.
    assert_eq!(
        shown_id(
            &[call("toolu_5", "Bash", json!({ "command": "touch first- aaa.txt" }))],
            &dialog(0, FIRST)
        ),
        None
    );
    assert_eq!(
        shown_id(
            &[call("toolu_5", "Bash", json!({ "command": "rm -rf build /" }))],
            &dialog(0, "rm -rf build/")
        ),
        None
    );

    // A command of more than one line: each has "│" on its left, and long ones wrap between words or inside one.
    let long = "printf 'this is a very long string that will certainly wrap across lines in a narrow terminal %s' first > long-output.txt && mkdir -p sub/dir\ncat long-output.txt";
    let mut wrapped = vec![rule(), " Bash command".into(), dashes()];
    wrapped.extend(s(&[
        " │ printf 'this is a very long string that will",
        " │ certainly wrap across lines in a narrow",
        " │ terminal %s' first > long-output.txt && mkdir",
        " │ -p sub/dir",
        " │ cat long-output.txt",
    ]));
    wrapped.push(dashes());
    wrapped.extend(bottom(&[" Do you want to proceed?"], COMMAND_CHOICES, 0));
    assert_eq!(
        shown_id(&[call("toolu_6", "Bash", json!({ "command": long }))], &lines(wrapped)).as_deref(),
        Some("toolu_6")
    );

    // A script taller than the screen: its start is above it, and what the screen shows must be its end. Two scripts
    // that end alike are none.
    let script = |first: &str| {
        let mut l = vec![first.to_string()];
        l.extend((1..=60).map(|i| format!("print({i})")));
        l.push("EOF".into());
        l.join("\n")
    };
    let mut cut: Vec<String> = script("python3 - <<'EOF'")
        .split('\n')
        .skip(24)
        .map(|l| format!(" │ {l}"))
        .collect();
    cut.push(dashes());
    cut.push(" This command requires approval".into());
    cut.extend(bottom(&[" Do you want to proceed?"], COMMAND_CHOICES, 0));
    let cut = lines(cut);
    assert!(!text(&cut).top);
    let heredoc = call("toolu_7", "Bash", json!({ "command": script("python3 - <<'EOF'") }));
    assert_eq!(
        shown_id(std::slice::from_ref(&heredoc), &cut).as_deref(),
        Some("toolu_7")
    );
    assert_eq!(
        shown_id(
            &[
                heredoc,
                call("toolu_8", "Bash", json!({ "command": script("python3 -u - <<'EOF'") }))
            ],
            &cut
        ),
        None
    );
    assert_eq!(
        shown_id(
            &[call(
                "toolu_8",
                "Bash",
                json!({ "command": script("python3 - <<'EOF'").replace("print(40)", "print(41)") })
            )],
            &cut
        ),
        None
    );

    // A file's tool: the path below the heading is the file's, and the question ends with its name.
    let edit = call(
        "toolu_9",
        "Edit",
        json!({ "file_path": "/w/notes.txt", "old_string": "line two", "new_string": "line 2" }),
    );
    let write = call(
        "toolu_10",
        "Write",
        json!({ "file_path": "/w/new-file.txt", "content": "hello" }),
    );
    let mut editing = s(&["⏺ Update(notes.txt)", "⏺ Write(new-file.txt)"]);
    editing.extend([rule(), " Edit file".into(), " notes.txt".into(), dashes()]);
    editing.extend(s(&[" 1  line one", " 2 -line two", " 2 +line 2", " 3  line three"]));
    editing.push(dashes());
    editing.extend(bottom(
        &[" Do you want to make this edit to notes.txt?"],
        FILE_CHOICES,
        0,
    ));
    let editing = lines(editing);
    assert_eq!(
        shown_id(&[edit.clone(), write.clone()], &editing).as_deref(),
        Some("toolu_9")
    );
    let mut creating: Vec<String> = (0..30).map(|i| format!("  {} {}", i + 41, i + 41)).collect();
    creating.push(dashes());
    creating.extend(bottom(&[" Do you want to create new-file.txt?"], FILE_CHOICES, 0));
    // When the dialog's top is above the screen, the path is not seen: nothing fits.
    assert_eq!(shown_id(&[edit.clone(), write], &lines(creating)), None);
    // Another notes.txt has another path below the heading.
    let other = call(
        "toolu_11",
        "Edit",
        json!({ "file_path": "/w/sub/notes.txt", "old_string": "a", "new_string": "b" }),
    );
    assert_eq!(
        shown_id(&[edit.clone(), other.clone()], &editing).as_deref(),
        Some("toolu_9")
    );
    assert_eq!(
        shown_id(
            &[edit.clone(), other],
            &editing.replace(" notes.txt\n", &format!(" {}\n", gasho_os::fs::native("sub/notes.txt")))
        )
        .as_deref(),
        Some("toolu_11")
    );
    // The question tells the file's whole name and what the tool does to it.
    assert_eq!(
        shown_id(
            std::slice::from_ref(&edit),
            &editing.replace("edit to notes.txt?", "edit to mynotes.txt?")
        ),
        None
    );
    assert_eq!(
        shown_id(
            &[call(
                "toolu_11",
                "Write",
                json!({ "file_path": "/w/notes.txt", "content": "a" })
            )],
            &editing
        ),
        None
    );
    // The count of dialogs waiting in a row is not part of the heading.
    assert_eq!(
        shown_id(
            std::slice::from_ref(&edit),
            &editing.replace(" Edit file", " Edit file      1 of 2")
        )
        .as_deref(),
        Some("toolu_9")
    );

    // A fetch shows its URL; other tools their name and the texts of their input.
    let fetching = |url: &[&str]| {
        let mut l = vec![
            rule(),
            " Fetch".into(),
            " Claude wants to fetch content from example.com".into(),
            dashes(),
        ];
        l.extend(s(url));
        l.extend(s(&[
            " prompt: What is the title of this page? Answer",
            " with one word only.",
        ]));
        l.push(dashes());
        l.extend(bottom(
            &[" Do you want to allow Claude to fetch this", " content?"],
            &[
                &["1. Yes"],
                &["2. Yes, and don't ask again for example.com"],
                &["3. No, and tell Claude what to do differently", "   (esc)"],
            ],
            0,
        ));
        lines(l)
    };
    let fetch = |url: &str| {
        call(
            "toolu_12",
            "WebFetch",
            json!({ "url": url, "prompt": "What is the title of this page?" }),
        )
    };
    assert_eq!(
        shown_id(
            &[fetch("https://example.com/")],
            &fetching(&[" url: https://example.com/"])
        )
        .as_deref(),
        Some("toolu_12")
    );
    assert_eq!(
        shown_id(
            &[fetch("https://example.org/")],
            &fetching(&[" url: https://example.com/"])
        ),
        None
    );
    // The URL on the screen is the whole URL, also when it wraps.
    assert_eq!(
        shown_id(
            &[fetch("https://example.com/")],
            &fetching(&[" url: https://example.com/admin/delete"])
        ),
        None
    );
    let long_url = "https://example.com/docs/a-rather-long-path/that-wraps/index.html";
    assert_eq!(
        shown_id(
            &[fetch(long_url)],
            &fetching(&[&format!(" url: {}", &long_url[..44]), &format!(" {}", &long_url[44..])])
        )
        .as_deref(),
        Some("toolu_12")
    );
    let mut reading = vec![
        rule(),
        " Read file".into(),
        dashes(),
        " Read(/etc/hosts)".into(),
        dashes(),
    ];
    reading.extend(bottom(
        &[" Do you want to proceed?"],
        &[
            &["1. Yes"],
            &[
                "2. Yes, allow reading from /etc and",
                "   /private/etc during this session",
            ],
            &["3. No"],
        ],
        0,
    ));
    let reading = lines(reading);
    let hosts_read = call("toolu_14", "Read", json!({ "file_path": "/etc/hosts" }));
    assert_eq!(
        shown_id(
            &[
                call("toolu_13", "Read", json!({ "file_path": "/etc/passwd" })),
                hosts_read.clone()
            ],
            &reading
        )
        .as_deref(),
        Some("toolu_14")
    );
    // The whole "Read(path)" is compared, also when a long path wraps inside a word.
    assert_eq!(
        shown_id(
            &[call("toolu_14", "Read", json!({ "file_path": "/etc/host" }))],
            &reading
        ),
        None
    );
    let far = "/private/tmp/claude-501/-Users-someone-Project/outside/notes.txt";
    let reading_far = reading.replace(" Read(/etc/hosts)", &format!(" Read({}\n {})", &far[..43], &far[43..]));
    assert_eq!(
        shown_id(&[call("toolu_14", "Read", json!({ "file_path": far }))], &reading_far).as_deref(),
        Some("toolu_14")
    );
    // The heading tells the kind of dialog: a command's description may hold another tool's name and input.
    let mut hosts = vec![rule()];
    hosts.extend(s(&[
        " Bash command",
        " Tip: auto mode handles these prompts for you —",
        " choose \"switch to auto mode\" below",
        " Read the hosts file",
    ]));
    hosts.extend([dashes(), " cat /etc/hosts".into(), dashes()]);
    hosts.extend(bottom(&[" Do you want to proceed?"], COMMAND_CHOICES, 0));
    let hosts = lines(hosts);
    let cat = call(
        "toolu_15",
        "Bash",
        json!({ "command": "cat /etc/hosts", "description": "Read the hosts file" }),
    );
    assert_eq!(shown_id(std::slice::from_ref(&hosts_read), &hosts), None);
    assert_eq!(
        shown_id(std::slice::from_ref(&cat), &hosts).as_deref(),
        Some("toolu_15")
    );
    // A subagent's dialog (as Claude Code 2.1.327 shows it) is about a call of its own transcript: none of the
    // session's.
    assert_eq!(
        shown_id(
            std::slice::from_ref(&cat),
            &hosts.replace(" Bash command", " Bash command · from the general-purpose agent")
        ),
        None
    );
    assert_eq!(
        shown_id(
            std::slice::from_ref(&cat),
            &hosts.replace(
                " Bash command",
                " Bash command\n · from the agent-with-a-name-too-long-for-the-line\n agent"
            )
        ),
        None
    );
    let agent_reading = reading.replace(" Read file", " Read file · from the general-purpose agent      1 of 2");
    assert_eq!(shown_id(&[hosts_read], &agent_reading), None);
}

// 4rtofl/Gasho.Epic#2271
/// Claude Code may give the hook more in its input than the transcript has, and its dialog shows a file's path from the
/// folder Claude is in: the request is told from the dialog.
#[test]
fn the_request_of_a_dialog_answered_by_its_keys_is_the_one_the_dialog_shows() {
    let edit = |file: &str| {
        request(json!({
            "cwd": "/w",
            "tool_name": "Edit",
            "tool_input": { "file_path": file, "old_string": "line two", "new_string": "line 2", "replace_all": false },
            "permission_suggestions": null,
        }))
    };
    let mut editing = vec![rule(), " Edit file".into(), " notes.txt".into(), dashes()];
    editing.extend(s(&[" 2 -line two", " 2 +line 2"]));
    editing.push(dashes());
    editing.extend(bottom(
        &[" Do you want to make this edit to notes.txt?"],
        FILE_CHOICES,
        0,
    ));
    let shown = text(&lines(editing));
    let mut s = Setup::new();
    s.add(edit("/w/sub/notes.txt"));
    let id = s.add(edit("/w/notes.txt"));
    assert_eq!(s.p.answering_by_keys("s1", shown.clone()).as_ref(), Some(&id));
    assert!(s.p.forget(&id));
    // Its hook has not come: one request that the dialog shows is let go of as it comes, and no other.
    assert_eq!(s.p.answering_by_keys("s1", shown), None);
    assert_ne!(s.add(edit("/w/sub/notes.txt")), "");
    assert_eq!(s.add(edit("/w/notes.txt")), "");
    assert_ne!(s.add(edit("/w/notes.txt")), "");
    assert_eq!(s.given(), [None, None]);
}
