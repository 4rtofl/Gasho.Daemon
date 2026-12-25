// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a component may ask of gh (github.read, github.write), by the arguments it gives (4rtofl/Gasho.Epic#1338): the
//! subcommands of COMMANDS with the flags listed there, and nothing else. The arguments are read as gh reads them (cobra
//! and pflag, and its own `gh api`); what this does not know, or cannot read, is refused, with a sentence that says which
//! argument and why. Widening it: a row here, one in tests.rs, and docs/wasm-plugins.md.
//!
//! What gh may do that a component may not have through it:
//! - ask another host (`--hostname`, a URL, `--repo HOST/OWNER/REPO`)
//! - read files, stdin or the environment of gasho-daemon (`--input`, `-F key=@file`, `--jq env`, `--template`). Only
//!   github.write takes a text from a file, and only from one in the plugin's data-dir (File, data_files.rs)
//! - change GitHub in github.read: `gh api` sends a POST as soon as it has a field, and a GraphQL document may hold a
//!   mutation (graphql.rs)
//! - reach the rest of GitHub's API: settings, webhooks, keys, tokens (listed, CREDENTIALS)
//! - change another repository than github.write is told (same_repository)
//! - open a browser or an editor, or run an alias or an extension.

mod graphql;
#[cfg(test)]
mod table;
#[cfg(test)]
mod tests;

use graphql::Operation;

/// github.read or github.write.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Read,
    Write,
}

/// A value that names a file for gh to read: `args[index][start..]` is its path.
#[derive(Debug, PartialEq)]
pub struct File {
    pub index: usize,
    pub start: usize,
}

/// What a flag takes, and what its value must be.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Takes {
    /// A flag of its own: `--flag`, `--flag=true`, `--flag=false`.
    Nothing,
    /// Any text: gh gives it to GitHub, or compares it.
    Text,
    /// Digits.
    Number,
    /// The names of `--json`.
    Fields,
    /// OWNER/REPO of github.com.
    Repo,
    /// A file whose text gh reads.
    File,
    /// A jq program.
    Jq,
    /// `gh api`: a method that changes GitHub.
    Method,
    /// `gh api -f key=value`: a text as it is.
    RawField,
    /// `gh api -F key=value`: a number, true, false, null, a text, or `@file`.
    Field,
}

struct Flag {
    long: &'static str,
    short: Option<u8>,
    takes: Takes,
}

const fn flag(long: &'static str, takes: Takes) -> Flag {
    Flag {
        long,
        short: None,
        takes,
    }
}

const fn short(long: &'static str, short: u8, takes: Takes) -> Flag {
    Flag {
        long,
        short: Some(short),
        takes,
    }
}

/// What a subcommand takes besides its flags.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Operands {
    None,
    /// The number of an issue or pull request, or a run's ID: no URL (it may name another host) and no branch.
    Number,
    /// `gh issue transfer <number> <OWNER/REPO>`.
    NumberAndRepo,
    /// `gh repo list <owner>`.
    Owner,
    /// `gh api <endpoint>`: rest_path, or "graphql".
    Endpoint,
}

struct Command {
    kind: Kind,
    /// "pr list", as it is written: the first arguments, before any flag. No alias (`pr ls`).
    name: &'static str,
    operands: Operands,
    /// Whether it needs `--repo` (without it gh asks git in the folder gasho-daemon runs in).
    repo: bool,
    flags: &'static [Flag],
}

use Takes::{Fields, Jq, Nothing, Number, RawField, Text};

const REPO: Flag = short("repo", b'R', Takes::Repo);
const JSON: Flag = flag("json", Fields);
const JQ: Flag = short("jq", b'q', Jq);
const LIMIT: Flag = short("limit", b'L', Number);
const BODY: Flag = short("body", b'b', Text);
const BODY_FILE: Flag = short("body-file", b'F', Takes::File);
const COMMENT: Flag = short("comment", b'c', Text);

const fn read(name: &'static str, operands: Operands, flags: &'static [Flag]) -> Command {
    Command {
        kind: Kind::Read,
        name,
        operands,
        repo: true,
        flags,
    }
}

const fn write(name: &'static str, operands: Operands, flags: &'static [Flag]) -> Command {
    Command {
        kind: Kind::Write,
        name,
        operands,
        repo: true,
        flags,
    }
}

/// Everything a component may run. The flags and their letters are those of gh 2.108 (cli/cli, pkg/cmd): a letter may
/// mean another flag in another subcommand (`-w` is `--web` in `pr list`, `--workflow` in `run list`).
const COMMANDS: &[Command] = &[
    read(
        "issue list",
        Operands::None,
        &[
            REPO,
            JSON,
            JQ,
            LIMIT,
            short("state", b's', Text),
            short("label", b'l', Text),
            short("author", b'A', Text),
            flag("app", Text),
            short("assignee", b'a', Text),
            flag("mention", Text),
            short("milestone", b'm', Text),
            short("search", b'S', Text),
        ],
    ),
    read(
        "pr list",
        Operands::None,
        &[
            REPO,
            JSON,
            JQ,
            LIMIT,
            short("state", b's', Text),
            short("base", b'B', Text),
            short("head", b'H', Text),
            short("label", b'l', Text),
            short("author", b'A', Text),
            flag("app", Text),
            short("assignee", b'a', Text),
            short("search", b'S', Text),
            short("draft", b'd', Nothing),
        ],
    ),
    read(
        "issue view",
        Operands::Number,
        &[REPO, JSON, JQ, short("comments", b'c', Nothing)],
    ),
    read(
        "pr view",
        Operands::Number,
        &[REPO, JSON, JQ, short("comments", b'c', Nothing)],
    ),
    read(
        "pr checks",
        Operands::Number,
        &[REPO, JSON, JQ, flag("required", Nothing)],
    ),
    read(
        "run list",
        Operands::None,
        &[
            REPO,
            JSON,
            JQ,
            LIMIT,
            short("workflow", b'w', Text),
            short("branch", b'b', Text),
            short("user", b'u', Text),
            short("event", b'e', Text),
            flag("created", Text),
            short("commit", b'c', Text),
            short("status", b's', Text),
            short("all", b'a', Nothing),
        ],
    ),
    read(
        "run view",
        Operands::Number,
        &[
            REPO,
            JSON,
            JQ,
            short("attempt", b'a', Number),
            short("job", b'j', Number),
            flag("log", Nothing),
            flag("log-failed", Nothing),
            short("verbose", b'v', Nothing),
            flag("exit-status", Nothing),
        ],
    ),
    read(
        "workflow list",
        Operands::None,
        &[REPO, JSON, JQ, LIMIT, short("all", b'a', Nothing)],
    ),
    read(
        "label list",
        Operands::None,
        &[
            REPO,
            JSON,
            JQ,
            LIMIT,
            short("search", b'S', Text),
            flag("order", Text),
            flag("sort", Text),
        ],
    ),
    Command {
        kind: Kind::Read,
        name: "repo list",
        operands: Operands::Owner,
        repo: false,
        flags: &[
            JSON,
            JQ,
            LIMIT,
            flag("visibility", Text),
            flag("source", Nothing),
            flag("fork", Nothing),
            flag("archived", Nothing),
            flag("no-archived", Nothing),
            short("language", b'l', Text),
            flag("topic", Text),
        ],
    },
    Command {
        kind: Kind::Read,
        name: "api",
        operands: Operands::Endpoint,
        repo: false,
        flags: &[
            short("raw-field", b'f', RawField),
            short("field", b'F', Takes::Field),
            JQ,
            flag("allow-escape-sequences", Nothing),
        ],
    },
    Command {
        kind: Kind::Write,
        name: "api",
        operands: Operands::Endpoint,
        repo: false,
        flags: &[
            short("method", b'X', Takes::Method),
            short("raw-field", b'f', RawField),
            short("field", b'F', Takes::Field),
            JQ,
            flag("silent", Nothing),
            flag("allow-escape-sequences", Nothing),
        ],
    },
    write(
        "issue close",
        Operands::Number,
        &[REPO, COMMENT, short("reason", b'r', Text)],
    ),
    write("pr close", Operands::Number, &[REPO, COMMENT]),
    write("issue reopen", Operands::Number, &[REPO, COMMENT]),
    write("pr reopen", Operands::Number, &[REPO, COMMENT]),
    write(
        "issue edit",
        Operands::Number,
        &[
            REPO,
            short("title", b't', Text),
            BODY,
            BODY_FILE,
            flag("add-assignee", Text),
            flag("remove-assignee", Text),
            flag("add-label", Text),
            flag("remove-label", Text),
            flag("add-project", Text),
            flag("remove-project", Text),
            short("milestone", b'm', Text),
            flag("remove-milestone", Nothing),
        ],
    ),
    write(
        "pr edit",
        Operands::Number,
        &[
            REPO,
            short("title", b't', Text),
            BODY,
            BODY_FILE,
            short("base", b'B', Text),
            flag("add-reviewer", Text),
            flag("remove-reviewer", Text),
            flag("add-assignee", Text),
            flag("remove-assignee", Text),
            flag("add-label", Text),
            flag("remove-label", Text),
            flag("add-project", Text),
            flag("remove-project", Text),
            short("milestone", b'm', Text),
            flag("remove-milestone", Nothing),
        ],
    ),
    write("issue lock", Operands::Number, &[REPO, short("reason", b'r', Text)]),
    write("pr lock", Operands::Number, &[REPO, short("reason", b'r', Text)]),
    write("issue unlock", Operands::Number, &[REPO]),
    write("pr unlock", Operands::Number, &[REPO]),
    write("issue pin", Operands::Number, &[REPO]),
    write("issue unpin", Operands::Number, &[REPO]),
    write("issue transfer", Operands::NumberAndRepo, &[REPO]),
    write("issue comment", Operands::Number, &[REPO, BODY, BODY_FILE]),
    write("pr comment", Operands::Number, &[REPO, BODY, BODY_FILE]),
    // Without --admin, which merges past what the repository asks for.
    write(
        "pr merge",
        Operands::Number,
        &[
            REPO,
            short("merge", b'm', Nothing),
            short("squash", b's', Nothing),
            short("rebase", b'r', Nothing),
            flag("auto", Nothing),
            flag("disable-auto", Nothing),
            short("delete-branch", b'd', Nothing),
            flag("match-head-commit", Text),
            short("subject", b't', Text),
            BODY,
            BODY_FILE,
        ],
    ),
    write("pr ready", Operands::Number, &[REPO, flag("undo", Nothing)]),
    write("pr update-branch", Operands::Number, &[REPO, flag("rebase", Nothing)]),
    write(
        "run rerun",
        Operands::Number,
        &[REPO, flag("failed", Nothing), short("job", b'j', Number)],
    ),
];

/// Whether gh may be run with `args`: the files it would read (github.write alone), or a sentence for the person that
/// says which argument is refused and why.
pub fn check(kind: Kind, args: &[String]) -> Result<Vec<File>, String> {
    let (command, rest) = command_of(kind, args)?;
    let given = parse(command, args, rest).map_err(|why| refused(command.name, &why))?;
    let files = allowed(command, &given).map_err(|why| refused(command.name, &why))?;
    Ok(files)
}

/// Whether the repository `args` change (`--repo`, or the path of the REST API) is `repo`, the one github.write is told:
/// the operations log says that one, and what gasho-daemon kept of it is dropped. `args` are those check allowed. A
/// GraphQL document names what it changes by an ID: nothing to compare.
pub fn same_repository(args: &[String], repo: &str) -> Result<(), String> {
    let (command, rest) = command_of(Kind::Write, args)?;
    let given = parse(command, args, rest)?;
    let mut named: Vec<String> = given
        .flags
        .iter()
        .filter(|g| g.flag.takes == Takes::Repo)
        .map(|g| g.value.to_string())
        .collect();
    if let (Operands::Endpoint, [endpoint]) = (command.operands, &given.operands[..])
        && let Some([_, owner, name, ..]) = parts(endpoint).as_deref()
    {
        named.push(format!("{owner}/{name}"));
    }
    let key = |r: &str| crate::github::repo_key(Some(r));
    match named.iter().find(|n| key(n) != key(repo)) {
        None => Ok(()),
        Some(n) => Err(refused(
            command.name,
            &format!(
                "options.repo（「{}」）と、引数のリポジトリ（「{}」）が違います。同じにしてください。",
                shown(repo),
                shown(n)
            ),
        )),
    }
}

fn refused(command: &str, why: &str) -> String {
    format!("このプラグインは、gh の「{command}」をこの引数では使えません。{why}")
}

/// An argument as the person is shown it.
fn shown(arg: &str) -> String {
    let mut s: String = arg
        .chars()
        .take(40)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if arg.chars().count() > 40 {
        s.push('…');
    }
    s
}

/// The subcommand `args` starts with, and how many of them name it. Written out, before any flag: cobra also finds it
/// after flags, and by its aliases.
fn command_of(kind: Kind, args: &[String]) -> Result<(&'static Command, usize), String> {
    let first = args.first().map(String::as_str).unwrap_or_default();
    let (name, count) = match args.get(1) {
        Some(second) if first != "api" => (format!("{first} {second}"), 2),
        _ => (first.to_string(), 1),
    };
    let named = |c: &&Command| c.name == name && c.name.split(' ').count() == count;
    if let Some(c) = COMMANDS.iter().find(|c| c.kind == kind && named(c)) {
        return Ok((c, count));
    }
    let why = match (COMMANDS.iter().any(|c| named(&c)), kind) {
        (true, Kind::Read) => "GitHub を変えるので、github.write で使います。",
        (true, Kind::Write) => "GitHub を変えないので、github.read で使います。",
        (false, _) => "使えるのは、Gasho.Daemon の docs/wasm-plugins.md にある副コマンドだけです。",
    };
    Err(format!(
        "このプラグインは、gh の「{}」を使えません。{why}",
        shown(&name)
    ))
}

/// A flag given, with its value: `args[index][start..]`, or nothing for one that takes none.
struct Given<'a> {
    flag: &'static Flag,
    value: &'a str,
    index: usize,
    start: usize,
}

struct Parsed<'a> {
    flags: Vec<Given<'a>>,
    operands: Vec<&'a str>,
}

/// Reads the flags and the operands as pflag does (FlagSet.parseArgs), of the flags `command` lists.
fn parse<'a>(command: &'static Command, args: &'a [String], from: usize) -> Result<Parsed<'a>, String> {
    let mut out = Parsed {
        flags: Vec::new(),
        operands: Vec::new(),
    };
    let mut i = from;
    while let Some(arg) = args.get(i) {
        let index = i;
        i += 1;
        if arg.contains('\0') {
            return Err("引数に、使えない文字（NUL）があります。".into());
        }
        if arg == "--" {
            return Err("「--」は使えません。オプションと値だけを渡してください。".into());
        }
        // The next argument, whatever it looks like, is the value of a flag that takes one and was given none.
        let mut next = |flag: &'static Flag| {
            let Some(value) = args.get(i) else {
                return Err(format!("「--{}」の値がありません。", flag.long));
            };
            i += 1;
            Ok(Given {
                flag,
                value,
                index: i - 1,
                start: 0,
            })
        };
        if let Some(body) = arg.strip_prefix("--") {
            let (name, value) = match body.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (body, None),
            };
            let flag = command
                .flags
                .iter()
                .find(|f| f.long == name)
                .ok_or_else(|| not_a_flag(&format!("--{name}")))?;
            out.flags.push(match value {
                Some(value) => Given {
                    flag,
                    value,
                    index,
                    start: arg.len() - value.len(),
                },
                None if flag.takes == Nothing => Given {
                    flag,
                    value: "true",
                    index,
                    start: 0,
                },
                None => next(flag)?,
            });
        } else if arg.len() > 1 && arg.starts_with('-') {
            // -Rvalue, -R=value, -R value, and flags that take nothing put together (-dR value).
            let mut at = 1;
            while let Some(&letter) = arg.as_bytes().get(at) {
                let flag = command
                    .flags
                    .iter()
                    .find(|f| f.short == Some(letter))
                    .ok_or_else(|| not_a_flag(arg))?;
                // A letter of ours is ASCII: what follows it starts a character.
                let rest = &arg[at + 1..];
                if rest.len() > 1 && rest.starts_with('=') {
                    out.flags.push(Given {
                        flag,
                        value: &rest[1..],
                        index,
                        start: at + 2,
                    });
                    break;
                }
                if flag.takes == Nothing {
                    out.flags.push(Given {
                        flag,
                        value: "true",
                        index,
                        start: 0,
                    });
                    at += 1;
                    continue;
                }
                out.flags.push(if rest.is_empty() {
                    next(flag)?
                } else {
                    Given {
                        flag,
                        value: rest,
                        index,
                        start: at + 1,
                    }
                });
                break;
            }
        } else {
            out.operands.push(arg);
        }
    }
    Ok(out)
}

fn not_a_flag(arg: &str) -> String {
    format!(
        "オプション「{}」は使えません（使えるのは、Gasho.Daemon の docs/wasm-plugins.md にあるものだけです）。",
        shown(arg)
    )
}

fn allowed(command: &Command, given: &Parsed) -> Result<Vec<File>, String> {
    let mut files = Vec::new();
    for g in &given.flags {
        let name = g.flag.long;
        let bad = |must: &str| Err(format!("「--{name}」の値「{}」は使えません。{must}", shown(g.value)));
        match g.flag.takes {
            Nothing if !matches!(g.value, "true" | "false") => return bad("true か false にしてください。"),
            Number if !number(g.value) => return bad("数字だけにしてください。"),
            Fields if g.value.is_empty() || !g.value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b',') => {
                return bad("項目の名前を「,」でつないでください。");
            }
            Takes::Repo if !repository(g.value) => return bad(ONLY_GITHUB),
            Takes::Method if !matches!(g.value, "POST" | "PATCH" | "PUT" | "DELETE") => {
                return bad("POST・PATCH・PUT・DELETE のどれかにしてください。");
            }
            Jq => jq(g.value)?,
            Takes::File => files.push(File {
                index: g.index,
                start: g.start,
            }),
            _ => {}
        }
    }
    if command.repo && !given.flags.iter().any(|g| g.flag.long == "repo") {
        return Err("「--repo OWNER/REPO」が要ります。".into());
    }
    match (command.operands, &given.operands[..]) {
        (Operands::None, []) => {}
        (Operands::Number, [n]) if number(n) => {}
        (Operands::Number, _) => {
            return Err("番号を、数字で 1 つだけ渡してください（URL とブランチの名前は使えません）。".into());
        }
        (Operands::NumberAndRepo, [n, to]) if number(n) && repository(to) => {}
        (Operands::NumberAndRepo, _) => {
            return Err("番号（数字だけ）と、移す先の github.com の OWNER/REPO を渡してください。".into());
        }
        (Operands::Owner, [o])
            if !o.is_empty() && o.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') => {}
        (Operands::Owner, _) => return Err("持ち主の名前（OWNER）を 1 つだけ渡してください。".into()),
        (Operands::Endpoint, [endpoint]) => files.extend(api(command.kind, endpoint, &given.flags)?),
        (Operands::Endpoint, _) => return Err("API の path を 1 つだけ渡してください。".into()),
        (Operands::None, [o, ..]) => {
            return Err(format!(
                "「{}」は使えません。オプションだけを渡してください。",
                shown(o)
            ));
        }
    }
    Ok(files)
}

const ONLY_GITHUB: &str = "github.com の OWNER/REPO だけを使えます。";

/// The number of an issue or a pull request, a run's ID, a limit.
fn number(s: &str) -> bool {
    !s.is_empty() && s.len() <= 20 && s.bytes().all(|b| b.is_ascii_digit())
}

/// OWNER/REPO, or github.com/OWNER/REPO: gh also takes another host before them, and URLs.
fn repository(s: &str) -> bool {
    let s = s.strip_prefix("github.com/").unwrap_or(s);
    s.split_once('/')
        .is_some_and(|(owner, name)| plain_name(owner) && plain_name(name))
}

/// The name of an owner or of a repository.
fn plain_name(s: &str) -> bool {
    !matches!(s, "" | "." | "..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// gh runs a jq program with its own environment (`env`, `$ENV`), and it is refused wherever a program names it, in a
/// string too (a string may hold a program: "\(env)"). So are the modules, which are files.
fn jq(program: &str) -> Result<(), String> {
    program
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .find(|w| matches!(*w, "env" | "ENV" | "import" | "include"))
        .map_or(Ok(()), |w| Err(format!("「--jq」の中で「{w}」は使えません。")))
}

/// gh fills these in from git, in the folder gasho-daemon runs in: `{owner}`, `{repo}`, `{branch}`, `:owner`, ….
fn placeholder(s: &str) -> bool {
    let braces = s.split('{').skip(1).any(|rest| {
        rest.split_once('}')
            .is_some_and(|(name, _)| !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase()))
    });
    let colon = s.split(':').skip(1).any(|rest| {
        ["owner", "repo", "branch"].iter().any(|name| {
            rest.strip_prefix(name)
                .is_some_and(|after| !after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
        })
    });
    braces || colon
}

/// `gh api`: a path of github.com's REST API (GET in github.read, `--method` in github.write), or "graphql".
fn api(kind: Kind, endpoint: &str, flags: &[Given]) -> Result<Vec<File>, String> {
    let method = flags.iter().any(|g| g.flag.takes == Takes::Method);
    let fields: Vec<&Given> = flags
        .iter()
        .filter(|g| matches!(g.flag.takes, RawField | Takes::Field))
        .collect();
    let graphql = endpoint == "graphql";
    if !graphql {
        rest_path(kind, endpoint)?;
        if kind == Kind::Read && !fields.is_empty() {
            return Err(
                "「-f」「-F」を付けると、GitHub を変える要求（POST）になります。検索の条件は、path の「?」のあとに書いてください。"
                    .into(),
            );
        }
        if kind == Kind::Write && !method {
            return Err("「--method」（POST・PATCH・PUT・DELETE）が要ります。".into());
        }
    } else if method {
        return Err("graphql に「--method」は使えません。".into());
    }
    let mut files = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    let mut query = None;
    for g in fields {
        let Some((key, value)) = g.value.split_once('=') else {
            return Err(format!("「{}」は、「名前=値」の形にしてください。", shown(g.value)));
        };
        if !(name(key) || !graphql && nested(key)) {
            return Err(format!("「{}」は、値の名前に使えません。", shown(key)));
        }
        if graphql && names.contains(&key) {
            return Err(format!("「{}」が 2 回あります。", shown(key)));
        }
        names.push(key);
        if g.flag.takes == Takes::Field {
            if value.starts_with('@') {
                if kind == Kind::Read {
                    return Err(format!("「{key}」の値を、ファイルや標準入力から読むことはできません。"));
                }
                files.push(File {
                    index: g.index,
                    start: g.start + key.len() + "=@".len(),
                });
            } else if placeholder(value) {
                return Err(format!(
                    "「{key}」の値の「{}」は、gh が置き換えます。文字のまま渡すときは「-f」を使ってください。",
                    shown(value)
                ));
            }
        }
        if graphql && key == "query" {
            if g.flag.takes != RawField {
                return Err("graphql の query は、「-f query=…」で渡してください。".into());
            }
            query = Some(value);
        }
    }
    if graphql {
        let Some(query) = query else {
            return Err("graphql には、「-f query=…」が要ります。".into());
        };
        if let Some(field) = CREDENTIALS.iter().find(|f| query.contains(**f)) {
            return Err(format!("GraphQL の「{field}」は、認証情報なので使えません。"));
        }
        // By the word, before the document is read: GitHub may read it otherwise than graphql.rs, and its keywords have
        // no other spelling.
        if kind == Kind::Read && ["mutation", "subscription"].iter().any(|k| query.contains(k)) {
            return Err(
                "GraphQL の mutation は GitHub を変えるので、github.write で使います（github.read の query には、\
                 コメントや文字列の中にも「mutation」「subscription」と書けません）。"
                    .into(),
            );
        }
        let operations = graphql::operations(query).map_err(|why| format!("GraphQL の文書を読めません（{why}）。"))?;
        for o in operations {
            match (o, kind) {
                (Operation::Query, _) | (Operation::Mutation, Kind::Write) => {}
                (Operation::Mutation, Kind::Read) => {
                    return Err("GraphQL の mutation は GitHub を変えるので、github.write で使います。".into());
                }
                (Operation::Subscription, _) => return Err("GraphQL の subscription は使えません。".into()),
            }
        }
    }
    Ok(files)
}

/// A name of GraphQL: neither gh's nested keys (`a[b]`) nor another way to write "query".
fn name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// A key of the body of a REST request: `labels[]`, `config[url]`.
fn nested(key: &str) -> bool {
    let Some((first, rest)) = key.split_once('[') else {
        return false;
    };
    let Some(rest) = rest.strip_suffix(']') else {
        return false;
    };
    name(first) && rest.split("][").all(|k| k.is_empty() || name(k))
}

/// Fields of GraphQL that hold a login: one that clones a repository, and the codes that recover an account. By their
/// names, wherever a document has them.
const CREDENTIALS: &[&str] = &["tempCloneToken", "recoveryCodes"];

/// A path of the REST API, with its query, of those a component may use (listed). gh sends a URL ("://") wherever it
/// says, fills in placeholders, and takes one "/" at the start away; anything but plain characters is refused, and so
/// are the parts that would make the path another one ("..", "//"), encoded too.
fn rest_path(kind: Kind, endpoint: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("API の path「{}」は使えません。{why}", shown(endpoint)));
    if endpoint.contains("://") {
        return bad("github.com の API の path だけを、「repos/OWNER/REPO/…」の形で渡してください。");
    }
    if placeholder(endpoint) {
        return bad("「{owner}」「:repo」などの置き換えは使えません。");
    }
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-._~%/?&=,+@:".contains(&b);
    if !endpoint.bytes().all(plain) {
        return bad("ほかの文字は、「%」の形（URL エンコード）で書いてください。");
    }
    let Some(parts) = parts(endpoint) else {
        return bad("「%」の形が正しくないか、使えない文字があります。");
    };
    if parts.iter().any(|p| p.split('/').any(|p| matches!(p, "" | "." | ".."))) {
        return bad("「//」「.」「..」のある path は使えません。");
    }
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    if parts[0].eq_ignore_ascii_case("graphql") {
        return bad("GraphQL は、「graphql」と書いてください。");
    }
    if !listed(kind, &parts) {
        return bad("使えるのは、Gasho.Daemon の docs/wasm-plugins.md にある path だけです。");
    }
    Ok(())
}

/// The paths a component may read or change, with all that is under them. The rest of the API also has what a login can
/// be made of: `repos/O/R` has a token to clone a private repository, others have webhooks, keys, runners' tokens.
fn listed(kind: Kind, parts: &[&str]) -> bool {
    match (kind, parts) {
        (Kind::Read, ["user" | "rate_limit"] | ["user", "packages", ..]) => true,
        (Kind::Read, ["orgs" | "users", owner, "packages", ..]) => plain_name(owner),
        (Kind::Read, ["repos", owner, name, "actions", "runs" | "jobs" | "workflows", ..])
        | (
            Kind::Read,
            [
                "repos",
                owner,
                name,
                "assignees" | "branches" | "commits" | "compare" | "issues" | "labels" | "milestones" | "pulls",
                ..,
            ],
        )
        | (Kind::Write, ["repos", owner, name, "issues" | "labels" | "milestones" | "pulls", ..]) => {
            plain_name(owner) && plain_name(name)
        }
        _ => false,
    }
}

/// The parts of a path between its "/", each decoded once (`%40o%2Fpkg` is one part: "@o/pkg"), without its query. None
/// when one is not a text, or would still be another one when decoded again, or read by what takes "\\" for "/".
fn parts(endpoint: &str) -> Option<Vec<String>> {
    let path = endpoint.split('?').next().unwrap_or_default();
    path.strip_prefix('/')
        .unwrap_or(path)
        .split('/')
        .map(|p| {
            String::from_utf8(decoded(p))
                .ok()
                .filter(|p| !p.contains(|c: char| matches!(c, '%' | '\\') || c.is_control()))
        })
        .collect()
}

/// `%41` as "A".
fn decoded(part: &str) -> Vec<u8> {
    let b = part.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |at: usize| b.get(at).and_then(|c| char::from(*c).to_digit(16));
        if let (b'%', Some(high), Some(low)) = (b[i], hex(i + 1), hex(i + 2)) {
            out.push(u8::try_from(high * 16 + low).unwrap_or_default());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}
