// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Whether the sandbox of Codex's sessions starts on this machine (4rtofl/Gasho.Epic#1841). On Linux, Codex runs its
// commands in bubblewrap, which a machine may keep from starting (AppArmor's limit on user namespaces, a container):
// every command of the session then fails. A session that runs in a sandbox has /bin/true run in the same one, apart
// from its start, and what that says is shown with it (SessionInfo.sandboxProblem). Nothing is changed for it: neither
// the session's sandbox nor the machine's settings. Over the app-server, codex_sessions.rs asks with command/exec; over
// codex-acp, antigravity.rs runs `codex sandbox`.
use std::time::Duration;

use gasho_protocol::{SandboxProblem, SandboxProblemKind};
use serde_json::Value;

use crate::log;
use crate::util::{aside, clip};

/// How long the command run in the sandbox may take.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the app-server may take to answer command/exec, which stops the command after PROBE_TIMEOUT itself.
pub const RPC_PROBE_TIMEOUT: Duration = Duration::from_secs(6);
/// How much of what the command writes the app-server gives (bytes).
pub const PROBE_OUTPUT_CAP: usize = 4096;
/// How much of the stderr is told (SandboxProblem.detail).
const MAX_DETAIL_CHARS: usize = 400;

/// What Codex says when it cannot put bubblewrap's command together (as where its folder of sockets is not its own).
const SETUP: &str = "error building bubblewrap command:";

/// What bubblewrap, or Codex starting it, says when the machine keeps it from starting.
const BWRAP: [&str; 7] = [
    "loopback: failed rtm_newaddr",
    "loopback: failed rtm_newlink",
    "setting up uid map:",
    "no permissions to create a new namespace",
    "creating new namespace failed",
    "failed to execute bwrap",
    "failed to spawn bwrap",
];

/// The same, on a line of bubblewrap's own ("bwrap: …"). Not "no such file or directory": bubblewrap says it too of a
/// command or a folder that is gone.
const BWRAP_LINE: [&str; 5] = [
    "operation not permitted",
    "permission denied",
    "function not implemented",
    "can't bind mount",
    "can't mount",
];

/// What such a line has when bubblewrap had started, and could not run the command or go to its folder: not the
/// sandbox's failure, whatever the reason.
const COMMAND_LINE: [&str; 2] = ["execvp", "chdir"];

/// The sandbox of a thread of Codex's app-server: `sandbox` of the answer to thread/start, `sandboxPolicy` of its
/// settings (as Access::of_codex reads them).
pub fn policy_of(settings: &Value) -> Option<Value> {
    settings
        .get("sandbox")
        .or_else(|| settings.get("sandboxPolicy"))
        .cloned()
}

/// Whether Codex runs the commands of a thread with this sandbox in bubblewrap.
pub fn needs_probe(policy: &Value) -> bool {
    matches!(
        policy.get("type").and_then(Value::as_str),
        Some("readOnly" | "workspaceWrite")
    )
}

/// Codex's sandbox_mode of a session over codex-acp in `mode` (configOptions' category "mode"); None when it runs
/// without a sandbox, or in a mode not known.
pub fn sandbox_mode_of(mode: Option<&str>) -> Option<&'static str> {
    match mode {
        Some("read-only" | "plan") => Some("read-only"),
        Some("workspace-write" | "agent") => Some("workspace-write"),
        _ => None,
    }
}

/// Why the sandbox did not start, by how the command run in it ended; None when it did, or when the command failed of
/// something else.
pub fn classify(exit_code: i32, stderr: &str) -> Option<SandboxProblem> {
    if exit_code == 0 {
        return None;
    }
    let said = stderr.to_ascii_lowercase();
    let kind = if said.contains(SETUP) {
        SandboxProblemKind::Setup
    } else if BWRAP.iter().any(|s| said.contains(s))
        || said.lines().any(|l| {
            l.contains("bwrap:")
                && BWRAP_LINE.iter().any(|s| l.contains(s))
                && !COMMAND_LINE.iter().any(|s| l.contains(s))
        })
    {
        SandboxProblemKind::Bwrap
    } else {
        return None;
    };
    let lines: Vec<&str> = stderr.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let detail = clip(&lines.join("\n"), MAX_DETAIL_CHARS);
    Some(SandboxProblem {
        kind,
        detail: (!detail.is_empty()).then_some(detail),
    })
}

/// What running a command in the sandbox told.
#[derive(Clone, Debug, PartialEq)]
pub enum Probed {
    Works,
    Fails(SandboxProblem),
    /// Nothing of the sandbox: it could not be asked or took too long, or the command failed of something else.
    Unknown,
}

impl Probed {
    pub fn of(exit_code: i32, stderr: &str) -> Probed {
        if exit_code == 0 {
            return Probed::Works;
        }
        classify(exit_code, stderr).map_or(Probed::Unknown, Probed::Fails)
    }

    /// Takes it as the `problem` of the session `id`, which stays as it was when nothing was told; whether it changed.
    pub fn take_into(self, id: &str, problem: &mut Option<SandboxProblem>) -> bool {
        let now = match self {
            Probed::Works => None,
            Probed::Fails(p) => Some(p),
            Probed::Unknown => return false,
        };
        if *problem == now {
            return false;
        }
        if let Some(p) = &now {
            log!(
                "the sandbox of Codex's session {id} could not start ({}) {}",
                p.kind,
                aside(p.detail.as_deref().unwrap_or_default())
            );
        }
        *problem = now;
        true
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn kind(stderr: &str) -> Option<SandboxProblemKind> {
        classify(1, stderr).map(|p| p.kind)
    }

    #[test]
    fn the_sandbox_of_a_thread_is_read_from_its_start_and_from_its_settings() {
        let read_only = json!({ "type": "readOnly" });
        assert_eq!(policy_of(&json!({ "sandbox": read_only })), Some(read_only.clone()));
        assert_eq!(
            policy_of(&json!({ "sandboxPolicy": read_only })),
            Some(read_only.clone())
        );
        let both = json!({ "sandbox": read_only, "sandboxPolicy": { "type": "dangerFullAccess" } });
        assert_eq!(policy_of(&both), Some(read_only));
        assert_eq!(policy_of(&json!({ "model": "gpt-test" })), None);
        assert_eq!(policy_of(&Value::Null), None);
    }

    #[test]
    fn only_a_sandbox_that_codex_makes_itself_is_probed() {
        for (policy, probed) in [
            (json!({ "type": "readOnly" }), true),
            (json!({ "type": "workspaceWrite", "writableRoots": [] }), true),
            (json!({ "type": "dangerFullAccess" }), false),
            (json!({ "type": "externalSandbox" }), false),
            (json!({ "type": "somethingNew" }), false),
            (json!({}), false),
            (Value::Null, false),
        ] {
            assert_eq!(needs_probe(&policy), probed, "{policy}");
        }
        for (mode, sandbox) in [
            (Some("read-only"), Some("read-only")),
            (Some("plan"), Some("read-only")),
            (Some("workspace-write"), Some("workspace-write")),
            (Some("agent"), Some("workspace-write")),
            (Some("agent-full-access"), None),
            (Some("full-access"), None),
            (Some("something-new"), None),
            (None, None),
        ] {
            assert_eq!(sandbox_mode_of(mode), sandbox, "{mode:?}");
        }
    }

    #[test]
    fn what_bubblewrap_says_when_the_machine_keeps_it_from_starting_is_a_bwrap_problem() {
        for stderr in [
            "bwrap: loopback: Failed RTM_NEWADDR: Operation not permitted",
            "bwrap: loopback: Failed RTM_NEWLINK: Invalid argument",
            "bwrap: setting up uid map: Permission denied",
            "bwrap: No permissions to create a new namespace, likely because the kernel does not allow it.",
            "bwrap: Creating new namespace failed: Resource temporarily unavailable",
            "Failed to execute bwrap: gone",
            "failed to spawn bwrap: gone",
            "bwrap: Can't mount proc on /newroot/proc: Operation not permitted",
            "bwrap: Can't bind mount /oldroot/x on /newroot/x: Invalid argument",
            "bwrap: pivot_root: Function not implemented",
            "a warning first\nBWRAP: prctl: PERMISSION DENIED\n",
        ] {
            assert_eq!(kind(stderr), Some(SandboxProblemKind::Bwrap), "{stderr}");
        }
    }

    // What bubblewrap would say is in it too: it is Codex's setup, which AppArmor's settings do not help.
    #[test]
    fn what_codex_says_when_it_cannot_make_bubblewraps_command_is_a_setup_problem() {
        for stderr in [
            "error building bubblewrap command: /tmp/codex-1000 must have mode 0700",
            "Error Building Bubblewrap Command: bwrap: Permission denied",
        ] {
            assert_eq!(kind(stderr), Some(SandboxProblemKind::Setup), "{stderr}");
        }
    }

    #[test]
    fn a_command_that_ran_or_failed_of_something_else_is_no_problem_of_the_sandbox() {
        let denied = "bwrap: setting up uid map: Permission denied";
        assert_eq!(classify(0, denied), None);
        assert_eq!(Probed::of(0, denied), Probed::Works);
        for stderr in [
            "",
            "execvp /bin/true: No such file or directory",
            "bwrap: execvp /bin/true: No such file or directory",
            "bwrap: Can't chdir to /gone: No such file or directory",
            // Not on a line of bubblewrap's.
            "bwrap: a note\n/bin/true: Permission denied",
            "error: unexpected argument '--' found",
        ] {
            assert_eq!(classify(1, stderr), None, "{stderr}");
            assert_eq!(Probed::of(1, stderr), Probed::Unknown, "{stderr}");
        }
    }

    #[test]
    fn a_command_or_folder_that_bubblewrap_may_not_use_is_no_problem_of_the_sandbox() {
        for stderr in [
            "bwrap: execvp /bin/true: Permission denied",
            "bwrap: Can't chdir to /work: Permission denied",
        ] {
            assert_eq!(classify(1, stderr), None, "{stderr}");
            assert_eq!(Probed::of(1, stderr), Probed::Unknown, "{stderr}");
        }
        // Another line may still say that the sandbox failed.
        let both = "bwrap: Can't chdir to /work: Permission denied\nbwrap: setting up uid map: Permission denied";
        assert_eq!(kind(both), Some(SandboxProblemKind::Bwrap));
    }

    #[test]
    fn the_detail_of_a_problem_is_its_stderr_without_empty_lines_clipped() {
        let p = classify(1, "\n  bwrap: setting up uid map: Permission denied  \n\n  more \n").unwrap();
        assert_eq!(
            p.detail.as_deref(),
            Some("bwrap: setting up uid map: Permission denied\nmore")
        );
        let long = format!("bwrap: setting up uid map: {}", "x".repeat(1000));
        let detail = classify(1, &long).unwrap().detail.unwrap();
        assert!(detail.starts_with(&long[..MAX_DETAIL_CHARS]), "{detail}");
        assert!(!detail.contains(&"x".repeat(MAX_DETAIL_CHARS)), "{detail}");
    }

    #[test]
    fn what_tells_nothing_of_the_sandbox_leaves_the_problem_as_it_was() {
        let fails = Probed::of(1, "bwrap: setting up uid map: Permission denied");
        let mut problem = None;
        assert!(!Probed::Unknown.take_into("s", &mut problem));
        assert!(!Probed::Works.take_into("s", &mut problem));
        assert!(fails.clone().take_into("s", &mut problem));
        assert!(!fails.take_into("s", &mut problem));
        assert!(!Probed::Unknown.take_into("s", &mut problem));
        assert!(problem.is_some());
        assert!(Probed::Works.take_into("s", &mut problem));
        assert_eq!(problem, None);
    }
}
