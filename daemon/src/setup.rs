// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// Setting up gasho-daemon on a working server (setup.ts, node-path.ts): `doctor` checks what is in place, and
// `service print` writes the file that keeps the daemon running (a systemd user service on Linux, a launchd agent on
// macOS) with this machine's paths. On Linux, /bin/sh starts `current`'s gasho-daemon if it has one, else Node.js on
// the TypeScript gasho-daemon's lib/cli.js, so that a version that goes back by switching `current` starts as it is,
// whichever of the two it is (SERVICE_SCRIPT in install.rs). On macOS, launchd starts the copy of current's
// gasho-daemon, which does the same as it starts (copy_argv and copy_start in install.rs).
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::config::{NoNewUrl, NotFollowed};
use crate::install::{Layout, SERVICE_SCRIPT, TS_SERVICE_SCRIPT, cli_in, copy_argv, managed_argv, ts_package_in};
use crate::util::{Run, home_dir};

/// One line of `doctor`: ✓ in place, ! missing but only a feature is lost, ✗ the daemon cannot work.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Level {
    Ok,
    Warn,
    Fail,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub level: Level,
    pub name: String,
    pub detail: String,
    /// What to do about it.
    pub hint: Option<String>,
}

fn check(level: Level, name: &str, detail: impl Into<String>, hint: Option<String>) -> Check {
    Check {
        level,
        name: name.into(),
        detail: detail.into(),
        hint,
    }
}

/// "v24.1.0", "git version 2.43.0", "2.1.323 (Claude Code)" → [24, 1, 0] …
pub fn version_of(text: &str) -> Option<[u64; 3]> {
    let re = regex::Regex::new(r"(\d+)\.(\d+)(?:\.(\d+))?").expect("a pattern");
    let m = re.captures(text)?;
    let n = |i: usize| m.get(i).map_or(Some(0), |g| g.as_str().parse().ok());
    Some([n(1)?, n(2)?, n(3)?])
}

pub fn at_least(found: &[u64], min: &[u64]) -> bool {
    for (i, &b) in min.iter().enumerate() {
        let a = found.get(i).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    true
}

/// Runs a command to see what is installed: None when it is not installed; its output (stdout and stderr, trimmed)
/// when it ran, also when it failed (gh auth status fails when logged out), "error" when that is empty.
async fn probe(cmd: &str, args: &[&str]) -> Option<String> {
    let o = Run {
        timeout: Duration::from_secs(10),
        ..Run::default()
    };
    match crate::util::run_both(cmd, args, &o).await {
        Ok((out, err)) => Some(crate::js::trim(&format!("{out}{err}")).to_string()),
        Err(e) if e.not_found => None,
        Err(e) => {
            let said = crate::js::trim(&format!("{}{}", e.stdout, e.stderr)).to_string();
            Some(if said.is_empty() { "error".into() } else { said })
        }
    }
}

/// Whether something listens on `socket` (the daemon's hook server, so the daemon is running).
async fn listening(socket: &Path) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(2), gasho_os::ipc::LocalStream::connect(socket)).await,
        Ok(Ok(_))
    )
}

/// The status the Gasho server answers at its address with, or None when it cannot be reached in 5 s.
fn server_status(server: &str) -> Option<u16> {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)))
        .build()
        .new_agent();
    agent.get(server).call().ok().map(|r| r.status().as_u16())
}

/// The URL that `server` names as the Gasho server and gasho-daemon does not go to by itself (config::may_follow): this
/// machine is to be registered again. None while `server` opens the WebSocket, and when GASHO_HUB_URL names the
/// connection.
async fn elsewhere_check(server: &str, daemon: &str) -> Option<Check> {
    if std::env::var_os("GASHO_HUB_URL").is_some() {
        return None;
    }
    let asked = server.to_string();
    let found = tokio::task::spawn_blocking(move || crate::config::discover_hub(&asked)).await;
    let Ok(Err(NoNewUrl::NotFollowed { to, why })) = found else {
        return None;
    };
    if crate::hub_client::opens(server).await {
        return None;
    }
    let why = match why {
        NotFollowed::Invalid => "URL が正しくない",
        NotFollowed::UserName => "ユーザー名の入った URL",
        NotFollowed::OtherHost => "別のホスト",
        NotFollowed::Http => "https から http への変更",
    };
    Some(check(
        Level::Fail,
        "Gasho サーバー",
        format!("{server} は、Gasho サーバーの URL として {to} を案内していますが、自動では移りません（{why}）"),
        Some(format!(
            "Gasho サーバーの URL を確かめて、登録し直してください: {daemon} register --server <URL> --code <コード>"
        )),
    ))
}

/// The registration's http URL, which `register` and the log tell of too (config::http_notice).
fn http_check(server: &str) -> Option<Check> {
    crate::config::http_notice(server)?;
    Some(check(
        Level::Warn,
        "http の登録",
        format!("{server} との通信は暗号化されません"),
        Some("信頼できるネットワークの中だけで使ってください。持ち出すマシンは、Tailscale のアドレスか https の URL で登録し直してください".into()),
    ))
}

pub struct DoctorInput<'a> {
    pub claude_bin: &'a str,
    pub gh_bin: &'a str,
    pub hook_port: u16,
    /// The socket the hooks arrive on (hook_socket_of).
    pub hook_socket: &'a Path,
    /// What gasho-daemon says of itself on its control socket (daemon.status), when it runs.
    pub status: Option<&'a serde_json::Value>,
    pub settings_file: &'a Path,
    /// The service's file (service_file), for the Node.js it runs.
    pub service_file: Option<&'a Path>,
    /// How to type gasho-daemon here, for the hints (see install.rs).
    pub command: &'a str,
    /// The Node.js the plugins' daemon parts run on (and the service runs the TypeScript gasho-daemon with).
    pub node: &'a str,
    /// The terminal host beside this program.
    pub terminal_host: &'a Path,
    /// The program `hooks install` would write into the hooks now (lasting_program).
    pub hooks_program: &'a Path,
}

/// What gasho-daemon needs on this machine, and what each missing thing costs.
pub async fn doctor(o: &DoctorInput<'_>) -> Vec<Check> {
    let daemon = o.command;
    let mut checks = Vec::new();
    // Node.js runs only the plugins' daemon parts: without it, the rest works.
    let node_hint = || {
        Some("プラグインの daemon の部分を動かすのに使います（無いと、その部分だけが動きません）。Node.js 24 以上を入れてください".to_string())
    };
    match probe(o.node, &["--version"]).await.filter(|v| v != "error") {
        Some(v) => {
            let version = v.trim_start_matches('v').to_string();
            let found = version_of(&version).map_or(vec![0], |n| n.to_vec());
            checks.push(if at_least(&found, &[24]) {
                check(Level::Ok, "Node.js", version, None)
            } else {
                check(Level::Warn, "Node.js", version, node_hint())
            });
        }
        None => checks.push(check(Level::Warn, "Node.js", "見つかりません", node_hint())),
    }

    let file = crate::config::credentials_path();
    match crate::config::load_credentials(&file) {
        Err(_) => checks.push(check(
            Level::Fail,
            "登録",
            format!("{} がありません", file.display()),
            Some(format!(
                "Gasho サーバーで登録コードを出し、{daemon} register --server http://<Gasho サーバー>:7742 --code <コード>"
            )),
        )),
        Ok(creds) => {
            let name = if creds.name.is_empty() {
                gasho_os::machine::hostname()
            } else {
                creds.name.clone()
            };
            checks.push(check(
                Level::Ok,
                "登録",
                format!("「{name}」として {} に登録済み", creds.server),
                None,
            ));
            checks.extend(http_check(&creds.server));
            let server = creds.server.clone();
            let (status, elsewhere) = tokio::join!(
                tokio::task::spawn_blocking(move || server_status(&server)),
                elsewhere_check(&creds.server, daemon)
            );
            checks.push(elsewhere.unwrap_or_else(|| match status.ok().flatten() {
                None => check(
                    Level::Fail,
                    "Gasho サーバー",
                    format!("{} につながりません", creds.server),
                    Some("Gasho サーバーが動いているか、アドレスが合っているかを確かめてください".into()),
                ),
                Some(403) => check(
                    Level::Fail,
                    "Gasho サーバー",
                    "このマシンからの接続が許可されていません",
                    Some("Gasho サーバーの GASHO_ALLOW_NETS に、このマシンのネットワークを入れてください".into()),
                ),
                Some(_) => check(Level::Ok, "Gasho サーバー", "つながります", None),
            }));
        }
    }

    let claude = probe(o.claude_bin, &["--version"]).await.filter(|c| c != "error");
    checks.push(match claude {
        Some(c) => check(Level::Ok, "Claude Code", c.split('\n').next().unwrap_or(&c).to_string(), None),
        None => check(
            Level::Fail,
            "Claude Code",
            format!("{} が見つかりません", o.claude_bin),
            Some("Claude Code を入れて、端末で一度 claude を起動してログインしてください（パスが違うときは GASHO_CLAUDE_BIN）".into()),
        ),
    });

    let host_runs = crate::install::executable(o.terminal_host)
        && probe(&o.terminal_host.to_string_lossy(), &["--version"])
            .await
            .is_some_and(|v| v != "error");
    checks.push(if host_runs && crate::machine::terminal_works() {
        check(Level::Ok, "端末", "セッションの端末を作れます", None)
    } else {
        check(
            Level::Warn,
            "端末",
            "作れません",
            Some(format!(
                "Gasho からセッションを起動して指示を送るのに使います（ないと見るだけになります）。gasho-daemon と同じフォルダーに、動く gasho-terminal-host が要ります（{}）",
                o.terminal_host.display()
            )),
        )
    });

    let git = probe("git", &["--version"]).await;
    checks.push(match git {
        Some(g) => check(Level::Ok, "git", dotted(version_of(&g)), None),
        None => check(
            Level::Warn,
            "git",
            "ありません",
            Some("ブランチグラフに使います".into()),
        ),
    });

    let gh = probe(o.gh_bin, &["--version"]).await.filter(|g| g != "error");
    match gh {
        None => checks.push(check(
            Level::Warn,
            "GitHub CLI",
            "ありません",
            Some("GitHub プラグインの Issues と Pull requests と、新しいセッションの「GitHub から clone」に使います。gh を入れて gh auth login でログインしてください".into()),
        )),
        Some(gh) => {
            let auth = probe(o.gh_bin, &["auth", "status"]).await;
            let logged_in = auth.is_some_and(|a| a.to_lowercase().contains("logged in to"));
            checks.push(if logged_in {
                check(
                    Level::Ok,
                    "GitHub CLI",
                    format!("{}、ログイン済み", dotted(version_of(&gh))),
                    None,
                )
            } else {
                check(
                    Level::Warn,
                    "GitHub CLI",
                    "ログインしていません",
                    Some("GitHub プラグインの Issues と Pull requests と、新しいセッションの「GitHub から clone」に使います。gh auth login でログインしてください".into()),
                )
            });
        }
    }

    let settings = std::fs::read_to_string(o.settings_file).unwrap_or_default();
    checks.push(hooks_check(&settings, o.settings_file, o.hook_port, o.hooks_program));

    let answers = listening(o.hook_socket).await;
    checks.extend(daemon_checks(daemon, o.hook_port, o.hook_socket, answers, o.status));
    checks.push(chrome_host_check(&native_host_dirs(&home_dir())));
    let service = o.service_file.and_then(|f| std::fs::read_to_string(f).ok());
    if let Some(c) = service.and_then(|t| service_node_check(&t, daemon, &|n| stable_node(n, &realpath))) {
        checks.push(c);
    }
    checks
}

/// Whether gasho-daemon runs and the hooks reach it: `answers`, its hook socket takes connections; `status`, what it
/// says of itself on its control socket (daemon.status, with where it could not listen for the hooks).
fn daemon_checks(
    daemon: &str,
    port: u16,
    socket: &Path,
    answers: bool,
    status: Option<&serde_json::Value>,
) -> Vec<Check> {
    let said = |k: &str| status.and_then(|s| s[k].as_str());
    let socket = socket.display();
    let mut checks = vec![if answers {
        check(Level::Ok, "daemon", format!("動いています（{socket}）"), None)
    } else if status.is_some() {
        let why = said("hookSocketError").map_or(String::new(), |e| format!(": {e}"));
        check(
            Level::Warn,
            "daemon",
            format!("動いていますが、hook を受けられません（{socket}{why}）"),
            Some("通知と、Gasho からの権限の確認や質問への回答が使えません。gasho-daemon のログを見て、起動し直してください".into()),
        )
    } else {
        check(
            Level::Warn,
            "daemon",
            "動いていません",
            Some(format!(
                "{daemon} run で動かすか、常駐させてください（{daemon} service install）"
            )),
        )
    }];
    if let Some(e) = said("hookPortError") {
        checks.push(check(
            Level::Warn,
            "hooks の番号",
            format!("127.0.0.1:{port} が使えません（{e}）"),
            Some("前の版の gasho-daemon で始めたセッションの、質問と状態行だけが届きません（休止して再開すると届きます）。ほかの hook は届きます".into()),
        ));
    }
    checks
}

/// Whether the state folder, its accounts' folders and accounts.json are their owner's alone (4rtofl/Gasho.Epic#497):
/// gasho-daemon narrows them at each start, so what is still wide is what it could not narrow.
pub fn modes_check(state_dir: &Path) -> Check {
    let wide = crate::accounts::too_wide(state_dir);
    if wide.is_empty() {
        return check(
            Level::Ok,
            "アカウントの保護",
            "state のフォルダーとアカウントは持ち主だけが読めます",
            None,
        );
    }
    let listed: Vec<String> = wide
        .iter()
        .map(|w| format!("{}（{:o}）", w.path.display(), w.mode))
        .collect();
    let fixes: Vec<String> = wide
        .iter()
        .map(|w| format!("chmod {:o} '{}'", w.want, w.path.display()))
        .collect();
    check(
        Level::Warn,
        "アカウントの保護",
        format!("ほかの利用者も読めます: {}", listed.join("、")),
        Some(format!(
            "アカウントのログインが、このマシンのほかの利用者から読めます。持ち主で {} を流してください",
            fixes.join("; ")
        )),
    )
}

/// Whether Claude Code's settings (the text of `file`) send its hooks to the gasho-daemon of `port`, in the form that
/// reaches it (its socket), and by a program that is there: `program`, the one `hooks install` would write now. One
/// that is gone (a build removed, a clone moved) fails every hook, unseen.
pub fn hooks_check(settings: &str, file: &Path, port: u16, program: &Path) -> Check {
    use crate::hooks::{HookForm, installed_hook_events, relay_programs};
    let relayed = installed_hook_events(settings, port, HookForm::Command);
    let programs = relay_programs(settings, port);
    let again = || Some("hooks install をもう一度実行してください".to_string());
    let missing: Vec<&String> = programs.iter().filter(|p| !runnable(p)).collect();
    if !missing.is_empty() {
        let names: Vec<String> = missing
            .iter()
            .map(|p| if p.is_empty() { "（空）".into() } else { (*p).clone() })
            .collect();
        check(
            Level::Fail,
            "hooks",
            format!("動かすプログラムがありません（{}）", names.join("、")),
            Some("このままでは hook がすべて失敗し、権限の確認が Gasho に出ません。hooks install をもう一度実行してください".into()),
        )
    } else if let Some(other) = programs.iter().find(|p| Path::new(p) != program) {
        check(
            Level::Warn,
            "hooks",
            format!("{other} を動かします（今の gasho-daemon は {}）", program.display()),
            again(),
        )
    } else if relayed.is_empty() && !installed_hook_events(settings, port, HookForm::Http).is_empty() {
        check(
            Level::Warn,
            "hooks",
            "古い形（HTTP）です",
            Some("この形の hook は、gasho-daemon に届きません。hooks install をもう一度実行してください".into()),
        )
    } else if relayed.is_empty() {
        check(
            Level::Warn,
            "hooks",
            "入っていません",
            Some("通知（応答の完了、確認待ち）と、Gasho からの権限の確認への回答に使います。docs/daemon-setup.md の「通知を使う」を見てください".into()),
        )
    } else if !relayed.iter().any(|e| e == "PermissionRequest") {
        check(
            Level::Warn,
            "hooks",
            "PermissionRequest が入っていません",
            Some("Gasho から権限の確認に答えるのに使います。hooks install をもう一度実行してください".into()),
        )
    } else {
        check(Level::Ok, "hooks", format!("{} に入っています", file.display()), None)
    }
}

/// Whether a hook's command can run `program`: a path to a file that may be run, or a name found on PATH.
fn runnable(program: &str) -> bool {
    if program.is_empty() {
        return false;
    }
    if program.contains(std::path::is_separator) {
        return crate::install::executable(Path::new(program)) && Path::new(program).is_file();
    }
    crate::self_update::which(program).is_some()
}

fn dotted(v: Option<[u64; 3]>) -> String {
    v.map(|n| n.iter().map(u64::to_string).collect::<Vec<_>>().join("."))
        .unwrap_or_default()
}

/// The native messaging host through which the Claude extension in Chrome reaches Claude Code (Claude in Chrome).
pub const CHROME_HOST: &str = "com.anthropic.claude_code_browser_extension.json";

/// The folders of NativeMessagingHosts of the browsers Claude in Chrome works with, on this platform, by name.
pub fn native_host_dirs(home: &Path) -> Vec<(&'static str, PathBuf)> {
    native_host_dirs_on(home, std::env::consts::OS)
}

/// native_host_dirs on the system `os` names (std::env::consts::OS).
fn native_host_dirs_on(home: &Path, os: &str) -> Vec<(&'static str, PathBuf)> {
    let mac = |parts: &[&str]| {
        parts
            .iter()
            .fold(home.join("Library").join("Application Support"), |p, s| p.join(s))
            .join("NativeMessagingHosts")
    };
    let linux = |parts: &[&str]| {
        parts
            .iter()
            .fold(home.join(".config"), |p, s| p.join(s))
            .join("NativeMessagingHosts")
    };
    if os == "macos" {
        return vec![
            ("Chrome", mac(&["Google", "Chrome"])),
            ("Chromium", mac(&["Chromium"])),
            ("Edge", mac(&["Microsoft Edge"])),
            ("Brave", mac(&["BraveSoftware", "Brave-Browser"])),
        ];
    }
    if os == "linux" {
        return vec![
            ("Chrome", linux(&["google-chrome"])),
            ("Chromium", linux(&["chromium"])),
            ("Edge", linux(&["microsoft-edge"])),
            ("Brave", linux(&["BraveSoftware", "Brave-Browser"])),
        ];
    }
    Vec::new()
}

/// Whether a Chrome on this machine can reach Claude Code (Claude in Chrome): the native messaging host's file, which
/// Claude Code writes the first time it starts with --chrome, in one of the browsers' folders, and the program it
/// names. Without one, Claude in Chrome still reaches a Chrome on another computer whose Claude extension is signed in
/// to the same claude.ai account, so a missing one is no warning.
pub fn chrome_host_check(dirs: &[(&str, PathBuf)]) -> Check {
    let name = "Claude in Chrome";
    let why = "セッションが Chrome を操作して Web アプリを確かめるのに使います（gasho-daemon session fork --chrome）";
    if dirs.is_empty() {
        let platform = crate::install::machine();
        let platform = platform.split('-').next().unwrap_or("");
        return check(
            Level::Warn,
            name,
            format!("このマシン（{platform}）では確かめられません"),
            Some(why.into()),
        );
    }
    let (mut found, mut broken) = (Vec::new(), Vec::new());
    for (browser, dir) in dirs {
        let Ok(text) = std::fs::read_to_string(dir.join(CHROME_HOST)) else {
            continue;
        };
        let program = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| v.get("path").and_then(|p| p.as_str()).map(str::to_string));
        let runs = program.is_some_and(|p| crate::install::executable(Path::new(&p)));
        if runs {
            found.push(*browser);
        } else {
            broken.push(*browser);
        }
    }
    if !found.is_empty() {
        return check(
            Level::Ok,
            name,
            format!(
                "{} の native messaging host があります（拡張機能が入っているかは、ここからは確かめられません）",
                found.join("・")
            ),
            None,
        );
    }
    if !broken.is_empty() {
        return check(
            Level::Warn,
            name,
            format!(
                "{} の native messaging host が起動するプログラムがありません",
                broken.join("・")
            ),
            Some(format!(
                "{why}。端末で一度 claude --chrome を起動すると、作り直されます"
            )),
        );
    }
    check(
        Level::Ok,
        name,
        "このマシンの Chrome にはつながりません（native messaging host なし）。同じ claude.ai アカウントでサインインした、別のコンピューターの Chrome の拡張機能にはつながります",
        None,
    )
}

/// Whether the service's file runs Node.js from Homebrew's folder for one version, which `brew upgrade` removes; None
/// when the file names no Node.js. `service install` writes a path that stays.
pub fn service_node_check(text: &str, command: &str, stable: &dyn Fn(&str) -> String) -> Option<Check> {
    let node = service_node(text)?;
    if cellar_node(&node).is_none() {
        return Some(check(Level::Ok, "常駐の Node.js", node, None));
    }
    let better = stable(&node);
    let hint = if better == node {
        format!(
            "brew upgrade node で消えると、daemon が起動できなくなります。{command} service install をもう一度実行してください（版が変わっても変わらないパスにします）"
        )
    } else {
        format!(
            "brew upgrade node で消えると、daemon が起動できなくなります。{command} service install をもう一度実行すると、{better} にします"
        )
    };
    Some(check(
        Level::Warn,
        "常駐の Node.js",
        format!("Homebrew の版ごとのフォルダーです（{node}）"),
        Some(hint),
    ))
}

fn mark(level: Level) -> &'static str {
    match level {
        Level::Ok => "✓",
        Level::Warn => "!",
        Level::Fail => "✗",
    }
}

/// Columns a text takes in a terminal: CJK and other wide characters take two.
fn columns(s: &str) -> usize {
    s.chars().map(|c| if c as u32 > 0x2e7f { 2 } else { 1 }).sum()
}

pub fn format_checks(checks: &[Check], version: &str) -> String {
    let width = checks.iter().map(|c| columns(&c.name)).max().unwrap_or(0) + 2;
    let mut lines = vec![format!("gasho-daemon {version} のセットアップの確認"), String::new()];
    for c in checks {
        lines.push(format!(
            "{} {}{}{}",
            mark(c.level),
            c.name,
            " ".repeat(width - columns(&c.name)),
            c.detail
        ));
        if let Some(h) = &c.hint {
            lines.push(format!("    → {h}"));
        }
    }
    let fails = checks.iter().filter(|c| c.level == Level::Fail).count();
    let warns = checks.iter().filter(|c| c.level == Level::Warn).count();
    lines.push(String::new());
    lines.push(if fails > 0 {
        format!("✗ が {fails} 件あります。直してから daemon を動かしてください。")
    } else if warns > 0 {
        "daemon は動かせます。! の機能は、入れるまで使えません。".into()
    } else {
        "すべて揃っています。".into()
    });
    lines.join("\n")
}

// ---- keeping the daemon running ----

/// Where the daemon's own settings go (GASHO_HOOK_SECRET and the like); the daemon reads it when it starts.
pub const ENV_FILE: &str = "~/.config/gasho/daemon.env";

pub struct ServiceInput<'a> {
    /// The command that runs gasho-daemon, before "run" (see service_command in install.rs).
    pub argv: &'a [String],
    /// The folder it runs in.
    pub cwd: &'a str,
    /// PATH for the daemon: Node.js, Claude Code, gh and git must be found in it.
    pub path: &'a str,
    pub home: &'a str,
}

/// Folders npm puts first on PATH while it runs a command (npx, npm exec, npm run): the package's own bin folder in
/// npx's cache, node_modules/.bin of the folder it runs in and of each folder above it, and its node-gyp shim. They mean
/// nothing to a service, and npx's may be gone later.
fn added_by_npm(dir: &str) -> bool {
    let d = dir.strip_suffix('/').unwrap_or(dir);
    d == "node_modules/.bin"
        || d.ends_with("/node_modules/.bin")
        || dir.contains("/_npx/")
        || d.ends_with("/node-gyp-bin")
}

/// The PATH the service gets: Node.js's folder first (when there is one: Node.js is not needed but by the plugins),
/// then this shell's PATH (where claude and gh are found).
pub fn service_path(node: &str, env_path: Option<&str>) -> String {
    let node_dir = Path::new(node)
        .parent()
        .map(|d| d.to_string_lossy().into_owned())
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| ".".into());
    let node_dir = if Path::new(node).is_absolute() || node.contains('/') {
        Some(node_dir)
    } else {
        None
    };
    let mut dirs: Vec<String> = Vec::new();
    for d in node_dir
        .iter()
        .map(String::as_str)
        .chain(env_path.unwrap_or("").split(':').filter(|d| !added_by_npm(d)))
    {
        if !d.is_empty() && !dirs.iter().any(|x| x == d) {
            dirs.push(d.to_string());
        }
    }
    dirs.join(":")
}

fn systemd_quote(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%")
    )
}

/// ExecStart also expands "$NAME", and makes "$$" a "$" (SERVICE_SCRIPT has "$1" and the like).
fn exec_quote(s: &str) -> String {
    systemd_quote(s).replace('$', "$$")
}

/// A systemd user service (~/.config/systemd/user/gasho-daemon.service).
pub fn systemd_unit(o: &ServiceInput) -> String {
    let exec: Vec<String> = o.argv.iter().map(|a| exec_quote(a)).collect();
    format!(
        "[Unit]
Description=gasho-daemon (Gasho の working server)
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
WorkingDirectory={}
ExecStart={} run
Environment={}
# GASHO_HOOK_SECRET などは、ここではなく {ENV_FILE} に書く（gasho-daemon が起動するときに読む）
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
",
        o.cwd.replace('%', "%%"),
        exec.join(" "),
        systemd_quote(&format!("PATH={}", o.path))
    )
}

fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The label of the launchd agent.
pub const LAUNCHD_LABEL: &str = "local.gasho.daemon";

/// The name of the systemd user service.
pub const SYSTEMD_UNIT: &str = "gasho-daemon.service";

/// Where `service install` writes the service's file: on Windows, what gasho-daemon-service runs (service_json). None on
/// a system without systemd or launchd.
pub fn service_file(home: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        return Some(crate::install::layout_of().root.join("service.json"));
    }
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    service_file_on(home, std::env::consts::OS, xdg.as_deref())
}

/// service_file on the system `os` names (std::env::consts::OS), with XDG_CONFIG_HOME at `xdg_config`.
pub fn service_file_on(home: &Path, os: &str, xdg_config: Option<&str>) -> Option<PathBuf> {
    match os {
        "linux" => {
            let config = match xdg_config {
                Some(x) if !x.is_empty() => PathBuf::from(x),
                _ => home.join(".config"),
            };
            Some(config.join("systemd").join("user").join(SYSTEMD_UNIT))
        }
        "macos" => Some(
            home.join("Library")
                .join("LaunchAgents")
                .join(format!("{LAUNCHD_LABEL}.plist")),
        ),
        _ => None,
    }
}

/// What gasho-daemon-service runs on Windows (service/src/main.rs), and in which folder. No PATH: it has the user's, as
/// it is when they sign in.
pub fn service_json(argv: &[String], cwd: &Path) -> String {
    let argv: Vec<&str> = argv.iter().map(String::as_str).chain(["run"]).collect();
    let v = serde_json::json!({ "argv": argv, "cwd": cwd.to_string_lossy() });
    format!("{}\n", crate::js::stringify_pretty(&v))
}

/// How long launchd's agent may take to go after `launchctl bootout`, in steps of LAUNCHD_POLL_S seconds (10 s).
#[cfg(unix)]
pub const LAUNCHD_GONE_POLLS: u32 = 50;
#[cfg(unix)]
const LAUNCHD_POLL_S: f64 = 0.2;
/// How many quiet tries of `launchctl bootstrap`, a second apart, come before its last one (whose error is shown).
#[cfg(unix)]
pub const LAUNCHD_BOOTSTRAP_RETRIES: u32 = 5;

/// A command the service manager is given; one that may fail does so quietly.
#[cfg(unix)]
#[derive(Clone, Debug, PartialEq)]
pub struct ServiceStep {
    pub argv: Vec<String>,
    pub may_fail: bool,
}

#[cfg(unix)]
fn step(argv: &[&str], may_fail: bool) -> ServiceStep {
    ServiceStep {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        may_fail,
    }
}

/// The form of a service's file for `layout`: Copy starts the copy at the path that stays (what `gasho-daemon install`
/// writes on macOS) and Script runs SERVICE_SCRIPT on `current` (what it writes elsewhere, and wrote on macOS before),
/// which start a release of the Rust gasho-daemon and the TypeScript one alike; TsScript runs TS_SERVICE_SCRIPT on
/// current's package, as the TypeScript `service install` writes since 0.41.0, and Cli runs Node.js on current's
/// lib/cli.js, as it wrote before: neither starts a release of the Rust one. None: none of them (changed by hand, or
/// not managed). Current, on Windows, starts current's gasho-daemon as it is (service_json).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ServiceForm {
    Current,
    Copy,
    Script,
    TsScript,
    Cli,
}

pub fn service_form(text: &str, layout: &Layout) -> Option<ServiceForm> {
    let argv = service_argv(text)?;
    let at = |i: usize| argv.get(i).map(String::as_str);
    if argv == [copy_argv(layout), vec!["run".into()]].concat() {
        return Some(ServiceForm::Copy);
    }
    let binary = crate::install::binary_in(&layout.current);
    if cfg!(windows) && argv.len() == 2 && at(0) == Some(&*binary.to_string_lossy()) && at(1) == Some("run") {
        return Some(ServiceForm::Current);
    }
    let shell = at(0) == Some("/bin/sh") && at(1) == Some("-c");
    let current = layout.current.to_string_lossy().into_owned();
    if shell && at(2) == Some(SERVICE_SCRIPT) && at(5) == Some(&current) {
        return Some(ServiceForm::Script);
    }
    let package = ts_package_in(&layout.current).to_string_lossy().into_owned();
    if shell && at(2) == Some(TS_SERVICE_SCRIPT) && at(5) == Some(&package) {
        return Some(ServiceForm::TsScript);
    }
    let cli = cli_in(&layout.current).to_string_lossy().into_owned();
    if argv.len() == 3 && at(1) == Some(&cli) && at(2) == Some("run") {
        return Some(ServiceForm::Cli);
    }
    None
}

/// launchd's commands that replace a loaded agent with the one in `file`: bootout (it may fail: the agent was not
/// loaded yet), then wait until launchd has let the agent go, then bootstrap. bootout can return while the old agent is
/// still being stopped, and a bootstrap then fails with "Bootstrap failed: 5: Input/output error". The wait ends when
/// `launchctl print` no longer finds the agent, or after LAUNCHD_GONE_POLLS; bootstrap is tried again a second later
/// when it fails anyway, quietly but for the last try. The scripts get their values as arguments, never quoted into
/// them.
#[cfg(unix)]
pub fn launchd_replace_commands(label: &str, file: &str, uid: u32) -> Vec<ServiceStep> {
    let domain = format!("gui/{uid}");
    let target = format!("{domain}/{label}");
    let wait = format!(
        r#"i=0; while launchctl print "$1" >/dev/null 2>&1; do i=$((i+1)); [ "$i" -ge {LAUNCHD_GONE_POLLS} ] && exit 0; sleep {LAUNCHD_POLL_S}; done"#
    );
    let bootstrap = format!(
        r#"n=0; until launchctl bootstrap "$1" "$2" 2>/dev/null; do n=$((n+1)); sleep 1; if [ "$n" -ge {LAUNCHD_BOOTSTRAP_RETRIES} ]; then exec launchctl bootstrap "$1" "$2"; fi; done"#
    );
    vec![
        step(&["launchctl", "bootout", &target], true),
        step(&["/bin/sh", "-c", &wait, "sh", &target], true),
        step(&["/bin/sh", "-c", &bootstrap, "sh", &domain, file], false),
    ]
}

/// The commands that make the service manager read the service's file again and start the daemon with it (stopping
/// the one it runs now).
#[cfg(unix)]
pub fn activate_commands(file: &str, uid: u32) -> Vec<ServiceStep> {
    activate_commands_on(std::env::consts::OS, file, uid)
}

/// activate_commands on the system `os` names (std::env::consts::OS): launchd on macOS, systemd elsewhere.
#[cfg(unix)]
pub fn activate_commands_on(os: &str, file: &str, uid: u32) -> Vec<ServiceStep> {
    if os == "macos" {
        return launchd_replace_commands(LAUNCHD_LABEL, file, uid);
    }
    let unit = SYSTEMD_UNIT.trim_end_matches(".service");
    vec![
        step(&["systemctl", "--user", "daemon-reload"], false),
        step(&["systemctl", "--user", "enable", unit], false),
        step(&["systemctl", "--user", "restart", unit], false),
    ]
}

/// A launchd agent (~/Library/LaunchAgents/local.gasho.daemon.plist).
pub fn launchd_plist(o: &ServiceInput) -> String {
    let log = Path::new(o.home).join("Library/Logs/gasho-daemon.log");
    let log = xml(&log.to_string_lossy());
    let args: Vec<String> = o
        .argv
        .iter()
        .map(String::as_str)
        .chain(["run"])
        .map(|a| format!("    <string>{}</string>", xml(a)))
        .collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
{}
  </array>
  <key>WorkingDirectory</key>
  <string>{}</string>
  <key>EnvironmentVariables</key>
  <dict>
    <key>PATH</key>
    <string>{}</string>
  </dict>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>ThrottleInterval</key>
  <integer>5</integer>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        args.join("\n"),
        xml(o.cwd),
        xml(o.path)
    )
}

// ---- the Node.js the service's file names (node-path.ts) ----
//
// process.execPath is the real file, and Homebrew keeps that under a folder named for its version
// (/opt/homebrew/Cellar/node/26.13.0_1/bin/node), which `brew upgrade` and `brew cleanup` remove; the service could not
// start any more. Homebrew's links to it keep their names across versions, so the service names one of them instead. A
// Node.js put in by hand stays until its owner removes it, so its path is kept as it is.

/// Homebrew's folder of a version of its node formula: the prefix it is under, and the formula (node, node@24).
pub fn cellar_node(node: &str) -> Option<(String, String)> {
    let re = regex::Regex::new(r"^(.*)/Cellar/(node(?:@[^/]+)?)/[^/]+/bin/node$").expect("a pattern");
    let m = re.captures(node)?;
    let prefix = m.get(1).map_or("", |g| g.as_str());
    Some((
        if prefix.is_empty() { "/".into() } else { prefix.into() },
        m[2].to_string(),
    ))
}

pub fn realpath(file: &str) -> Option<String> {
    gasho_os::fs::real_path(file)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

/// A path to `node` that stays the same across Homebrew's versions and leads to the same file: the formula's link in
/// opt (there for keg-only formulas such as node@24 too), then the one in bin. Any other path, or one whose links lead
/// elsewhere (another formula linked in bin), is kept as it is.
pub fn stable_node(node: &str, realpath: &dyn Fn(&str) -> Option<String>) -> String {
    let Some((prefix, formula)) = cellar_node(node) else {
        return node.into();
    };
    let Some(target) = realpath(node) else {
        return node.into();
    };
    let base = if prefix == "/" { String::new() } else { prefix };
    for link in [format!("{base}/opt/{formula}/bin/node"), format!("{base}/bin/node")] {
        if realpath(&link).as_deref() == Some(target.as_str()) {
            return link;
        }
    }
    node.into()
}

fn unescape_xml(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The command a service's file runs: the words of systemd's ExecStart, launchd's ProgramArguments, or service_json's.
pub fn service_argv(text: &str) -> Option<Vec<String>> {
    if text.starts_with('{') {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        return v["argv"]
            .as_array()?
            .iter()
            .map(|a| a.as_str().map(String::from))
            .collect();
    }
    let exec = regex::Regex::new(r"(?m)^ExecStart=(.*)$").expect("a pattern");
    if let Some(m) = exec.captures(text) {
        let word = regex::Regex::new(r#""((?:[^"\\]|\\.)*)"|(\S+)"#).expect("a pattern");
        let escaped = regex::Regex::new(r"\\(.)").expect("a pattern");
        return Some(
            word.captures_iter(&m[1])
                .map(|w| match w.get(1) {
                    Some(q) => escaped
                        .replace_all(q.as_str(), "$1")
                        .replace("%%", "%")
                        .replace("$$", "$"),
                    None => w[2].to_string(),
                })
                .collect(),
        );
    }
    let plist = regex::Regex::new(r"<key>ProgramArguments</key>\s*<array>([\s\S]*?)</array>").expect("a pattern");
    let m = plist.captures(text)?;
    let string = regex::Regex::new(r"<string>([^<]*)</string>").expect("a pattern");
    Some(string.captures_iter(&m[1]).map(|s| unescape_xml(&s[1])).collect())
}

/// The Node.js a service's file runs: the one SERVICE_SCRIPT (or TS_SERVICE_SCRIPT) is given (install.rs), or the
/// first word of the command; None when that is gasho-daemon itself (the copy launchd starts, or one built from a
/// clone), which names no Node.js.
pub fn service_node(text: &str) -> Option<String> {
    let argv = service_argv(text)?;
    if argv.first().map(String::as_str) == Some("/bin/sh")
        && argv.get(1).map(String::as_str) == Some("-c")
        && argv
            .get(2)
            .is_some_and(|s| s == SERVICE_SCRIPT || s == TS_SERVICE_SCRIPT)
    {
        return argv.get(4).cloned();
    }
    argv.into_iter().next().filter(|p| {
        Path::new(p)
            .file_name()
            .is_none_or(|n| n != crate::install::PROGRAM && *n != *gasho_os::fs::program_file(crate::install::PROGRAM))
    })
}

/// The value of `key` in a launchd agent: the <string> after <key>key</key> (the first one).
fn plist_string(text: &str, key: &str) -> Option<String> {
    let re = regex::Regex::new(&format!(
        r"<key>{}</key>\s*<string>([^<]*)</string>",
        regex::escape(key)
    ))
    .expect("a pattern");
    re.captures(text).map(|m| unescape_xml(&m[1]))
}

/// A launchd agent of the form before on macOS (SERVICE_SCRIPT on `current`), as `service install` wrote it, with the
/// same PATH, folders and Node.js but for what launchd starts: the copy (copy_argv). Only when the whole file is what
/// `service install` wrote with them, so that nothing put in by hand (HTTPS_PROXY, another key) is lost; None
/// otherwise, and for a systemd unit.
pub fn copy_plist_of(text: &str, layout: &Layout) -> Option<String> {
    if service_form(text, layout)? != ServiceForm::Script {
        return None;
    }
    let node = service_node(text)?;
    let home = plist_string(text, "WorkingDirectory")?;
    let path = plist_string(text, "PATH")?;
    let input = |argv: &[String]| {
        launchd_plist(&ServiceInput {
            argv,
            cwd: &home,
            path: &path,
            home: &home,
        })
    };
    (input(&managed_argv(&node, layout)) == text).then(|| input(&copy_argv(layout)))
}

#[cfg(all(test, unix))]
mod tests;
