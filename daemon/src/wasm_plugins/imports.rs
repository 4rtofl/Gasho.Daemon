// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

// What a daemon part of plugin API 2 imports from gasho-daemon (world gasho:plugin/daemon-plugin): its own state
// (host), gh (github: a write only in a method of kind "write", or, since plugin API 2.2, as the person does something in
// a view), the commands gasho-plugin.json `commands` names
// (process, with the permission "process"), the sessions and worktrees of this working server, the values the Gasho
// server keeps for it (shared), its hub part (hub: through the Gasho server), and the apps' redraws (ui-host).
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use gasho_protocol::{CommandResult, DaemonToHub, MachineWire};
use gasho_wasm_host::bindings::import::{
    files, github, host, hub, process, sessions, shared, types, ui_host, worktrees,
};
use gasho_wasm_host::cache;
use gasho_wasm_host::core::{
    AskOptions, Asked, Child, Core, GithubImage, InputOptions, LaunchOptions, Message, Session, Worktree,
};
use gasho_wasm_host::groups::Groups;
use gasho_wasm_host::screens::{Later, NO_PERMISSION, Screen};
use gasho_wasm_host::streams;
use gasho_wasm_host::views::Views;
use gasho_wasm_host::wasmtime::component::{Access, Accessor, FutureReader, HasData, Linker, Resource, StreamReader};
use gasho_wasm_host::wasmtime::{self, Result};
use gasho_wasm_host::wasmtime_wasi::{WasiCtxView, WasiView};
use serde_json::{Map, Value, json};
use tokio::io::AsyncReadExt;
use types::{ExecError, LogLevel, PluginError};

use super::assets::Assets;
use super::attachments::Attachments;
use super::commands::Commands;
use super::operations::{self, Origin};
use super::redraws::Redraws;
use super::{PartHost, WasmPlugins, ask, data_files, gh_args, messages, run_rules};
use crate::daemon::plugin_work::RemoveUnused;
use crate::github::{ExecCode, GitHubAsk, GitHubProxy};
use crate::log_local;
use crate::util::write_log_as;

pub const READ_ONLY: &str =
    "GitHub を変える操作（github.write）は、gasho-plugin.json の kind が write のメソッドの中でだけできます。";
/// The same for a part of plugin API 2.2, whose screens may.
pub const READ_ONLY_2: &str = "GitHub を変える操作（github.write）は、gasho-plugin.json の kind が write のメソッドの中と、利用者が画面で操作したとき（view の handle と contribution-event）にだけできます。";
/// The plugin API whose views' handlers may write to GitHub.
pub const SCREENS_WRITE_SINCE: &str = "2.2";
pub const NO_PROCESS: &str = "コマンドを動かすには、gasho-plugin.json の wasm.permissions に process が要ります。";
pub const NOT_A_COMMAND: &str = "gasho-plugin.json の wasm.commands に無いコマンドは動かせません。";
pub const BAD_CWD: &str =
    "コマンドを動かせるのは、プラグインの data-dir、セッションのフォルダー、Gasho が示すフォルダーの中だけです。";
const BAD_ENV: &str =
    "コマンドに渡せる環境変数は、GIT_OPTIONAL_LOCKS・LC_ALL・LANG・NO_COLOR だけです。渡せない環境変数：";
pub const NO_HUB: &str = "このプラグインには、Gasho サーバーで動く部分（hub part）がありません。";
/// hub.call while the Gasho server has not said it relays it (hub.features "plugin.hub"): an older one, say.
pub const NOT_RELAYED: &str =
    "この Gasho サーバーは、hub part への呼び出し（hub.call）を中継できません。gasho-hub を更新すると使えます。";
/// The permissions plugin API 2.1 added: what a part misses without each is said in words (NO_PERMISSION otherwise).
pub const GITHUB_READ: &str = "github.read";
pub const GITHUB_WRITE: &str = "github.write";
pub const FILES_READ: &str = "files.read";
pub const SESSION_READ: &str = "session.read";
pub const SESSION_ASK: &str = "session.ask";
const PERMISSIONS: [(&str, &str); 5] = [
    (GITHUB_READ, "GitHub を読む権限"),
    (GITHUB_WRITE, "GitHub を変える権限"),
    (FILES_READ, "リポジトリのファイルを読む権限"),
    (SESSION_READ, "セッションの会話を読む権限"),
    (SESSION_ASK, "セッションの写しに聞く権限"),
];
/// What a part may give an import in one call (its arguments together, a command's stdin among them), in bytes. Above what
/// the plugins give: 1 MB to a command's stdin, or to the hub part. What the part writes to a stream (child.write-stdin,
/// its files) is not of one call, and has no limit here.
const GIVEN_LIMIT: usize = 4 << 20;
pub const GIVEN_TOO_MUCH: &str = "渡す値が大きすぎます（1 回の呼び出しで 4MB まで）。";
/// A shared value, as JSON, in bytes: the Gasho server's limit (maxSharedBytes), and its words.
const SHARED_LIMIT: usize = 64 << 10;
const SHARED_TOO_LARGE: &str = "値が大きすぎます（64KB まで）。";
const BAD_JSON: &str = "値が JSON ではありません。";
/// The most the operations log is told of a write, and of each argument of its command, in characters.
pub const SUMMARY_MAX: usize = 200;
const ARG_MAX: usize = 60;
const SHARED_WAIT: Duration = Duration::from_secs(10);
const NO_SHARED_ANSWER: &str = "Gasho サーバーから答えがありません。";
/// How long hub.call is waited for: longer than the longest method of the hub part (120 s), and gasho-hub's own wait.
const HUB_WAIT: Duration = Duration::from_secs(130);
const NO_HUB_ANSWER: &str = "Gasho サーバーから、hub part の答えがありません。";
/// process.run: when not given.
const RUN_TIMEOUT: Duration = Duration::from_secs(30);
const RUN_MAX_OUTPUT: usize = 8 << 20;
/// The most a part may ask to have kept of each stream of process.run (max-output), in bytes.
const RUN_MAX_OUTPUT_LIMIT: usize = 64 << 20;

/// What a part's imports work with, the same for all its calls.
pub struct PartCtx {
    pub id: String,
    /// The version that runs: the component's SHA-256 (the Gasho server names a plugin's versions by it).
    pub version: String,
    /// The plugin API it was built for (wasm.api).
    pub api: String,
    pub machine: MachineWire,
    /// The name the Gasho server said its working server goes by (machine.name), once it did: before, the machine's.
    pub machine_name: Arc<Mutex<Option<String>>>,
    pub settings: Mutex<Map<String, Value>>,
    pub shared: Mutex<Map<String, Value>>,
    pub data_dir: PathBuf,
    /// gasho-plugin.json `permissions` and wasm.permissions.
    pub permissions: Arc<[String]>,
    /// wasm.commands.
    pub commands: Vec<String>,
    /// The commands that run, of all the parts.
    pub running: Arc<Commands>,
    /// The views it has now.
    pub views: Arc<Views>,
    /// What is asked of the views' screens once their handlers have answered.
    pub screens: Arc<Later>,
    pub groups: Groups,
    pub redraws: Arc<Redraws>,
    pub host: Arc<dyn PartHost>,
    pub github: Arc<GitHubProxy>,
    pub attachments: Arc<Attachments>,
    pub assets: Arc<Assets>,
    pub send: Arc<dyn Fn(DaemonToHub) + Send + Sync>,
    pub plugins: Weak<WasmPlugins>,
}

impl PartCtx {
    pub fn permitted(&self, p: &str) -> Result<(), PluginError> {
        if self.permissions.iter().any(|x| x == p) {
            return Ok(());
        }
        Err(PluginError::User(
            match PERMISSIONS.iter().find(|(name, _)| *name == p) {
                Some((name, what)) => format!("このプラグインには、{what}（{name}）がありません。"),
                None => format!("{NO_PERMISSION}{p}"),
            },
        ))
    }

    /// As `permitted`, for github. A part built for plugin API 2.0, which knew no such permission, uses gh without it.
    fn github_permitted(&self, p: &str) -> Result<(), ExecError> {
        if !gasho_wasm_host::since(&self.api, "2.1") {
            return Ok(());
        }
        self.permitted(p).map_err(no_permission)
    }

    /// Whether `command` is one of wasm.commands: a name without "/", looked for on PATH (or as gasho-daemon finds
    /// it: PartHost::program).
    fn command_allowed(&self, command: &str) -> bool {
        !command.is_empty() && !command.contains('/') && self.commands.iter().any(|c| c == command)
    }

    /// The folder `cwd` leads to, where a command may run: the data-dir, a folder Gasho offers (or one inside them), or
    /// a session's folder.
    fn folder(&self, cwd: &Path) -> Option<PathBuf> {
        let mut roots = vec![self.data_dir.clone()];
        roots.extend(self.host.folders().into_iter().map(PathBuf::from));
        let sessions: Vec<PathBuf> = self.host.sessions().into_iter().map(|s| s.cwd.into()).collect();
        run_rules::folder(cwd, &roots, &sessions)
    }
}

/// The store's data.
pub struct PartState {
    pub core: Core,
    pub ctx: Arc<PartCtx>,
}

impl WasiView for PartState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        self.core.wasi_view()
    }
}

/// What the interfaces here are given: the store's PartState.
pub struct PartData;

impl HasData for PartData {
    type Data<'a> = &'a mut PartState;
}

pub fn linker(engine: &wasmtime::Engine) -> Result<Linker<PartState>> {
    let mut l = Linker::new(engine);
    gasho_wasm_host::core::add_to_linker(&mut l, |s: &mut PartState| &mut s.core)?;
    fn get(s: &mut PartState) -> &mut PartState {
        s
    }
    host::add_to_linker::<PartState, PartData>(&mut l, get)?;
    github::add_to_linker::<PartState, PartData>(&mut l, get)?;
    files::add_to_linker::<PartState, PartData>(&mut l, get)?;
    process::add_to_linker::<PartState, PartData>(&mut l, get)?;
    // sessions.conversation is @unstable(feature = conversation): not linked, a component that imports it does not run.
    sessions::add_to_linker::<PartState, PartData>(&mut l, &sessions::LinkOptions::default(), get)?;
    worktrees::add_to_linker::<PartState, PartData>(&mut l, get)?;
    shared::add_to_linker::<PartState, PartData>(&mut l, get)?;
    hub::add_to_linker::<PartState, PartData>(&mut l, get)?;
    ui_host::add_to_linker::<PartState, PartData>(&mut l, get)?;
    Ok(l)
}

pub fn ctx_of<T>(accessor: &Accessor<T, PartData>) -> Arc<PartCtx> {
    accessor.with(|mut a| a.get().ctx.clone())
}

/// How much a part gives an import, in bytes (GIVEN_LIMIT).
fn given(values: impl IntoIterator<Item = impl AsRef<[u8]>>) -> usize {
    values.into_iter().map(|v| v.as_ref().len()).sum()
}

fn exec_error(message: impl Into<String>, for_person: bool) -> ExecError {
    ExecError {
        message: message.into(),
        exit_code: None,
        not_found: false,
        killed: false,
        stdout: String::new(),
        stderr: String::new(),
        for_person,
    }
}

fn no_permission(e: PluginError) -> ExecError {
    let (PluginError::User(e) | PluginError::Internal(e)) = e;
    exec_error(e, true)
}

fn gh_error(e: crate::github::ExecError) -> ExecError {
    ExecError {
        exit_code: match &e.code {
            Some(ExecCode::Number(n)) => i32::try_from(*n).ok(),
            _ => None,
        },
        not_found: matches!(&e.code, Some(ExecCode::Name(n)) if n == "ENOENT"),
        killed: e.killed == Some(true),
        stdout: e.stdout,
        stderr: e.stderr,
        for_person: false,
        message: e.message,
    }
}

// ---- host ----

impl host::Host for PartState {
    fn id(&mut self) -> Result<String> {
        Ok(self.ctx.id.clone())
    }
    fn version(&mut self) -> Result<String> {
        Ok(self.ctx.version.clone())
    }
    fn api(&mut self) -> Result<String> {
        Ok(gasho_wasm_host::API.into())
    }
    fn machine(&mut self) -> Result<types::MachineInfo> {
        Ok(types::MachineInfo {
            id: self.ctx.machine.id.clone(),
            name: (self.ctx.machine_name.lock().unwrap().clone()).unwrap_or_else(|| self.ctx.machine.name.clone()),
        })
    }
    fn settings(&mut self) -> Result<String> {
        Ok(Value::Object(self.ctx.settings.lock().unwrap().clone()).to_string())
    }
    fn folders(&mut self) -> Result<Vec<String>> {
        Ok(self.ctx.host.folders())
    }
    fn data_dir(&mut self) -> Result<String> {
        Ok(self.ctx.data_dir.to_string_lossy().into_owned())
    }
    fn log(&mut self, level: LogLevel, message: String) -> Result<()> {
        let level = match level {
            LogLevel::Debug => "debug",
            LogLevel::Info => "info",
            LogLevel::Warn => "warn",
            LogLevel::Error => "error",
        };
        let message: String = message.chars().take(4000).collect();
        log_local!("plugin {} ({level}): {message}", self.ctx.id);
        Ok(())
    }
}

// ---- github ----

impl github::Host for PartState {}

impl github::HostAttachment for PartState {
    fn media_type(&mut self, a: Resource<GithubImage>) -> Result<String> {
        Ok(self.core.table.get(&a)?.media_type.clone())
    }
    fn data(&mut self, a: Resource<GithubImage>) -> Result<Vec<u8>> {
        Ok(self.core.table.get(&a)?.data.to_vec())
    }
    fn src(&mut self, a: Resource<GithubImage>) -> Result<String> {
        let image = self.core.table.get(&a)?;
        let name = image.sha256.get_or_init(|| cache::sha256_hex(&image.data));
        self.ctx.assets.keep(&self.ctx.id, name, &image.data);
        Ok(format!("gasho-asset:{}/{name}", self.ctx.machine.id))
    }
    fn drop(&mut self, a: Resource<GithubImage>) -> Result<()> {
        self.core.table.delete(a)?;
        Ok(())
    }
}

/// Words for the operations log: on one line, and not too long.
pub fn in_short(words: &str, max: usize) -> String {
    let line = words.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    line.chars().take(max - 1).chain(['…']).collect()
}

/// What the operations log says of a write: `summary`, or the command where the plugin says nothing. A long argument (the
/// text of a comment) is cut.
fn said_of(summary: Option<&str>, args: &[String]) -> String {
    match summary.map(|s| in_short(s, SUMMARY_MAX)) {
        Some(s) if !s.is_empty() => s,
        _ => {
            let args: Vec<String> = args.iter().map(|a| in_short(a, ARG_MAX)).collect();
            in_short(&format!("gh {}", args.join(" ")), SUMMARY_MAX)
        }
    }
}

/// Logs a write that `said` is told of: the same on stdout, or, where the plugin says nothing, which command it is and of
/// which repository. The files of the log have the command either way, and not what the plugin says. The texts it writes (a
/// title, a comment) are in neither.
fn log_write(plugin: &str, summary: Option<&str>, said: &str, args: &[String], repo: &str) {
    // What follows `api` is a path or a flag.
    let words = if args.first().is_some_and(|a| a == "api") { 1 } else { 2 };
    let command = args.iter().take(words).map(String::as_str).collect::<Vec<_>>();
    let command = in_short(&format!("gh {}（{repo}）", command.join(" ")), SUMMARY_MAX);
    let kept = format!("plugin {plugin}: {command}");
    let shown = match summary.map(|s| in_short(s, SUMMARY_MAX)) {
        Some(s) if !s.is_empty() => format!("plugin {plugin}: {said}"),
        _ => kept.clone(),
    };
    write_log_as(None, module_path!(), &shown, &kept);
}

/// github.write, and write-noted with its `summary`.
fn write_github(
    ctx: Arc<PartCtx>,
    summary: Option<String>,
    args: Vec<String>,
    options: github::WriteOptions,
) -> impl Future<Output = Result<Result<github::Output, ExecError>>> + Send {
    // Asked as the import is called, before it waits: the call it comes from runs now.
    let write = ctx.groups.may_write();
    async move {
        if let Err(e) = ctx.github_permitted(GITHUB_WRITE) {
            return Ok(Err(e));
        }
        let Some(write) = write else {
            let since_2_2 = gasho_wasm_host::since(&ctx.api, SCREENS_WRITE_SINCE);
            return Ok(Err(exec_error(if since_2_2 { READ_ONLY_2 } else { READ_ONLY }, true)));
        };
        if given(args.iter().chain([&options.repo]).chain(&summary)) > GIVEN_LIMIT {
            return Ok(Err(exec_error(GIVEN_TOO_MUCH, true)));
        }
        let said = said_of(summary.as_deref(), &args);
        let copied = gh_args::check(gh_args::Kind::Write, &args)
            .and_then(|files| gh_args::same_repository(&args, &options.repo).map(|()| files))
            .and_then(|files| data_files::copied(&ctx.data_dir, &args, &files));
        // The copies are there until gh has ended.
        let (args, _copies) = match copied {
            Ok(c) => c,
            Err(why) => return Ok(Err(exec_error(why, true))),
        };
        // The call of a "write" method is in the log already. Told before gh runs: also what fails, or is cut, is there;
        // what is refused is not.
        if write.screen || summary.is_some() {
            // Also here: what is written while the Gasho server cannot be reached is not told later.
            log_write(&ctx.id, summary.as_deref(), &said, &args, &options.repo);
            (ctx.send)(DaemonToHub::PluginOperation {
                plugin: ctx.id.clone(),
                request_id: Some(write.request.clone()),
                summary: said,
            });
        }
        let ask = GitHubAsk {
            args,
            repo: Some(options.repo),
            max_age_seconds: None,
            timeout_ms: options.timeout_ms.map(i64::from),
            max_buffer: options.max_output.map(i64::from),
        };
        Ok(match ctx.github.write(ask).await {
            Ok(o) => Ok(github::Output {
                stdout: o.stdout,
                stderr: o.stderr,
            }),
            Err(e) => Err(gh_error(e)),
        })
    }
}

impl<T: Send + 'static> github::HostWithStore<T> for PartData {
    fn read(
        accessor: &Accessor<T, Self>,
        args: Vec<String>,
        options: github::ReadOptions,
    ) -> impl Future<Output = Result<Result<github::Output, ExecError>>> + Send {
        let ctx = ctx_of(accessor);
        async move {
            if let Err(e) = ctx.github_permitted(GITHUB_READ) {
                return Ok(Err(e));
            }
            if given(args.iter().chain(&options.repo)) > GIVEN_LIMIT {
                return Ok(Err(exec_error(GIVEN_TOO_MUCH, true)));
            }
            if let Err(why) = gh_args::check(gh_args::Kind::Read, &args) {
                return Ok(Err(exec_error(why, true)));
            }
            let ask = GitHubAsk {
                args,
                repo: options.repo,
                max_age_seconds: options.max_age_seconds.map(i64::from),
                timeout_ms: options.timeout_ms.map(i64::from),
                max_buffer: options.max_output.map(i64::from),
            };
            Ok(match ctx.github.read(ask).await {
                Ok(o) => Ok(github::Output {
                    stdout: o.stdout,
                    stderr: o.stderr,
                }),
                Err(e) => Err(gh_error(e)),
            })
        }
    }

    fn write(
        accessor: &Accessor<T, Self>,
        args: Vec<String>,
        options: github::WriteOptions,
    ) -> impl Future<Output = Result<Result<github::Output, ExecError>>> + Send {
        write_github(ctx_of(accessor), None, args, options)
    }

    fn write_noted(
        accessor: &Accessor<T, Self>,
        summary: String,
        args: Vec<String>,
        options: github::WriteOptions,
    ) -> impl Future<Output = Result<Result<github::Output, ExecError>>> + Send {
        write_github(ctx_of(accessor), Some(summary), args, options)
    }

    async fn read_attachment(
        accessor: &Accessor<T, Self>,
        url: String,
    ) -> Result<Result<Option<Resource<GithubImage>>, ExecError>> {
        let ctx = ctx_of(accessor);
        // Whatever plugin API it says: 2.0 has no such import.
        if let Err(e) = ctx.permitted(GITHUB_READ) {
            return Ok(Err(no_permission(e)));
        }
        Ok(match ctx.attachments.read(&url).await {
            Ok(Some(image)) => Ok(Some(accessor.with(|mut a| a.get().core.table.push(image))?)),
            Ok(None) => Ok(None),
            Err(e) => Err(exec_error(e, true)),
        })
    }
}

// ---- process ----

/// How much a part gives to run a command, apart from its stdin.
fn given_to_run(name: &str, args: &[String], cwd: Option<&str>, env: &[(String, String)]) -> usize {
    given([name]) + given(args) + given(cwd) + given(env.iter().flat_map(|(k, v)| [k, v]))
}

/// Why a command may not run here, or how it runs: its program, its folder, its arguments and variables.
fn command(
    ctx: &PartCtx,
    command: &str,
    args: &[String],
    cwd: Option<&str>,
    env: &[(String, String)],
) -> Result<tokio::process::Command, ExecError> {
    if !ctx.permissions.iter().any(|p| p == "process") {
        return Err(ExecError {
            not_found: true,
            ..exec_error(NO_PROCESS, true)
        });
    }
    if !ctx.command_allowed(command) {
        return Err(ExecError {
            not_found: true,
            ..exec_error(format!("{NOT_A_COMMAND}（{command}）"), true)
        });
    }
    if let Some(name) = run_rules::refused_name(env) {
        return Err(exec_error(format!("{BAD_ENV}{name}"), true));
    }
    let Some(cwd) = ctx.folder(cwd.map_or(ctx.data_dir.as_path(), Path::new)) else {
        return Err(exec_error(BAD_CWD, true));
    };
    let program = ctx.host.program(command);
    let path = run_rules::absolute_path(std::env::var_os("PATH").as_deref());
    let Some(program) = run_rules::find_program(&program, path.as_deref()) else {
        return Err(ExecError {
            not_found: true,
            ..exec_error(format!("gasho-daemon の PATH に {command} がありません。"), false)
        });
    };
    let mut c = tokio::process::Command::new(program);
    c.args(args)
        .current_dir(cwd)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .process_group(0)
        .kill_on_drop(true);
    match path {
        Some(p) => c.env("PATH", p),
        None => c.env_remove("PATH"),
    };
    Ok(c)
}

fn spawn_error(command: &str, e: &std::io::Error) -> ExecError {
    ExecError {
        not_found: e.kind() == std::io::ErrorKind::NotFound,
        ..exec_error(format!("{command} を動かせませんでした：{e}"), false)
    }
}

async fn read_capped(r: Option<impl tokio::io::AsyncRead + Unpin>, max: usize) -> (Vec<u8>, bool) {
    let Some(mut r) = r else {
        return (Vec::new(), false);
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => return (out, false),
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > max {
                    out.truncate(max);
                    return (out, true);
                }
            }
        }
    }
}

/// Runs a command and waits for it, as process.run says.
pub async fn run(
    ctx: &PartCtx,
    name: &str,
    args: &[String],
    options: process::RunOptions,
) -> Result<process::Output, ExecError> {
    let stdin = options.stdin.as_ref().map_or(0, Vec::len);
    if stdin + given_to_run(name, args, options.cwd.as_deref(), &options.env) > GIVEN_LIMIT {
        return Err(exec_error(GIVEN_TOO_MUCH, true));
    }
    let mut c = command(ctx, name, args, options.cwd.as_deref(), &options.env)?;
    let timeout = options
        .timeout_ms
        .map_or(RUN_TIMEOUT, |t| Duration::from_millis(u64::from(t.max(1))));
    let max = options
        .max_output
        .map_or(RUN_MAX_OUTPUT, |m| (m as usize).min(RUN_MAX_OUTPUT_LIMIT));
    c.stdin(if options.stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    // Dropped with the part while the command runs, the group is stopped.
    let (mut child, group) = ctx.running.spawn(&mut c).map_err(|e| spawn_error(name, &e))?;
    if let (Some(mut stdin), Some(data)) = (child.stdin.take(), options.stdin) {
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(&data).await;
        });
    }
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let work = async {
        let ((out, over_out), (err, over_err)) = tokio::join!(read_capped(stdout, max), read_capped(stderr, max));
        if over_out || over_err {
            group.stop();
        }
        let status = child.wait().await;
        group.ended();
        (out, err, over_out || over_err, status)
    };
    let (out, err, over, status) = match tokio::time::timeout(timeout, work).await {
        Ok(r) => r,
        Err(_) => {
            group.stop();
            return Err(ExecError {
                killed: true,
                ..exec_error(
                    format!("{name} が {} ms のうちに終わりませんでした。", timeout.as_millis()),
                    false,
                )
            });
        }
    };
    let (stdout, stderr) = (
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    );
    if over {
        return Err(ExecError {
            killed: true,
            stdout,
            stderr,
            ..exec_error(format!("{name} の出力が {max} バイトを超えました。"), false)
        });
    }
    match status {
        Ok(s) if s.success() => Ok(process::Output { stdout, stderr }),
        Ok(s) => Err(ExecError {
            exit_code: s.code(),
            killed: s.code().is_none(),
            stdout,
            stderr,
            ..exec_error(format!("{name} が失敗しました（{s}）。"), false)
        }),
        Err(e) => Err(exec_error(format!("{name}：{e}"), false)),
    }
}

impl process::Host for PartState {
    fn spawn(
        &mut self,
        name: String,
        args: Vec<String>,
        options: process::SpawnOptions,
    ) -> Result<Result<Resource<Child>, ExecError>> {
        if given_to_run(&name, &args, options.cwd.as_deref(), &options.env) > GIVEN_LIMIT {
            return Ok(Err(exec_error(GIVEN_TOO_MUCH, true)));
        }
        let mut c = match command(&self.ctx, &name, &args, options.cwd.as_deref(), &options.env) {
            Ok(c) => c,
            Err(e) => return Ok(Err(e)),
        };
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let (mut child, group) = match self.ctx.running.spawn(&mut c) {
            Ok((c, g)) => (c, Arc::new(g)),
            Err(e) => return Ok(Err(spawn_error(&name, &e))),
        };
        let (tx, rx) = tokio::sync::watch::channel(None);
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        let stopped = group.clone();
        tokio::spawn(async move {
            use std::os::unix::process::ExitStatusExt as _;
            let end = match child.wait().await {
                Ok(s) => (s.code(), s.signal()),
                Err(_) => (None, None),
            };
            group.ended();
            let _ = tx.send(Some(end));
        });
        let handle = Child {
            stdin,
            stdout,
            stderr,
            exit: rx,
            kill: Arc::new(move || stopped.stop()),
        };
        Ok(Ok(self.core.table.push(handle)?))
    }
}

impl<T: Send + 'static> process::HostWithStore<T> for PartData {
    fn run(
        accessor: &Accessor<T, Self>,
        name: String,
        args: Vec<String>,
        options: process::RunOptions,
    ) -> impl Future<Output = Result<Result<process::Output, ExecError>>> + Send {
        let ctx = ctx_of(accessor);
        async move { Ok(run(&ctx, &name, &args, options).await) }
    }
}

impl process::HostChild for PartState {
    fn kill(&mut self, c: Resource<Child>) -> Result<()> {
        (self.core.table.get(&c)?.kill)();
        Ok(())
    }

    fn drop(&mut self, c: Resource<Child>) -> Result<()> {
        // Child's Drop stops it when it still runs.
        self.core.table.delete(c)?;
        Ok(())
    }
}

impl<T: Send + 'static> process::HostChildWithStore<T> for PartData {
    fn write_stdin(
        mut host: Access<'_, T, Self>,
        c: Resource<Child>,
        data: StreamReader<u8>,
    ) -> Result<FutureReader<Result<(), process::StreamError>>> {
        let stdin = host.get().core.table.get_mut(&c)?.stdin.take();
        streams::write_stream(host, data, stdin)
    }

    fn read_stdout(mut host: Access<'_, T, Self>, c: Resource<Child>) -> Result<StreamReader<u8>> {
        let stdout = host.get().core.table.get_mut(&c)?.stdout.take();
        streams::read_stream(host, stdout)
    }

    fn read_stderr(mut host: Access<'_, T, Self>, c: Resource<Child>) -> Result<StreamReader<u8>> {
        let stderr = host.get().core.table.get_mut(&c)?.stderr.take();
        streams::read_stream(host, stderr)
    }

    fn wait(
        accessor: &Accessor<T, Self>,
        c: Resource<Child>,
    ) -> impl Future<Output = Result<process::ExitStatus>> + Send {
        let exit = accessor.with(|mut a| a.get().core.table.get(&c).map(|c| c.exit.clone()));
        async move {
            let mut exit = exit?;
            let end = match exit.wait_for(Option::is_some).await {
                Ok(v) => v.unwrap_or_default(),
                Err(_) => (None, None),
            };
            Ok(process::ExitStatus {
                code: end.0,
                signal: end.1,
            })
        }
    }
}

// ---- sessions ----

impl sessions::Host for PartState {
    fn all(&mut self) -> Result<Vec<Resource<Session>>> {
        let all = self.ctx.host.sessions();
        all.into_iter().map(|s| Ok(self.core.table.push(s)?)).collect()
    }

    fn get(&mut self, id: String) -> Result<Option<Resource<Session>>> {
        match self.ctx.host.sessions().into_iter().find(|s| s.id == id) {
            Some(s) => Ok(Some(self.core.table.push(s)?)),
            None => Ok(None),
        }
    }

    fn activity(&mut self, id: String) -> Result<sessions::SessionActivity> {
        let (turn_started_at, tool) = self.ctx.host.activity(&id);
        Ok(sessions::SessionActivity {
            turn_started_at,
            tool: tool.map(|(name, summary, started_at)| sessions::RunningTool {
                name,
                summary,
                started_at,
            }),
        })
    }

    fn can_ask_copy(&mut self, id: String) -> Result<Result<(), String>> {
        Ok(ask::can_ask(&self.ctx, &id))
    }

    fn ask_copy(
        &mut self,
        id: String,
        prompt: String,
        options: Resource<AskOptions>,
    ) -> Result<Result<Resource<Asked>, PluginError>> {
        let options = self.core.table.delete(options)?;
        if given([&prompt]) > GIVEN_LIMIT {
            return Ok(Err(PluginError::User(GIVEN_TOO_MUCH.into())));
        }
        Ok(match ask::ask(&self.ctx, &id, prompt, options) {
            Ok(asked) => Ok(self.core.table.push(asked)?),
            Err(e) => Err(e),
        })
    }
}

impl sessions::HostInputOptions for PartState {
    fn new(&mut self) -> Result<Resource<InputOptions>> {
        Ok(self.core.table.push(InputOptions::default())?)
    }
    fn set_model(&mut self, o: Resource<InputOptions>, model: String) -> Result<()> {
        self.core.table.get_mut(&o)?.model = Some(model);
        Ok(())
    }
    fn set_effort(&mut self, o: Resource<InputOptions>, effort: String) -> Result<()> {
        self.core.table.get_mut(&o)?.effort = Some(effort);
        Ok(())
    }
    fn set_ultracode(&mut self, o: Resource<InputOptions>, on: bool) -> Result<()> {
        self.core.table.get_mut(&o)?.ultracode = Some(on);
        Ok(())
    }
    fn set_agent_model(&mut self, o: Resource<InputOptions>, model: String) -> Result<()> {
        self.core.table.get_mut(&o)?.agent_model = Some(model);
        Ok(())
    }
    fn set_agent_effort(&mut self, o: Resource<InputOptions>, effort: String) -> Result<()> {
        self.core.table.get_mut(&o)?.agent_effort = Some(effort);
        Ok(())
    }
    fn drop(&mut self, o: Resource<InputOptions>) -> Result<()> {
        self.core.table.delete(o)?;
        Ok(())
    }
}

impl sessions::HostLaunchOptions for PartState {
    fn new(&mut self, cwd: String) -> Result<Resource<LaunchOptions>> {
        Ok(self.core.table.push(LaunchOptions {
            cwd,
            ..Default::default()
        })?)
    }
    fn set_name(&mut self, o: Resource<LaunchOptions>, name: String) -> Result<()> {
        self.core.table.get_mut(&o)?.name = Some(name);
        Ok(())
    }
    fn set_trust(&mut self, o: Resource<LaunchOptions>, trust: bool) -> Result<()> {
        self.core.table.get_mut(&o)?.trust = trust;
        Ok(())
    }
    fn set_agent(&mut self, o: Resource<LaunchOptions>, agent: String) -> Result<()> {
        self.core.table.get_mut(&o)?.agent = Some(agent);
        Ok(())
    }
    fn set_model(&mut self, o: Resource<LaunchOptions>, model: String) -> Result<()> {
        self.core.table.get_mut(&o)?.model = Some(model);
        Ok(())
    }
    fn set_effort(&mut self, o: Resource<LaunchOptions>, effort: String) -> Result<()> {
        self.core.table.get_mut(&o)?.effort = Some(effort);
        Ok(())
    }
    fn set_profile(&mut self, o: Resource<LaunchOptions>, profile: String) -> Result<()> {
        self.core.table.get_mut(&o)?.profile = Some(profile);
        Ok(())
    }
    fn set_tables(&mut self, o: Resource<LaunchOptions>, on: bool) -> Result<()> {
        self.core.table.get_mut(&o)?.tables = on;
        Ok(())
    }
    fn drop(&mut self, o: Resource<LaunchOptions>) -> Result<()> {
        self.core.table.delete(o)?;
        Ok(())
    }
}

/// sessions.launch and sessions.start.
async fn start<T: Send + 'static>(
    accessor: &Accessor<T, PartData>,
    options: Resource<LaunchOptions>,
) -> Result<Result<sessions::Started, sessions::LaunchError>> {
    let (ctx, o) = accessor.with(|mut a| {
        let s = a.get();
        (s.ctx.clone(), s.core.table.delete(options))
    });
    let o = o?;
    let origin = Origin::now(&ctx);
    if let Err(PluginError::User(e) | PluginError::Internal(e)) = ctx.permitted("session.launch") {
        return Ok(Err(sessions::LaunchError::Failed(e)));
    }
    let texts_given = [&o.name, &o.agent, &o.model, &o.effort, &o.profile];
    if given(texts_given.into_iter().flatten().chain([&o.cwd])) > GIVEN_LIMIT {
        return Ok(Err(sessions::LaunchError::Failed(GIVEN_TOO_MUCH.into())));
    }
    let host = ctx.host.clone();
    let summary = operations::launched(&o);
    let run = async move { Ok(json_of(host.launch(o).await)) };
    let r = done(operations::changed(&ctx, origin, |_| summary, Box::pin(run)).await);
    if r["needsTrust"] == json!(true) {
        return Ok(Err(sessions::LaunchError::NeedsTrust(texts(&r["trustWarnings"]))));
    }
    if let Some(e) = failed(&r) {
        return Ok(Err(sessions::LaunchError::Failed(e)));
    }
    Ok(Ok(sessions::Started {
        id: r["sessionId"].as_str().unwrap_or_default().to_string(),
        warning: r["warning"].as_str().map(str::to_string),
    }))
}

/// What worktrees.remove and worktrees.remove-unused come to.
enum Removal {
    Failed(String),
    HasChanges(worktrees::Changes),
    Removed(worktrees::Removed),
}

fn removal(r: &Value) -> Removal {
    if let Some(c) = r.get("changes").filter(|c| c.is_object()) {
        let n = |k: &str| c[k].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0);
        return Removal::HasChanges(worktrees::Changes {
            uncommitted: n("uncommitted"),
            unpushed: n("unpushed"),
        });
    }
    if let Some(e) = failed(r) {
        return Removal::Failed(e);
    }
    Removal::Removed(worktrees::Removed {
        sessions: texts(&r["ended"]),
        warning: r["warning"].as_str().map(str::to_string),
    })
}

/// The texts of a list; none for what is not one.
fn texts(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

fn json_of(r: CommandResult) -> Value {
    serde_json::to_value(r).unwrap_or(Value::Null)
}

/// A command of the screens (HubToDaemon, as JSON without its requestId), run as they run it: its result, as JSON. It
/// changes a session or a worktree: `origin` and `summary` are for the operations log.
async fn command_of(ctx: &PartCtx, origin: Origin, summary: impl FnOnce(&PartCtx) -> String, m: Value) -> Value {
    if given([m.to_string()]) > GIVEN_LIMIT {
        return json!({"ok": false, "error": GIVEN_TOO_MUCH});
    }
    let host = ctx.host.clone();
    let run = async move { Ok(json_of(host.command(m).await)) };
    done(operations::changed(ctx, origin, summary, Box::pin(run)).await)
}

/// What a change came to, when it is always tried.
fn done(r: Result<Value, String>) -> Value {
    r.unwrap_or_else(|e| json!({"ok": false, "error": e}))
}

fn failed(r: &Value) -> Option<String> {
    if r["ok"] == json!(true) {
        return None;
    }
    Some(r["error"].as_str().unwrap_or("失敗しました。").to_string())
}

fn object(fields: Vec<(&str, Value)>) -> Value {
    Value::Object(
        fields
            .into_iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

impl<T: Send + 'static> sessions::HostWithStore<T> for PartData {
    // Never called: the feature conversation is not linked (linker).
    async fn conversation(
        _accessor: &Accessor<T, Self>,
        _id: String,
        _max_turns: u32,
    ) -> Result<Result<String, PluginError>> {
        Ok(Err(PluginError::Internal(
            "sessions.conversation はまだありません。".into(),
        )))
    }

    async fn messages(
        accessor: &Accessor<T, Self>,
        id: String,
        max: u32,
    ) -> Result<Result<Vec<Resource<Message>>, PluginError>> {
        let ctx = ctx_of(accessor);
        let said = match messages::messages(&ctx, &id, max).await {
            Ok(said) => said,
            Err(e) => return Ok(Err(e)),
        };
        accessor.with(|mut a| {
            let table = &mut a.get().core.table;
            let said: Result<_> = said.into_iter().map(|m| Ok(table.push(m)?)).collect();
            Ok(Ok(said?))
        })
    }

    fn send_input(
        accessor: &Accessor<T, Self>,
        id: String,
        text: String,
        options: Resource<InputOptions>,
    ) -> impl Future<Output = Result<Result<sessions::InputResult, PluginError>>> + Send {
        let (ctx, o) = accessor.with(|mut a| {
            let s = a.get();
            (s.ctx.clone(), s.core.table.delete(options))
        });
        let origin = Origin::now(&ctx);
        async move {
            let o = o?;
            if let Err(e) = ctx.permitted("session.input") {
                return Ok(Err(e));
            }
            let r = command_of(
                &ctx,
                origin,
                |ctx| operations::of_session(ctx, "セッションに送信", &id),
                object(vec![
                    ("type", "session.input".into()),
                    ("sessionId", id.as_str().into()),
                    ("text", text.into()),
                    ("model", o.model.map_or(Value::Null, Into::into)),
                    ("effort", o.effort.map_or(Value::Null, Into::into)),
                    ("ultracode", o.ultracode.map_or(Value::Null, Into::into)),
                    ("agentModel", o.agent_model.map_or(Value::Null, Into::into)),
                    ("agentEffort", o.agent_effort.map_or(Value::Null, Into::into)),
                    ("via", format!("plugin:{}", ctx.id).into()),
                ]),
            )
            .await;
            if let Some(e) = failed(&r) {
                return Ok(Err(PluginError::User(e)));
            }
            Ok(Ok(sessions::InputResult {
                queued: r["queued"] == json!(true),
                warning: r["warning"].as_str().map(str::to_string),
                unapplied: texts(&r["unapplied"]),
            }))
        }
    }

    async fn start(
        accessor: &Accessor<T, Self>,
        options: Resource<LaunchOptions>,
    ) -> Result<Result<sessions::Started, sessions::LaunchError>> {
        start(accessor, options).await
    }

    async fn launch(
        accessor: &Accessor<T, Self>,
        options: Resource<LaunchOptions>,
    ) -> Result<Result<String, sessions::LaunchError>> {
        Ok(start(accessor, options).await?.map(|s| s.id))
    }

    fn resume(
        accessor: &Accessor<T, Self>,
        id: String,
    ) -> impl Future<Output = Result<Result<sessions::Resumed, PluginError>>> + Send {
        let ctx = ctx_of(accessor);
        let origin = Origin::now(&ctx);
        async move {
            if let Err(e) = ctx.permitted("session.launch") {
                return Ok(Err(e));
            }
            let r = command_of(
                &ctx,
                origin,
                |ctx| operations::of_session(ctx, "セッションを開き直し", &id),
                json!({"type": "session.resume", "sessionId": id}),
            )
            .await;
            if let Some(e) = failed(&r) {
                return Ok(Err(PluginError::User(e)));
            }
            Ok(Ok(sessions::Resumed {
                id: r["sessionId"].as_str().unwrap_or_default().to_string(),
                warning: r["warning"].as_str().map(str::to_string),
            }))
        }
    }

    fn wake(accessor: &Accessor<T, Self>, id: String) -> impl Future<Output = Result<Result<(), PluginError>>> + Send {
        let ctx = ctx_of(accessor);
        let origin = Origin::now(&ctx);
        async move {
            if let Err(e) = ctx.permitted("session.launch") {
                return Ok(Err(e));
            }
            let r = command_of(
                &ctx,
                origin,
                |ctx| operations::of_session(ctx, "セッションを休止から復帰", &id),
                json!({"type": "session.wake", "sessionId": id}),
            )
            .await;
            Ok(failed(&r).map_or(Ok(()), |e| Err(PluginError::User(e))))
        }
    }

    fn remove(
        accessor: &Accessor<T, Self>,
        id: String,
    ) -> impl Future<Output = Result<Result<(), PluginError>>> + Send {
        let ctx = ctx_of(accessor);
        let origin = Origin::now(&ctx);
        async move {
            if let Err(e) = ctx.permitted("session.remove") {
                return Ok(Err(e));
            }
            let via = format!("plugin:{}", ctx.id);
            let r = command_of(
                &ctx,
                origin,
                |ctx| operations::of_session(ctx, "セッションを削除", &id),
                json!({"type": "session.remove", "sessionId": id, "via": via}),
            )
            .await;
            Ok(failed(&r).map_or(Ok(()), |e| Err(PluginError::User(e))))
        }
    }
}

// ---- worktrees ----

impl worktrees::Host for PartState {
    fn all(&mut self) -> Result<Vec<Resource<Worktree>>> {
        let all = self.ctx.host.worktrees();
        all.into_iter().map(|w| Ok(self.core.table.push(w)?)).collect()
    }
}

impl<T: Send + 'static> worktrees::HostWithStore<T> for PartData {
    async fn remove_unused(
        accessor: &Accessor<T, Self>,
        path: String,
        options: worktrees::RemoveOptions,
        unused_for_ms: u64,
    ) -> Result<Result<worktrees::Removed, worktrees::RemoveUnusedError>> {
        use worktrees::RemoveUnusedError as E;
        let ctx = ctx_of(accessor);
        let origin = Origin::now(&ctx);
        if let Err(PluginError::User(e) | PluginError::Internal(e)) = ctx.permitted("worktree.remove") {
            return Ok(Err(E::Failed(e)));
        }
        if given(options.branch.iter().chain(&options.pushed).chain([&path])) > GIVEN_LIMIT {
            return Ok(Err(E::Failed(GIVEN_TOO_MUCH.into())));
        }
        let asked = RemoveUnused {
            path: path.clone(),
            branch: options.branch.clone(),
            force: options.force,
            pushed: options.pushed,
            unused_for: Duration::from_millis(unused_for_ms),
        };
        let host = ctx.host.clone();
        let run = async move { host.remove_unused(asked).await.map(json_of) };
        let summary = |ctx: &PartCtx| operations::worktree_removed(ctx, &path, options.branch.as_deref());
        Ok(match operations::changed(&ctx, origin, summary, Box::pin(run)).await {
            Err(why) => Err(E::InUse(why)),
            Ok(r) => match removal(&r) {
                Removal::Removed(r) => Ok(r),
                Removal::HasChanges(c) => Err(E::HasChanges(c)),
                Removal::Failed(e) => Err(E::Failed(e)),
            },
        })
    }

    fn remove(
        accessor: &Accessor<T, Self>,
        path: String,
        options: worktrees::RemoveOptions,
    ) -> impl Future<Output = Result<Result<worktrees::Removed, worktrees::RemoveError>>> + Send {
        let ctx = ctx_of(accessor);
        let origin = Origin::now(&ctx);
        async move {
            if let Err(PluginError::User(e) | PluginError::Internal(e)) = ctx.permitted("worktree.remove") {
                return Ok(Err(worktrees::RemoveError::Failed(e)));
            }
            let r = command_of(
                &ctx,
                origin,
                |ctx| operations::worktree_removed(ctx, &path, options.branch.as_deref()),
                object(vec![
                    ("type", "worktree.remove".into()),
                    ("path", path.as_str().into()),
                    ("branch", json!(options.branch)),
                    ("force", options.force.into()),
                    ("pushed", json!(options.pushed)),
                    ("via", format!("plugin:{}", ctx.id).into()),
                ]),
            )
            .await;
            Ok(match removal(&r) {
                Removal::Removed(r) => Ok(r),
                Removal::HasChanges(c) => Err(worktrees::RemoveError::HasChanges(c)),
                Removal::Failed(e) => Err(worktrees::RemoveError::Failed(e)),
            })
        }
    }
}

// ---- shared ----

impl shared::Host for PartState {}

impl<T: Send + 'static> shared::HostWithStore<T> for PartData {
    fn get(
        accessor: &Accessor<T, Self>,
        key: String,
    ) -> impl Future<Output = Result<Result<Option<String>, PluginError>>> + Send {
        let ctx = ctx_of(accessor);
        async move { Ok(Ok(ctx.shared.lock().unwrap().get(&key).map(Value::to_string))) }
    }

    fn set(
        accessor: &Accessor<T, Self>,
        key: String,
        value: String,
    ) -> impl Future<Output = Result<Result<(), PluginError>>> + Send {
        let ctx = ctx_of(accessor);
        async move {
            if given([&key, &value]) > GIVEN_LIMIT {
                return Ok(Err(PluginError::User(GIVEN_TOO_MUCH.into())));
            }
            let Ok(value) = serde_json::from_str::<Value>(&value) else {
                return Ok(Err(PluginError::User(BAD_JSON.into())));
            };
            if value.to_string().len() > SHARED_LIMIT {
                return Ok(Err(PluginError::User(SHARED_TOO_LARGE.into())));
            }
            let Some(plugins) = ctx.plugins.upgrade() else {
                return Ok(Err(PluginError::User(NO_SHARED_ANSWER.into())));
            };
            let (request_id, answer) = plugins.ask_shared();
            (ctx.send)(DaemonToHub::PluginSharedSet {
                key: key.clone(),
                plugin: ctx.id.clone(),
                request_id: request_id.clone(),
                value: value.clone(),
            });
            let r = match tokio::time::timeout(SHARED_WAIT, answer).await {
                Ok(Ok(None)) => {
                    ctx.shared.lock().unwrap().insert(key, value);
                    Ok(())
                }
                Ok(Ok(Some(e))) => Err(PluginError::User(e)),
                _ => {
                    plugins.forget_shared(&request_id);
                    Err(PluginError::User(NO_SHARED_ANSWER.into()))
                }
            };
            Ok(r)
        }
    }
}

// ---- hub ----

impl hub::Host for PartState {}

impl<T: Send + 'static> hub::HostWithStore<T> for PartData {
    /// Through the Gasho server, which passes it to the plugin's hub part (gasho-plugin-host, 4rtofl/Gasho.Epic#1176):
    /// plugin.hub.call, answered with plugin.hub.result. Sent only to a Gasho server that says it relays it
    /// (hub.features "plugin.hub"), not by its version; with another, the part is told it cannot be passed on.
    fn call(
        accessor: &Accessor<T, Self>,
        method: String,
        params: String,
    ) -> impl Future<Output = Result<Result<String, PluginError>>> + Send {
        let ctx = ctx_of(accessor);
        async move {
            if given([&method, &params]) > GIVEN_LIMIT {
                return Ok(Err(PluginError::User(GIVEN_TOO_MUCH.into())));
            }
            let Ok(params) = serde_json::from_str::<Value>(&params) else {
                return Ok(Err(PluginError::User(BAD_JSON.into())));
            };
            let Some(plugins) = ctx.plugins.upgrade() else {
                return Ok(Err(PluginError::User(NO_HUB.into())));
            };
            let Some((request_id, answer)) = plugins.ask_hub() else {
                return Ok(Err(PluginError::User(NOT_RELAYED.into())));
            };
            (ctx.send)(DaemonToHub::PluginHubCall {
                method,
                params: Some(params),
                plugin: ctx.id.clone(),
                request_id: request_id.clone(),
            });
            Ok(match tokio::time::timeout(HUB_WAIT, answer).await {
                Ok(Ok(Ok(v))) => Ok(v.unwrap_or(Value::Null).to_string()),
                Ok(Ok(Err(e))) => Err(PluginError::User(e)),
                _ => {
                    plugins.forget_hub(&request_id);
                    Err(PluginError::User(NO_HUB_ANSWER.into()))
                }
            })
        }
    }
}

// ---- ui-host ----

impl ui_host::Host for PartState {
    fn invalidate(&mut self, instance: String) -> Result<()> {
        // Only a view it has: a name of its own making is of no page.
        if self.ctx.views.has(&instance) {
            self.ctx.redraws.view(instance);
        }
        Ok(())
    }

    fn refresh(&mut self) -> Result<()> {
        self.ctx.redraws.contributions();
        Ok(())
    }

    fn screen_of(&mut self, instance: String) -> Result<Option<Resource<Screen>>> {
        if !self.ctx.views.has(&instance) {
            return Ok(None);
        }
        let screen = Screen::of_view(instance, self.ctx.screens.clone(), self.ctx.permissions.clone());
        Ok(Some(self.core.table.push(screen)?))
    }
}
