// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The steps of a piece of work (4rtofl/Gasho.Epic#702): the sessions Gasho starts write
// them with set_steps, a tool of Gasho's MCP server (mcp.rs), and the screen builds its stepper from the calls'
// inputs in the conversation. gasho-daemon keeps nothing of them: set_steps checks the list it is given, and answers.
use serde_json::{Value, json};

/// The paragraph of the rule on the steps, for a session given set_steps.
pub const RULE_TEXT: &str = "段階が 3 つ以上ある作業では、取りかかる前に、MCP の set_steps で作業の工程（各工程の title と status）を書く。工程を始めるときと終えるときに、工程の一覧をまるごと set_steps で送り直す。今の工程（in_progress）は 1 つだけにする。Gasho の画面は、その工程を利用者に見せる。工程はこの道具にだけ書き、Codex の update_plan や Claude Code の TaskCreate・TodoWrite には書かない。";

/// The statuses a step can have.
pub const STATUSES: [&str; 3] = ["pending", "in_progress", "completed"];

/// A list of steps that set_steps takes: how many, how many done, and the one at work.
#[derive(Debug, PartialEq)]
pub struct Steps {
    pub count: usize,
    pub completed: usize,
    pub current: Option<String>,
}

/// Checks the input of set_steps: the steps, or the reasons it is refused (each with the place of the item).
pub fn check(args: &Value) -> Result<Steps, Vec<String>> {
    let Some(steps) = args.get("steps").and_then(Value::as_array) else {
        return Err(vec![
            "`steps`：工程の一覧を、{ \"title\": 文字列, \"status\": \"pending\" | \"in_progress\" | \"completed\" } の配列で渡します。".into(),
        ]);
    };
    if steps.is_empty() {
        return Err(vec![
            "`steps`：工程が 1 つもありません。工程の一覧をまるごと渡します。".into(),
        ]);
    }
    let mut reasons = Vec::new();
    let mut at_work = Vec::new();
    let mut completed = 0;
    for (i, step) in steps.iter().enumerate() {
        if !step.is_object() {
            reasons.push(format!(
                "`steps[{i}]`：工程は、title と status を持つオブジェクトで書きます。"
            ));
            continue;
        }
        let title = step.get("title").and_then(Value::as_str).map(str::trim);
        match step.get("title") {
            Some(Value::String(_)) if title.is_some_and(|t| !t.is_empty()) => {}
            Some(Value::String(_)) => reasons.push(format!("`steps[{i}].title`：工程の名前が空です。")),
            None => reasons.push(format!("`steps[{i}].title`：工程の名前がありません。")),
            Some(_) => reasons.push(format!("`steps[{i}].title`：工程の名前は文字列で書きます。")),
        }
        match step.get("status").and_then(Value::as_str) {
            Some("in_progress") => at_work.push((i, title.unwrap_or_default().to_string())),
            Some("completed") => completed += 1,
            Some("pending") => {}
            Some(other) => reasons.push(format!(
                "`steps[{i}].status`：知らない状態です（{other}）。pending・in_progress・completed のどれかにします。"
            )),
            None => reasons.push(format!(
                "`steps[{i}].status`：状態がありません。pending・in_progress・completed のどれかにします。"
            )),
        }
    }
    if at_work.len() > 1 {
        let places: Vec<String> = at_work.iter().map(|(i, _)| format!("steps[{i}]")).collect();
        reasons.push(format!(
            "`steps`：in_progress の工程が {} つあります（{}）。今の工程は 1 つだけにします。",
            at_work.len(),
            places.join("・")
        ));
    }
    if !reasons.is_empty() {
        return Err(reasons);
    }
    Ok(Steps {
        count: steps.len(),
        completed,
        current: at_work.pop().map(|(_, t)| t),
    })
}

/// What set_steps answers: the steps taken, or why they are not.
pub fn answer(args: &Value) -> (String, bool) {
    match check(args) {
        Ok(s) => {
            let now = match &s.current {
                Some(t) => format!("今の工程：{t}。"),
                None if s.completed == s.count => "すべての工程が終わりました。".into(),
                None => "今の工程はありません。".into(),
            };
            (
                format!("工程を受けました（{} 件中 {} 件完了）。{now}", s.count, s.completed),
                false,
            )
        }
        Err(reasons) => (
            format!(
                "工程を受けられません。直して、一覧をまるごと送り直します。\n\n{}",
                reasons.iter().map(|r| format!("- {r}")).collect::<Vec<_>>().join("\n")
            ),
            true,
        ),
    }
}

/// set_steps, as tools/list says it.
pub fn tool(name: &str) -> Value {
    json!({
        "name": name,
        "title": "作業の工程を書く",
        "description": "作業の工程の一覧を書く。Gasho の画面が、工程ごとの進み具合として利用者に見せる。毎回、工程の一覧をまるごと渡す（変わった工程だけを渡さない）。段階が 3 つ以上ある作業では、取りかかる前に呼び、工程を始めるときと終えるときに呼び直す。in_progress は 1 つまで。",
        "inputSchema": {
            "type": "object",
            "properties": {
                "steps": {
                    "type": "array",
                    "minItems": 1,
                    "description": "工程の一覧。作業の順に並べる",
                    "items": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string", "minLength": 1, "description": "工程の名前。利用者が読む短い文（「試験を書く」など）" },
                            "status": { "type": "string", "enum": STATUSES, "description": "pending（これから）・in_progress（今）・completed（終わった）" }
                        },
                        "required": ["title", "status"]
                    }
                }
            },
            "required": ["steps"]
        },
        "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false }
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_right_list_of_steps_is_taken() {
        let args = json!({ "steps": [
            { "title": "今の Activity の作りを読む", "status": "completed" },
            { "title": "試作を書く", "status": "in_progress" },
            { "title": "画面で確かめて報告する", "status": "pending" }
        ] });
        assert_eq!(
            check(&args),
            Ok(Steps {
                count: 3,
                completed: 1,
                current: Some("試作を書く".into())
            })
        );
        assert_eq!(
            answer(&args),
            (
                "工程を受けました（3 件中 1 件完了）。今の工程：試作を書く。".into(),
                false
            )
        );
        let done = json!({ "steps": [{ "title": "読む", "status": "completed" }] });
        assert_eq!(
            answer(&done).0,
            "工程を受けました（1 件中 1 件完了）。すべての工程が終わりました。"
        );
        let ahead = json!({ "steps": [{ "title": "読む", "status": "pending" }] });
        assert_eq!(
            answer(&ahead).0,
            "工程を受けました（1 件中 0 件完了）。今の工程はありません。"
        );
    }

    #[test]
    fn two_steps_at_work_an_empty_title_and_an_unknown_status_are_refused_with_their_reasons() {
        let two = json!({ "steps": [
            { "title": "読む", "status": "in_progress" },
            { "title": "書く", "status": "in_progress" }
        ] });
        assert_eq!(
            check(&two),
            Err(vec![
                "`steps`：in_progress の工程が 2 つあります（steps[0]・steps[1]）。今の工程は 1 つだけにします。"
                    .into()
            ])
        );
        let (text, is_error) = answer(&two);
        assert!(is_error);
        assert!(text.starts_with("工程を受けられません。"), "{text}");
        assert!(text.contains("- `steps`：in_progress の工程が 2 つあります"), "{text}");

        let empty = json!({ "steps": [{ "title": "  ", "status": "pending" }, { "status": "pending" }] });
        assert_eq!(
            check(&empty),
            Err(vec![
                "`steps[0].title`：工程の名前が空です。".into(),
                "`steps[1].title`：工程の名前がありません。".into()
            ])
        );
        let unknown = json!({ "steps": [{ "title": "読む", "status": "done" }, { "title": "書く" }] });
        assert_eq!(
            check(&unknown),
            Err(vec![
                "`steps[0].status`：知らない状態です（done）。pending・in_progress・completed のどれかにします。"
                    .into(),
                "`steps[1].status`：状態がありません。pending・in_progress・completed のどれかにします。".into()
            ])
        );
        // Not a list, an empty one, a step that is not an object, a title that is not a text.
        for args in [
            json!({}),
            json!({ "steps": "読む" }),
            json!({ "steps": [] }),
            json!({ "steps": ["読む"] }),
            json!({ "steps": [{ "title": 1, "status": "pending" }] }),
        ] {
            assert!(answer(&args).1, "{args}");
        }
    }
}
