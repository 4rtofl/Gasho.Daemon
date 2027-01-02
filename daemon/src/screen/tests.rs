// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The screens of managed.test.ts and launch.test.ts (4rtofl/Gasho.Legacy 91a86d8), for what this version reads of them.
use super::*;
use gasho_protocol::EffortLevel;

const RULE: &str = "──────────────────────────────────────────────────";

/// Screens dumped from Claude Code v2.1.322 in a 50-column zellij pane.
fn screen_with(boxed: &[&str]) -> String {
    let mut lines = vec![
        " ▐▛███▛█   Claude Code v2.1.322",
        "  /remote-control is active · Continue here, on",
        "❯ 前の指示",
        "● はい",
        RULE,
    ];
    lines.extend_from_slice(boxed);
    lines.extend_from_slice(&[RULE, "  ⏵⏵ auto mode on (shift+tab to cycle)", ""]);
    lines.join("\n")
}

fn owned(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn prompt_box_lines_reads_the_prompt_box_at_the_bottom_of_the_screen() {
    assert_eq!(prompt_box_lines(&screen_with(&["❯ "])), Some(owned(&["❯"])));
    assert_eq!(
        prompt_box_lines(&screen_with(&[
            "❯ 停止の実験 その2。",
            "  二行目です。",
            "  三行目は折り返される"
        ])),
        Some(owned(&[
            "❯ 停止の実験 その2。",
            "  二行目です。",
            "  三行目は折り返される"
        ]))
    );
    assert_eq!(
        prompt_box_lines(&screen_with(&["❯ [Pasted text #2 +40 lines]"])),
        Some(owned(&["❯ [Pasted text #2 +40 lines]"]))
    );
    assert_eq!(
        prompt_box_lines(&screen_with(&[" Do you want to proceed?", " ❯ 1. Yes"])),
        None
    );
    assert_eq!(prompt_box_lines("no prompt here"), None);
}

#[test]
fn the_rule_above_the_prompt_box_can_carry_a_name_that_leaves_few_rules_before_it_or_none() {
    // As Claude Code draws it after /rename, in a 50-column terminal: a fork's name left only four "─".
    let named = |rule: &str, boxed: &[&str]| {
        let mut lines = vec![
            "❯ /rename Gasho iPhone用クライアントアプリ のフォーク",
            "  ⎿  Session renamed to: Gasho",
            rule,
        ];
        lines.extend_from_slice(boxed);
        lines.extend_from_slice(&[RULE, "  ⏵⏵ auto mode on"]);
        lines.join("\n")
    };
    let fork = "──── Gasho iPhone用クライアントアプリ のフォーク ─";
    assert_eq!(prompt_box_lines(&named(fork, &["❯ "])), Some(owned(&["❯"])));
    assert_eq!(typed_in_box(&plain_screen(&named(fork, &["❯ "]))).as_deref(), Some(""));
    assert!(!dialog_open(&named(fork, &["❯ "])));
    assert!(prompt_holds(
        &plain_screen(&named(fork, &["❯ npx でのdaemonパッケージのセットアップをしたい"])),
        "npx でのdaemonパッケージのセットアップをしたい"
    ));
    // Should a name fill the whole rule, only the "─" at its end may be left.
    assert_eq!(
        prompt_box_lines(&named(" Gasho iPhone用クライアントアプリ のフォーク のフ… ─", &["❯ "])),
        Some(owned(&["❯"]))
    );
    // A dialog's options are indented: still no prompt box, whatever the rule above them carries.
    assert_eq!(
        prompt_box_lines(&named(fork, &[" Do you want to proceed?", " ❯ 1. Yes"])),
        None
    );
}

#[test]
fn clear_prompt_keys_sends_one_ctrl_u_and_backspace_pair_per_line_plus_one() {
    assert_eq!(clear_prompt_keys(1), ["Ctrl u", "Backspace", "Ctrl u", "Backspace"]);
    assert_eq!(clear_prompt_keys(3).len(), 8);
    assert_eq!(clear_prompt_keys(0).len(), 4);
    assert!(!clear_prompt_keys(5).contains(&"Ctrl c"));
}

/// A paragraph of 617 characters without a line break, as long as the one that 4rtofl/Gasho.Epic#1205 could not send.
pub(crate) const PARAGRAPH: &str = "AWS と Cloudflare の両方のアカウントで、それぞれのリポジトリのフォルダー infra/install に入り、`cd infra/install && npm install && npx wrangler deploy` を流してもらえますか。終わったら、出てきた URL と、ブラウザーで開いたときに表示される版の番号を教えてください。AWS と Cloudflare の両方のアカウントで、それぞれのリポジトリのフォルダー infra/install に入り、`cd infra/install && npm install && npx wrangler deploy` を流してもらえますか。終わったら、出てきた URL と、ブラウザーで開いたときに表示される版の番号を教えてください。AWS と Cloudflare の両方のアカウントで、それぞれのリポジトリのフォルダー infra/install に入り、`cd infra/install && npm install && npx wrangler deploy` を流してもらえますか。終わったら、出てきた URL と、ブラウザーで開いたときに表示される版の番号を教えてください。AWS と Cloudflare の両方のアカウントで、それぞれのリポジトリのフォルダー infra/install に入り、`cdを返せばデプロイは済んでいます。";

/// The last 20 of the 22 lines that PARAGRAPH folds into in Claude Code 2.1.353's prompt box, in a 50-column,
/// 50-line terminal: the box shows no more lines than these, and its first line, with the "❯", is hidden.
const COLLAPSED: [&str; 20] = [
    "  に入り、`cd infra/install && npm install &&",
    "  npx wrangler deploy`",
    "  を流してもらえますか。終わったら、出てきた URL",
    "  と、ブラウザーで開いたときに表示される版の番",
    "  号を教えてください。AWS と Cloudflare の両方の",
    "  アカウントで、それぞれのリポジトリのフォルダー",
    "  infra/install に入り、`cd infra/install &&",
    "  npm install && npx wrangler deploy`",
    "  を流してもらえますか。終わったら、出てきた URL",
    "  と、ブラウザーで開いたときに表示される版の番",
    "  号を教えてください。AWS と Cloudflare の両方の",
    "  アカウントで、それぞれのリポジトリのフォルダー",
    "  infra/install に入り、`cd infra/install &&",
    "  npm install && npx wrangler deploy`",
    "  を流してもらえますか。終わったら、出てきた URL",
    "  と、ブラウザーで開いたときに表示される版の番",
    "  号を教えてください。AWS と Cloudflare の両方の",
    "  アカウントで、それぞれのリポジトリのフォルダー",
    "  infra/install",
    "  に入り、`cdを返せばデプロイは済んでいます。",
];

/// The screen of Claude Code 2.1.353 in a 50-column, 50-line terminal (the size of Gasho's) whose prompt box holds
/// more lines than it shows: the rule above the box says how many are hidden ("─── ↑ 2 more ───"), and the session's
/// name, if it has one, follows in the same rule (cut short with "…" when it is long). The box is drawn at the bottom
/// of the screen, below empty lines.
pub(crate) fn collapsed_screen(rule: &str, rows: &[&str]) -> String {
    let mut lines = vec![
        "",
        " ▐▛███▛█   Claude Code v2.1.353",
        "▝▜██████▀  Opus 5.5 · API Usage Billing",
        " ▝▝   ▝▝   /home/u/repos/Gasho.Epic",
        "",
        "  Fable 5.2 is here for your longest and toughest",
        "  coding tasks. It draws down usage faster than",
        "  Opus 5.5. Switch with /model.",
    ];
    lines.extend(std::iter::repeat_n("", 27 - lines.len()));
    lines.push(rule);
    lines.extend_from_slice(rows);
    lines.extend_from_slice(&[RULE, "  ⏵⏵ auto mode on (shift+tab to cycle)", ""]);
    lines.join("\n")
}

/// The rules above a collapsed prompt box that Claude Code 2.1.353 drew in a 50-column terminal, with the number of
/// lines each says are hidden: without a name, with a name, and with a name too long for the rule. "↑ 6 more" is the
/// rule of 4rtofl/Gasho.Epic#1205.
const COLLAPSED_RULES: [(&str, usize); 4] = [
    ("─── ↑ 2 more ─────────────────────────────────────", 2),
    ("─── ↑ 1 more ────────────────── Gasho.Epic-gasho ─", 1),
    ("─── ↑ 1 more  gasho-daemon-363-collapsed-prompt… ─", 1),
    ("─── ↑ 6 more ─────────────────────────────────────", 6),
];

#[test]
fn a_collapsed_prompt_box_is_read_with_the_text_it_shows_and_the_number_of_lines_it_hides() {
    let shown: String = COLLAPSED.concat().chars().filter(|c| !c.is_whitespace()).collect();
    for (rule, hidden) in COLLAPSED_RULES {
        let screen = collapsed_screen(rule, &COLLAPSED);
        assert_eq!(prompt_box_lines(&screen), Some(owned(&COLLAPSED)), "{rule}");
        assert_eq!(prompt_box_hidden(&screen), Some(hidden), "{rule}");
        assert_eq!(prompt_box_height(&screen), Some(COLLAPSED.len() + hidden), "{rule}");
        assert!(prompt_box_at_bottom(&screen_lines(&screen)), "{rule}");
        assert!(!dialog_open(&screen), "{rule}");
        let typed = typed_in_box(&plain_screen(&screen));
        assert_eq!(typed.as_deref(), Some(shown.as_str()), "{rule}");
        assert!(!typed.unwrap().contains("more"), "{rule}");
    }
    // A box that is not collapsed hides nothing; without a box, nothing is known.
    assert_eq!(prompt_box_hidden(&screen_with(&["❯ 二行の", "  指示"])), Some(0));
    assert_eq!(prompt_box_hidden("no prompt here"), None);
    // Without "↑ N more" in the rule, indented lines under a rule are still no prompt box (a dialog's options).
    let dialog = collapsed_screen(RULE, &["  Do you want to proceed?", "  ❯ 1. Yes"]);
    assert_eq!(prompt_box_lines(&dialog), None);
    assert_eq!(prompt_box_hidden(&dialog), None);
}

#[test]
fn a_collapsed_prompt_box_holds_the_text_whose_end_it_shows() {
    for (rule, _) in COLLAPSED_RULES {
        let s = plain_screen(&collapsed_screen(rule, &COLLAPSED));
        assert!(prompt_holds(&s, PARAGRAPH), "{rule}");
        // Another text, even one that starts the same way.
        assert!(
            !prompt_holds(
                &s,
                "AWS と Cloudflare の両方のアカウントで、確かめるだけにしてください。"
            ),
            "{rule}"
        );
        assert!(!prompt_holds(&s, "テストを直して"), "{rule}");
    }
}

#[test]
fn the_keys_that_empty_a_collapsed_prompt_box_reach_its_hidden_lines_too() {
    // 20 lines shown and 6 hidden: one pair of Ctrl+U and Backspace for each of the 26, and one more.
    let screen = collapsed_screen("─── ↑ 6 more ─────────────────────────────────────", &COLLAPSED);
    assert_eq!(prompt_box_height(&screen), Some(26));
    assert_eq!(clear_prompt_keys(prompt_box_height(&screen).unwrap()).len(), 2 * 27);
    assert_eq!(prompt_box_height(&screen_with(&["❯ 二行の", "  指示"])), Some(2));
    assert_eq!(prompt_box_height("no prompt here"), None);
}

/// Rules above a prompt box that is not collapsed, with a session's name of the form of the collapsed mark, as Claude
/// Code draws it at the right of the rule. The last name's number does not fit in an integer.
const NAMED_LIKE_COLLAPSED: [&str; 3] = [
    "──────────────────────────────────── ↑ 6 more ─",
    "─── ↑ 99999999 more ───────────────────────────── ─",
    "─── ↑ 99999999999999999999999 more ──────────────",
];

/// A screen with `rule` above the prompt box.
fn named_screen(rule: &str, boxed: &[&str]) -> String {
    let mut lines = vec!["❯ 前の指示", "● はい", rule];
    lines.extend_from_slice(boxed);
    lines.extend_from_slice(&[RULE, "  ⏵⏵ auto mode on (shift+tab to cycle)", ""]);
    lines.join("\n")
}

#[test]
fn a_name_like_the_collapsed_mark_above_a_box_that_is_not_collapsed_hides_no_lines() {
    for rule in NAMED_LIKE_COLLAPSED {
        for boxed in [&["❯ 指示"][..], &["❯ 三行の", "  指示の", "  続き"][..]] {
            let screen = named_screen(rule, boxed);
            assert_eq!(prompt_box_lines(&screen), Some(owned(boxed)), "{rule}");
            assert_eq!(prompt_box_hidden(&screen), Some(0), "{rule}");
            assert_eq!(prompt_box_height(&screen), Some(boxed.len()), "{rule}");
        }
    }
}

#[test]
fn a_name_like_the_collapsed_mark_does_not_change_how_the_text_and_the_shell_mode_of_the_box_are_read() {
    for rule in NAMED_LIKE_COLLAPSED {
        // The box shows the text's start, not its end.
        let s = plain_screen(&named_screen(rule, &["❯ テストを直してから、もう一度"]));
        assert!(
            prompt_holds(&s, "テストを直してから、もう一度、全部の試験を流して結果を教えて"),
            "{rule}"
        );
        assert!(prompt_in_shell_mode(&named_screen(rule, &["! git status"])), "{rule}");
    }
}

#[test]
fn the_keys_that_empty_a_box_under_a_name_like_the_collapsed_mark_are_for_the_lines_it_shows() {
    for rule in NAMED_LIKE_COLLAPSED {
        let screen = named_screen(rule, &["❯ 二行の", "  指示"]);
        let lines = prompt_box_height(&screen).unwrap();
        // One pair of Ctrl+U and Backspace for each line shown, and one more.
        assert_eq!(lines, 2, "{rule}");
        assert_eq!(clear_prompt_keys(lines).len(), 2 * 3, "{rule}");
    }
}

#[test]
fn a_collapsed_mark_counts_no_more_than_500_hidden_lines_and_still_marks_the_box() {
    for (number, hidden) in [
        ("499", 499),
        ("500", 500),
        ("501", 500),
        ("99999999", 500),
        ("99999999999999999999999", 500),
    ] {
        let screen = collapsed_screen(&format!("─── ↑ {number} more ───"), &COLLAPSED);
        assert_eq!(prompt_box_lines(&screen), Some(owned(&COLLAPSED)), "{number}");
        assert_eq!(prompt_box_hidden(&screen), Some(hidden), "{number}");
        assert_eq!(prompt_box_height(&screen), Some(COLLAPSED.len() + hidden), "{number}");
    }
}

#[test]
fn clear_prompt_keys_makes_keys_for_no_more_than_600_lines() {
    // The tallest collapsed box counted (500 hidden and 20 shown) is not cut.
    assert_eq!(clear_prompt_keys(520).len(), 2 * 521);
    assert_eq!(clear_prompt_keys(600).len(), 2 * 601);
    assert_eq!(clear_prompt_keys(601).len(), 2 * 601);
    assert_eq!(clear_prompt_keys(usize::MAX).len(), 2 * 601);
}

/// The /model picker as Claude Code v2.1.322 draws it in a 50-column pane (descriptions wrap onto more lines).
const PICKER: &str = "❯ 1. 前の回答の箇条書き
▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
   Select model
   Switch between Claude models. Your pick
     1.  Default (recommended)  Opus 5.5 · Best
                                for everyday,
     2.  Opus 5.5               For complex
     3.  Fable 5.2              For your
   ❯ 4.  Sonnet 5.5 ✔           Most efficient
     5.  Haiku 5.5              Fastest for
     ▸   More models
   ◐ Medium effort (default) ←/→ to adjust
   Enter to set as default · s to use this
   session only · Esc to cancel";

#[test]
fn model_picker_options_reads_the_model_picker_its_cursor_and_the_current_model() {
    let options = model_picker_options(PICKER);
    assert_eq!(
        options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
        [
            "Default (recommended)",
            "Opus 5.5",
            "Fable 5.2",
            "Sonnet 5.5",
            "Haiku 5.5"
        ]
    );
    assert_eq!(
        options.iter().map(|o| (o.cursor, o.current)).collect::<Vec<_>>(),
        [
            (false, false),
            (false, false),
            (false, false),
            (true, true),
            (false, false)
        ]
    );
    assert!(model_picker_options("❯ 1. something\n❯ /model").is_empty());
    assert!(dialog_open(PICKER));
}

#[test]
fn prompt_holds_tells_whether_the_box_holds_the_text_folded_or_collapsed_into_pasted_text() {
    let held = |screen: &str, text: &str| prompt_holds(&plain_screen(screen), text);
    assert!(held(
        &screen_with(&["❯ これは停止の実験です。「はい」とだけ返してくだ", "  さい。"]),
        "これは停止の実験です。「はい」とだけ返してください。"
    ));
    assert!(held(&screen_with(&["❯ [Pasted text #2 +40 lines]"]), "長い\n指示"));
    assert!(!held(&screen_with(&["❯ "]), "これは"));
    assert!(!held(&screen_with(&["❯ Try \"edit hub.test.ts to...\""]), "これは"));
    assert!(!held("no prompt box", "これは"));
}

/// The bottom of a screen dumped with `zellij action dump-screen --ansi` from Claude Code v2.1.322: the conversation
/// shows the user's message, and the prompt box below shows Claude Code's suggestion to send it again, drawn dim.
fn ansi_bottom() -> String {
    [
        "\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m\x1b[22m\x1b[23m❯ \x1b[38;2;255;255;255m\x1b[48;2;55;55;55m\x1b[22m「はい」とだけ返してください。\x1b[39m".to_string(),
        String::new(),
        "\x1b[38;2;255;255;255m\x1b[49m\x1b[22m\x1b[23m●\x1b[m はい".to_string(),
        String::new(),
        format!(
            "\x1b[38;2;136;136;136m\x1b[49m\x1b[22m\x1b[24m\x1b[22m\x1b[23m{}\x1b[m \x1b[38;2;175;135;255m\x1b[49m\x1b[22multracode\x1b[m \x1b[38;2;136;136;136m─",
            "─".repeat(38)
        ),
        "\x1b[m❯\u{a0}\x1b[39m\x1b[49m\x1b[29m\x1b[28m\x1b[27m\x1b[25m\x1b[25m\x1b[22m\x1b[24m\x1b[2m\x1b[23m「はい」とだけ返してください。".to_string(),
        format!("\x1b[38;2;136;136;136m\x1b[49m\x1b[22m\x1b[24m\x1b[22m\x1b[23m{}", "─".repeat(50)),
        "\x1b[m  \x1b[38;2;255;193;7m\x1b[49m\x1b[22m⏵⏵ auto mode on\x1b[38;2;153;153;153m (shift+tab to cycle)\x1b[m".to_string(),
        String::new(),
    ]
    .join("\n")
}

#[test]
fn read_screen_leaves_what_is_drawn_dim_out_of_the_typed_text_and_keeps_every_line() {
    let s = read_screen(&ansi_bottom());
    assert_eq!(s.plain.split('\n').count(), s.typed.split('\n').count());
    assert!(!s.plain.contains('\x1b'));
    // The suggestion in the box is on the screen, but nobody typed it.
    assert_eq!(
        prompt_box_lines(&s.plain),
        Some(owned(&["❯\u{a0}「はい」とだけ返してください。"]))
    );
    assert_eq!(typed_in_box(&s).as_deref(), Some(""));
    assert!(!prompt_holds(&s, "「はい」とだけ返してください。"));
    // Typed text in the same place counts.
    let typed = read_screen(&ansi_bottom().replace("\x1b[2m\x1b[23m「はい」", "\x1b[22m\x1b[23m「はい」"));
    assert!(prompt_holds(&typed, "「はい」とだけ返してください。"));
    // Colours whose values contain a 2 ("38;2;…", "48;5;2") are not dim; SGR 0, an empty SGR and 22 end dim.
    assert_eq!(
        read_screen("\x1b[38;2;2;2;2ma\x1b[48;5;2mb\x1b[2mc\x1b[0md\x1b[2me\x1b[mf\x1b[2;1mg\x1b[22mh").typed,
        "abdfh"
    );
    assert_eq!(
        read_screen("\x1b]8;;https://example.com\x07link\x1b]8;;\x07 \x1b(Bok").plain,
        "link ok"
    );
    // A dim run that crosses a line break keeps the break.
    assert_eq!(read_screen("\x1b[2mone\ntwo\x1b[22m three").typed, "\n three");
}

#[test]
fn the_question_before_a_model_switch_is_recognised_at_the_bottom_only() {
    let question = [
        "● はい",
        "   Your next response will be slower and use",
        "   more tokens",
        "   This conversation is cached for the current",
        "   model. Switching to Haiku 5.5 means the full",
        "   history gets re-read.",
        "   ❯ 1. Yes, switch to Haiku 5.5",
        "     2. No, go back",
    ]
    .join("\n");
    assert_eq!(
        switch_question(&question),
        Some(SwitchQuestion {
            on_yes: true,
            about_cache: true
        })
    );
    assert_eq!(
        switch_question(&question.replace("   ❯ 1.", "     1.").replace("     2.", "   ❯ 2.")),
        Some(SwitchQuestion {
            on_yes: false,
            about_cache: true
        })
    );
    assert!(dialog_open(&question));
    // The same choices for a confirmation a hook asks for: not Gasho's to answer.
    let hook = [
        "   Switch model?",
        "   A PreModelSwitch hook asked you to confirm",
        "   ❯ 1. Yes, switch to Fable 5.2",
        "     2. No, go back",
    ]
    .join("\n");
    assert_eq!(
        switch_question(&hook),
        Some(SwitchQuestion {
            on_yes: true,
            about_cache: false
        })
    );
    // Quoted in the conversation, with the prompt box below it: not a question.
    let quoted = screen_with(&["❯ "]).replace("● はい", &format!("● はい\n{question}"));
    assert_eq!(switch_question(&quoted), None);
    assert!(!dialog_open(&quoted));
    assert_eq!(typed_in_box(&plain_screen(&quoted)).as_deref(), Some(""));
}

/// The picker after ultracode was turned on and the default model moved to Sonnet 5.5 (its label gets cut short).
/// The /model picker of Claude Code 2.1.353 in a 100-column pane, with "More models" opened (Enter on it): the other
/// models of the account, Mythos among them, are listed below it, and the cursor stays on it (4rtofl/Gasho.Epic#1159).
pub(crate) const PICKER_OTHERS_2_1_353: &str = "❯ /model
▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
  Select model
  Your pick is the default for new sessions. For other models, use --model.

    1.  Default (recommended) ✔  Opus 5.5 · For complex work and everyday tasks
    2.  Opus 5.5                 For complex work and everyday tasks
    3.  Fable 5.2                For your toughest challenges
    4.  Sonnet 5.5               Most efficient for simpler tasks
    5.  Haiku 5.5                Fastest for quick answers
  ❯ ▾   More models
    6.  Fable 5.1                For your toughest challenges
    7.  Haiku 4.5                Fastest for quick answers
    8.  Sonnet 5                 Most efficient for simpler tasks
    9.  Opus 5                   For complex work and everyday tasks
    10. Fable 5                  For your toughest challenges
    11. Opus 4.8                 For complex work and everyday tasks
    12. Opus 4.7                 For complex work and everyday tasks
    13. Opus 4.6                 For complex work and everyday tasks
    14. Mythos 5.2
    15. Mythos 5.1

  ◐ Medium effort (default) ←/→ to adjust

  ↑/↓ to navigate · s to use this session only · enter to collapse · esc to cancel";

// 4rtofl/Gasho.Epic#1159
#[test]
fn more_models_tells_where_the_line_of_the_other_models_is_whether_the_cursor_is_on_it_and_whether_it_is_open() {
    let closed = Some(MoreModels {
        after: 5,
        cursor: false,
        open: false,
    });
    // Closed, under the five.
    assert_eq!(more_models(PICKER), closed);
    assert_eq!(more_models(PICKER_2_1_345), closed);
    // Open, with the cursor on it: the others are below it, numbered on.
    assert_eq!(
        more_models(PICKER_OTHERS_2_1_353),
        Some(MoreModels {
            after: 5,
            cursor: true,
            open: true,
        })
    );
    let options = model_picker_options(PICKER_OTHERS_2_1_353);
    assert_eq!(options.len(), 15);
    assert_eq!(options[13].label, "Mythos 5.2");
    assert_eq!(options[13].detail, None);
    assert!(options[0].current && !options.iter().any(|o| o.cursor));
    // Not the picker: no such line.
    assert_eq!(more_models("❯ 1. something\n    ▸   More models"), None);
}

pub(crate) const PICKER_DEFAULT_SONNET: &str = "▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔ ● high · ultracode · /effort ▔
   Select model
   ❯ 1.  Default (recommend… ✔  Sonnet 5.5 ·
                                Efficient for
     2.  Opus 5.5               For complex
     3.  Fable 5.2              For your
     4.  Sonnet 5.5             Most efficient
     5.  Haiku 5.5              Fastest for
     ▸   More models
   ◉ xHigh effort ←/→ to adjust · Ultracode on
   (/effort)
   Enter to set as default · s to use this
   session only · Esc to cancel";

/// The /model picker as Claude Code 2.1.345 draws it in a 50-column pane: the key help is in lowercase, and "enter to
/// save" stands where "Enter to set as default" stood.
const PICKER_2_1_345: &str = "❯ /model
▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
  Select model
  Your pick is the default for new sessions. For
  other models, use --model.

    1.  Default (recommended)  Opus 5.5
    2.  Opus 5.5               For complex work
                               and everyday
                               tasks
    3.  Fable 5.2              For your toughest
                               challenges
    4.  Sonnet 5.5             Most efficient
                               for simpler tasks
  ❯ 5.  Haiku 5.5 ✔            Fastest for quick
                               answers
    ▸   More models


  ◐ Medium effort (default) ←/→ to adjust

  s to use this session only · enter to save ·
  esc to cancel";

#[test]
fn model_picker_options_reads_the_picker_of_2_1_345_with_its_lowercase_key_help() {
    let options = model_picker_options(PICKER_2_1_345);
    assert_eq!(
        options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
        [
            "Default (recommended)",
            "Opus 5.5",
            "Fable 5.2",
            "Sonnet 5.5",
            "Haiku 5.5"
        ]
    );
    assert!(options[4].cursor && options[4].current);
    assert!(dialog_open(PICKER_2_1_345));
}

/// The whole screen of 4rtofl/Gasho.Daemon#195 (Claude Code 2.1.345, 50 columns): the Default row cut short, with the
/// cursor and the check on it.
const PICKER_2_1_345_DEFAULT: &str = "
           Claude Code v2.1.345
 ▐▛███▛█   Opus 5.5 with medium effort
▝▜██████▀  Claude Ultra
 ▝▝   ▝▝   ~/…/scratchpad/switch-test



▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
  Select model
  Your pick is the default for new sessions. For
  other models, use --model.

  ❯ 1.  Default (recommend… ✔  Opus 5.5
    2.  Opus 5.5               For complex work
                               and everyday
                               tasks
    3.  Fable 5.2              For your toughest
                               challenges
    4.  Sonnet 5.5             Most efficient
                               for simpler tasks
    5.  Haiku 5.5              Fastest for quick
                               answers
    ▸   More models

  Best for everyday, complex tasks

  ◐ Medium effort (default) ←/→ to adjust

  s to use this session only · enter to save ·
  esc to cancel";

#[test]
fn model_picker_options_reads_the_five_models_of_the_2_1_345_picker_with_default_cut_short() {
    let options = model_picker_options(PICKER_2_1_345_DEFAULT);
    assert_eq!(
        options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
        [
            "Default (recommend…",
            "Opus 5.5",
            "Fable 5.2",
            "Sonnet 5.5",
            "Haiku 5.5"
        ]
    );
    assert!(options[0].cursor && options[0].current);
    assert_eq!(options[0].detail.as_deref(), Some("Opus 5.5"));
    assert!(dialog_open(PICKER_2_1_345_DEFAULT));
}

/// The whole screen of 4rtofl/Gasho.Daemon#325 (Claude Code 2.1.353, 50 columns): the Default row wraps, and its check
/// is drawn at the start of the description column.
const PICKER_2_1_353_DEFAULT_WRAPPED: &str = "
           Claude Code v2.1.353
 ▐▛███▛█   Opus 5.5 with medium effort
▝▜██████▀  Claude Ultra
 ▝▝   ▝▝   ~/…/scratchpad/switch-test



▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
  Select model
  Your pick is the default for new sessions. For
  other models, use --model.

  ❯ 1.  Default             ✔  Opus 5.5
        (recommended)
    2.  Opus 5.5               For complex work
                               and everyday
                               tasks
    3.  Fable 5.2              For your toughest
                               challenges
    4.  Sonnet 5.5             Most efficient
                               for simpler tasks
    5.  Haiku 5.5              Fastest for quick
                               answers
    ▸   More models

  For complex work and everyday tasks

  ◐ Medium effort (default) ←/→ to adjust

  Use /fast to turn on fast mode (Opus 5.5).

  s to use this session only · enter to save ·
  esc to cancel";

#[test]
fn model_picker_options_reads_the_check_of_a_wrapped_label_from_the_description_column() {
    let options = model_picker_options(PICKER_2_1_353_DEFAULT_WRAPPED);
    assert_eq!(
        options.iter().map(|o| o.label.as_str()).collect::<Vec<_>>(),
        ["Default", "Opus 5.5", "Fable 5.2", "Sonnet 5.5", "Haiku 5.5"]
    );
    assert_eq!(
        options.iter().map(|o| (o.cursor, o.current)).collect::<Vec<_>>(),
        [
            (true, true),
            (false, false),
            (false, false),
            (false, false),
            (false, false)
        ]
    );
    // The model Default stands for, without the check (picker_catalog names Default by it).
    assert_eq!(options[0].detail.as_deref(), Some("Opus 5.5"));
    assert!(dialog_open(PICKER_2_1_353_DEFAULT_WRAPPED));
    // The cursor moved down: the check stays on Default.
    let moved = PICKER_2_1_353_DEFAULT_WRAPPED
        .replace("  ❯ 1.  Default", "    1.  Default")
        .replace("    2.  Opus 5.5", "  ❯ 2.  Opus 5.5");
    let options = model_picker_options(&moved);
    assert!(!options[0].cursor && options[0].current);
    assert!(options[1].cursor && !options[1].current);
}

#[test]
fn the_model_picker_is_read_only_at_the_bottom_of_the_screen_not_where_the_conversation_quotes_one() {
    let options = model_picker_options(PICKER_DEFAULT_SONNET);
    assert_eq!(options[0].label, "Default (recommend…");
    assert!(options[0].cursor && options[0].current);
    let quoted = [
        "● The picker looked like this:",
        "   Select model",
        "   ❯ 1.  Default (recommended) ✔  Opus 5.5 · Best",
        "   ◐ High effort ←/→ to adjust",
        "   Enter to set as default · s to use this session only · Esc to cancel",
    ]
    .join("\n");
    // A quote above the prompt box is not a picker.
    let with_box = screen_with(&["❯ "]).replace("● はい", &quoted);
    assert!(model_picker_options(&with_box).is_empty());
    assert!(!dialog_open(&with_box));
    // A quote above the real picker: the real one (the last) is read.
    let both = format!("{quoted}\n{PICKER_DEFAULT_SONNET}");
    assert_eq!(model_picker_options(&both).len(), 5);
    assert!(dialog_open(&both));
    assert_eq!(typed_in_box(&plain_screen(&both)), None);
}

#[test]
fn at_bottom_looks_at_the_last_lines_only_read_as_one_text() {
    let mut lines = vec!["Do you want to proceed?"];
    lines.extend(std::iter::repeat_n("● 作業中", 20));
    lines.extend([" Do you trust the files in this", " folder?", ""]);
    let screen = lines.join("\n");
    assert!(!at_bottom(&screen, &re(r"Do you want to proceed\?"), 15));
    assert!(at_bottom(&screen, &re("trust the files in this folder"), 15));
    assert!(at_bottom(&screen, &re(r"Do you want to proceed\?"), 30));
}

#[test]
fn claude_codes_cursor_on_the_first_character_of_a_dim_suggestion_is_not_typed_text() {
    // Without the terminal's own cursor, the first character is drawn reversed and the rest dim.
    let boxed = |inner: &str| {
        [
            "─".repeat(50),
            format!("❯ {inner}"),
            "─".repeat(50),
            "  ⏵⏵ auto mode on (shift+tab to cycle)".to_string(),
        ]
        .join("\n")
    };
    let typed = |inner: &str| typed_in_box(&read_screen(&boxed(inner)));
    assert_eq!(
        typed("\x1b[7m「\x1b[27m\x1b[2mはい」とだけ返してください。\x1b[22m").as_deref(),
        Some("")
    );
    assert_eq!(
        typed("\x1b[7mT\x1b[27m\x1b[2mry \"edit hub.test.ts to...\"\x1b[22m").as_deref(),
        Some("")
    );
    // A reversed character inside typed text (the cursor moved back) is typed text.
    assert_eq!(typed("ab\x1b[7mc\x1b[27md").as_deref(), Some("abcd"));
    assert_eq!(typed("abc\x1b[7m \x1b[27m").as_deref(), Some("abc"));
}

#[test]
fn with_the_prompt_box_at_the_bottom_words_in_the_box_or_the_conversation_do_not_count_as_a_dialog() {
    // The user's own message names a permission dialog; Claude's last reply asks the same.
    let own = screen_with(&["❯ 「Do you want to proceed?」と聞かれたら 1 を選んで"]);
    assert!(!dialog_open(&own));
    assert!(prompt_holds(
        &plain_screen(&own),
        "「Do you want to proceed?」と聞かれたら 1 を選んで"
    ));
    let reply = screen_with(&["❯ "]).replace(
        "● はい",
        "● Removing them is irreversible. Do you want to proceed?\n  Or trust this folder first.",
    );
    assert!(!dialog_open(&reply));
    assert_eq!(typed_in_box(&plain_screen(&reply)).as_deref(), Some(""));
    // A real permission dialog has no prompt box below it.
    let dialog = [
        " ▐▛███▛█   Claude Code v2.1.322",
        "● Bash(rm -rf build)",
        " Do you want to proceed?",
        " ❯ 1. Yes",
        "   2. No",
        "",
    ]
    .join("\n");
    assert!(dialog_open(&dialog));
    assert_eq!(typed_in_box(&plain_screen(&dialog)), None);
}

#[test]
fn a_text_starting_with_an_exclamation_mark_puts_the_box_in_shell_mode_and_the_box_is_still_read() {
    let shell = screen_with(&["! git status"]);
    assert_eq!(prompt_box_lines(&shell), Some(owned(&["! git status"])));
    assert!(prompt_holds(&plain_screen(&shell), "!git status"));
    assert!(prompt_holds(&plain_screen(&shell), "! git status"));
    // After a space (a chat's), the "!" stays in the box and is part of the text.
    let text = screen_with(&["❯  !"]);
    assert!(prompt_holds(&plain_screen(&text), " !"));
    assert!(!prompt_holds(&plain_screen(&screen_with(&["❯ "])), " !"));
}

#[test]
fn the_box_is_in_shell_mode_when_its_first_line_starts_with_an_exclamation_mark_in_place_of_the_cursor() {
    for shell in ["! ", "! git status", "↯ ! ls"] {
        assert!(prompt_in_shell_mode(&screen_with(&[shell])), "{shell}");
    }
    assert!(prompt_in_shell_mode(&screen_with(&["! git status", "  --short"])));
    for text in ["❯ ", "❯  !ls", "❯ !ls", "↯ ❯ 見て"] {
        assert!(!prompt_in_shell_mode(&screen_with(&[text])), "{text}");
    }
    assert!(!prompt_in_shell_mode(&screen_with(&["❯ 見て", "  !ls"])));
    // No prompt box on the screen.
    assert!(!prompt_in_shell_mode("! ls"));
}

#[test]
fn the_survey_counts_only_right_above_the_prompt_box_and_only_with_its_choices() {
    let survey = screen_with(&["❯ "]).replace(
        "● はい",
        "● はい\n● How is Claude doing this session? (optional)\n  1: Bad    2: Fine   3: Good   0: Dismiss",
    );
    assert!(survey_open(&survey));
    assert!(!dialog_open(&survey));
    // Quoted in the conversation, with more below it.
    let quoted = screen_with(&["❯ "]).replace(
        "● はい",
        "● 「How is Claude doing this session?」と「1: Bad 2: Fine 3: Good 0: Dismiss」が出ます。\n✻ Churned for 1s",
    );
    assert!(!survey_open(&quoted));
    assert!(!survey_open(
        "● How is Claude doing this session? (optional)\n  1: Bad    2: Fine   3: Good   0: Dismiss"
    ));
}

#[test]
fn the_offer_to_set_up_auto_mode_above_the_prompt_box_is_closed_with_esc_and_only_when_it_is_shown_there() {
    // As Claude Code 2.1.325 draws it in a 50-column terminal: the box stays below it, holding a dim suggestion.
    let offer = screen_with(&["❯ PATで進めて"]).replace(
        "● はい",
        &[
            "● はい",
            RULE,
            "  Teach auto mode about your environment?",
            "",
            "  Auto mode works better when it knows your",
            "  environment. Takes about a minute.",
            "",
            "  ❯ 1. Yes",
            "    2. Not now",
            "    3. Don't show again",
            "",
            "  Enter to confirm · Esc to cancel",
        ]
        .join("\n"),
    );
    assert!(auto_mode_offer_open(&offer));
    assert_eq!(notice_key(&offer), Some("Esc"));
    assert!(!dialog_open(&offer));
    // Quoted in the conversation, with more below it.
    let quoted = screen_with(&["❯ "]).replace(
        "● はい",
        "● 「Teach auto mode about your environment?」が出ます。\n  Enter to confirm · Esc to cancel と出ます。\n✻ Churned for 1s",
    );
    assert!(!auto_mode_offer_open(&quoted));
    // Another question that ends the same way is not taken for it.
    let other = screen_with(&["❯ "]).replace(
        "● はい",
        &[
            "● はい",
            RULE,
            "  Something else?",
            "  ❯ 1. Yes",
            "  Enter to confirm · Esc to cancel",
        ]
        .join("\n"),
    );
    assert!(!auto_mode_offer_open(&other));
    assert_eq!(notice_key(&other), None);
    assert_eq!(notice_key(&screen_with(&["❯ "])), None);
}

#[test]
fn the_offer_to_set_up_auto_mode_is_found_with_the_lowercase_key_help_of_2_1_345() {
    // As Claude Code 2.1.345 draws it (4rtofl/Gasho.Epic#590): the key help is in lowercase.
    let offer = screen_with(&["❯ "]).replace(
        "● はい",
        &[
            "● はい",
            RULE,
            "  Teach auto mode about your environment?",
            "",
            "  Auto mode works better when it knows your",
            "  environment. Takes about a minute.",
            "",
            "  ❯ 1. Yes",
            "    2. Not now",
            "    3. Don't show again",
            "",
            "  enter to confirm · esc to cancel",
        ]
        .join("\n"),
    );
    assert!(auto_mode_offer_open(&offer));
    assert_eq!(notice_key(&offer), Some("Esc"));
    let quoted = screen_with(&["❯ "]).replace(
        "● はい",
        "● 「Teach auto mode about your environment?」が出ます。\n  enter to confirm · esc to cancel と出ます。\n✻ Churned for 1s",
    );
    assert!(!auto_mode_offer_open(&quoted));
    assert_eq!(notice_key(&quoted), None);
}

#[test]
fn the_question_is_judged_by_its_own_lines_hook_in_the_conversation_above_does_not_make_it_a_hooks_question() {
    let question = |conversation: &str, subtitle: &str| {
        [
            conversation.to_string(),
            "   Switch model?".to_string(),
            format!("   {subtitle}"),
            "   This conversation is cached for the current".to_string(),
            "   model. Switching to Haiku 5.5 means the full".to_string(),
            "   history gets re-read.".to_string(),
            "   ❯ 1. Yes, switch to Haiku 5.5".to_string(),
            "     2. No, go back".to_string(),
        ]
        .join("\n")
    };
    assert_eq!(
        switch_question(&question(
            "● Stop の hook を settings.json に登録しました。",
            "Your next response will be slower and use more tokens"
        )),
        Some(SwitchQuestion {
            on_yes: true,
            about_cache: true
        })
    );
    assert_eq!(
        switch_question(&question("● はい", "A PreModelSwitch hook asked you to confirm")),
        Some(SwitchQuestion {
            on_yes: true,
            about_cache: false
        })
    );
}

#[test]
fn claude_codes_question_when_resuming_an_old_long_session_is_a_dialog_quoted_in_the_conversation_it_is_not() {
    let question = [
        " ▐▛███▛█   Claude Code v2.1.323",
        "❯ 前の指示",
        "● はい",
        "",
        " This session is 3h 5m old and 142.3k tokens.",
        "",
        " Resuming the full session will consume a",
        " substantial portion of your usage limits. We",
        " recommend resuming from a summary.",
        "",
        " ❯ 1. Resume from summary (recommended)",
        "   2. Resume full session as-is",
        "   3. Don't ask me again",
        "",
        " Enter to confirm · Esc to cancel",
        "",
    ]
    .join("\n");
    assert!(resume_question_open(&question));
    assert!(dialog_open(&question));
    assert_eq!(typed_in_box(&plain_screen(&question)), None);
    // Answered: the prompt box is back, and the conversation above may still mention the question.
    let quoted = screen_with(&["❯ "]).replace(
        "● はい",
        "● This session is 3h 5m old and 142.3k tokens. Resume full session as-is を選ぶと…",
    );
    assert!(!resume_question_open(&quoted));
    assert!(!dialog_open(&quoted));
    assert_eq!(typed_in_box(&plain_screen(&quoted)).as_deref(), Some(""));
}

#[test]
fn resume_this_conversation_is_the_question_when_resuming_asked_of_a_running_session_it_is_not() {
    let question = [
        "  Resume this conversation?",
        "",
        "  This conversation has been inactive for 1h 37m",
        "  and is 583.9k tokens long. Resuming it will",
        "  use about 12% of your 5-hour usage limit.",
        "",
        "  ❯ 1. Resume",
        "    2. Start a new conversation  Claude can look",
        "                                 this one up if",
        "                                 you refer to",
        "                                 it later",
        "",
        "  Enter to confirm · Esc to resume",
        "",
    ]
    .join("\n");
    assert!(resume_question_open(&question));
    assert!(dialog_open(&question));
    assert_eq!(typed_in_box(&plain_screen(&question)), None);
    // The key help in lowercase, as 2.1.345 writes other key help, is read the same.
    let lowercase = question.replace("Enter to confirm · Esc to resume", "enter to confirm · esc to resume");
    assert!(resume_question_open(&lowercase));
    assert!(!resume_question_open(
        &lowercase.replace("esc to resume", "esc to dismiss")
    ));
    // Asked of a running session, Esc only dismisses it; that one is answered with "Resume" (idle_resume_question).
    assert!(!resume_question_open(
        &question.replace("Esc to resume", "Esc to dismiss")
    ));
    let quoted = screen_with(&["❯ "]).replace("● はい", &format!("● 画面にはこう出ます。\n{question}"));
    assert!(!resume_question_open(&quoted));
    assert!(!dialog_open(&quoted));
    assert_eq!(typed_in_box(&plain_screen(&quoted)).as_deref(), Some(""));
}

/// "Resume this conversation?" as 4rtofl/Gasho.Epic#66 saw it, with the cursor on "Resume" or not, with the numbers on
/// its choices or not, and with `esc` as the key help says.
pub(crate) fn resume_screen(on_resume: bool, numbered: bool, esc: &str) -> String {
    let (resume, new) = if numbered {
        ("1. Resume", "2. Start a new conversation")
    } else {
        ("Resume", "Start a new conversation")
    };
    let cursor = |on: bool| if on { "❯ " } else { "  " };
    [
        " ▐▛███▛█   Claude Code v2.1.337".to_string(),
        "❯ 前の指示".into(),
        "● はい".into(),
        String::new(),
        "  Resume this conversation?".into(),
        String::new(),
        "  This conversation has been inactive for 8h 32m".into(),
        "  and is 585.7k tokens long. Resuming it will use".into(),
        "  about 8% of your 5-hour usage limit.".into(),
        "  Your unsent message will still be there after".into(),
        "  you answer.".into(),
        String::new(),
        format!("  {}{resume}", cursor(on_resume)),
        format!("  {}{new}  Claude can look", cursor(!on_resume)),
        "                                 this one up if".into(),
        "                                 you refer to".into(),
        "                                 it later".into(),
        String::new(),
        format!("  Enter to confirm · Esc to {esc}"),
        String::new(),
    ]
    .join("\n")
}

#[test]
fn asked_of_a_running_session_the_question_is_read_with_its_cursor_and_asked_when_resuming_it_is_answered_with_esc() {
    // As Claude Code 2.1.337 asks a session that has sat idle: no numbers on the choices, and Esc only dismisses it.
    let idle = resume_screen(true, false, "dismiss");
    let lowercase = idle.replace("Enter to confirm · Esc to dismiss", "enter to confirm · esc to dismiss");
    assert_eq!(
        idle_resume_question(&lowercase),
        Some(IdleResumeQuestion { on_resume: true })
    );
    assert_eq!(
        idle_resume_question(&idle),
        Some(IdleResumeQuestion { on_resume: true })
    );
    assert!(!resume_question_open(&idle));
    assert!(resume_question_shown(&idle));
    assert!(dialog_open(&idle));
    assert_eq!(typed_in_box(&plain_screen(&idle)), None);
    assert_eq!(
        idle_resume_question(&resume_screen(false, false, "dismiss")),
        Some(IdleResumeQuestion { on_resume: false })
    );
    assert_eq!(
        idle_resume_question(&resume_screen(true, true, "dismiss")),
        Some(IdleResumeQuestion { on_resume: true })
    );
    // The screen of the Issue, asked while resuming: Esc answers it.
    let resuming = resume_screen(true, true, "resume");
    assert_eq!(idle_resume_question(&resuming), None);
    assert!(resume_question_open(&resuming));
    assert!(resume_question_shown(&resuming));
    // A form gasho-daemon cannot tell how to answer still has the keys.
    let other = resume_screen(true, true, "go back");
    assert_eq!(idle_resume_question(&other), None);
    assert!(!resume_question_open(&other));
    assert!(resume_question_shown(&other));
    assert!(dialog_open(&other));
    // Quoted in the conversation, with the prompt box at the bottom.
    for question in [idle, resuming, other] {
        let quoted = screen_with(&["❯ "]).replace("● はい", &format!("● 画面にはこう出ます。\n{question}"));
        assert_eq!(idle_resume_question(&quoted), None);
        assert!(!resume_question_shown(&quoted));
        assert!(!dialog_open(&quoted));
        assert_eq!(typed_in_box(&plain_screen(&quoted)).as_deref(), Some(""));
    }
}

// launch.test.ts: screens as Claude Code 2.1.323 drew them in a 50-column zellij pane.

pub(crate) fn trust_screen(on_yes: bool, warnings: &[&str]) -> String {
    trust_screen_in(on_yes, warnings, &[])
}

/// The trust question of a folder in a git repository, whose folder takes the lines `repository` in its box, as
/// Claude Code 2.1.348 drew it in a 50-column pane; that of a folder in none when `repository` is empty.
pub(crate) fn trust_screen_in(on_yes: bool, warnings: &[&str], repository: &[&str]) -> String {
    let mut lines: Vec<String> = [
        RULE,
        " Accessing workspace:",
        "",
        " /tmp/claude-1000/-home-rg-repos-Gasho/2591f41f-b",
        " ad4-4ca0-8809-bfaab0522045/scratchpad/trust-prob",
        " e/cloned",
        "",
        " Quick safety check: Is this a project you",
        " created or one you trust? (Like your own code, a",
        " well-known open source project, or work from",
        " your team). If not, take a moment to review",
        " what's in this folder first.",
        "",
        " Claude Code'll be able to read, edit, and",
        " execute files here.",
        "",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for w in warnings {
        lines.extend(w.split('\n').map(String::from));
        lines.push(String::new());
    }
    lines.push(" Security guide".into());
    lines.push(String::new());
    let mut yes = "Yes, I trust this folder";
    if !repository.is_empty() {
        lines.push(" This folder is part of the repository at:".into());
        lines.extend(repository.iter().map(|l| format!(" │ {l}")));
        lines.extend(
            [
                " Saying yes trusts that whole repository,",
                " including anything added there later, and its",
                " settings can run commands.",
                "",
            ]
            .map(String::from),
        );
        yes = "Yes, I trust this folder and its repository";
    }
    lines.push(format!("{} No, exit", if on_yes { "  " } else { " ❯" }));
    lines.push(format!("{} {yes}", if on_yes { " ❯" } else { "  " }));
    lines.extend(["", " Enter to confirm · Esc to cancel", "", ""].map(String::from));
    lines.join("\n")
}

/// The choice of the trust question that trusts more than the folder asked about, in Claude Code 2.1.358.
pub(crate) const YES_AND_HOME: &str = "Yes, I trust this repository and my home folder";

/// The trust question of a git worktree as Claude Code 2.1.358 draws it in a 50-column pane, with `yes` as its lower
/// choice (more lines when it is wrapped). From its box down it is what gasho-daemon logged of a launch that did not
/// start; the heading above the box, the empty lines and the words for `YES_AND_HOME` are from the program's strings.
pub(crate) fn trust_screen_2_1_358(on_yes: bool, yes: &str) -> String {
    let heading = if yes.contains("home folder") {
        " Trust this repository and your home folder?"
    } else {
        " Trust this repository?"
    };
    let (no, yes) = if on_yes {
        ("   No, exit".to_string(), format!(" ❯ {yes}"))
    } else {
        (" ❯ No, exit".to_string(), format!("   {yes}"))
    };
    [
        RULE,
        heading,
        "",
        " │ /home/u/src/Foo",
        " │ Opened from /home/u/src/Foo-worktrees",
        " │ /79-x",
        "",
        " Files here can run code without asking.",
        " Learn more",
        "",
        &no,
        &yes,
        "",
        " enter to confirm · esc to cancel",
        "",
    ]
    .join("\n")
}

const PERMISSIONS_WARNING: &str = " ⚠ This folder pre-approves 1 tool permission in
 .claude/settings.json:
   Bash(ls:*)
 These will apply without asking. Only proceed if
 you trust this configuration.";

pub(crate) fn mcp_screen() -> String {
    [
        RULE,
        "  New MCP server found in this project: demo",
        "  MCP servers may execute code or access system",
        "  resources. All tool calls require approval.",
        "  Learn more in the MCP documentation.",
        "",
        "    Use this MCP server",
        "    Use this and all future MCP servers in this",
        "    project",
        "  ❯ Continue without using this MCP server",
        "",
        "  Enter to confirm · Esc to cancel",
        "",
    ]
    .join("\n")
}

/// Claude Code's explanation the first time it starts with --chrome, drawn from its words in 2.1.331.
pub(crate) fn chrome_screen() -> String {
    [
        RULE,
        "  Claude in Chrome",
        "",
        "  Claude can use Chrome through its extension: open",
        "  sites, fill forms, take screenshots, record GIFs,",
        "  and read console logs and network requests.",
        "",
        "  Claude Code asks before Claude browses, clicks, or",
        "  types on a site, unless your permission mode or a",
        "  rule in /permissions answers for you. Sites you",
        "  approved in the extension don't carry over.",
        "",
        "  For more info, use /chrome or visit",
        "  https://code.claude.com/docs/en/chrome",
        "",
        "  Enter to continue · Esc to close",
        "",
    ]
    .join("\n")
}

pub(crate) fn repl_screen(above: &[&str]) -> String {
    let mut lines = vec![
        " ▐▛███▛█   Claude Code v2.1.323",
        "▝▜██████▀  Opus 5.5 · Claude Ultra",
        " ▝▝   ▝▝   /…/scratchpad/trust-probe/parent",
    ];
    lines.extend_from_slice(above);
    lines.extend_from_slice(&[
        "                              ◐ medium · /effort",
        RULE,
        "❯ ",
        RULE,
        "  ⏵⏵ auto mode on (shift+tab to cycle) · ← for …",
        "",
    ]);
    lines.join("\n")
}

#[test]
fn the_trust_question_is_found_by_its_two_choices_at_the_bottom_with_where_the_cursor_is() {
    assert_eq!(
        trust_question(&trust_screen(false, &[])),
        Some(TrustQuestion {
            on_yes: false,
            yes_below: true,
            warnings: vec![],
            said: Some(vec![]),
        })
    );
    assert_eq!(
        trust_question(&trust_screen(true, &[])),
        Some(TrustQuestion {
            on_yes: true,
            yes_below: true,
            warnings: vec![],
            said: Some(vec![]),
        })
    );
    assert!(dialog_open(&trust_screen(false, &[])));
    assert_eq!(typed_in_box(&plain_screen(&trust_screen(false, &[]))), None);
    // Quoted in a conversation above the prompt box, the same words are not the question.
    let quoted = repl_screen(&[
        "● Claude Code asked:",
        " ❯ No, exit",
        "   Yes, I trust this folder",
        "  Enter to confirm · Esc to cancel",
    ]);
    assert_eq!(trust_question(&quoted), None);
}

#[test]
fn what_claude_code_points_out_about_the_folders_settings_comes_with_the_question_one_paragraph_each() {
    let q = trust_question(&trust_screen(
        false,
        &[
            PERMISSIONS_WARNING,
            " ⚠ This folder configures hooks that run commands,\n declared in .claude/settings.json.",
        ],
    ))
    .unwrap();
    assert_eq!(
        q.warnings,
        [
            "⚠ This folder pre-approves 1 tool permission in .claude/settings.json: Bash(ls:*) These will apply without asking. Only proceed if you trust this configuration.",
            "⚠ This folder configures hooks that run commands, declared in .claude/settings.json.",
        ]
    );
}

#[test]
fn the_question_about_a_folder_in_a_git_repository_comes_with_the_repository_that_saying_yes_trusts() {
    let repository = [
        "/tmp/claude-1000/-home-rg-repos-Gasho/2591f41f",
        "-bad4-4ca0-8809-bfaab0522045/scratchpad/trust-p",
        "robe/repo",
    ];
    let warnings = vec![
                "⚠ This folder pre-approves 1 tool permission in .claude/settings.json: Bash(ls:*) These will apply without asking. Only proceed if you trust this configuration.".to_string(),
                "This folder is part of the repository at: /tmp/claude-1000/-home-rg-repos-Gasho/2591f41f-bad4-4ca0-8809-bfaab0522045/scratchpad/trust-probe/repo Saying yes trusts that whole repository, including anything added there later, and its settings can run commands.".to_string(),
            ];
    assert_eq!(
        trust_question(&trust_screen_in(false, &[PERMISSIONS_WARNING], &repository)),
        Some(TrustQuestion {
            on_yes: false,
            yes_below: true,
            said: Some(warnings.clone()),
            warnings,
        })
    );
    assert!(trust_question(&trust_screen_in(true, &[], &repository)).is_some_and(|q| q.on_yes));
}

#[test]
fn the_trust_question_of_claude_code_2_1_358_is_found_with_the_folder_and_what_its_files_can_do() {
    let yes = "Yes, I trust this repository";
    let warnings = [
        "/home/u/src/Foo",
        "Opened from /home/u/src/Foo-worktrees/79-x",
        "Files here can run code without asking.",
    ]
    .map(String::from)
    .to_vec();
    let question = |on_yes| {
        Some(TrustQuestion {
            on_yes,
            yes_below: true,
            warnings: warnings.clone(),
            said: Some(warnings.clone()),
        })
    };
    let screen = trust_screen_2_1_358(false, yes);
    assert_eq!(trust_question(&screen), question(false));
    assert_eq!(trust_question(&trust_screen_2_1_358(true, yes)), question(true));
    assert!(dialog_open(&screen));
    assert_eq!(typed_in_box(&plain_screen(&screen)), None);
    // Without the empty lines, and with the heading scrolled away, as in the log of the Issue.
    let logged: Vec<&str> = screen.lines().skip(3).filter(|l| !l.is_empty()).collect();
    let cut = trust_question(&logged.join("\n")).unwrap();
    assert_eq!((cut.warnings, cut.said), (warnings.clone(), None));
    // Quoted in a conversation above the prompt box, it is not the question.
    let quoted: Vec<&str> = screen.lines().collect();
    assert_eq!(trust_question(&repl_screen(&quoted)), None);
}

// 4rtofl/Gasho.Daemon#611: the person's answer holds only for all that they were asked with.
#[test]
fn all_that_the_trust_question_points_out_is_told_apart_from_what_is_cut_or_out_of_sight() {
    let long = format!(" ⚠ This folder pre-approves: {}", "Bash(ls:*), ".repeat(80));
    let many = [" ⚠ One more."; 13];
    for said in [&[long.trim_end()][..], &many] {
        let q = trust_question(&trust_screen(false, said)).unwrap();
        let all: Vec<&str> = said.iter().map(|s| s.trim()).collect();
        assert_eq!(q.said.unwrap(), all);
        assert_ne!(q.warnings, all);
    }
    // The line they come after has scrolled away.
    let screen = trust_screen(false, &[PERMISSIONS_WARNING]);
    let below: Vec<&str> = screen.lines().skip_while(|l| !l.contains('⚠')).collect();
    let q = trust_question(&below.join("\n")).unwrap();
    assert_eq!((q.warnings, q.said), (vec![], None));
    // Also with the box of the repository below it.
    let screen = trust_screen_in(false, &[PERMISSIONS_WARNING], &["/tmp/repo"]);
    let below: Vec<&str> = screen.lines().skip_while(|l| !l.contains('⚠')).collect();
    assert_eq!(trust_question(&below.join("\n")).unwrap().said, None);
}

#[test]
fn a_choice_that_also_trusts_the_home_folder_is_never_taken_for_the_yes_of_the_trust_question() {
    for yes in [
        YES_AND_HOME,
        // Wrapped, its first line can read like the choice that trusts the repository only.
        "Yes, I trust this repository and my home\n   folder",
        "Yes, I trust this repository\n   and my home folder",
    ] {
        for on_yes in [false, true] {
            let screen = trust_screen_2_1_358(on_yes, yes);
            assert_eq!(trust_question(&screen), None, "{screen}");
            assert!(dialog_open(&screen), "{screen}");
        }
    }
    // Beside it, the narrower choice is the one that counts.
    let both = trust_screen_2_1_358(
        false,
        "Yes, I trust this repository\n   Yes, I trust this repository and my home folder",
    );
    assert!(trust_question(&both).is_some_and(|q| !q.on_yes && q.yes_below));
    let on_wider = both.replace(" ❯ No", "   No").replace(
        "   Yes, I trust this repository and",
        " ❯ Yes, I trust this repository and",
    );
    assert!(trust_question(&on_wider).is_some_and(|q| !q.on_yes));
}

#[test]
fn the_explanation_of_claude_in_chrome_is_open_only_while_it_has_the_keys() {
    assert!(chrome_onboarding_open(&chrome_screen()));
    assert!(dialog_open(&chrome_screen()));
    assert_eq!(typed_in_box(&plain_screen(&chrome_screen())), None);
    assert!(!chrome_onboarding_open(&repl_screen(&[])));
    assert!(!chrome_onboarding_open(&repl_screen(&[
        "● It said: Claude can use Chrome through its extension: open sites"
    ])));
    assert!(!chrome_onboarding_open(&mcp_screen()));
}

#[test]
fn the_question_about_a_folders_new_mcp_servers_is_open_only_while_it_has_the_keys() {
    assert!(mcp_question_open(&mcp_screen()));
    assert!(dialog_open(&mcp_screen()));
    assert!(mcp_question_open(&mcp_screen().replace(
        "New MCP server found in this project: demo",
        "2 new MCP servers found in this project"
    )));
    assert!(!mcp_question_open(&repl_screen(&[])));
    assert!(!mcp_question_open(&repl_screen(&[
        "● It said: New MCP server found in this project: demo"
    ])));
    assert!(!mcp_question_open(&trust_screen(false, &[])));
}

#[test]
fn the_list_of_background_tasks_is_open_only_at_the_bottom_of_the_screen() {
    // As Claude Code 2.1.331 draws it (background.test.ts).
    let list = [
        "▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔",
        "  Background",
        "  1 active shell",
        "",
        "  ❯ ● sleep 900                        running",
        "",
        "  ↑/↓ to navigate · Esc to close",
        "",
    ]
    .join("\n");
    assert!(tasks_dialog_open(&list));
    assert!(tasks_dialog_open(
        "  ● sleep 900\n\n  ← to go back · x to stop · Esc to close\n"
    ));
    assert!(!tasks_dialog_open(&screen_with(&["❯ "])));
    // The hint quoted without the panel above it.
    assert!(!tasks_dialog_open("  Background\n  Esc to close"));
}

#[test]
fn status_line_reads_the_effort_level_and_ultracode_shown_above_the_prompt_box() {
    let screen = |status: &str| {
        [
            "● はい".to_string(),
            format!("                  {status}"),
            RULE.into(),
            "❯ ".into(),
            RULE.into(),
        ]
        .join("\n")
    };
    assert_eq!(
        status_line(&screen("◐ medium · ultracode · /effort")),
        Some((EffortLevel::Medium, true))
    );
    assert_eq!(
        status_line(&screen("● high · /effort")),
        Some((EffortLevel::High, false))
    );
    assert_eq!(status_line(&screen("◈ max · /effort")), Some((EffortLevel::Max, false)));
    assert_eq!(status_line("no status here"), None);
    // A status line left from an earlier frame higher up does not count.
    assert_eq!(
        status_line(&["   ◐ medium · ultracode · /effort", "● はい", RULE, "❯ ", RULE].join("\n")),
        None
    );
    // The picker's own effort line ("Ultracode on (/effort)") is not the status line.
    assert_eq!(
        status_line("   ◐ Medium effort (default) ←/→ to adjust ·\n   Ultracode on (/effort)"),
        None
    );
}

#[test]
fn prompt_rule_ultracode_reads_the_ultracode_mark_in_the_rule_above_the_prompt_box() {
    assert_eq!(
        prompt_rule_ultracode(
            &[
                "● はい".to_string(),
                format!("{} ultracode ─", "─".repeat(38)),
                "❯ ".into(),
                RULE.into()
            ]
            .join("\n")
        ),
        Some(true)
    );
    assert_eq!(prompt_rule_ultracode(&screen_with(&["❯ "])), Some(false));
    assert_eq!(prompt_rule_ultracode("no prompt box"), None);
    // As the ANSI dump of v2.1.322 has it.
    assert_eq!(prompt_rule_ultracode(&read_screen(&ansi_bottom()).plain), Some(true));
}

#[test]
fn prompt_fast_reads_the_mark_of_fast_mode_by_the_prompt_box_and_typed_in_box_leaves_it_out() {
    let boxed = |first: &str, footer: &str| ["● はい", RULE, first, RULE, footer, ""].join("\n");
    // Next to the prompt, before or after the "❯", or in the footer under the box.
    for (first, footer) in [
        ("❯ ↯ ", "  ? for shortcuts"),
        ("↯ ❯ ", "  ? for shortcuts"),
        ("❯                                               ↯", "  ? for shortcuts"),
        ("❯ ", "  ↯ ? for shortcuts"),
    ] {
        let screen = boxed(first, footer);
        assert!(prompt_fast(&screen), "{first:?} {footer:?}");
        let s = read_screen(&screen);
        assert_eq!(typed_in_box(&s).as_deref(), Some(""), "{first:?}");
        assert!(prompt_box_lines(&screen).is_some());
    }
    let s = read_screen(&boxed("↯ ❯ 次の指示", "  ? for shortcuts"));
    assert_eq!(typed_in_box(&s).as_deref(), Some("次の指示"));
    assert!(prompt_holds(&s, "次の指示"));
    // Without it, or with one up in the conversation (/fast's panel was closed): nothing is said.
    assert!(!prompt_fast(&screen_with(&["❯ "])));
    assert!(!prompt_fast(
        &["  ↯ Fast mode", "", "● はい", RULE, "❯ ", RULE, "  ? for shortcuts"].join("\n")
    ));
    assert!(!prompt_fast("no prompt box ↯"));
}

#[test]
fn the_model_in_claude_codes_welcome_banner_is_read_before_the_transcript_has_one() {
    let banner = |second: &str| {
        [
            "",
            " ▐▛███▛█   Claude Code v2.1.322",
            second,
            " ▝▝   ▝▝   ~/repos/Bobert",
            "",
            "  /remote-control is active · Continue here, on",
        ]
        .join("\n")
    };
    assert_eq!(
        banner_model(&banner("▝▜██████▀  Sonnet 5.5 · Claude Ultra")).as_deref(),
        Some("Sonnet 5.5")
    );
    assert_eq!(
        banner_model(&banner("▝▜██████▀  Opus 4.6 (1M context) · API Usage Billing")).as_deref(),
        Some("Opus 4.6 (1M context)")
    );
    // Started with --effort, Claude Code 2.1.328 adds the effort level to the name.
    assert_eq!(
        banner_model(&banner("▝▜██████▀  Haiku 5.5 with low effort · Claude Ultra")).as_deref(),
        Some("Haiku 5.5")
    );
    assert_eq!(
        banner_model(&banner(
            "▝▜██████▀  Opus 4.6 (1M context) with xhigh effort · API Usage Billing"
        ))
        .as_deref(),
        Some("Opus 4.6 (1M context)")
    );
    // Not the banner's model line, or no banner at all.
    assert_eq!(banner_model(&banner("▝▜██████▀  ~/repos/Bobert")), None);
    assert_eq!(banner_model(&screen_with(&["❯ "])), None);
}

#[test]
fn the_model_is_read_from_the_banner_that_a_50_column_terminal_splits_from_the_plan() {
    // As Claude Code 2.1.332 draws it: the logo starts on the model's line, and a long line is cut with "…".
    let banner = |model: &str| {
        [
            "".to_string(),
            "           Claude Code v2.1.332".into(),
            format!(" ▐▛███▛█   {model}"),
            "▝▜██████▀  Claude Pro".into(),
            " ▝▝   ▝▝   ~/…/363-banner-model".into(),
            "".into(),
        ]
        .join("\n")
    };
    assert_eq!(
        banner_model(&banner("Sonnet 5.5 with high effort")).as_deref(),
        Some("Sonnet 5.5")
    );
    assert_eq!(
        banner_model(&banner("Sonnet 4.5 (1M context)")).as_deref(),
        Some("Sonnet 4.5 (1M context)")
    );
    assert_eq!(
        banner_model(&banner("Opus 4.6 (1M context) with high ef…")).as_deref(),
        Some("Opus 4.6 (1M context)")
    );
    assert_eq!(
        banner_model(&banner("Sonnet 4.6 (1M context) with max e…")).as_deref(),
        Some("Sonnet 4.6 (1M context)")
    );
    assert_eq!(
        banner_model(&banner("Opus 4.5 (1M context) with medium …")).as_deref(),
        Some("Opus 4.5 (1M context)")
    );
    // A working folder with a number in its path is not a model, nor is one on the line below the one-line banner's logo.
    assert_eq!(banner_model(&banner("")), None);
    assert_eq!(
        banner_model(
            &[
                " ▐▛███▛█   Claude Code v2.1.332",
                "▝▜██████▀  ~/repos/app-2",
                " ▝▝   ▝▝"
            ]
            .join("\n")
        ),
        None
    );
}

/// Claude's question in Claude Code's own dialog: the screen of 2.1.325 (with "Chat about this") and the one of 2.1.339
/// (without it), as a 50-column terminal of gasho-daemon's shows them (4rtofl/Gasho.Daemon#148).
const QUESTION_2_1_325: &str = " ▐▛███▛█   Claude Code v2.1.325
❯ 版の番号を決めて
● どちらの版にしますか？
──────────────────────────────────────────────────
 ☐ 版の番号

│ どちらの版にしますか？

❯ 1. PR #9 を 0.11.0 で出す (Recommended)
  2. PR #8 を先に待つ
  3. Type something.
──────────────────────────────────────────────────
  4. Chat about this

Enter to select · ↑/↓ to navigate · Esc to cancel
";

const QUESTION_2_1_339: &str = " ▐▛███▛█   Claude Code v2.1.339
▝▜██████▀  Opus 5.5 · Claude Ultra
 ▝▝   ▝▝   ~/.cache/g148/proj
❯ AskUserQuestion ツールで、「好きな色は？」と 1
  問だけ聞いてください（選択肢は 赤 と
  青）。ほかのことはしないでください。
──────────────────────────────────────────────────
  Ask · 好きな色
  好きな色は？
  ❯ 1. 赤
       赤が好き
    2. 青
       青が好き
    3. Type something else
  Enter to select · Esc to cancel
───────────────────────────────────────── exp148 ─
";

/// Claude's question of 2.1.353 with more than one question: its heading is the row of their tabs, wrapped onto a
/// second line, with no "·" after "Ask"; under the key help, the rule with the session's name
/// (4rtofl/Gasho.Epic#1183).
const QUESTION_2_1_353: &str = " ▐▛███▛█   Claude Code v2.1.353
❯ 表の版を確かめて
● 4 つ聞きます。
──────────────────────────────────────────────────
  Ask  No.51 区分の版   No.53 掃除対象
   No.10/39 集約   No.62 日程   Submit

  │ 【No.51 判定基準の版】表1の値（…）は、20
  │ 12年に改定される前の EPA の区分です。…
  ❯ 1. 2024年版に変える（推奨）
       EPA の今の区分に合わせる。…
    2. 今の表のまま
       版は本文に明記済み。…
    3. Type something else

  enter to select · esc to cancel
──────────── ダストセンサー要求仕様書（EPA AQI） ─
";

#[test]
fn question_dialog_finds_claudes_question_under_the_row_of_tabs_of_2_1_353() {
    assert_eq!(
        question_dialog(QUESTION_2_1_353),
        Some(QuestionDialog {
            question: Some("【No.51 判定基準の版】表1の値（…）は、20".into())
        })
    );
    // Without the bar, the question is the line under the row of tabs, not the row's second line.
    let unbarred = QUESTION_2_1_353
        .replace("  │ 【No.51", "  【No.51")
        .replace("  │ 12年", "  12年");
    assert_eq!(
        question_dialog(&unbarred),
        Some(QuestionDialog {
            question: Some("【No.51 判定基準の版】表1の値（…）は、20".into())
        })
    );
}

#[test]
fn question_dialog_finds_claudes_question_on_the_screens_of_2_1_325_and_2_1_339() {
    assert_eq!(
        question_dialog(QUESTION_2_1_325),
        Some(QuestionDialog {
            question: Some("どちらの版にしますか？".into())
        })
    );
    assert_eq!(
        question_dialog(QUESTION_2_1_339),
        Some(QuestionDialog {
            question: Some("好きな色は？".into())
        })
    );
    // 2.1.345 writes the key help in lowercase.
    let lowercase = QUESTION_2_1_339.replace(
        "  Enter to select · Esc to cancel",
        "  ↑/↓ to navigate · enter to select · esc to cancel",
    );
    assert_eq!(
        question_dialog(&lowercase),
        Some(QuestionDialog {
            question: Some("好きな色は？".into())
        })
    );
    // Without "Chat about this", the key help alone is not a question: a picker has it too.
    let picker = "❯ /model\n  Select model\n  ❯ 1. Opus 5.5\n    2. Sonnet 5.5\n  Enter to select · Esc to cancel\n";
    assert_eq!(question_dialog(picker), None);
    // Closed (Esc), it is no longer there.
    let closed = " ▐▛███▛█   Claude Code v2.1.339
● Declined to answer Claude's questions:
  ⎿  · 好きな色は？ (赤 / 青)
───────────────────────────────────────── exp148 ─
❯
──────────────────────────────────────────────────
  ⏵⏵ auto mode on (shift+tab to cycle)
";
    assert_eq!(question_dialog(closed), None);
}
