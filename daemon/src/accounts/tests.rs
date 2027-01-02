// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// The accounts with fakes of Claude Code's, Codex's and Antigravity's CLIs: never the real ones, whose login is the
// person's.
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::*;

/// Logging in again to an account that is listed (4rtofl/Gasho.Epic#1446).
mod again;
/// The rows of one account made one (4rtofl/Gasho.Epic#2156).
mod merge;
/// An accounts.json that cannot be read or written (4rtofl/Gasho.Epic#2265).
mod unread;

/// What `claude auth login` wrote to its terminal (Claude Code 2.1.339), with another URL.
const CLAUDE_LOGIN_OUTPUT: &str = "Opening browser to sign in\u{2026}\r\nIf the browser didn't open, visit:\r\n\u{1b}]8;;https://claude.ai/oauth/authorize?code=true&state=abc\u{7}\u{1b}[94mhttps://claude.ai/oauth/authorize?code=true&state=abc\u{1b}[39m\u{1b}]8;;\u{7}\r\nPaste code here if prompted > ";

/// What the fakes' login files hold besides the email address: a token, which nothing Gasho tells may hold.
const SECRET: &str = "sk-ant-oat01-GashoTestSecretToken";

/// A fake `claude`: `auth login` asks for a code until one starting with "good" logs it in (into .credentials.json,
/// with the email address it is given, and its account into .claude.json) or "fail" makes it fail; `auth status` and
/// `auth logout` use the same file, and `auth status` tells the plan in the file `plan` ("max" without it). The folder is
/// CLAUDE_CONFIG_DIR, or `home` without it. A code "id:<account>:<organization>:<token>" logs it in to that account of
/// same@example.com, with that token; `auth token` shows the login. While the folder `keychain` is in `dir`, the login is
/// kept there instead of .credentials.json, under a name made from the text of CLAUDE_CONFIG_DIR, as macOS's Keychain has it.
fn fake_claude(dir: &Path, home: &Path) -> String {
    let file = dir.join("claude");
    let prompt = CLAUDE_LOGIN_OUTPUT
        .replace('\u{1b}', "\\033")
        .replace('\u{7}', "\\007")
        .replace("\r\n", "\\r\\n")
        .replace('\u{2026}', "...")
        .replace("Paste code here if prompted > ", "")
        .replace('\'', "'\"'\"'");
    let script = format!(
        r#"#!/bin/sh
D="${{CLAUDE_CONFIG_DIR:-{home}}}"
C="$D/.credentials.json"
[ -d '{dir}/keychain' ] && C="{dir}/keychain/$(printf %s "${{CLAUDE_CONFIG_DIR-none}}" | cksum | cut -d' ' -f1)"
printf '%s %s|%s\n' "$1" "$2" "${{CLAUDE_CONFIG_DIR-none}}" >> '{log}'
case "$1 $2" in
"auth login")
  printf '{prompt}'
  while :; do
    printf 'Paste code here if prompted > '
    IFS= read -r code || exit 1
    code=$(printf %s "$code" | tr -d '\r')
    case "$code" in
      id:*) rest=${{code#id:}}; account=${{rest%%:*}}; rest=${{rest#*:}}
        printf '{{"email":"same@example.com","accessToken":"%s"}}' "${{rest#*:}}" > "$C"
        printf '{{"oauthAccount":{{"emailAddress":"same@example.com","accountUuid":"%s","organizationUuid":"%s","planDisplayName":"Ultra"}}}}' "$account" "${{rest%%:*}}" > "$D/.claude.json"
        exit 0;;
      good*) printf '{{"email":"%s","accessToken":"{secret}"}}' "$code@example.com" > "$C"
        printf '{{"oauthAccount":{{"emailAddress":"%s"}},"userID":"its own","hasSeenTasksHint":false}}' "$code@example.com" > "$D/.claude.json"
        chmod 600 "$D/.claude.json"; mkdir -p "$D/backups"; echo 'Login successful.'; exit 0;;
      fail) echo 'OAuth error: invalid_grant'; exit 1;;
      *) echo 'Invalid code';;
    esac
  done;;
"auth status")
  if [ -f "$C" ]; then
    email=$(sed 's/.*"email":"\([^"]*\)".*/\1/' "$C")
    plan=max; [ -f "$D/plan" ] && plan=$(cat "$D/plan")
    printf '{{"loggedIn":true,"email":"%s","subscriptionType":"%s"}}\n' "$email" "$plan"
  else
    printf '{{"loggedIn":false}}\n'; exit 1
  fi;;
"auth logout") rm -f "$C";;
"auth token") cat "$C";;
"--version ") echo '2.1.339 (Claude Code)';;
"-p --input-format")
  IFS= read -r line || exit 1
  case "$line" in *'"subtype":"initialize"'*) ;; *) exit 1;; esac
  name=$(basename "$D")
  pwd > "$D/models-cwd-$name"
  [ -f "$D/models-$name.jsonl" ] || exit 1
  cat "$D/models-$name.jsonl";;
esac
"#,
        home = home.display(),
        dir = dir.display(),
        log = dir.join("claude-calls.log").display(),
        secret = SECRET
    );
    crate::util::write_program(&file, &script);
    file.to_string_lossy().into_owned()
}

/// What the fake `claude` was asked, and the CLAUDE_CONFIG_DIR it was given ("none" without one): "auth login|/x".
fn claude_calls(t: &Setup) -> Vec<String> {
    std::fs::read_to_string(t.path("bin/claude-calls.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// A fake `codex`: its app-server on stdio answers initialize, account/read (auth.json with an email address),
/// account/rateLimits/read without params (the share used in the file `used`, no limits without it), and
/// a device code login, which ends once the file `approve` is in `dir` (writing a database of its own beside auth.json,
/// as Codex does); `logout` takes auth.json away. The login is what `approve` holds, when it holds something: with a
/// "user" and a "workspace", account/read names them (the workspace only to a client of the experimental API, as Codex
/// 0.170.0 does), and with "expired" it fails, as Codex's does once the login is refused.
fn fake_codex(dir: &Path, home: &Path) -> String {
    let file = dir.join("codex");
    let script = format!(
        r#"#!/bin/sh
H="${{CODEX_HOME:-{home}}}"
case "$1" in
--version) echo 'codex-cli 0.170.0';;
login) if [ -f "$H/auth.json" ]; then echo 'Logged in using ChatGPT'; else echo 'Not logged in' >&2; exit 1; fi;;
logout) rm -f "$H/auth.json";;
app-server)
  while IFS= read -r line; do
    id=$(printf '%s' "$line" | sed -n 's/^{{"id":\([0-9]*\),.*/\1/p')
    case "$line" in
      *'"method":"initialize"'*)
        case "$line" in *'"experimentalApi":true'*) X=1;; esac
        echo "{{\"id\":$id,\"result\":{{}}}}";;
      *'"method":"account/login/start"'*)
        echo "{{\"id\":$id,\"result\":{{\"type\":\"chatgptDeviceCode\",\"loginId\":\"L1\",\"verificationUrl\":\"https://auth.openai.com/codex/device\",\"userCode\":\"ABCD-1234\"}}}}"
        echo '{{"method":"account/login/completed","params":{{"loginId":"other","success":true,"error":null}}}}'
        ( while [ ! -f '{dir}/approve' ]; do sleep 0.05; done
          echo db > "$H/state_5.sqlite"
          echo '{{"email":"codex@example.com","tokens":{{"access_token":"{secret}"}}}}' > "$H/auth.json"
          [ -s '{dir}/approve' ] && cat '{dir}/approve' > "$H/auth.json"
          echo '{{"method":"account/login/completed","params":{{"loginId":"L1","success":true,"error":null}}}}' ) & ;;
      *'"method":"account/rateLimits/read","params":null'*)
        if [ -f "$H/used" ]; then
          echo "{{\"id\":$id,\"result\":{{\"rateLimits\":{{\"limitId\":\"codex\",\"primary\":{{\"usedPercent\":$(cat "$H/used")}},\"planType\":\"plus\"}}}}}}"
        else
          echo "{{\"id\":$id,\"result\":{{\"rateLimits\":{{\"primary\":null,\"secondary\":null}}}}}}"
        fi;;
      *'"method":"account/login/cancel"'*) echo "{{\"id\":$id,\"result\":{{\"status\":\"canceled\"}}}}";;
      *'"method":"account/read"'*)
        user=null; routing=
        if grep -q '"user"' "$H/auth.json" 2>/dev/null; then
          user=$(sed 's/.*"user":\("[^"]*"\).*/\1/' "$H/auth.json")
          workspace=$(sed 's/.*"workspace":\("[^"]*"\).*/\1/' "$H/auth.json")
          [ -n "$X" ] && routing="\"workspaceRouting\":{{\"chatgptAccountId\":$workspace,\"backendOrigin\":\"https://example.com\",\"accountRoutingOverride\":\"NO_CONSTRAINT\"}},"
        fi
        if grep -q expired "$H/auth.json" 2>/dev/null; then
          echo "{{\"id\":$id,\"error\":{{\"code\":-32603,\"message\":\"workspace routing discovery unauthorized (401)\"}}}}"
        elif [ -f "$H/auth.json" ]; then
          echo "{{\"id\":$id,\"result\":{{$routing\"account\":{{\"type\":\"chatgpt\",\"email\":\"codex@example.com\",\"planType\":\"plus\",\"workspaceName\":null}},\"userId\":$user,\"requiresOpenaiAuth\":true}}}}"
        else
          echo "{{\"id\":$id,\"result\":{{\"account\":null,\"userId\":null,\"requiresOpenaiAuth\":true}}}}"
        fi;;
      *) [ -n "$id" ] && echo "{{\"id\":$id,\"result\":{{}}}}";;
    esac
  done;;
esac
"#,
        home = home.display(),
        dir = dir.display(),
        secret = SECRET
    );
    crate::util::write_program(&file, &script);
    file.to_string_lossy().into_owned()
}

/// What `agy login --no-browser` wrote to its terminal (agy 1.5.30), with a shorter URL.
const AGY_LOGIN_OUTPUT: &str = "Open this URL in a browser to sign in with Google:\r\n\r\n  https://accounts.google.com/o/oauth2/auth?access_type=offline&code_challenge=abc&state=def\r\n\r\nPaste the authorization code (or full callback URL) and press Enter:\r\n";

/// A fake `agy`: `login --no-browser` shows the URL and takes one code, which logs it in when it starts with "good"
/// (into the login file under HOME, with cache/ and other entries beside it, as agy does) and else fails, as agy does;
/// `login --status` and `logout` use the same file. `logout` fails unless it is told to keep the login in the file
/// (as the real agy does where there is no keyring). Its HOME is that of an account's folder, or `home`.
fn fake_agy(dir: &Path, home: &Path, accounts: &Path) -> String {
    let file = dir.join("agy");
    let script = format!(
        r#"#!/bin/sh
case "$HOME" in '{accounts}'/*) H="$HOME";; *) H='{home}';; esac
T="$H/.gemini/antigravity-cli/antigravity-oauth-token"
printf '%s %s|%s|%s\n' "$1" "$2" "$H" "${{AGY_CLI_FORCE_FILE_TOKEN_STORAGE-none}}" >> '{log}'
case "$1 $2" in
"login --no-browser")
  printf '{prompt}'
  IFS= read -r code || {{ echo 'Error: login cancelled: no authorization code was entered'; exit 1; }}
  code=$(printf %s "$code" | tr -d '\r')
  case "$code" in
    good*) mkdir -p "$H/.gemini/antigravity-cli/cache" "$H/.gemini/antigravity-cli/log"
      printf '{{"email":"%s","token":"{secret}"}}' "$code@example.com" > "$T"
      echo '{{"onboardingComplete":true}}' > "$H/.gemini/antigravity-cli/cache/onboarding.json"
      echo id > "$H/.gemini/antigravity-cli/installation_id"; exit 0;;
    *) echo 'Error: token exchange failed: oauth2: "invalid_grant" "Bad Request"'; exit 1;;
  esac;;
"login --status")
  if [ -f "$T" ]; then
    echo "Signed in as $(sed 's/.*"email":"\([^"]*\)".*/\1/' "$T") (Google OAuth)."
  else
    echo "Error: not signed in; run 'agy login' to sign in" >&2; exit 1
  fi;;
"logout ")
  if [ -n "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" ]; then rm -f "$T"; echo 'Signed out.'
  else echo 'Error: failed to remove saved credentials: no keyring' >&2; exit 1; fi;;
"--version ") echo '1.5.30';;
esac
"#,
        accounts = accounts.display(),
        home = home.display(),
        log = dir.join("agy-calls.log").display(),
        prompt = AGY_LOGIN_OUTPUT,
        secret = SECRET
    );
    crate::util::write_program(&file, &script);
    file.to_string_lossy().into_owned()
}

/// What the fake `agy` was asked: "login --status|<its HOME>|<AGY_CLI_FORCE_FILE_TOKEN_STORAGE or none>".
fn agy_calls(t: &Setup) -> Vec<String> {
    std::fs::read_to_string(t.path("bin/agy-calls.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

struct Setup {
    dir: tempfile::TempDir,
    accounts: Arc<Accounts>,
    changes: Arc<AtomicUsize>,
}

impl Setup {
    fn new() -> Setup {
        let dir = tempfile::tempdir().unwrap();
        for d in [
            "state",
            "claude-home",
            "codex-home",
            "agy-home/.gemini/antigravity-cli/conversations",
            "bin",
        ] {
            std::fs::create_dir_all(dir.path().join(d)).unwrap();
        }
        // "home" of each is logged in, with the person's settings.
        let claude_home = dir.path().join("claude-home");
        std::fs::write(
            claude_home.join(".credentials.json"),
            format!(r#"{{"email":"home@example.com","accessToken":"{SECRET}"}}"#),
        )
        .unwrap();
        std::fs::write(claude_home.join("settings.json"), "{}").unwrap();
        std::fs::create_dir_all(claude_home.join("projects")).unwrap();
        let codex_home = dir.path().join("codex-home");
        std::fs::write(
            codex_home.join("auth.json"),
            format!(r#"{{"access_token":"{SECRET}"}}"#),
        )
        .unwrap();
        std::fs::write(codex_home.join("config.toml"), "").unwrap();
        // agy's "home" is the home folder: its login, its conversations, its settings, and the person's files.
        let agy_home = dir.path().join("agy-home");
        std::fs::write(
            agy_home.join(".gemini/antigravity-cli/antigravity-oauth-token"),
            format!(r#"{{"email":"agy-home@example.com","token":"{SECRET}"}}"#),
        )
        .unwrap();
        std::fs::create_dir_all(agy_home.join(".gemini/antigravity-cli/cache")).unwrap();
        std::fs::create_dir_all(agy_home.join(".gemini/config/skills")).unwrap();
        std::fs::write(agy_home.join(".gitconfig"), "[user]\n").unwrap();
        let s = Setup {
            accounts: Accounts::load(Setup::options(dir.path(), Arc::default())),
            changes: Arc::default(),
            dir,
        };
        Setup {
            accounts: Accounts::load(Setup::options(s.dir.path(), s.changes.clone())),
            ..s
        }
    }

    fn options(root: &Path, changes: Arc<AtomicUsize>) -> AccountsOptions {
        let bin = root.join("bin");
        AccountsOptions {
            state_dir: root.join("state"),
            claude_home: root.join("claude-home"),
            claude_json: root.join(".claude.json"),
            codex_home: Some(root.join("codex-home")),
            agy_home: root.join("agy-home"),
            claude_bin: fake_claude(&bin, &root.join("claude-home")),
            codex_bin: fake_codex(&bin, &root.join("codex-home")),
            agy_bin: fake_agy(&bin, &root.join("agy-home"), &root.join("state/accounts/antigravity")),
            codex_acp: None,
            changed: Arc::new(move || {
                changes.fetch_add(1, Ordering::SeqCst);
            }),
        }
    }

    fn reload(&self) -> Arc<Accounts> {
        Accounts::load(Setup::options(self.dir.path(), Arc::default()))
    }

    fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }

    fn listed(&self, agent: Agent) -> AgentAccounts {
        let m = self.accounts.machine(true, true, true);
        match agent {
            Agent::Claude => m.claude.unwrap(),
            Agent::Codex => m.codex.unwrap(),
            Agent::Antigravity => m.antigravity.unwrap(),
        }
    }
}

async fn until(what: &str, ms: u64, mut f: impl FnMut() -> bool) {
    let end = tokio::time::Instant::now() + Duration::from_millis(ms);
    while !f() {
        assert!(tokio::time::Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[test]
fn the_url_is_read_from_what_claude_auth_login_writes_without_its_escape_sequences() {
    assert_eq!(
        url_in(CLAUDE_LOGIN_OUTPUT).as_deref(),
        Some("https://claude.ai/oauth/authorize?code=true&state=abc")
    );
    assert_eq!(url_in("Opening browser to sign in…\r\n"), None);
    assert_eq!(url_in("visit: https://\r\n"), None);
    assert_eq!(
        without_escapes("\u{1b}[1mbold\u{1b}[0m \u{1b}]0;title\u{1b}\\x\r\n"),
        "bold x\n"
    );
}

#[test]
fn what_the_clis_say_of_an_account_keeps_only_its_login_email_address_and_plan() {
    assert_eq!(
        claude_state_of(
            r#"{"loggedIn":true,"authMethod":"claude.ai","email":"a@example.com","orgName":"x","subscriptionType":"max"}"#
        ),
        AccountState {
            status: AgentStatus::Available,
            email: Some("a@example.com".into()),
            plan: Some("max".into()),
        }
    );
    assert_eq!(
        claude_state_of(r#"{"loggedIn":false,"email":"a@example.com"}"#).status,
        AgentStatus::LoginRequired
    );
    assert_eq!(claude_state_of("oops").status, AgentStatus::Unknown);
    // What the Gasho server would not take is left out.
    let odd = claude_state_of(r#"{"loggedIn":true,"email":"not an address","subscriptionType":"Max Plan"}"#);
    assert_eq!((odd.email, odd.plan), (None, None));

    assert_eq!(
        codex_state_of(
            &json!({ "account": { "type": "chatgpt", "email": "c@example.com", "planType": "plus", "workspaceName": null } })
        ),
        AccountState {
            status: AgentStatus::Available,
            email: Some("c@example.com".into()),
            plan: Some("plus".into()),
        }
    );
    assert_eq!(
        codex_state_of(&json!({ "account": { "type": "apiKey" } })),
        AccountState {
            status: AgentStatus::Available,
            email: None,
            plan: None,
        }
    );
    assert_eq!(
        codex_state_of(&json!({ "account": null, "requiresOpenaiAuth": true })).status,
        AgentStatus::LoginRequired
    );
    assert_eq!(codex_state_of(&json!({})).status, AgentStatus::Unknown);
    assert_eq!(plan_of(Some("team_2")).as_deref(), Some("team_2"));
    assert_eq!(plan_of(Some("2x")), None);
    assert_eq!(plan_of(Some(&"a".repeat(33))), None);
}

#[test]
fn a_file_read_keeps_only_ids_of_folders_each_once_and_a_default_among_them() {
    let a = "0f8fad5b-d9cb-469f-a165-70867728950e";
    let saved: Saved = serde_json::from_value(json!({
        "claude": { "default": "../etc", "accounts": [a, a, "../etc", "home"] },
        "codex": { "default": a, "accounts": [] },
    }))
    .unwrap();
    let saved = saved.cleaned();
    assert_eq!(saved.claude.accounts, [a]);
    assert_eq!(saved.claude.default, HOME);
    assert_eq!(saved.codex.default, HOME);
    assert_eq!(serde_json::from_str::<Saved>("{}").unwrap(), Saved::default());
}

#[test]
fn an_accounts_folder_links_to_every_entry_of_home_but_its_own_login() {
    let dir = tempfile::tempdir().unwrap();
    let (home, acc) = (dir.path().join("home"), dir.path().join("acc"));
    std::fs::create_dir_all(home.join("projects")).unwrap();
    std::fs::write(home.join("settings.json"), "{}").unwrap();
    std::fs::write(home.join(".credentials.json"), "home's").unwrap();
    std::fs::create_dir_all(&acc).unwrap();
    std::fs::write(acc.join(".credentials.json"), "its own").unwrap();
    // Written by the CLI while logging in: it would hide home's.
    std::fs::create_dir_all(acc.join("projects/x")).unwrap();
    std::fs::write(acc.join(".claude.json"), "{}").unwrap();

    keep_only(&acc, &CLAUDE_OWN).unwrap();
    link_shared(&home, &acc, &CLAUDE_OWN).unwrap();
    assert_eq!(std::fs::read_link(acc.join("projects")).unwrap(), home.join("projects"));
    assert_eq!(
        std::fs::read_link(acc.join("settings.json")).unwrap(),
        home.join("settings.json")
    );
    assert_eq!(
        std::fs::read_to_string(acc.join(".credentials.json")).unwrap(),
        "its own"
    );
    assert!(acc.join(".claude.json").is_file());

    // An entry home gains is linked the next time; one it loses is unlinked.
    std::fs::create_dir_all(home.join("skills")).unwrap();
    std::fs::remove_file(home.join("settings.json")).unwrap();
    link_shared(&home, &acc, &CLAUDE_OWN).unwrap();
    assert_eq!(std::fs::read_link(acc.join("skills")).unwrap(), home.join("skills"));
    assert!(std::fs::symlink_metadata(acc.join("settings.json")).is_err());
    // home's own files are untouched.
    assert_eq!(
        std::fs::read_to_string(home.join(".credentials.json")).unwrap(),
        "home's"
    );
}

#[tokio::test]
async fn home_is_the_login_there_was_before_and_starts_without_a_folder_of_its_own() {
    let t = Setup::new();
    assert_eq!(t.accounts.default_id(Agent::Claude), HOME);
    // Claude Code's "home" is given no CLAUDE_CONFIG_DIR; Codex's keeps the CODEX_HOME gasho-daemon had.
    assert!(t.accounts.prepare(Agent::Claude, HOME).is_empty());
    assert_eq!(
        t.accounts.prepare(Agent::Codex, HOME),
        [(
            "CODEX_HOME".to_string(),
            t.path("codex-home").to_string_lossy().into_owned()
        )]
    );
    assert!(t.accounts.refresh(Agent::Claude).await);
    assert!(t.accounts.refresh(Agent::Codex).await);
    let claude = t.listed(Agent::Claude);
    assert_eq!(
        claude.accounts,
        [AgentAccount {
            api: None,
            cvp: Some(false),
            default: true,
            email: Some("home@example.com".into()),
            id: HOME.into(),
            model_catalog: None,
            plan: Some("max".into()),
            status: AgentStatus::Available,
        }]
    );
    assert_eq!(claude.login, None);
    assert_eq!(
        t.listed(Agent::Codex).accounts[0].email.as_deref(),
        Some("codex@example.com")
    );
    // Nothing changed: a refresh says so.
    assert!(!t.accounts.refresh(Agent::Claude).await);
}

// 4rtofl/Gasho.Epic#1122
#[tokio::test]
async fn a_claude_account_s_plan_is_the_name_its_claude_json_shows_and_pro_is_pro_whatever_it_shows() {
    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    let t = Setup::new();
    // An account added from Gasho, logged in, whose .claude.json shows Ultra: `claude auth status` says "max" of it.
    let dir = t.path("state/accounts/claude").join(ID);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".credentials.json"), r#"{"email":"ultra@example.com"}"#).unwrap();
    let shows = |file: &Path, name: &str| {
        std::fs::write(file, format!(r#"{{"oauthAccount":{{"planDisplayName":"{name}"}}}}"#)).unwrap()
    };
    shows(&dir.join(".claude.json"), "Ultra");
    std::fs::write(
        t.path("state/accounts.json"),
        format!(r#"{{"claude":{{"default":"home","accounts":["{ID}"]}}}}"#),
    )
    .unwrap();
    let accounts = t.reload();
    let plan = async |id: &str| {
        accounts.refresh(Agent::Claude).await;
        let listed = accounts.machine(true, false, false).claude.unwrap().accounts;
        listed.into_iter().find(|a| a.id == id).and_then(|a| a.plan)
    };
    assert_eq!(plan(ID).await.as_deref(), Some("ultra"));
    // "home" has no .claude.json: its plan is what `claude auth status` says.
    assert_eq!(plan(HOME).await.as_deref(), Some("max"));
    // A name that is not a plan as the Gasho server takes it leaves that too.
    shows(&t.path(".claude.json"), "Max 20x");
    assert_eq!(plan(HOME).await.as_deref(), Some("max"));
    // Pro is "pro" whatever .claude.json shows, and only Pro is: Fable is offered by it.
    std::fs::write(dir.join("plan"), "pro").unwrap();
    assert_eq!(plan(ID).await.as_deref(), Some("pro"));
    shows(&t.path(".claude.json"), "Pro");
    assert_eq!(plan(HOME).await.as_deref(), Some("max"));
}

#[tokio::test]
async fn a_claude_login_relays_the_url_and_the_code_saves_the_account_and_switching_changes_only_new_sessions() {
    let t = Setup::new();
    let login = t.accounts.login_start(Agent::Claude).await.unwrap();
    assert_eq!(login.url, "https://claude.ai/oauth/authorize?code=true&state=abc");
    assert!(login.needs_code);
    assert_eq!(login.user_code, None);
    assert_eq!(t.listed(Agent::Claude).login.as_ref(), Some(&login));
    assert_eq!(t.listed(Agent::Claude).accounts.len(), 1);

    // A code it does not take: it asks again, and the login goes on.
    let e = t.accounts.login_code(&login.login_id, "wrong").await.unwrap_err();
    assert!(e.contains("コードが通りませんでした"), "{e}");
    assert!(t.listed(Agent::Claude).login.unwrap().error.is_some());

    t.accounts.login_code(&login.login_id, "good1").await.unwrap();
    let listed = t.listed(Agent::Claude);
    assert_eq!(listed.login, None);
    assert_eq!(listed.accounts.len(), 2);
    let added = listed.accounts[1].clone();
    assert!(is_account_id(&added.id));
    assert_eq!(added.email.as_deref(), Some("good1@example.com"));
    assert_eq!((added.status, added.default), (AgentStatus::Available, false));

    // Its folder holds its own login, and links to the rest of home's.
    let dir = t.path("state/accounts/claude").join(&added.id);
    assert!(dir.join(".credentials.json").is_file());
    assert_eq!(
        std::fs::read_link(dir.join("projects")).unwrap(),
        t.path("claude-home/projects")
    );
    assert!(std::fs::symlink_metadata(dir.join("backups")).is_err());
    // Its folder, those above it and the state folder are the owner's alone; accounts.json is read and written by them.
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    for d in [
        &dir,
        &t.path("state/accounts/claude"),
        &t.path("state/accounts"),
        &t.path("state"),
    ] {
        assert_eq!(mode(d), 0o700, "{}", d.display());
    }
    // home's login is as it was.
    assert_eq!(
        std::fs::read_to_string(t.path("claude-home/.credentials.json")).unwrap(),
        format!(r#"{{"email":"home@example.com","accessToken":"{SECRET}"}}"#)
    );
    // Logging in and reading its state name the same CLAUDE_CONFIG_DIR, written the same way: on macOS, Claude Code
    // names the Keychain's item of the login after it, and would not find the login under another spelling.
    let named = dir.to_string_lossy().into_owned();
    let calls = claude_calls(&t);
    assert!(calls.contains(&format!("auth login|{named}")), "{calls:?}");
    assert!(calls.contains(&format!("auth status|{named}")), "{calls:?}");

    assert!(t.accounts.set_default(Agent::Claude, &added.id).await.unwrap());
    assert_eq!(mode(&t.path("state/accounts.json")), 0o600);
    assert!(!t.accounts.set_default(Agent::Claude, &added.id).await.unwrap());
    assert_eq!(
        t.accounts.prepare(Agent::Claude, &added.id),
        [("CLAUDE_CONFIG_DIR".to_string(), dir.to_string_lossy().into_owned())]
    );
    // Kept for the next start of gasho-daemon.
    let again = t.reload();
    assert_eq!(again.default_id(Agent::Claude), added.id);
    assert!(dir.is_dir());

    assert!(t.accounts.set_default(Agent::Claude, "nope").await.is_err());
}

#[tokio::test]
async fn logging_out_forgets_an_added_account_with_its_folder_and_home_stays_logged_out() {
    let t = Setup::new();
    let login = t.accounts.login_start(Agent::Claude).await.unwrap();
    t.accounts.login_code(&login.login_id, "good2").await.unwrap();
    let id = t.listed(Agent::Claude).accounts[1].id.clone();
    t.accounts.set_default(Agent::Claude, &id).await.unwrap();

    // The default logged out: home becomes the default.
    assert!(t.accounts.logout(Agent::Claude, &id).await.unwrap());
    assert_eq!(t.accounts.default_id(Agent::Claude), HOME);
    assert_eq!(t.listed(Agent::Claude).accounts.len(), 1);
    assert!(!t.path("state/accounts/claude").join(&id).exists());
    assert_eq!(t.reload().default_id(Agent::Claude), HOME);
    // Its links went with it, not what they point to.
    assert!(t.path("claude-home/projects").is_dir());
    // It was logged out with the CLAUDE_CONFIG_DIR it logged in with (its Keychain item on macOS goes with it).
    let dir = t.path("state/accounts/claude").join(&id).to_string_lossy().into_owned();
    let calls = claude_calls(&t);
    assert!(calls.contains(&format!("auth logout|{dir}")), "{calls:?}");

    assert!(!t.accounts.logout(Agent::Claude, HOME).await.unwrap());
    // home is never given a CLAUDE_CONFIG_DIR, also to log out: its Keychain item is the one it always had.
    assert_eq!(claude_calls(&t).last().map(String::as_str), Some("auth logout|none"));
    let home = &t.listed(Agent::Claude).accounts[0];
    assert_eq!((home.id.as_str(), home.status), (HOME, AgentStatus::LoginRequired));
    assert!(!t.path("claude-home/.credentials.json").exists());
    assert!(t.accounts.logout(Agent::Claude, "nope").await.is_err());
}

#[tokio::test]
async fn a_claude_login_that_fails_or_is_given_up_saves_nothing() {
    let t = Setup::new();
    let login = t.accounts.login_start(Agent::Claude).await.unwrap();
    let e = t.accounts.login_code(&login.login_id, "fail").await.unwrap_err();
    assert!(e.contains("もう一度ログインを始めて"), "{e}");
    // It stays listed with why, and takes no more codes.
    assert!(t.listed(Agent::Claude).login.unwrap().error.is_some());
    assert!(t.accounts.login_code(&login.login_id, "good").await.is_err());
    t.accounts.login_cancel(&login.login_id).unwrap();
    assert_eq!(t.listed(Agent::Claude).login, None);

    let login = t.accounts.login_start(Agent::Claude).await.unwrap();
    // Another login gives the one under way up.
    let next = t.accounts.login_start(Agent::Claude).await.unwrap();
    assert_ne!(login.login_id, next.login_id);
    assert!(t.accounts.login_code(&login.login_id, "good").await.is_err());
    t.accounts.login_cancel(&next.login_id).unwrap();
    assert!(t.accounts.login_cancel(&next.login_id).is_err());
    assert_eq!(t.listed(Agent::Claude).accounts.len(), 1);
    let left: Vec<_> = std::fs::read_dir(t.path("state/accounts/claude")).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[tokio::test]
async fn a_codex_login_gives_the_device_code_and_saves_the_account_once_codex_says_it_is_done() {
    let t = Setup::new();
    let login = t.accounts.login_start(Agent::Codex).await.unwrap();
    assert_eq!(login.url, "https://auth.openai.com/codex/device");
    assert_eq!(login.user_code.as_deref(), Some("ABCD-1234"));
    assert!(!login.needs_code);
    assert!(t.accounts.login_code(&login.login_id, "x").await.is_err());
    // The end of another login is not this one's.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(t.listed(Agent::Codex).login.is_some());

    std::fs::write(t.path("bin/approve"), "").unwrap();
    // Told once it is saved and the login is gone: the two change one after the other.
    until("the account saved", 10_000, || {
        let l = t.listed(Agent::Codex);
        l.accounts.len() == 2 && l.login.is_none()
    })
    .await;
    let listed = t.listed(Agent::Codex);
    assert_eq!(listed.login, None);
    let added = &listed.accounts[1];
    assert_eq!(added.email.as_deref(), Some("codex@example.com"));
    assert_eq!(added.plan.as_deref(), Some("plus"));
    let dir = t.path("state/accounts/codex").join(&added.id);
    assert!(dir.join("auth.json").is_file());
    // What the app-server wrote besides the login is home's again.
    assert!(std::fs::symlink_metadata(dir.join("state_5.sqlite")).is_err());
    assert_eq!(
        std::fs::read_link(dir.join("config.toml")).unwrap(),
        t.path("codex-home/config.toml")
    );

    t.accounts.set_default(Agent::Codex, &added.id).await.unwrap();
    assert_eq!(
        t.accounts.default_env(Agent::Codex),
        [("CODEX_HOME".to_string(), dir.to_string_lossy().into_owned())]
    );
    assert!(t.accounts.logout(Agent::Codex, &added.id).await.unwrap());
    assert!(!dir.exists());
    assert!(t.path("codex-home/auth.json").is_file());
}

#[tokio::test]
async fn a_codex_login_given_up_saves_nothing() {
    let t = Setup::new();
    let login = t.accounts.login_start(Agent::Codex).await.unwrap();
    t.accounts.login_cancel(&login.login_id).unwrap();
    assert_eq!(t.listed(Agent::Codex).login, None);
    std::fs::write(t.path("bin/approve"), "").unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(t.listed(Agent::Codex).accounts.len(), 1);
    assert!(t.changes.load(Ordering::SeqCst) >= 2);
}

#[tokio::test]
async fn the_folders_of_logins_gasho_daemon_stopped_during_are_taken_away_at_its_start() {
    let t = Setup::new();
    let stray = t.path("state/accounts/claude/0f8fad5b-d9cb-469f-a165-70867728950e");
    std::fs::create_dir_all(&stray).unwrap();
    let other = t.path("state/accounts/claude/keep-me");
    std::fs::create_dir_all(&other).unwrap();
    t.reload();
    assert!(!stray.exists());
    assert!(other.exists());
}

#[tokio::test]
async fn what_is_told_of_the_accounts_never_holds_what_their_login_files_hold() {
    let t = Setup::new();
    let mut told = Vec::new();
    let login = t.accounts.login_start(Agent::Claude).await.unwrap();
    told.push(serde_json::to_string(&login).unwrap());
    told.push(t.accounts.login_code(&login.login_id, "wrong").await.unwrap_err());
    t.accounts.login_code(&login.login_id, "good3").await.unwrap();
    let login = t.accounts.login_start(Agent::Codex).await.unwrap();
    told.push(serde_json::to_string(&login).unwrap());
    std::fs::write(t.path("bin/approve"), "").unwrap();
    until("the account saved", 10_000, || {
        t.listed(Agent::Codex).accounts.len() == 2
    })
    .await;
    t.accounts.refresh(Agent::Claude).await;
    t.accounts.refresh(Agent::Codex).await;
    let machine = t.accounts.machine(true, true, true);
    told.push(serde_json::to_string(&machine).unwrap());
    let claude = &machine.claude.unwrap().accounts[1];
    let codex = &machine.codex.unwrap().accounts[1];
    told.push(t.accounts.set_default(Agent::Claude, "nope").await.unwrap_err());
    told.push(std::fs::read_to_string(t.path("state/accounts.json")).unwrap());

    // The files hold it; what is told has their email addresses, not it.
    let own = t
        .path("state/accounts/claude")
        .join(&claude.id)
        .join(".credentials.json");
    assert!(std::fs::read_to_string(own).unwrap().contains(SECRET));
    let own = t.path("state/accounts/codex").join(&codex.id).join("auth.json");
    assert!(std::fs::read_to_string(own).unwrap().contains(SECRET));
    assert!(
        told[3].contains("good3@example.com") && told[3].contains("codex@example.com"),
        "{}",
        told[3]
    );
    for said in &told {
        assert!(!said.contains(SECRET) && !said.contains("accessToken"), "{said}");
    }
}

#[test]
fn what_a_login_s_cli_said_is_logged_without_the_code_typed_into_it_nor_the_url_s_query() {
    let typed = format!("{CLAUDE_LOGIN_OUTPUT}s3cret-c0de#st4te\r\n");
    assert_eq!(
        said(&typed, Some("s3cret-c0de#st4te")),
        "Paste code here if prompted > …"
    );
    // A short code, which does not look like one, all the same.
    assert_eq!(said("Paste code > abc\r\nabc", Some("abc")), "…");
    assert_eq!(said(CLAUDE_LOGIN_OUTPUT, None), "Paste code here if prompted >");
    assert_eq!(
        said("visit https://claude.ai/oauth/authorize?code=true&state=abc\r\n", None),
        "visit https://claude.ai/oauth/authorize?…"
    );
}

#[tokio::test]
async fn the_usage_limits_of_a_codex_account_are_read_with_its_own_codex_home() {
    let t = Setup::new();
    let id = "00000000-0000-4000-8000-000000000001";
    std::fs::write(
        t.path("state/accounts.json"),
        json!({ "codex": { "default": "home", "accounts": [id] } }).to_string(),
    )
    .unwrap();
    let other = t.path("state/accounts/codex").join(id);
    std::fs::create_dir_all(&other).unwrap();
    let accounts = t.reload();
    std::fs::write(t.path("codex-home/used"), "12").unwrap();
    std::fs::write(other.join("used"), "34").unwrap();

    let used = |r: Value| r["rateLimits"]["primary"]["usedPercent"].clone();
    assert_eq!(used(accounts.read_codex_limits(HOME).await.unwrap()), json!(12));
    assert_eq!(used(accounts.read_codex_limits(id).await.unwrap()), json!(34));
    std::fs::remove_file(other.join("used")).unwrap();
    assert_eq!(used(accounts.read_codex_limits(id).await.unwrap()), Value::Null);
    assert!(accounts.has(Agent::Codex, id));
    assert!(!accounts.has(Agent::Claude, id));
}

/// A key made up for the tests: no real one is ever used.
const API_KEY: &str = "sk-gasho-test-api-key-not-real";
const API_URL: &str = "https://api.example.com/anthropic";

fn api_conn(tokens: Option<u64>) -> ApiConn {
    ApiConn::checked("Local Qwen", API_URL, "qwen3-coder", tokens).unwrap()
}

/// What the person answered Claude Code at its first start with "home" (Claude Code 2.1.355).
fn first_start_answers() -> Value {
    json!({
        "hasCompletedOnboarding": true,
        "lastOnboardingVersion": "2.1.330",
        "hasCompletedClaudeInChromeOnboarding": true,
        "claudeInChromeDefaultEnabled": false,
        "hasSeenAutoModeEntryWarning": true,
        "hasSeenAutoModeOutsideReadPrompt": true,
        "hasSeenTasksHint": true,
        "lastReleaseNotesSeen": "2.1.355",
        "lastClawdEntranceVersion": "2.1.355",
        "autoUpdates": false,
        "autoUpdatesProtectedForNative": true,
        "installMethod": "native",
        "officialMarketplaceAutoInstallAttempted": true,
        "officialMarketplaceAutoInstalled": true,
        "opusProMigrationComplete": true,
        "hasUsedRemoteControl": true,
    })
}

/// `a` with the entries of `b`, which win.
fn with(a: &Value, b: &Value) -> Value {
    let mut all = a.as_object().unwrap().clone();
    all.extend(b.as_object().unwrap().clone());
    Value::Object(all)
}

/// Writes the .claude.json of "home": `answers`, and what is home's account's alone. Gives its text.
fn write_home_claude_json(t: &Setup, answers: &Value) -> String {
    let account = json!({
        "oauthAccount": { "emailAddress": "home@example.com" },
        "userID": "home's",
        "machineID": "home's",
        "projects": { "/home/me/x": { "hasTrustDialogAccepted": true } },
        "cachedGrowthBookFeatures": { "x": true },
        "numStartups": 12,
    });
    let text = with(answers, &account).to_string();
    std::fs::write(t.path(".claude.json"), &text).unwrap();
    text
}

fn json_of(file: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
}

/// An account of Claude Code saved before, whose .claude.json is `own`. Gives the accounts as gasho-daemon reads them
/// at its start, the account's id and its .claude.json.
fn account_saved_before(t: &Setup, own: &str) -> (Arc<Accounts>, &'static str, PathBuf) {
    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    let dir = t.path("state/accounts/claude").join(ID);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(".claude.json");
    std::fs::write(&file, own).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::write(
        t.path("state/accounts.json"),
        json!({ "claude": { "default": ID, "accounts": [ID] } }).to_string(),
    )
    .unwrap();
    (t.reload(), ID, file)
}

// 4rtofl/Gasho.Epic#1325: without them, its sessions stop at the screens of Claude Code's first start.
#[tokio::test]
async fn an_account_logged_in_gets_homes_answers_to_the_first_start_and_keeps_what_its_login_wrote() {
    let t = Setup::new();
    let home = write_home_claude_json(&t, &first_start_answers());
    let login = t.accounts.login_start(Agent::Claude).await.unwrap();
    t.accounts.login_code(&login.login_id, "good3").await.unwrap();
    let id = t.listed(Agent::Claude).accounts[1].id.clone();
    let file = t.accounts.claude_json(&id);
    // What the login wrote (fake_claude) wins, also over an answer; nothing else of home's is there.
    let own = json!({
        "oauthAccount": { "emailAddress": "good3@example.com" },
        "userID": "its own",
        "hasSeenTasksHint": false,
    });
    assert_eq!(json_of(&file), with(&first_start_answers(), &own));
    assert_eq!(mode(&file), 0o600);
    assert_eq!(std::fs::read_to_string(t.path(".claude.json")).unwrap(), home);
}

// 4rtofl/Gasho.Epic#1325
#[tokio::test]
async fn an_api_connection_gets_homes_answers_to_the_first_start() {
    let t = Setup::new();
    let home = write_home_claude_json(&t, &first_start_answers());
    let id = t.accounts.add_api(api_conn(None), API_KEY).await.unwrap();
    let file = t.accounts.claude_json(&id);
    assert_eq!(json_of(&file), first_start_answers());
    assert_eq!(mode(&file), 0o600);
    assert_eq!(std::fs::read_to_string(t.path(".claude.json")).unwrap(), home);
}

// 4rtofl/Gasho.Epic#1325
#[tokio::test]
async fn an_account_saved_before_gets_homes_answers_before_a_session_starts_and_keeps_its_own_values() {
    let t = Setup::new();
    let home = write_home_claude_json(&t, &first_start_answers());
    let own = json!({
        "oauthAccount": { "emailAddress": "its@example.com" },
        "userID": "its own",
        "projects": { "/home/me/y": { "hasTrustDialogAccepted": true } },
        "cachedGrowthBookFeatures": {},
        "claudeInChromeDefaultEnabled": true,
        "lastReleaseNotesSeen": "2.1.340",
    });
    let (accounts, id, file) = account_saved_before(&t, &own.to_string());

    // A start with "home" changes neither.
    accounts.prepare(Agent::Claude, HOME);
    assert_eq!(json_of(&file), own);
    assert_eq!(std::fs::read_to_string(t.path(".claude.json")).unwrap(), home);

    accounts.prepare(Agent::Claude, id);
    assert_eq!(json_of(&file), with(&first_start_answers(), &own));
    assert_eq!(mode(&file), 0o600);
    assert_eq!(std::fs::read_to_string(t.path(".claude.json")).unwrap(), home);
    // Nothing is left beside it.
    let left = std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".claude.json"))
        .count();
    assert_eq!(left, 1);

    // With every answer there, the file is not written again: Claude Code may be running with it.
    let inode = || std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&file).unwrap());
    let before = inode();
    accounts.prepare(Agent::Claude, id);
    assert_eq!(inode(), before);
}

// 4rtofl/Gasho.Epic#1325
#[tokio::test]
async fn an_answer_home_does_not_have_is_not_added_and_a_claude_json_that_cannot_be_read_stops_no_start() {
    let t = Setup::new();
    let own = r#"{"userID":"its own"}"#;
    let (accounts, id, file) = account_saved_before(&t, own);
    let env = [(
        "CLAUDE_CONFIG_DIR".to_string(),
        file.parent().unwrap().to_string_lossy().into_owned(),
    )];
    // home's is not there, is not JSON, is not an object, cannot be read as a file.
    assert_eq!(accounts.prepare(Agent::Claude, id), env);
    for text in ["", r#"{"hasCompletedOnboarding":"#, "[true]"] {
        std::fs::write(t.path(".claude.json"), text).unwrap();
        assert_eq!(accounts.prepare(Agent::Claude, id), env);
    }
    std::fs::remove_file(t.path(".claude.json")).unwrap();
    std::fs::create_dir(t.path(".claude.json")).unwrap();
    assert_eq!(accounts.prepare(Agent::Claude, id), env);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), own);
    std::fs::remove_dir(t.path(".claude.json")).unwrap();

    // Only the answers it has are added.
    let done = json!({ "hasCompletedOnboarding": true });
    write_home_claude_json(&t, &done);
    assert_eq!(accounts.prepare(Agent::Claude, id), env);
    assert_eq!(json_of(&file), with(&done, &json!({ "userID": "its own" })));

    // The account's own, when it cannot be read, is left as it is; when it is not there, it is made.
    std::fs::write(&file, "{ broken").unwrap();
    assert_eq!(accounts.prepare(Agent::Claude, id), env);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "{ broken");
    std::fs::remove_file(&file).unwrap();
    assert_eq!(accounts.prepare(Agent::Claude, id), env);
    assert_eq!(json_of(&file), done);
    assert_eq!(mode(&file), 0o600);
}

/// Every file under `dir` (without following links) that holds `text`.
fn files_holding(dir: &Path, text: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(d) = folders.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let t = e.file_type().unwrap();
            if t.is_dir() {
                folders.push(e.path());
            } else if t.is_file() && std::fs::read_to_string(e.path()).is_ok_and(|s| s.contains(text)) {
                found.push(e.path());
            }
        }
    }
    found
}

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
}

#[tokio::test]
async fn an_api_connection_is_saved_with_its_key_readable_by_its_owner_only_and_runs_with_its_url_key_and_model() {
    let t = Setup::new();
    // Home's login, which the API connection's folder must never take.
    std::fs::write(
        t.path("claude-home/.credentials.json"),
        format!(r#"{{"accessToken":"{SECRET}"}}"#),
    )
    .unwrap();
    std::fs::create_dir_all(t.path("claude-home/projects")).unwrap();
    let id = t.accounts.add_api(api_conn(Some(32768)), API_KEY).await.unwrap();
    assert!(is_account_id(&id));
    assert!(t.accounts.is_api(&id));
    let dir = t.path("state/accounts/claude").join(&id);
    let key = t.path("state/accounts/api-keys").join(&id);

    // Its folder has a .claude.json of its own, past Claude Code's first start, and links to the rest of home's.
    assert_eq!(mode(&dir), 0o700);
    assert!(std::fs::symlink_metadata(dir.join(".credentials.json")).is_err());
    let own: Value = serde_json::from_str(&std::fs::read_to_string(dir.join(".claude.json")).unwrap()).unwrap();
    assert_eq!(own, json!({ "hasCompletedOnboarding": true }));
    assert_eq!(
        std::fs::read_link(dir.join("projects")).unwrap(),
        t.path("claude-home/projects")
    );
    // Its key is in one file, which only its owner can read; accounts.json has its URL, not its key.
    assert_eq!(mode(&key), 0o600);
    assert_eq!(mode(&t.path("state/accounts/api-keys")), 0o700);
    assert_eq!(files_holding(&t.path("state"), API_KEY), std::slice::from_ref(&key));
    assert!(too_wide(&t.path("state")).is_empty());

    // Its sessions run with its folder, URL, key and model for every model Claude Code picks by itself.
    let env: HashMap<String, String> = t.accounts.prepare(Agent::Claude, &id).into_iter().collect();
    let model = Some("qwen3-coder");
    for (k, v) in [
        ("CLAUDE_CONFIG_DIR", Some(&*dir.to_string_lossy())),
        ("ANTHROPIC_BASE_URL", Some(API_URL)),
        ("ANTHROPIC_AUTH_TOKEN", Some(API_KEY)),
        ("ANTHROPIC_MODEL", model),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", model),
        ("ANTHROPIC_DEFAULT_SONNET_MODEL", model),
        ("ANTHROPIC_DEFAULT_HAIKU_MODEL", model),
        ("ANTHROPIC_DEFAULT_FABLE_MODEL", model),
        ("CLAUDE_CODE_MAX_CONTEXT_TOKENS", Some("32768")),
        ("CLAUDE_CODE_AUTO_COMPACT_WINDOW", Some("32768")),
        ("ANTHROPIC_API_KEY", None),
    ] {
        assert_eq!(env.get(k).map(String::as_str), v, "{k}");
    }
    // Without a context window, nothing says one.
    let other = t.accounts.add_api(api_conn(None), API_KEY).await.unwrap();
    let env = t.accounts.env(Agent::Claude, &other);
    assert!(!env.iter().any(|(k, _)| k.starts_with("CLAUDE_CODE_")), "{env:?}");
    // The other accounts get nothing of it.
    assert!(t.accounts.env(Agent::Claude, HOME).is_empty());

    // Told to the Gasho server by its name and model, never with its URL nor key;
    // its login is not read with the CLI.
    assert!(t.accounts.refresh(Agent::Claude).await);
    assert!(
        !claude_calls(&t).iter().any(|c| c.contains(&id)),
        "{:?}",
        claude_calls(&t)
    );
    let told = serde_json::to_string(&t.accounts.machine(true, true, true)).unwrap();
    assert!(
        told.contains(&id) && told.contains("Local Qwen") && told.contains("qwen3-coder"),
        "{told}"
    );
    assert!(!told.contains(API_KEY) && !told.contains("api.example.com"), "{told}");
    let shown = t
        .listed(Agent::Claude)
        .accounts
        .into_iter()
        .find(|a| a.id == id)
        .unwrap();
    assert_eq!(
        (shown.status, shown.default, shown.email, shown.plan),
        (AgentStatus::Available, false, None, None)
    );

    // Never the default, never logged out (only `gasho-daemon account remove` forgets it).
    assert!(
        t.accounts
            .set_default(Agent::Claude, &id)
            .await
            .unwrap_err()
            .contains("既定")
    );
    assert_eq!(t.accounts.default_id(Agent::Claude), HOME);
    assert!(
        t.accounts
            .logout(Agent::Claude, &id)
            .await
            .unwrap_err()
            .contains("account remove")
    );
    assert!(t.accounts.is_api(&id));

    // Kept across a restart.
    t.accounts
        .note_conversations(vec![("a conversation".into(), Some(id.clone()))]);
    assert_eq!(mode(&t.path("state/accounts/api-conversations.json")), 0o600);
    let again = t.reload();
    assert_eq!(again.api_of_conversation("a conversation").as_ref(), Some(&id));
    assert_eq!(again.api(&id), Some(api_conn(Some(32768))));
    assert_eq!(again.env(Agent::Claude, &id), t.accounts.env(Agent::Claude, &id));
}

#[tokio::test]
async fn an_account_shares_its_conversations_also_where_claude_code_never_ran_with_home() {
    let t = Setup::new();
    std::fs::remove_dir(t.path("claude-home/projects")).unwrap();
    let id = t.accounts.add_api(api_conn(None), API_KEY).await.unwrap();
    t.accounts.prepare(Agent::Claude, &id);
    let dir = t.path("state/accounts/claude").join(&id);
    for name in ["projects", "sessions"] {
        let home = t.path("claude-home").join(name);
        assert_eq!(mode(&home), 0o700);
        assert_eq!(std::fs::read_link(dir.join(name)).unwrap(), home);
    }
}

#[tokio::test]
async fn removing_an_api_connection_leaves_neither_its_folder_nor_its_key() {
    let t = Setup::new();
    let id = t.accounts.add_api(api_conn(None), API_KEY).await.unwrap();
    let before = t.changes.load(Ordering::SeqCst);
    t.accounts.remove_api(&id).await.unwrap();
    assert!(t.changes.load(Ordering::SeqCst) > before);
    assert!(!t.accounts.has(Agent::Claude, &id));
    assert!(!t.path("state/accounts/claude").join(&id).exists());
    assert!(files_holding(&t.path("state"), API_KEY).is_empty());
    assert!(t.accounts.remove_api(&id).await.is_err());
    assert!(t.accounts.remove_api(HOME).await.is_err());

    // A session that still has it keeps it known as an API connection, under a new id (/clear) and after a restart too.
    let id = t.accounts.add_api(api_conn(None), API_KEY).await.unwrap();
    let ran = |s: &str, a: &str| (s.to_string(), Some(a.to_string()));
    t.accounts.note_conversations(vec![ran("one", &id)]);
    t.accounts.remove_api(&id).await.unwrap();
    t.accounts.note_conversations(vec![ran("one", &id), ran("next", &id)]);
    let again = t.reload();
    again.note_conversations(vec![ran("next", &id)]);
    assert!(!again.is_api(&id) && again.was_api(&id));
    assert_eq!(again.api_of_conversation("next"), None);
    // No session has it any more.
    again.note_conversations(vec![ran("next", HOME)]);
    assert!(!again.was_api(&id));

    // A key whose connection is not saved (gasho-daemon stopped while saving it) is taken away at the start.
    let stray = t.path("state/accounts/api-keys/0f8fad5b-d9cb-469f-a165-70867728950e");
    std::fs::write(&stray, API_KEY).unwrap();
    t.reload();
    assert!(!stray.exists());
}

#[tokio::test]
async fn a_key_file_others_can_read_is_narrowed_at_the_start() {
    let t = Setup::new();
    let id = t.accounts.add_api(api_conn(None), API_KEY).await.unwrap();
    let key = t.path("state/accounts/api-keys").join(&id);
    std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(too_wide(&t.path("state"))[0].path, key);
    t.reload();
    assert_eq!(mode(&key), 0o600);
}

#[test]
fn a_file_read_keeps_only_api_connections_that_are_listed_valid_and_not_the_default() {
    let id = "0f8fad5b-d9cb-469f-a165-70867728950e";
    let gone = "1f8fad5b-d9cb-469f-a165-70867728950e";
    let bad = "2f8fad5b-d9cb-469f-a165-70867728950e";
    let conn = json!({ "name": "L", "url": API_URL, "model": "m" });
    let saved: Saved = serde_json::from_value(json!({
        "claude": { "default": id, "accounts": [id, bad], "api": {
            id: conn, gone: conn, bad: { "name": "L", "url": "ftp://example.com", "model": "m" } } },
        "codex": { "default": "home", "api": { id: conn } }
    }))
    .unwrap();
    let s = saved.cleaned();
    assert_eq!(s.claude.api.keys().collect::<Vec<_>>(), [id]);
    assert_eq!(s.claude.default, HOME);
    assert!(s.codex.api.is_empty());
    // Without API connections, accounts.json is written as before.
    assert_eq!(
        serde_json::to_value(Saved::default()).unwrap()["claude"],
        json!({ "default": "home", "accounts": [] })
    );
}

#[test]
fn an_api_connection_s_url_is_https_or_http_to_a_near_address_without_a_user_and_its_texts_are_short() {
    for ok in [
        "https://api.example.com",
        "https://api.example.com:8443/v1?x=1",
        "http://localhost:8080",
        "http://127.0.0.1:11434",
        "http://[::1]:8080/",
        "http://10.1.2.3",
        "http://172.16.0.9",
        "http://192.168.1.20:8000/anthropic",
        "http://100.101.102.103:8080",
        "http://[fd7a:115c:a1e0::1]:8080",
        "http://gpu.tail1234.ts.net:8080",
    ] {
        assert_eq!(api::url_of(ok).as_deref(), Ok(ok), "{ok}");
    }
    for bad in [
        "http://api.example.com",
        "http://8.8.8.8",
        "http://100.128.0.1",
        "http://172.32.0.1",
        "https://user:pass@api.example.com",
        "https://user@api.example.com",
        "http://user:pass@localhost:8080",
        "ftp://api.example.com",
        "api.example.com",
        "https://",
        "https://api.example.com:port",
        "https://api.example.com/a b",
        "https://bad_host!/",
    ] {
        assert!(api::url_of(bad).is_err(), "{bad}");
    }
    // A refusal never shows a password.
    for bad in [
        "ftp://u:secret-pass@x",
        "https://u:secret-pass@x y",
        "https://u:secret-pass@x",
    ] {
        assert!(!api::url_of(bad).unwrap_err().contains("secret-pass"), "{bad}");
    }

    let ok = |name: &str, model: &str, tokens| ApiConn::checked(name, API_URL, model, tokens).is_ok();
    assert!(ok(&"名".repeat(64), &"m".repeat(200), Some(1)));
    assert!(!ok(&"名".repeat(65), "m", None));
    assert!(!ok("", "m", None));
    assert!(!ok("L", &"m".repeat(201), None));
    assert!(!ok("L\u{7}", "m", None));
    assert!(!ok("L", "m", Some(0)));
    assert!(!ok("L", "m", Some(api::MAX_CONTEXT_TOKENS + 1)));

    assert_eq!(key_of("  sk-abc\n").as_deref(), Ok("sk-abc"));
    assert!(key_of("\n").is_err());
    assert!(key_of("sk a").is_err());
    assert!(key_of("sk\u{1b}a").is_err());
}

// ---- Antigravity (4rtofl/Gasho.Daemon#231) ----

#[test]
fn what_agy_login_status_says_keeps_only_its_login_and_email_address() {
    assert_eq!(
        agy_state_of("Signed in as a@example.com (Google OAuth).\n", Some(0)),
        AccountState {
            status: AgentStatus::Available,
            email: Some("a@example.com".into()),
            plan: None,
        }
    );
    assert_eq!(agy_state_of("", Some(1)).status, AgentStatus::LoginRequired);
    assert_eq!(agy_state_of("", None).status, AgentStatus::Unknown);
    assert_eq!(agy_state_of("Signed in.\n", Some(0)).email, None);
    assert_eq!(
        url_in(AGY_LOGIN_OUTPUT).as_deref(),
        Some("https://accounts.google.com/o/oauth2/auth?access_type=offline&code_challenge=abc&state=def")
    );
}

/// Logs a new account of Antigravity in with the code `code`; its id.
async fn log_agy_in(t: &Setup, code: &str) -> String {
    let login = t.accounts.login_start(Agent::Antigravity).await.unwrap();
    assert!(login.needs_code && login.user_code.is_none(), "{login:?}");
    assert!(
        login.url.starts_with("https://accounts.google.com/o/oauth2/auth?"),
        "{}",
        login.url
    );
    assert_eq!(
        t.accounts.login_code(&login.login_id, code).await,
        Ok(Agent::Antigravity)
    );
    let listed = t.listed(Agent::Antigravity);
    listed.accounts.last().unwrap().id.clone()
}

#[tokio::test]
async fn an_antigravity_login_saves_an_account_whose_home_links_to_everything_of_home_but_its_login() {
    let t = Setup::new();
    // "home" runs with the HOME gasho-daemon has, without anything of Gasho's.
    assert!(t.accounts.prepare(Agent::Antigravity, HOME).is_empty());
    let id = log_agy_in(&t, "good-one").await;
    let dir = t.path("state/accounts/antigravity").join(&id);
    let env = t.accounts.prepare(Agent::Antigravity, &id);
    assert_eq!(
        env,
        [
            ("HOME".to_string(), dir.to_string_lossy().into_owned()),
            ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".to_string(), "1".to_string()),
        ]
    );
    let cli = dir.join(".gemini/antigravity-cli");
    // Its own: the login and cache/; what agy wrote besides them while logging in is gone, linked to home's instead.
    assert!(
        std::fs::symlink_metadata(cli.join("antigravity-oauth-token"))
            .unwrap()
            .is_file()
    );
    assert!(std::fs::symlink_metadata(cli.join("cache")).unwrap().is_dir());
    assert!(std::fs::symlink_metadata(cli.join("log")).is_err());
    assert!(std::fs::symlink_metadata(cli.join("installation_id")).is_err());
    let home = t.path("agy-home");
    assert_eq!(
        std::fs::read_link(cli.join("conversations")).unwrap(),
        home.join(".gemini/antigravity-cli/conversations")
    );
    assert_eq!(
        std::fs::read_link(dir.join(".gemini/config")).unwrap(),
        home.join(".gemini/config")
    );
    assert_eq!(
        std::fs::read_link(dir.join(".gitconfig")).unwrap(),
        home.join(".gitconfig")
    );
    // home's login is untouched.
    assert!(
        std::fs::read_to_string(home.join(".gemini/antigravity-cli/antigravity-oauth-token"))
            .unwrap()
            .contains("agy-home@")
    );

    assert!(t.accounts.refresh(Agent::Antigravity).await);
    let listed = t.listed(Agent::Antigravity);
    let emails: Vec<_> = listed
        .accounts
        .iter()
        .map(|a| (a.id.as_str(), a.email.as_deref(), a.default))
        .collect();
    assert_eq!(
        emails,
        [
            (HOME, Some("agy-home@example.com"), true),
            (id.as_str(), Some("good-one@example.com"), false)
        ]
    );
    // The login was asked in the account's own HOME, with its login kept in the file.
    let calls = agy_calls(&t);
    assert!(
        calls.contains(&format!("login --no-browser|{}|1", dir.display())),
        "{calls:?}"
    );

    // A second account; the default switches to it, and the new agy start with it.
    let other = log_agy_in(&t, "good-two").await;
    assert_ne!(other, id);
    assert_eq!(t.accounts.set_default(Agent::Antigravity, &other).await, Ok(true));
    assert_eq!(t.accounts.default_id(Agent::Antigravity), other);
    assert_eq!(
        t.accounts.default_env(Agent::Antigravity)[0].1,
        t.path("state/accounts/antigravity").join(&other).to_string_lossy()
    );
    let saved = std::fs::read_to_string(t.path("state/accounts.json")).unwrap();
    assert!(saved.contains("\"antigravity\""), "{saved}");
    // Nothing told holds a login.
    let told = serde_json::to_string(&t.accounts.machine(true, true, true)).unwrap();
    assert!(!told.contains(SECRET), "{told}");
}

#[tokio::test]
async fn an_antigravity_code_agy_does_not_take_ends_the_login_and_saves_nothing() {
    let t = Setup::new();
    let login = t.accounts.login_start(Agent::Antigravity).await.unwrap();
    let r = t.accounts.login_code(&login.login_id, "bad-code-4/0AbCdEf").await;
    assert!(r.is_err());
    // agy does not ask again: the login has ended, and stays listed with why.
    let listed = t.listed(Agent::Antigravity);
    assert_eq!(listed.accounts.len(), 1);
    assert!(listed.login.unwrap().error.is_some());
    assert!(t.accounts.login_code(&login.login_id, "good").await.is_err());
    t.accounts.login_cancel(&login.login_id).unwrap();
    let left = std::fs::read_dir(t.path("state/accounts/antigravity")).unwrap().count();
    assert_eq!(left, 0);
}

#[tokio::test]
async fn logging_antigravity_out_forgets_an_added_account_and_logs_home_out_of_its_file() {
    let t = Setup::new();
    let id = log_agy_in(&t, "good-one").await;
    t.accounts.set_default(Agent::Antigravity, &id).await.unwrap();
    assert_eq!(t.accounts.logout(Agent::Antigravity, &id).await, Ok(true));
    assert!(!t.path("state/accounts/antigravity").join(&id).exists());
    assert_eq!(t.accounts.default_id(Agent::Antigravity), HOME);

    // agy fails to log "home" out of a keyring there is not: it is logged out of its file then.
    assert_eq!(t.accounts.logout(Agent::Antigravity, HOME).await, Ok(false));
    assert!(
        !t.path("agy-home/.gemini/antigravity-cli/antigravity-oauth-token")
            .exists()
    );
    let calls = agy_calls(&t);
    let home = t.path("agy-home");
    assert!(calls.contains(&format!("logout |{}|none", home.display())), "{calls:?}");
    assert!(calls.contains(&format!("logout |{}|1", home.display())), "{calls:?}");
    assert_eq!(
        t.listed(Agent::Antigravity).accounts[0].status,
        AgentStatus::LoginRequired
    );
}

// 4rtofl/Gasho.Epic#1159
#[tokio::test]
async fn the_models_claude_code_offers_each_account_are_read_from_its_initialize_reply_and_read_again_a_day_later() {
    use crate::model_catalog::tests::{MODELS_2_1_353, catalog_2_1_353, reply};
    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    const HOUR: i64 = 3_600_000;
    let t = Setup::new();
    // "home" answers with the models of Claude Code 2.1.353; the account added from Gasho cannot answer yet.
    std::fs::write(
        t.path("claude-home/models-claude-home.jsonl"),
        format!("{}\n", reply(MODELS_2_1_353)),
    )
    .unwrap();
    let dir = t.path("state/accounts/claude").join(ID);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".credentials.json"), r#"{"email":"other@example.com"}"#).unwrap();
    std::fs::write(
        t.path("state/accounts.json"),
        format!(r#"{{"claude":{{"default":"home","accounts":["{ID}"]}}}}"#),
    )
    .unwrap();
    let accounts = t.reload();
    accounts.refresh(Agent::Claude).await;
    let reads = || {
        claude_calls(&t)
            .iter()
            .filter(|c| c.starts_with("-p --input-format|"))
            .cloned()
            .collect::<Vec<_>>()
    };
    let told = |id: &str| {
        accounts
            .machine(true, false, false)
            .claude
            .unwrap()
            .accounts
            .into_iter()
            .find(|a| a.id == id)
            .unwrap()
            .model_catalog
    };
    // Nothing is read until asked for.
    assert_eq!(told(HOME), None);
    assert!(reads().is_empty());

    let now = 1_766_000_000_000;
    assert!(accounts.refresh_catalogs(now).await);
    let home = told(HOME).unwrap();
    assert_eq!(home, catalog_2_1_353());
    assert!(
        home.iter()
            .any(|m| m.value == "claude-mythos-5-2" && m.display_name == "Mythos 5.2")
    );
    assert_eq!(accounts.catalog(HOME), Some(home));
    // The one that could not answer has none: its sessions go on with the five of the /model picker.
    assert_eq!(told(ID), None);
    assert_eq!(accounts.catalog(ID), None);
    // Each was asked with its own CLAUDE_CONFIG_DIR ("home" with none), in an empty folder of gasho-daemon's own.
    assert_eq!(
        reads(),
        [
            "-p --input-format|none".to_string(),
            format!("-p --input-format|{}", dir.display())
        ]
    );
    let cwd = std::fs::read_to_string(t.path("claude-home/models-cwd-claude-home")).unwrap();
    assert_eq!(
        std::fs::canonicalize(cwd.trim()).unwrap(),
        std::fs::canonicalize(t.path("state/model-catalog")).unwrap()
    );

    // Half an hour later, nothing is asked again; an hour later, only the one that could not answer.
    assert!(!accounts.refresh_catalogs(now + HOUR / 2).await);
    assert_eq!(reads().len(), 2);
    std::fs::write(
        dir.join(format!("models-{ID}.jsonl")),
        format!("{}\n", reply(MODELS_2_1_353)),
    )
    .unwrap();
    assert!(accounts.refresh_catalogs(now + HOUR + 1).await);
    assert_eq!(reads().len(), 3);
    assert_eq!(told(ID), Some(catalog_2_1_353()));

    // A day later, each is asked again; the same models are no change.
    assert!(!accounts.refresh_catalogs(now + 26 * HOUR).await);
    assert_eq!(reads().len(), 5);

    // Logged in with another claude.ai account: asked again at once, and what it offers now is told.
    std::fs::write(
        t.path("claude-home/.credentials.json"),
        r#"{"email":"cvp-off@example.com"}"#,
    )
    .unwrap();
    std::fs::write(
        t.path("claude-home/models-claude-home.jsonl"),
        format!(
            "{}\n",
            reply(r#"[{"value": "default", "displayName": "Default (recommended)"}, {"value": "opus", "displayName": "Opus 5.5"}]"#)
        ),
    )
    .unwrap();
    accounts.refresh(Agent::Claude).await;
    assert!(accounts.refresh_catalogs(now + 26 * HOUR + 1).await);
    assert_eq!(reads().len(), 6);
    let home = told(HOME).unwrap();
    assert!(!home.iter().any(|m| m.display_name.starts_with("Mythos")));
    assert_eq!(home.len(), 2);

    // Logged out: forgotten.
    std::fs::remove_file(t.path("claude-home/.credentials.json")).unwrap();
    accounts.refresh(Agent::Claude).await;
    assert!(accounts.refresh_catalogs(now + 26 * HOUR + 2).await);
    assert_eq!(told(HOME), None);
}

// 4rtofl/Gasho.Epic#1159
#[tokio::test]
async fn an_api_connection_is_never_asked_for_claude_code_s_models() {
    let t = Setup::new();
    let id = t.accounts.add_api(api_conn(None), API_KEY).await.unwrap();
    t.accounts.refresh(Agent::Claude).await;
    t.accounts.refresh_catalogs(1).await;
    assert!(
        !claude_calls(&t)
            .iter()
            .any(|c| c.starts_with("-p --input-format|") && c.contains(&id))
    );
    assert_eq!(t.accounts.catalog(&id), None);
}

// ---- The Cyber Verification Program, judged by the models an account is offered (4rtofl/Gasho.Epic#1442) ----

/// The models of an account outside the Cyber Verification Program: no Mythos.
const WITHOUT_MYTHOS: &str = r#"[
  {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default (recommended)"},
  {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"}
]"#;

/// A time to read the models at, and an hour.
const NOW: i64 = 1_766_000_000_000;
const AN_HOUR: i64 = 3_600_000;

/// "home" of the fake `claude` is offered `models` from now on (None: it does not answer).
fn home_is_offered(t: &Setup, models: Option<&str>) {
    let file = t.path("claude-home/models-claude-home.jsonl");
    match models {
        Some(m) => std::fs::write(file, format!("{}\n", crate::model_catalog::tests::reply(m))).unwrap(),
        None => {
            let _ = std::fs::remove_file(file);
        }
    }
}

/// "home" of the fake `claude` is logged in with `email` from now on.
fn home_is_logged_in_as(t: &Setup, email: &str) {
    std::fs::write(
        t.path("claude-home/.credentials.json"),
        format!(r#"{{"email":"{email}"}}"#),
    )
    .unwrap();
}

/// AgentAccount.cvp of Claude Code's account `id`, as told to the Gasho server.
fn told_cvp(a: &Accounts, id: &str) -> Option<bool> {
    let claude = a.machine(true, true, true).claude.unwrap();
    claude.accounts.iter().find(|x| x.id == id).unwrap().cvp
}

/// `claude.cvp` of accounts.json.
fn saved_cvp(t: &Setup) -> Value {
    let text = std::fs::read_to_string(t.path("state/accounts.json")).unwrap();
    serde_json::from_str::<Value>(&text).unwrap()["claude"]["cvp"].clone()
}

/// Reads the logins, then the models, at `now`; tells whether what is told of the models or the program changed.
async fn read_models(a: &Accounts, now: i64) -> bool {
    a.refresh(Agent::Claude).await;
    a.refresh_catalogs(now).await
}

#[tokio::test]
async fn an_account_offered_mythos_is_in_the_cvp_without_being_set_and_still_is_when_gasho_daemon_starts_again() {
    let t = Setup::new();
    assert_eq!(told_cvp(&t.accounts, HOME), Some(false));
    home_is_offered(&t, Some(crate::model_catalog::tests::MODELS_2_1_353));
    assert!(read_models(&t.accounts, NOW).await);
    assert!(t.accounts.cvp(HOME));
    assert_eq!(told_cvp(&t.accounts, HOME), Some(true));
    assert_eq!(saved_cvp(&t), json!([HOME]));

    // Started again, it tells so before it reads the models.
    let again = t.reload();
    assert_eq!(again.catalog(HOME), None);
    assert_eq!(told_cvp(&again, HOME), Some(true));

    // Judged the same again, accounts.json is not written.
    std::fs::remove_file(t.path("state/accounts.json")).unwrap();
    assert!(!read_models(&t.accounts, NOW + 25 * AN_HOUR).await);
    assert!(!t.path("state/accounts.json").exists());
}

#[tokio::test]
async fn an_alias_that_resolves_to_mythos_counts_as_mythos() {
    let t = Setup::new();
    home_is_offered(
        &t,
        Some(r#"[{"value": "mythos", "resolvedModel": "claude-mythos-5-2", "displayName": "Mythos 5.2"}]"#),
    );
    read_models(&t.accounts, NOW).await;
    assert_eq!(told_cvp(&t.accounts, HOME), Some(true));
}

#[tokio::test]
async fn an_account_offered_no_mythos_is_out_of_the_cvp_once_read_though_accounts_json_said_it_was_in() {
    let t = Setup::new();
    std::fs::write(
        t.path("state/accounts.json"),
        r#"{"claude":{"default":"home","cvp":["home"]}}"#,
    )
    .unwrap();
    let accounts = t.reload();
    assert_eq!(told_cvp(&accounts, HOME), Some(true));
    home_is_offered(&t, Some(WITHOUT_MYTHOS));
    assert!(read_models(&accounts, NOW).await);
    assert!(!accounts.cvp(HOME));
    assert_eq!(told_cvp(&accounts, HOME), Some(false));
    assert_eq!(saved_cvp(&t), Value::Null);
    assert_eq!(told_cvp(&t.reload(), HOME), Some(false));
}

#[tokio::test]
async fn an_account_whose_models_cannot_be_read_stays_as_it_was_last_judged() {
    let t = Setup::new();
    std::fs::write(
        t.path("state/accounts.json"),
        r#"{"claude":{"default":"home","cvp":["home"]}}"#,
    )
    .unwrap();
    // Never read since gasho-daemon started.
    let accounts = t.reload();
    home_is_offered(&t, None);
    assert!(!read_models(&accounts, NOW).await);
    assert_eq!(accounts.catalog(HOME), None);
    assert_eq!(told_cvp(&accounts, HOME), Some(true));

    // Read once, then not a day later, nor after the same person's plan changed.
    home_is_offered(&t, Some(crate::model_catalog::tests::MODELS_2_1_353));
    read_models(&accounts, NOW + 2 * AN_HOUR).await;
    home_is_offered(&t, None);
    read_models(&accounts, NOW + 27 * AN_HOUR).await;
    assert_eq!(told_cvp(&accounts, HOME), Some(true));
    std::fs::write(t.path("claude-home/plan"), "pro").unwrap();
    read_models(&accounts, NOW + 27 * AN_HOUR + 1).await;
    assert_eq!(accounts.catalog(HOME), None);
    assert_eq!(told_cvp(&accounts, HOME), Some(true));
    assert_eq!(saved_cvp(&t), json!([HOME]));
}

#[tokio::test]
async fn an_account_logged_in_as_another_person_does_not_keep_the_cvp_of_the_one_before() {
    let t = Setup::new();
    home_is_offered(&t, Some(crate::model_catalog::tests::MODELS_2_1_353));
    read_models(&t.accounts, NOW).await;
    assert_eq!(told_cvp(&t.accounts, HOME), Some(true));

    // The CLI did not tell the login for a while: nothing is known to have changed.
    t.accounts
        .set_status_for_tests(Agent::Claude, HOME, AgentStatus::Unknown);
    t.accounts.refresh_catalogs(NOW + 1).await;
    assert_eq!(told_cvp(&t.accounts, HOME), Some(true));

    // Another person, whose models cannot be read.
    home_is_logged_in_as(&t, "other@example.com");
    home_is_offered(&t, None);
    assert!(read_models(&t.accounts, NOW + 2).await);
    assert_eq!(told_cvp(&t.accounts, HOME), Some(false));
    assert_eq!(saved_cvp(&t), Value::Null);
}

#[tokio::test]
async fn an_account_logged_out_is_no_longer_in_the_cvp() {
    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    let t = Setup::new();
    let dir = t.path("state/accounts/claude").join(ID);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(".credentials.json"), r#"{"email":"other@example.com"}"#).unwrap();
    std::fs::write(
        t.path("state/accounts.json"),
        format!(r#"{{"claude":{{"default":"home","accounts":["{ID}"],"cvp":["{ID}","home"]}}}}"#),
    )
    .unwrap();
    // Logged out outside Gasho: seen when the logins are read.
    let accounts = t.reload();
    std::fs::remove_file(t.path("claude-home/.credentials.json")).unwrap();
    assert!(read_models(&accounts, NOW).await);
    assert_eq!(told_cvp(&accounts, HOME), Some(false));
    assert_eq!(told_cvp(&accounts, ID), Some(true));
    assert_eq!(saved_cvp(&t), json!([ID]));
    // Logged out from Gasho: at once.
    accounts.logout(Agent::Claude, ID).await.unwrap();
    assert_eq!(saved_cvp(&t), Value::Null);
    home_is_logged_in_as(&t, "home@example.com");
    home_is_offered(&t, Some(crate::model_catalog::tests::MODELS_2_1_353));
    read_models(&accounts, NOW + 1).await;
    assert_eq!(told_cvp(&accounts, HOME), Some(true));
    accounts.logout(Agent::Claude, HOME).await.unwrap();
    assert_eq!(told_cvp(&accounts, HOME), Some(false));
    assert_eq!(saved_cvp(&t), Value::Null);
}

#[tokio::test]
async fn an_api_connection_and_the_accounts_of_the_other_agents_have_no_cvp() {
    let t = Setup::new();
    let api = t.accounts.add_api(api_conn(None), API_KEY).await.unwrap();
    home_is_offered(&t, Some(crate::model_catalog::tests::MODELS_2_1_353));
    read_models(&t.accounts, NOW).await;
    assert_eq!(told_cvp(&t.accounts, &api), None);
    assert_eq!(saved_cvp(&t), json!([HOME]));
    assert_eq!(t.listed(Agent::Codex).accounts[0].cvp, None);
    assert_eq!(t.listed(Agent::Antigravity).accounts[0].cvp, None);
}

#[test]
fn a_cvp_setting_read_from_accounts_json_keeps_only_claude_s_saved_logins() {
    let api = "11111111-1111-1111-1111-111111111111";
    let kept = "22222222-2222-2222-2222-222222222222";
    let text = json!({
        "claude": { "default": HOME, "accounts": [api, kept],
                    "api": { api: { "name": "Local Qwen", "url": API_URL, "model": "qwen3-coder" } },
                    "cvp": [HOME, api, kept, "33333333-3333-3333-3333-333333333333"] },
        "codex": { "default": HOME, "cvp": [HOME] },
    });
    let saved: Saved = serde_json::from_value(text).unwrap();
    let cleaned = saved.cleaned();
    assert_eq!(
        cleaned.claude.cvp.iter().map(String::as_str).collect::<Vec<_>>(),
        // In the order of a BTreeSet: the ids' own.
        [kept, HOME]
    );
    assert!(cleaned.codex.cvp.is_empty());
}

// ---- Over codex-acp (4rtofl/Gasho.Daemon#349) ----

#[test]
fn what_codex_acp_tells_of_its_login_is_an_accounts_state_with_its_email_and_plan() {
    assert_eq!(
        codex_acp_state_of(&json!({ "state": "authenticated", "accounts": [
            { "label": "ChatGPT Plus", "active": true, "email": "c@example.com", "organization": "Work" },
        ] })),
        Some(AccountState {
            status: AgentStatus::Available,
            email: Some("c@example.com".into()),
            plan: Some("plus".into()),
        })
    );
    // A plan Codex names in two words, as codex-acp capitalizes it.
    assert_eq!(
        codex_acp_state_of(
            &json!({ "state": "authenticated", "accounts": [{ "label": "ChatGPT Self_serve", "active": true }] })
        )
        .and_then(|s| s.plan),
        Some("self_serve".into())
    );
    // A login with an API key, or a gateway: no email address, no plan.
    assert_eq!(
        codex_acp_state_of(
            &json!({ "state": "authenticated", "accounts": [{ "label": "OpenAI API key", "active": true }] })
        ),
        Some(AccountState {
            status: AgentStatus::Available,
            email: None,
            plan: None,
        })
    );
    assert_eq!(
        codex_acp_state_of(&json!({ "state": "not_required" })).map(|s| s.status),
        Some(AgentStatus::Available)
    );
    assert_eq!(
        codex_acp_state_of(&json!({ "state": "unauthenticated" })).map(|s| s.status),
        Some(AgentStatus::LoginRequired)
    );
    // Not told yet: read as it is now.
    assert_eq!(codex_acp_state_of(&json!({ "state": "unknown" })), None);
    assert_eq!(codex_acp_state_of(&json!({})), None);
}

/// Starts the stand-in for codex-acp in place of the real one, with the environment it is given.
fn fake_codex_acp(acp: &crate::codex_acp::fake::FakeCodexAcp) -> CodexAcpStart {
    let acp = acp.clone();
    Arc::new(move |_env: &[(String, String)], handler| Some(Ok(acp.connect(handler))))
}

#[tokio::test]
async fn with_codex_acp_the_state_of_an_account_is_read_with_auth_status_and_as_now_when_it_tells_none_in_time() {
    let t = Setup::new();
    let acp = crate::codex_acp::fake::FakeCodexAcp::new();
    acp.world.lock().unwrap().email = "acp@example.com".into();
    let mut o = Setup::options(t.dir.path(), Arc::default());
    o.codex_acp = Some(fake_codex_acp(&acp));
    let accounts = Accounts::load(o);
    accounts.refresh(Agent::Codex).await;
    let home = &accounts.machine(false, true, false).codex.unwrap().accounts[0];
    assert_eq!(home.email.as_deref(), Some("acp@example.com"));
    assert_eq!(home.plan.as_deref(), Some("plus"));
    assert_eq!(acp.received("auth/status").len(), 1);

    // It says "unknown", and no auth/status_update comes in time: Codex's app-server is read as now.
    acp.world.lock().unwrap().never_status = true;
    accounts.refresh(Agent::Codex).await;
    let home = &accounts.machine(false, true, false).codex.unwrap().accounts[0];
    assert_eq!(home.status, AgentStatus::Available);
    assert_eq!(home.email.as_deref(), Some("codex@example.com"));
}

#[tokio::test]
async fn an_account_logged_in_while_the_others_are_read_keeps_what_was_read_of_it() {
    let t = Setup::new();
    let acp = crate::codex_acp::fake::FakeCodexAcp::new();
    // "home" takes as long to read as auth/status_update is waited for.
    acp.world.lock().unwrap().never_status = true;
    let mut o = Setup::options(t.dir.path(), Arc::default());
    o.codex_acp = Some(fake_codex_acp(&acp));
    let accounts = Accounts::load(o);
    let reading = {
        let accounts = accounts.clone();
        tokio::spawn(async move { accounts.refresh(Agent::Codex).await })
    };
    until("home to be read", 5000, || !acp.received("auth/status").is_empty()).await;
    let id = "11111111-1111-1111-1111-111111111111";
    accounts
        .save(|s| s.of_mut(Agent::Codex).accounts.push(id.into()))
        .await
        .unwrap();
    accounts.set_status_for_tests(Agent::Codex, id, AgentStatus::Available);
    reading.await.unwrap();
    let listed = accounts.machine(false, true, false).codex.unwrap().accounts;
    let told: Vec<_> = listed.iter().map(|a| (a.id.as_str(), a.status)).collect();
    assert_eq!(told, [(HOME, AgentStatus::Available), (id, AgentStatus::Available)]);
}
