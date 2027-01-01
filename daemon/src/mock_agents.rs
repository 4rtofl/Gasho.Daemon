// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Mock agents (4rtofl/Gasho.Daemon#197): with GASHO_MOCK_AGENTS=1 (or `run --mock-agents`), gasho-daemon runs mocks of
// Claude Code's, Codex's and Antigravity's CLIs in place of the real ones, to try the conversation's screens without
// calling an AI, without logins and without the network. The mocks are this program itself (`gasho-daemon mock-agent
// claude|codex|agy …`): each speaks what gasho-daemon reads of the real CLI (a terminal and Claude Code's folder, the
// app-server's WebSocket, ACP), so the daemon's own code for each agent runs as with the real ones; nothing of it
// changes for the mocks, but one thing (take_older_page_error). They answer by the scenarios of mock_agents/scenarios/
// (mock_agents/scenario.rs), which "/" lists in each agent.
//
// The one thing: a read of an older page of a conversation that fails, once (/mock:older-page-error; 4rtofl/Gasho.Epic
// #1004). The daemon reads the older pages of Claude Code's from the same transcript as the latest, and keeps Codex's
// and Antigravity's once read: nothing a mock does makes the older page alone fail. With the mocks on, the daemon
// takes a mark the mock left in its folder, and fails that read; with the real agents, it does not look for one.
//
// Only main.rs and daemon/ (the daemon's core) reach the mocks. The code of the sessions, of the agents, of the accounts
// and of the rest does not use this module, or a mock would get into what the real agents do with the mocks off. The
// tests may use the mocks as their helpers.
//
// What is turned on writes only under mock-agents/ in the state folder: the commands gasho-daemon runs for the agents
// (bin/), Claude Code's folder (claude/, where the hooks are put), Codex's (codex/), Antigravity's (agy/, and agy-home/
// for its home folder), agy's hooks file, and the accounts saved while the mocks are on (accounts.json, accounts/),
// apart from the real ones. The mocks answer the logins of accounts (login.rs). At each start the sample conversations are put back there, one of each agent, with the same ids, for
// the sample folder (GASHO_MOCK_AGENTS_FOLDER, else the home folder), where they are listed as past conversations.
// The automations are kept there too (automations.json, …, reactions/), apart from the real ones, with the sample
// Reactions put back at each start (reactions.rs). Three mock Senjus are registered with the Gasho server, when it is
// on this machine, for the screen tools of the Beta feature senju (senju.rs); their registrations are kept in
// senju.json.
pub mod agy;
pub mod claude;
pub mod codex;
pub mod limits;
pub mod login;
pub mod monitor;
pub mod orchestration;
pub mod reactions;
pub mod scenario;
pub mod scheduled;
pub mod screen;
pub mod senju;

use std::path::{Path, PathBuf};

use crate::config::DaemonConfig;

/// Where the mocks find their folder: the commands in bin/ set it, with the sample folder (FOLDER_ENV) and how long the
/// mocks wait (DELAY_ENV). The sessions' environment has none of them (managed::clean_env).
pub const HOME_ENV: &str = "GASHO_MOCK_HOME";
pub const ENABLE_ENV: &str = "GASHO_MOCK_AGENTS";
pub const FOLDER_ENV: &str = "GASHO_MOCK_AGENTS_FOLDER";
pub const DELAY_ENV: &str = "GASHO_MOCK_AGENTS_DELAY_MS";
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

/// The sample folder: GASHO_MOCK_AGENTS_FOLDER, else the home folder.
pub fn sample_folder() -> String {
    std::env::var(FOLDER_ENV)
        .ok()
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| crate::util::home_dir().to_string_lossy().into_owned())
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

/// The command that runs the mock `agent` with this program, its folder, the sample folder `folder` and `delay`
/// (DELAY_ENV) set.
fn command_text(program: &Path, home: &Path, folder: &str, delay: Option<&str>, agent: &str) -> String {
    let delay = delay.map(|d| format!("export {DELAY_ENV}={}\n", quoted(d)));
    format!(
        "#!/bin/sh\n# Written by gasho-daemon for its mock agents (GASHO_MOCK_AGENTS); written again at each start.\n{HOME_ENV}={}\n{FOLDER_ENV}={}\nexport {HOME_ENV} {FOLDER_ENV}\n{}exec {} mock-agent {agent} \"$@\"\n",
        quoted(&home.to_string_lossy()),
        quoted(folder),
        delay.unwrap_or_default(),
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
/// back for `folder`. `program` is this gasho-daemon, as the commands and the hooks run it; `delay` is its DELAY_ENV.
pub fn prepare(cfg: &mut DaemonConfig, program: &Path, folder: &str, delay: Option<&str>) -> Result<PathBuf, String> {
    let home = cfg.state_dir.join("mock-agents");
    let bin = home.join("bin");
    for agent in ["claude", "codex", "agy", "qwen"] {
        let file = bin.join(agent);
        write_file(&file, &command_text(program, &home, folder, delay, agent))?;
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
    // The accounts and the accounts' "home" are the mocks' own: their folders link to "home"'s entries, which must not
    // be a real CLI's (login.rs).
    cfg.codex_home = Some(home.join("codex"));
    cfg.agy_home = home.join(login::AGY_HOME);
    cfg.accounts_dir = Some(home.clone());
    // The automations too: the samples run with the mocks only, and the real ones do not run with the mocks.
    cfg.automations_dir = Some(home.clone());
    cfg.reactions_dir = home.join("reactions");
    login::reset(&home)?;
    // gasho-daemon watches it from its start.
    let sessions = cfg.claude_dir.join("sessions");
    std::fs::create_dir_all(&sessions).map_err(|e| format!("{}: {e}", sessions.display()))?;
    cfg.agy_hooks_file = home.join("agy-hooks.json");
    cfg.mock_home = Some(home.clone());
    crate::hooks::install_hooks(&cfg.claude_dir.join("settings.json"), program, cfg.hook_port)?;
    // "/" lists the scenarios of Claude Code from its folder; Codex's and Antigravity's mocks answer with theirs.
    claude::write_commands(&cfg.claude_dir, scenario::all())?;
    put_samples(&home, folder)?;
    reactions::put_sample_reactions(&home, folder)?;
    // Beside managed.json, where gasho-daemon keeps them (launch.rs's Launched).
    scheduled::put_sample_messages(&cfg.state_dir.join("scheduled-messages.json"))?;
    Ok(home)
}

/// The marks of the sessions whose next read of an older page fails (fail_older_page), in the mocks' folder: a file
/// per session, with what the read fails with.
const OLDER_PAGE_ERRORS: &str = "older-page-errors";

/// Makes the next read of an older page of the session `session_id` fail with `message`, once: a mark in the mocks'
/// folder `home`, for take_older_page_error.
pub fn fail_older_page(home: &Path, session_id: &str, message: &str) -> Result<(), String> {
    write_file(&home.join(OLDER_PAGE_ERRORS).join(session_id), message)
}

/// What the read of an older page of the session `session_id` fails with: the mark fail_older_page left in the mocks'
/// folder `home`, taken away so that the next read goes through. None without one.
pub fn take_older_page_error(home: &Path, session_id: &str) -> Option<String> {
    let file = home.join(OLDER_PAGE_ERRORS).join(session_id);
    let message = std::fs::read_to_string(&file).ok()?;
    std::fs::remove_file(&file).ok()?;
    Some(message)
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
            "/w/見本",
            None,
            "codex",
        );
        assert!(t.starts_with("#!/bin/sh\n"));
        assert!(!t.contains(DELAY_ENV), "{t}");
        assert!(t.contains(
            "GASHO_MOCK_HOME='/s/mock-agents'\nGASHO_MOCK_AGENTS_FOLDER='/w/見本'\nexport GASHO_MOCK_HOME GASHO_MOCK_AGENTS_FOLDER\n"
        ));
        assert!(t.ends_with("exec '/opt/it'\\''s/gasho-daemon' mock-agent codex \"$@\"\n"));
    }

    fn config(dir: &Path) -> DaemonConfig {
        DaemonConfig {
            hub_url: "ws://127.0.0.1:1".into(),
            server: None,
            machine_id: "m".into(),
            token: "t".into(),
            direct: false,
            hook_port: 0,
            hook_secret: None,
            claude_dir: dir.join("home/.claude"),
            claude_bin: "claude".into(),
            codex_bin: "codex".into(),
            agy_bin: "agy".into(),
            qwen_bin: "qwen".into(),
            codex_acp_bin: "codex-acp".into(),
            agy_hooks_file: dir.join("home/.gemini/config/hooks.json"),
            agy_home: dir.join("home"),
            codex_home: None,
            accounts_dir: None,
            automations_dir: None,
            reactions_dir: dir.join("reactions"),
            poll_interval_ms: 60_000,
            state_dir: dir.join("state"),
            plugin_data_dir: dir.join("plugin-data"),
            plugin_cache_dir: dir.join("plugin-cache"),
            run_plugins: false,
            gh_bin: "gh".into(),
            attachments_dir: dir.join("attachments"),
            claude_tmp_dir: dir.join("claude-tmp"),
            hibernate_after_ms: None,
            mock_home: None,
        }
    }

    #[test]
    fn with_the_mocks_on_the_accounts_and_every_home_are_the_mocks_own_and_without_them_nothing_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        // Without the mocks: the accounts in the state folder, and the homes the person has.
        assert_eq!(cfg.accounts_state_dir(), dir.path().join("state"));
        assert_eq!(cfg.codex_home, None);
        assert_eq!(cfg.agy_home, dir.path().join("home"));
        // A logout of "home" before is forgotten at the start.
        let home = dir.path().join("state/mock-agents");
        std::fs::create_dir_all(home.join(login::LOGGED_OUT)).unwrap();
        std::fs::write(home.join(login::LOGGED_OUT).join("claude"), "").unwrap();
        let program = dir.path().join("gasho-daemon");
        assert_eq!(cfg.automations_state_dir(), dir.path().join("state"));
        assert_eq!(cfg.mock_home, None);
        assert_eq!(prepare(&mut cfg, &program, "/w", None).unwrap(), home);
        assert_eq!(cfg.mock_home.as_deref(), Some(home.as_path()));
        assert_eq!(cfg.accounts_state_dir(), home);
        // The automations are the mocks' own, with the sample Reactions.
        assert_eq!(cfg.automations_state_dir(), home);
        assert_eq!(cfg.reactions_dir, home.join("reactions"));
        let store = crate::automations::Store::load(&home);
        assert!(store.automations.iter().any(|a| a.draft == Some(true)));
        assert!(!dir.path().join("state").join("automations.json").exists());
        assert_eq!(cfg.claude_dir, home.join("claude"));
        assert_eq!(cfg.codex_home, Some(home.join("codex")));
        assert_eq!(cfg.agy_home, home.join(login::AGY_HOME));
        assert!(cfg.agy_home.join(".gemini/antigravity-cli").is_dir());
        assert!(!home.join(login::LOGGED_OUT).exists());
        // Nothing of the person's homes was made.
        assert!(!dir.path().join("home").exists());
    }

    // The sessions' environment is clean of them (managed::clean_env): /mock:reaction's folder comes from the command
    // (4rtofl/Gasho.Daemon#257), and so does how long the mocks wait (4rtofl/Gasho.Daemon#554).
    #[test]
    fn a_mock_started_with_a_clean_environment_has_the_sample_folder_and_the_delay_of_the_start() {
        // Alone: it runs what gasho-daemon itself writes in this process (4rtofl/Gasho.Epic#1711).
        if !crate::util::test_is_alone(
            module_path!(),
            "a_mock_started_with_a_clean_environment_has_the_sample_folder_and_the_delay_of_the_start",
        ) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = config(dir.path());
        // In place of this program: says what the mock would read.
        let program = dir.path().join("gasho-daemon");
        crate::util::write_program(
            &program,
            &format!("#!/bin/sh\nprintf '%s\\n' \"${HOME_ENV}\" \"${FOLDER_ENV}\" \"${DELAY_ENV}\" \"$*\"\n"),
        );
        let home = prepare(&mut cfg, &program, "/w/見本 's", Some("1200")).unwrap();
        let out = std::process::Command::new(&cfg.claude_bin)
            .arg("-p")
            .env_clear()
            .envs(crate::managed::clean_env(&[("PATH".into(), "/usr/bin:/bin".into())]))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("{}\n/w/見本 's\n1200\nmock-agent claude -p\n", home.display())
        );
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
