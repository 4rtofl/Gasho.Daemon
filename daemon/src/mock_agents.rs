// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Mock agents (4rtofl/Gasho.Daemon#197): with GASHO_MOCK_AGENTS=1 (or `run --mock-agents`), gasho-daemon runs mocks of
// Claude Code's, Codex's and Antigravity's CLIs in place of the real ones, to try the conversation's screens without
// calling an AI, without logins and without the network. The mocks are this program itself (`gasho-daemon mock-agent
// claude|codex|agy …`): each speaks what gasho-daemon reads of the real CLI (a terminal and Claude Code's folder, the
// app-server's WebSocket, ACP), so the daemon's own code for each agent runs as with the real ones; nothing of it
// changes for the mocks. They answer by the scenarios of mock_agents/scenarios/ (mock_agents/scenario.rs), which "/"
// lists in each agent.
//
// What is turned on writes only under mock-agents/ in the state folder: the commands gasho-daemon runs for the agents
// (bin/), Claude Code's folder (claude/, where the hooks are put), Codex's (codex/), Antigravity's (agy/) and agy's
// hooks file. At each start the sample conversations are put back there, one of each agent, with the same ids, for
// the sample folder (GASHO_MOCK_AGENTS_FOLDER, else the home folder), where they are listed as past conversations.
pub mod agy;
pub mod claude;
pub mod codex;
pub mod scenario;

use std::path::{Path, PathBuf};

use crate::config::DaemonConfig;

/// Where the mocks find their folder: the commands in bin/ set it.
pub const HOME_ENV: &str = "GASHO_MOCK_HOME";
pub const ENABLE_ENV: &str = "GASHO_MOCK_AGENTS";
pub const FOLDER_ENV: &str = "GASHO_MOCK_AGENTS_FOLDER";
pub const ENABLE_FLAG: &str = "--mock-agents";

/// The ids of the sample conversations, the same at each start.
pub const SAMPLE_CLAUDE: &str = "00000000-0000-4000-8000-00000000c1a0";
pub const SAMPLE_CODEX: &str = "00000000-0000-4000-8000-00000000c0de";
pub const SAMPLE_AGY: &str = "00000000-0000-4000-8000-0000000000a9";

/// Whether the mocks are turned on: GASHO_MOCK_AGENTS (1, true, on or yes), or `--mock-agents` among `args`.
pub fn enabled(env: Option<&str>, args: &[String]) -> bool {
    let on = env.is_some_and(|v| matches!(v.trim().to_lowercase().as_str(), "1" | "true" | "on" | "yes"));
    on || args.iter().any(|a| a == ENABLE_FLAG)
}

/// The mocks' folder, as the commands in bin/ give it.
pub fn mock_home() -> Option<PathBuf> {
    std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// `gasho-daemon mock-agent <agent> …`.
pub fn main(args: &[String]) -> i32 {
    let rest = args.get(1..).unwrap_or_default();
    match args.first().map(String::as_str) {
        Some("claude") => claude::main(rest),
        Some("codex") => codex::main(rest),
        Some("agy") => agy::main(rest),
        Some("qwen") => agy::qwen_main(rest),
        _ => {
            eprintln!("usage: gasho-daemon mock-agent claude|codex|agy|qwen …");
            2
        }
    }
}

/// `s` in single quotes, for /bin/sh.
fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// The command that runs the mock `agent` with this program, its folder set.
fn command_text(program: &Path, home: &Path, agent: &str) -> String {
    format!(
        "#!/bin/sh\n# Written by gasho-daemon for its mock agents (GASHO_MOCK_AGENTS); written again at each start.\n{HOME_ENV}={}\nexport {HOME_ENV}\nexec {} mock-agent {agent} \"$@\"\n",
        quoted(&home.to_string_lossy()),
        quoted(&program.to_string_lossy())
    )
}

fn write_file(file: &Path, text: &str) -> Result<(), String> {
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    std::fs::write(file, text).map_err(|e| format!("{}: {e}", file.display()))
}

/// Turns the mocks on for `cfg`: writes the commands that run them, points the agents' programs and Claude Code's
/// folder at them, puts gasho-daemon's hooks into the mocks' Claude Code settings, and puts the sample conversations
/// back for `folder`. `program` is this gasho-daemon, as the commands and the hooks run it.
pub fn prepare(cfg: &mut DaemonConfig, program: &Path, folder: &str) -> Result<PathBuf, String> {
    let home = cfg.state_dir.join("mock-agents");
    let bin = home.join("bin");
    for agent in ["claude", "codex", "agy", "qwen"] {
        let file = bin.join(agent);
        write_file(&file, &command_text(program, &home, agent))?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("{}: {e}", file.display()))?;
    }
    let path = |p: PathBuf| p.to_string_lossy().into_owned();
    cfg.claude_bin = path(bin.join("claude"));
    cfg.codex_bin = path(bin.join("codex"));
    cfg.agy_bin = path(bin.join("agy"));
    cfg.qwen_bin = path(bin.join("qwen"));
    cfg.claude_dir = home.join("claude");
    // gasho-daemon watches it from its start.
    let sessions = cfg.claude_dir.join("sessions");
    std::fs::create_dir_all(&sessions).map_err(|e| format!("{}: {e}", sessions.display()))?;
    cfg.agy_hooks_file = home.join("agy-hooks.json");
    crate::hooks::install_hooks(&cfg.claude_dir.join("settings.json"), program, cfg.hook_port)?;
    // "/" lists the scenarios of Claude Code from its folder; Codex's and Antigravity's mocks answer with theirs.
    claude::write_commands(&cfg.claude_dir, scenario::all())?;
    put_samples(&home, folder)?;
    Ok(home)
}

/// Puts the sample conversations back in the mocks' folder `home`, for `folder`.
pub fn put_samples(home: &Path, folder: &str) -> Result<(), String> {
    use scenario::{Agent, sample_conversation};
    let now = crate::util::now_ms();
    claude::write_sample(&home.join("claude"), folder, SAMPLE_CLAUDE)?;
    codex::store_of(&home.join("codex")).save(&sample_conversation(SAMPLE_CODEX, folder, now, Agent::Codex))?;
    agy::store_in(home.join("agy")).save(&sample_conversation(SAMPLE_AGY, folder, now, Agent::Antigravity))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mocks_are_on_by_the_environment_or_the_flag_of_run_only() {
        assert!(enabled(Some("1"), &[]));
        assert!(enabled(Some(" TRUE "), &[]));
        assert!(enabled(None, &["run".into(), ENABLE_FLAG.into()]));
        assert!(!enabled(None, &["run".into()]));
        assert!(!enabled(Some("0"), &[]));
        assert!(!enabled(Some(""), &[]));
    }

    #[test]
    fn the_command_of_a_mock_runs_this_program_with_its_folder_quoted_for_the_shell() {
        let t = command_text(
            Path::new("/opt/it's/gasho-daemon"),
            Path::new("/s/mock-agents"),
            "codex",
        );
        assert!(t.starts_with("#!/bin/sh\n"));
        assert!(t.contains("GASHO_MOCK_HOME='/s/mock-agents'\nexport GASHO_MOCK_HOME\n"));
        assert!(t.ends_with("exec '/opt/it'\\''s/gasho-daemon' mock-agent codex \"$@\"\n"));
    }

    #[test]
    fn the_samples_are_put_back_in_place_with_the_same_ids_at_each_start() {
        let dir = tempfile::tempdir().unwrap();
        put_samples(dir.path(), "/w").unwrap();
        put_samples(dir.path(), "/w").unwrap();
        let codex = codex::store_of(&dir.path().join("codex")).all();
        assert_eq!(codex.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), [SAMPLE_CODEX]);
        let agy = agy::store_in(dir.path().join("agy")).all();
        assert_eq!(agy.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), [SAMPLE_AGY]);
        let projects = dir.path().join("claude").join("projects");
        let files: Vec<_> = std::fs::read_dir(projects.join(crate::history::project_dir_name("/w")))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, [format!("{SAMPLE_CLAUDE}.jsonl")]);
    }
}
