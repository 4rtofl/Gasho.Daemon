// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

use std::path::Path;

use gasho_protocol::AgentKind;
use serde_json::{Value, json};

use super::super::Isolation;
use super::{Access, Subtask, already_allowed};

const ALL: [Access; 4] = [Access::Read, Access::Ask, Access::Edit, Access::Auto];

fn subtask(access: Access, isolation: Isolation, foreign: bool) -> Subtask {
    Subtask {
        access,
        isolation,
        foreign,
        elsewhere: false,
        base: None,
        commander: false,
    }
}

#[test]
fn the_modes_of_each_agent_are_put_on_one_scale_and_one_that_cannot_be_told_is_the_narrowest() {
    for (mode, access) in [
        (Some("plan"), Access::Read),
        (Some("manual"), Access::Ask),
        (Some("default"), Access::Ask),
        (Some("dontAsk"), Access::Ask),
        (Some("acceptEdits"), Access::Edit),
        (Some("auto"), Access::Auto),
        (Some("bypassPermissions"), Access::Auto),
        (Some("a new mode"), Access::Read),
        (None, Access::Read),
    ] {
        assert_eq!(Access::of_claude(mode), access, "{mode:?}");
    }
    for (settings, access) in [
        (json!({ "sandbox": { "type": "readOnly" } }), Access::Read),
        (json!({ "sandbox": { "type": "workspaceWrite" } }), Access::Edit),
        (
            json!({ "sandboxPolicy": { "type": "workspaceWrite" }, "approvalPolicy": "on-request" }),
            Access::Edit,
        ),
        (
            json!({ "sandbox": { "type": "dangerFullAccess" }, "approvalPolicy": "never" }),
            Access::Auto,
        ),
        (
            json!({ "sandbox": { "type": "dangerFullAccess" }, "approvalPolicy": "untrusted" }),
            Access::Ask,
        ),
        (json!({ "sandbox": { "type": "externalSandbox" } }), Access::Read),
        (json!({}), Access::Read),
    ] {
        assert_eq!(Access::of_codex(&settings), access, "{settings}");
    }
    for (mode, access) in [
        (Some("plan"), Access::Read),
        (Some("read-only"), Access::Read),
        (Some("default"), Access::Ask),
        (Some("accept-edits"), Access::Edit),
        (Some("workspace-write"), Access::Edit),
        (Some("agent"), Access::Edit),
        (Some("auto"), Access::Auto),
        (Some("agent-full-access"), Access::Auto),
        (Some("full-access"), Access::Auto),
        // What a permission profile of the person's allows is not known.
        (Some("permission-profile:custom"), Access::Read),
        (None, Access::Read),
    ] {
        assert_eq!(Access::of_acp(mode), access, "{mode:?}");
    }
}

// 4rtofl/Gasho.Daemon#511
#[test]
fn the_mode_that_claude_code_noted_last_is_read_from_its_transcript() {
    let line = |l: Value| format!("{l}\n");
    let mode = |m: &str| line(json!({ "type": "permission-mode", "permissionMode": m, "sessionId": "s" }));
    let said = |m: &str| {
        let message = json!({ "role": "user", "content": "\"permissionMode\":\"auto\"" });
        line(json!({ "type": "user", "permissionMode": m, "message": message }))
    };
    let limit = line(json!({ "type": "assistant", "isApiErrorMessage": true, "error": "rate_limit" }));
    let noted = |lines: &[String]| Access::noted_by_claude(&lines.concat());
    assert_eq!(
        noted(&[mode("default"), mode("auto"), limit.clone()]),
        Some(Access::Auto)
    );
    assert_eq!(
        noted(&[mode("auto"), said("default"), limit.clone()]),
        Some(Access::Ask)
    );
    assert_eq!(noted(&[mode("auto"), mode("a new mode")]), Some(Access::Read));
    // What a tool was given or a message says is no note.
    let used = json!({ "type": "tool_use", "name": "x", "input": { "permissionMode": "auto" } });
    let used = line(json!({ "type": "assistant", "message": { "content": [used] } }));
    assert_eq!(noted(&[used, limit]), None);
}

#[test]
fn a_subtask_of_claude_code_goes_no_further_than_the_mode_of_its_giver_and_reads_no_settings_for_another_agent() {
    let mode = |s: &Subtask| s.claude_args()[1].clone();
    let modes: Vec<String> = ALL
        .iter()
        .map(|a| mode(&subtask(*a, Isolation::Worktree, false)))
        .collect();
    assert_eq!(modes, ["manual", "manual", "acceptEdits", "auto"]);
    assert_eq!(
        subtask(Access::Edit, Isolation::Worktree, false).claude_args(),
        ["--permission-mode", "acceptEdits"]
    );
    // To change nothing, it has not the tools that write.
    assert_eq!(
        subtask(Access::Auto, Isolation::Read, false).claude_args(),
        ["--permission-mode", "auto", "--disallowedTools=Edit,Write,NotebookEdit"]
    );
    // What the person and the folder allow Claude Code was not allowed the other agent, whatever its mode.
    for access in ALL {
        let args = subtask(access, Isolation::Read, true).claude_args();
        assert!(args.contains(&"--restricted".to_string()), "{args:?}");
        let tools = args.iter().find_map(|a| a.strip_prefix("--tools=")).unwrap();
        assert!(!tools.contains("Edit") && !tools.contains("Write"), "{tools}");
    }
    let args = subtask(Access::Edit, Isolation::Worktree, true).claude_args();
    assert!(args.iter().any(|a| a.ends_with(",Edit,Write,NotebookEdit")), "{args:?}");
}

// 4rtofl/Gasho.Daemon#512
#[test]
fn a_claude_code_that_goes_on_with_the_work_of_one_in_plan_mode_plans_too() {
    let next = |access: Access, foreign: bool| Subtask {
        commander: true,
        ..subtask(access, Isolation::Worktree, foreign)
    };
    assert_eq!(next(Access::Read, false).claude_args(), ["--permission-mode", "plan"]);
    assert_eq!(next(Access::Ask, false).claude_args(), ["--permission-mode", "manual"]);
    // The tools it is held to have none to show a plan with.
    assert_eq!(next(Access::Read, true).claude_args()[1], "manual");
}

#[test]
fn a_subtask_of_codex_writes_only_where_its_giver_does_and_the_person_answers_what_it_asks() {
    let config = json!({ "config": { "mcp_servers": { "github": { "command": "x" }, "db_1": { "url": "y" } } } });
    let given = |s: Subtask| -> Value {
        let mut params = json!({ "cwd": "/w", "config": { "model_reasoning_effort": "high" } });
        s.codex_params("/w", None, &config, &mut params);
        params
    };
    for (access, isolation, sandbox, approvals) in [
        (Access::Read, Isolation::Read, "read-only", "never"),
        (Access::Auto, Isolation::Read, "read-only", "never"),
        (Access::Ask, Isolation::Worktree, "read-only", "on-request"),
        (Access::Edit, Isolation::Worktree, "workspace-write", "on-request"),
        (Access::Auto, Isolation::Worktree, "workspace-write", "on-request"),
    ] {
        for foreign in [false, true] {
            let p = given(subtask(access, isolation, foreign));
            assert_eq!(
                (&p["sandbox"], &p["approvalPolicy"]),
                (&json!(sandbox), &json!(approvals)),
                "{access:?} {isolation:?}"
            );
            // Below the widest, its approvals are the person's, and its sandbox is no wider than its folder.
            let below = access < Access::Auto;
            assert_eq!(p.get("approvalsReviewer").is_some_and(|r| r == "user"), below);
            assert_eq!(
                p["config"].get("sandbox_workspace_write.network_access"),
                below.then_some(&json!(false))
            );
            // Codex runs MCP servers outside its sandbox: those of the person are not another agent's.
            assert_eq!(
                p["config"].get("mcp_servers.github.enabled"),
                (below && foreign).then_some(&json!(false))
            );
            assert_eq!(
                p["config"].get("mcp_servers.db_1.enabled"),
                (below && foreign).then_some(&json!(false))
            );
            assert_eq!(p["config"]["model_reasoning_effort"], "high");
        }
    }
}

// 4rtofl/Gasho.Daemon#551
#[test]
fn a_subtask_of_codex_in_another_folder_goes_without_the_settings_there_and_leaves_it_untrusted() {
    // The person has said of it for their own sessions there.
    let config = json!({ "config": { "projects": { "/a/b.c": { "trust_level": "trusted" } } } });
    for (access, isolation) in [(Access::Auto, Isolation::Worktree), (Access::Auto, Isolation::Read)] {
        let own = subtask(access, isolation, true);
        let mut params = json!({});
        own.codex_params("/a/b.c", None, &config, &mut params);
        assert!(params.get("config").is_none(), "{params}");

        let other = Subtask { elsewhere: true, ..own };
        other.codex_params("/a/b.c", None, &config, &mut params);
        let untrusted = json!({ "trust_level": "untrusted" });
        // Those above it too: Codex looks at each up to the top of the repository by itself.
        assert_eq!(
            params["config"],
            json!({ "projects": { "/a/b.c": untrusted, "/a": untrusted, "/": untrusted } })
        );
    }
}

#[test]
fn a_subtask_over_acp_is_put_in_a_mode_that_goes_no_further_than_its_giver() {
    for (agent, modes) in [
        (AgentKind::Antigravity, ["default", "default", "accept-edits", "auto"]),
        (AgentKind::Qwen, ["default", "default", "auto-edit", "auto"]),
        (AgentKind::Codex, ["read-only", "read-only", "agent", "agent"]),
    ] {
        for (access, mode) in ALL.into_iter().zip(modes) {
            assert_eq!(subtask(access, Isolation::Worktree, false).acp_mode(agent, false), mode);
            // To change nothing, it asks about each change.
            assert_eq!(subtask(access, Isolation::Read, false).acp_mode(agent, false), modes[0]);
        }
    }
}

// 4rtofl/Gasho.Daemon#610
#[test]
fn a_subtask_of_antigravity_that_changes_nothing_goes_as_far_as_its_giver_in_auto_once_its_writes_are_refused() {
    for foreign in [false, true] {
        let reads = subtask(Access::Auto, Isolation::Read, foreign);
        assert!(reads.writes_refused(AgentKind::Antigravity));
        assert_eq!(reads.acp_mode(AgentKind::Antigravity, true), "auto");
    }
    // No other has them refused.
    for agent in [
        AgentKind::Antigravity,
        AgentKind::Qwen,
        AgentKind::Codex,
        AgentKind::Claude,
    ] {
        for access in ALL {
            assert!(!subtask(access, Isolation::Worktree, false).writes_refused(agent));
            if (agent, access) != (AgentKind::Antigravity, Access::Auto) {
                let reads = subtask(access, Isolation::Read, false);
                assert!(!reads.writes_refused(agent), "{agent:?} {access:?}");
            }
        }
    }
}

#[test]
fn what_the_person_or_the_folder_has_allowed_the_agent_is_found() {
    let dir = tempfile::tempdir().unwrap();
    let (home, top) = (dir.path().join("home"), dir.path().join("repo"));
    let folder = top.join("crate");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(home.join("rules")).unwrap();
    let write = |p: &Path, text: &str| {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    let found = |agent: AgentKind| already_allowed(agent, &home, &folder, &top);
    for agent in [AgentKind::Codex, AgentKind::Antigravity, AgentKind::Qwen] {
        assert_eq!(found(agent), None, "{agent:?}");
    }

    let rules = home.join("rules/default.rules");
    write(&rules, "# nothing yet\n\n");
    assert_eq!(found(AgentKind::Codex), None);
    write(&rules, "prefix_rule(pattern=[\"git\", \"push\"], decision=\"allow\")\n");
    assert!(found(AgentKind::Codex).unwrap().contains("今後も許可"));
    std::fs::remove_file(&rules).unwrap();

    // agy's settings, then Qwen Code's: each in the folder it is given.
    let settings = home.join("settings.json");
    for (agent, text, allows) in [
        (
            AgentKind::Antigravity,
            r#"{ "toolPermission": "request-review" }"#,
            false,
        ),
        (
            AgentKind::Antigravity,
            r#"{ "permissions": { "allow": [], "deny": ["command(rm)"] } }"#,
            false,
        ),
        (
            AgentKind::Antigravity,
            r#"{ "toolPermission": "always-proceed" }"#,
            true,
        ),
        (
            AgentKind::Antigravity,
            r#"{ "permissions": { "allow": ["command(*)"] } }"#,
            true,
        ),
        (AgentKind::Antigravity, r#"{ "allowNonWorkspaceAccess": true }"#, true),
        (AgentKind::Antigravity, "not JSON", true),
        (AgentKind::Qwen, r#"{ "tools": { "approvalMode": "yolo" } }"#, false),
        (
            AgentKind::Qwen,
            r#"{ "permissions": { "allow": ["Bash(npm *)"] } }"#,
            true,
        ),
        (
            AgentKind::Qwen,
            r#"{ "mcpServers": { "x": { "command": "x", "trust": true } } }"#,
            true,
        ),
    ] {
        write(&settings, text);
        assert_eq!(found(agent).is_some(), allows, "{agent:?} {text}");
    }
    std::fs::remove_file(&settings).unwrap();

    // What the repository has the agent run, in the folder or above it, but nothing above the repository.
    for (agent, file) in [
        (AgentKind::Codex, ".codex/config.toml"),
        (AgentKind::Antigravity, ".agents/hooks.json"),
        (AgentKind::Qwen, ".qwen/settings.json"),
    ] {
        write(&dir.path().join(file), "{}");
        assert_eq!(found(agent), None, "{file}");
        for at in [&folder, &top] {
            write(&at.join(file), "{}");
            assert!(found(agent).unwrap().contains(file), "{file}");
            std::fs::remove_file(at.join(file)).unwrap();
        }
    }
    // The home folder has the agent's own settings, which are the person's.
    let own = top.join(".codex");
    write(&own.join("config.toml"), "");
    assert_eq!(already_allowed(AgentKind::Codex, &own, &folder, &top), None);
    assert!(found(AgentKind::Codex).is_some());
    // Claude Code reads neither when it is started for another agent's session.
    assert_eq!(found(AgentKind::Claude), None);
}
