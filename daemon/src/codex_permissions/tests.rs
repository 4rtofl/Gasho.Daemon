// SPDX-FileCopyrightText: 2027 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The permissions of a thread of Codex's app-server: what it is given, and what it is told as
// (4rtofl/Gasho.Epic#1842). The sessions that are given them are tested with codex_sessions.rs.
use gasho_protocol::PermissionAccess;

use super::*;

const ID: &str = "thread-1";

/// What Codex tells of a thread whose config lets it write in another folder and use the network, and has its requests
/// reviewed by itself.
fn own() -> Value {
    json!({
        "sandbox": {
            "type": "workspaceWrite", "writableRoots": ["/data"], "networkAccess": true, "excludeTmpdirEnvVar": true,
            "excludeSlashTmp": false,
        },
        "approvalPolicy": "on-request",
        "approvalsReviewer": "auto_review",
    })
}

fn told(settings: &Value) -> Permission {
    let mut p = Permission::default();
    p.told(Settings::of(settings));
    p
}

/// What Codex tells of a thread that was given `params`.
fn after(params: &Value) -> Settings {
    Settings::of(&json!({
        "sandboxPolicy": params["sandboxPolicy"], "approvalPolicy": params["approvalPolicy"],
        "approvalsReviewer": params["approvalsReviewer"], "activePermissionProfile": null,
    }))
}

#[test]
fn each_permission_is_given_to_codex_as_a_sandbox_that_keeps_the_threads_own_folders_and_network() {
    let writes = own()["sandbox"].clone();
    let full = json!({ "type": "dangerFullAccess" });
    for (id, sandbox, approval, reviewer, access) in [
        (
            "read-only",
            json!({ "type": "readOnly" }),
            "on-request",
            "auto_review",
            PermissionAccess::Read,
        ),
        ("ask", writes.clone(), "untrusted", "user", PermissionAccess::Ask),
        (
            "workspace-write",
            writes,
            "on-request",
            "auto_review",
            PermissionAccess::Edit,
        ),
        (
            "full-access-ask",
            full.clone(),
            "on-request",
            "auto_review",
            PermissionAccess::Auto,
        ),
        ("full-access", full, "never", "auto_review", PermissionAccess::Auto),
    ] {
        let preset = Preset::find(id).unwrap();
        let mut p = told(&own());
        let params = p.params(ID, preset);
        assert_eq!(
            params,
            json!({ "threadId": ID, "sandboxPolicy": sandbox, "approvalPolicy": approval, "approvalsReviewer": reviewer })
        );
        // Taken, it shows as that, and what Codex tells of it then is the same.
        p.chose(preset);
        let shown = p.shown(true);
        assert_eq!((shown.current.as_deref(), shown.access), (Some(id), access), "{id}");
        let option = shown.options.unwrap().into_iter().find(|o| o.id == id).unwrap();
        assert_eq!(
            (option.access, option.rank, option.sandbox, option.approval),
            (access, shown.rank, shown.sandbox, shown.approval)
        );
        let mut heard = p.clone();
        heard.told(after(&params));
        assert_eq!((heard.shown(true), heard.due_now()), (p.shown(true), None), "{id}");
    }
    assert_eq!(Preset::find("permission-profile:custom"), None);
    assert_eq!(Preset::find(""), None);
}

#[test]
fn a_thread_codex_told_nothing_of_is_given_codexs_own_policy_and_shows_as_reading_only() {
    let p = Permission::default();
    assert_eq!(
        p.params(ID, Preset::WorkspaceWrite),
        json!({ "threadId": ID, "sandboxPolicy": { "type": "workspaceWrite" }, "approvalPolicy": "on-request" })
    );
    // Who answers is the person, whoever it was before.
    assert_eq!(p.params(ID, Preset::Ask)["approvalsReviewer"], "user");
    let shown = p.shown(true);
    assert_eq!((shown.current, shown.access), (None, PermissionAccess::Read));
}

#[test]
fn what_codex_tells_is_the_permission_it_is_exactly_and_no_permission_otherwise() {
    let of = |sandbox: Value, approval: Value| json!({ "sandboxPolicy": sandbox, "approvalPolicy": approval });
    let with = |mut settings: Value, key: &str, value: Value| {
        settings[key] = value;
        settings
    };
    let typed = |kind: &str| json!({ "type": kind });
    let (reads, writes, full) = (typed("readOnly"), typed("workspaceWrite"), typed("dangerFullAccess"));
    let asks = of(writes.clone(), json!("untrusted"));
    let edits = of(writes, json!("on-request"));
    for (settings, current, access) in [
        (of(reads.clone(), json!("on-request")), Some("read-only"), Access::Read),
        (of(reads.clone(), json!("never")), None, Access::Read),
        (
            of(with(reads, "networkAccess", json!(true)), json!("on-request")),
            None,
            Access::Read,
        ),
        (asks.clone(), Some("ask"), Access::Ask),
        // Codex's own reviewer answers, not the person.
        (with(asks, "approvalsReviewer", json!("auto_review")), None, Access::Ask),
        (edits.clone(), Some("workspace-write"), Access::Edit),
        // One of Codex's permission profiles: its sandbox does not tell all of it.
        (
            with(edits, "activePermissionProfile", json!({ "id": ":workspace" })),
            None,
            Access::Edit,
        ),
        (
            of(full.clone(), json!("on-request")),
            Some("full-access-ask"),
            Access::Auto,
        ),
        (of(full.clone(), json!("never")), Some("full-access"), Access::Auto),
        (of(full, json!("untrusted")), None, Access::Ask),
        (of(typed("externalSandbox"), json!("never")), None, Access::Read),
    ] {
        let shown = told(&settings).shown(true);
        assert_eq!(shown.current.as_deref(), current, "{settings}");
        assert_eq!(shown.rank.is_some(), current.is_some(), "{settings}");
        assert_eq!(shown.access, PermissionAccess::from(access), "{settings}");
    }
    // An approval policy that says it of each kind of request is told by its name.
    let granular = json!({ "granular": { "rules": true, "sandbox_approval": false } });
    let shown = told(&of(typed("workspaceWrite"), granular)).shown(true);
    assert_eq!((shown.current, shown.approval.as_deref()), (None, Some("granular")));
}

#[test]
fn the_permissions_offered_are_from_the_narrowest_and_none_when_they_are_not_to_be_changed() {
    let p = told(&own());
    let offered = p.shown(true).options.unwrap();
    let ids: Vec<(&str, i64)> = offered.iter().map(|o| (o.id.as_str(), o.rank.unwrap().0)).collect();
    assert_eq!(
        ids,
        [
            ("read-only", 0),
            ("ask", 1),
            ("workspace-write", 2),
            ("full-access-ask", 3),
            ("full-access", 4)
        ]
    );
    let fixed = p.shown(false);
    assert_eq!(fixed.options, None);
    assert_eq!(fixed.current.as_deref(), Some("workspace-write"));
}

#[test]
fn the_folders_and_the_reviewer_of_the_thread_come_back_after_permissions_without_them() {
    let mut p = told(&own());
    for preset in [Preset::Ask, Preset::ReadOnly, Preset::FullAccess] {
        let params = p.params(ID, preset);
        // Codex tells it before it answers, or only answers.
        p.told_since(after(&params));
        p.chose(preset);
        let back = p.params(ID, Preset::WorkspaceWrite);
        assert_eq!(back["sandboxPolicy"], own()["sandbox"], "{preset:?}");
        assert_eq!(back["approvalsReviewer"], "auto_review", "{preset:?}");
    }
}

#[test]
fn a_thread_is_given_the_choice_again_only_when_it_has_anything_else() {
    let mut p = told(&own());
    assert_eq!(p.due(&Settings::of(&json!({}))), None, "nothing was chosen");
    p.chose(Preset::WorkspaceWrite);
    let mut other = own();
    assert_eq!(p.due(&Settings::of(&other)), None);
    other["sandbox"]["writableRoots"] = json!(["/data", "/more"]);
    assert_eq!(p.due(&Settings::of(&other)), Some(Preset::WorkspaceWrite));
    for settings in [
        json!({ "sandbox": { "type": "readOnly" }, "approvalPolicy": "on-request", "approvalsReviewer": "auto_review" }),
        json!({ "sandbox": own()["sandbox"], "approvalPolicy": "never", "approvalsReviewer": "auto_review" }),
        json!({ "sandbox": own()["sandbox"], "approvalPolicy": "on-request", "approvalsReviewer": "user" }),
        json!({}),
    ] {
        assert_eq!(
            p.due(&Settings::of(&settings)),
            Some(Preset::WorkspaceWrite),
            "{settings}"
        );
    }
    // Codex leaves out of a policy what it takes for it anyway.
    let mut plain = told(&json!({ "sandbox": { "type": "workspaceWrite" }, "approvalPolicy": "on-request" }));
    plain.chose(Preset::WorkspaceWrite);
    let whole = json!({ "type": "workspaceWrite", "writableRoots": [], "networkAccess": false,
        "excludeTmpdirEnvVar": false, "excludeSlashTmp": false });
    let whole = json!({ "sandbox": whole, "approvalPolicy": "on-request", "approvalsReviewer": "user" });
    assert_eq!(plain.due(&Settings::of(&whole)), None);
}

#[test]
fn a_change_codex_did_not_take_is_still_to_be_made_only_when_it_narrows_the_thread() {
    let mut p = told(&own());
    p.refused(Preset::FullAccess);
    assert_eq!((p.chosen(), p.unsettled()), (None, None));
    p.refused(Preset::ReadOnly);
    assert_eq!(
        (p.chosen(), p.unsettled()),
        (Some(Preset::ReadOnly), Some(Preset::ReadOnly))
    );
    // It shows as what it has.
    assert_eq!(p.shown(true).current.as_deref(), Some("workspace-write"));
    p.chose(Preset::ReadOnly);
    assert_eq!((p.chosen(), p.unsettled()), (Some(Preset::ReadOnly), None));
    // Whether a preset narrows what a thread of the person's own config has is not known: none is asked for again.
    let custom = told(&json!({ "sandbox": { "type": "externalSandbox" }, "approvalPolicy": "never" }));
    let profile = json!({ "sandbox": { "type": "dangerFullAccess" }, "approvalPolicy": "never",
        "activePermissionProfile": { "id": "custom" } });
    for before in [custom, told(&profile), Permission::default()] {
        for preset in Preset::ALL {
            let mut p = before.clone();
            p.refused(preset);
            assert_eq!(p, before, "{preset:?}");
            assert_eq!((p.chosen(), p.unsettled()), (None, None), "{preset:?}");
        }
    }
}

#[test]
fn a_change_codex_did_not_take_is_not_made_any_more_once_another_client_narrowed_the_thread() {
    let full = json!({ "sandbox": { "type": "dangerFullAccess" }, "approvalPolicy": "never" });
    let after_it = |now: Value| {
        let mut p = told(&full);
        p.refused(Preset::WorkspaceWrite);
        assert_eq!(p.unsettled(), Some(Preset::WorkspaceWrite));
        p.told_since(Settings::of(&now));
        (p.chosen(), p.unsettled())
    };
    let reads = json!({ "type": "readOnly" });
    assert_eq!(
        after_it(json!({ "sandboxPolicy": reads, "approvalPolicy": "on-request" })),
        (Some(Preset::ReadOnly), None)
    );
    assert_eq!(
        after_it(json!({ "sandboxPolicy": reads, "approvalPolicy": "never" })),
        (None, None)
    );
    // Told of something else, it is as wide as it was.
    let chosen = Some(Preset::WorkspaceWrite);
    assert_eq!(after_it(full.clone()), (chosen, chosen));
}

#[test]
fn what_another_client_took_from_where_a_thread_writes_is_not_given_back() {
    let writes = |roots: Value, network: bool, tmpdir: bool, tmp: bool| {
        let mut settings = own();
        settings["sandbox"] = json!({ "type": "workspaceWrite", "writableRoots": roots, "networkAccess": network,
            "excludeTmpdirEnvVar": tmpdir, "excludeSlashTmp": tmp });
        settings
    };
    let (preset, ours) = (Preset::WorkspaceWrite, own()["sandbox"].clone());
    let policy_after = |told_since: &Value| {
        let mut p = told(&own());
        p.chose(preset);
        p.told_since(Settings::of(told_since));
        assert_eq!(p.chosen(), Some(preset), "{told_since}");
        // So has a fork.
        assert_eq!(p.copied().params(ID, preset), p.params(ID, preset));
        p.params(ID, preset)["sandboxPolicy"].clone()
    };
    for (now, kept) in [
        (
            writes(json!([]), true, true, false),
            writes(json!([]), true, true, false),
        ),
        (
            writes(json!(["/data"]), false, true, false),
            writes(json!(["/data"]), false, true, false),
        ),
        (
            writes(json!(["/data"]), true, true, true),
            writes(json!(["/data"]), true, true, true),
        ),
        (
            writes(json!(["/data/in"]), true, true, false),
            writes(json!(["/data/in"]), true, true, false),
        ),
        // What goes further is not taken, nor a folder that only looks to be in one of the thread's.
        (
            writes(json!(["/", "/more", "/database", "/data/../etc"]), false, false, false),
            writes(json!(["/data"]), false, true, false),
        ),
    ] {
        assert_eq!(policy_after(&now), kept["sandbox"], "{now}");
    }
    // What Codex tells of a change made here is what the thread has.
    assert_eq!(policy_after(&own()), ours);

    // Narrowed while it has another permission: the thread is not given it back when it writes again.
    let mut p = told(&own());
    p.chose(Preset::ReadOnly);
    let less = writes(json!([]), false, true, true);
    p.told_since(Settings::of(&less));
    assert_eq!(p.chosen(), Some(Preset::ReadOnly));
    assert_eq!(p.params(ID, preset)["sandboxPolicy"], less["sandbox"]);
    // Nor by what is loaded again with its own config: it is given the less again.
    p.chose(preset);
    p.told(Settings::of(&own()));
    assert_eq!(p.due_now(), Some(preset));
    assert_eq!(p.params(ID, preset)["sandboxPolicy"], less["sandbox"]);

    // It could write anywhere: where it may now is less, though the thread's config has it not.
    p.chose(Preset::FullAccess);
    let other = writes(json!(["/other"]), true, false, false);
    p.told_since(Settings::of(&other));
    assert_eq!((p.chosen(), p.due_now()), (Some(preset), None));
    assert_eq!(p.params(ID, preset)["sandboxPolicy"], other["sandbox"]);
}

#[test]
fn what_another_client_has_the_person_answer_is_not_given_back_to_codexs_reviewer() {
    let mut p = told(&own());
    p.chose(Preset::WorkspaceWrite);
    let mut asks_them = own();
    asks_them["approvalsReviewer"] = json!("user");
    p.told_since(Settings::of(&asks_them));
    for preset in [Preset::ReadOnly, Preset::WorkspaceWrite, Preset::FullAccess] {
        assert_eq!(p.params(ID, preset)["approvalsReviewer"], "user", "{preset:?}");
    }
    // Given to Codex's reviewer elsewhere, it goes further: that is not taken.
    p.told_since(Settings::of(&own()));
    assert_eq!(p.due_now(), Some(Preset::WorkspaceWrite));
    assert_eq!(p.params(ID, Preset::WorkspaceWrite)["approvalsReviewer"], "user");
}

#[test]
fn a_thread_narrowed_elsewhere_is_not_widened_again_to_what_was_chosen_in_gasho() {
    let settings = |kind: &str, approval: &str| {
        Settings::of(
            &json!({ "sandboxPolicy": { "type": kind }, "approvalPolicy": approval, "approvalsReviewer": "user" }),
        )
    };
    let mut p = told(&own());
    p.chose(Preset::WorkspaceWrite);
    // Widened elsewhere: what was chosen here stays.
    p.told_since(settings("dangerFullAccess", "never"));
    assert_eq!(p.chosen(), Some(Preset::WorkspaceWrite));
    p.told_since(settings("readOnly", "on-request"));
    assert_eq!(p.chosen(), Some(Preset::ReadOnly));
    // Narrowed to what is none of Gasho's: nothing is given to it again.
    p.chose(Preset::FullAccess);
    p.told_since(settings("readOnly", "never"));
    assert_eq!((p.chosen(), p.due_now()), (None, None));
    // So is one of Codex's permission profiles, of which the sandbox does not tell what it denies.
    let mut profile = own();
    profile["activePermissionProfile"] = json!({ "id": "custom" });
    for (chosen, then) in [
        (Preset::WorkspaceWrite, None),
        (Preset::FullAccess, None),
        (Preset::ReadOnly, Some(Preset::ReadOnly)),
    ] {
        let mut p = told(&own());
        p.chose(chosen);
        p.told_since(Settings::of(&profile));
        assert_eq!(p.chosen(), then, "{chosen:?}");
    }
}

#[test]
fn full_access_that_another_client_has_ask_or_refuse_is_not_made_to_do_neither_again() {
    let full = |approval: &Value| {
        Settings::of(
            &json!({ "sandboxPolicy": { "type": "dangerFullAccess" }, "approvalPolicy": approval,
            "approvalsReviewer": "user" }),
        )
    };
    let granular = json!({ "granular": { "rules": true, "sandbox_approval": false } });
    for (approval, then) in [
        (json!("on-failure"), None),
        (granular, None),
        (json!("untrusted"), None),
        (json!("on-request"), Some(Preset::FullAccessAsk)),
        (json!("never"), Some(Preset::FullAccess)),
    ] {
        let mut p = told(&own());
        p.chose(Preset::FullAccess);
        p.told_since(full(&approval));
        assert_eq!(p.chosen(), then, "{approval}");
        assert_eq!(p.copied().chosen(), then, "{approval}");
        assert_eq!(p.due_now(), None, "{approval}");
    }
    // It goes further than any other that was chosen here: that stays.
    for chosen in [Preset::ReadOnly, Preset::Ask, Preset::WorkspaceWrite] {
        let mut p = told(&own());
        p.chose(chosen);
        p.told_since(full(&json!("on-failure")));
        assert_eq!(p.due_now(), Some(chosen), "{chosen:?}");
    }
}

#[test]
fn the_permissions_are_kept_and_a_fork_takes_what_was_chosen_but_not_what_the_thread_has() {
    let mut p = told(&own());
    p.chose(Preset::Ask);
    let saved = serde_json::to_value(&p).unwrap();
    assert_eq!(saved["chosen"], "ask");
    assert_eq!(saved["workspaceWritePolicy"], own()["sandbox"]);
    assert_eq!(saved["baseApprovalsReviewer"], "auto_review");
    assert_eq!(serde_json::from_value::<Permission>(saved).unwrap(), p);
    // What an older gasho-daemon wrote has none.
    assert_eq!(
        serde_json::from_value::<Permission>(json!({})).unwrap(),
        Permission::default()
    );
    assert!(Permission::default().is_unknown());
    let fork = p.copied();
    assert_eq!(fork.params("fork-1", Preset::Ask), p.params("fork-1", Preset::Ask));
    assert_eq!(fork.due(&Settings::of(&own())), Some(Preset::Ask));
    assert_eq!(fork.shown(true).current, None);
}
