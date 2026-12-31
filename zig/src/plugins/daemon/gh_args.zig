// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! What a component may ask of gh (github.read, github.write), by the arguments it gives (4rtofl/Gasho.Epic#1338): the
//! subcommands of `commands` with the flags listed there, and nothing else. The arguments are read as gh reads them
//! (cobra and pflag, and its own `gh api`); what this does not know, or cannot read, is refused, with a sentence that
//! says which argument and why. Widening it: a row here, one in gh_args/tests.zig, and docs/wasm-plugins.md.
//!
//! What gh may do that a component may not have through it:
//! - ask another host (`--hostname`, a URL, `--repo HOST/OWNER/REPO`)
//! - read files, stdin or the environment of gasho-daemon (`--input`, `-F key=@file`, `--jq env`, `--template`). Only
//!   github.write takes a text from a file, and only from one in the plugin's data-dir (File, data_files)
//! - change GitHub in github.read: `gh api` sends a POST as soon as it has a field, and a GraphQL document may hold a
//!   mutation (gh_args/graphql.zig)
//! - reach the rest of GitHub's API: settings, webhooks, keys, tokens (listed, credentials)
//! - change another repository than github.write is told (sameRepository)
//! - open a browser or an editor, or run an alias or an extension.

const std = @import("std");
const Allocator = std.mem.Allocator;
const github = @import("../../repo/github.zig");
pub const graphql = @import("gh_args/graphql.zig");

/// github.read or github.write.
pub const Kind = enum { read, write };

/// A value that names a file for gh to read: `args[index][start..]` is its path.
pub const File = struct { index: usize, start: usize };

pub const Error = error{ Refused, OutOfMemory };

/// What a flag takes, and what its value must be.
const Takes = enum {
    /// A flag of its own: `--flag`, `--flag=true`, `--flag=false`.
    nothing,
    /// Any text: gh gives it to GitHub, or compares it.
    text,
    /// Digits.
    number,
    /// The names of `--json`.
    fields,
    /// OWNER/REPO of github.com.
    repo,
    /// A file whose text gh reads.
    file,
    /// A jq program.
    jq,
    /// `gh api`: a method that changes GitHub.
    method,
    /// `gh api -f key=value`: a text as it is.
    raw_field,
    /// `gh api -F key=value`: a number, true, false, null, a text, or `@file`.
    field,
};

const Flag = struct {
    long: []const u8,
    short: ?u8 = null,
    takes: Takes,
};

fn flag(long: []const u8, takes: Takes) Flag {
    return .{ .long = long, .takes = takes };
}

fn short(long: []const u8, letter: u8, takes: Takes) Flag {
    return .{ .long = long, .short = letter, .takes = takes };
}

/// What a subcommand takes besides its flags.
const Operands = enum {
    none,
    /// The number of an issue or pull request, or a run's ID: no URL (it may name another host) and no branch.
    number,
    /// `gh issue transfer <number> <OWNER/REPO>`.
    number_and_repo,
    /// `gh repo list <owner>`.
    owner,
    /// `gh api <endpoint>`: restPath, or "graphql".
    endpoint,
};

const Command = struct {
    kind: Kind,
    /// "pr list", as it is written: the first arguments, before any flag. No alias (`pr ls`).
    name: []const u8,
    operands: Operands,
    /// Whether it needs `--repo` (without it gh asks git in the folder gasho-daemon runs in).
    repo: bool = true,
    flags: []const Flag,
};

const repo_flag = short("repo", 'R', .repo);
const json_flag = flag("json", .fields);
const jq_flag = short("jq", 'q', .jq);
const limit_flag = short("limit", 'L', .number);
const body_flag = short("body", 'b', .text);
const body_file_flag = short("body-file", 'F', .file);
const comment_flag = short("comment", 'c', .text);

fn read(name: []const u8, operands: Operands, flags: []const Flag) Command {
    return .{ .kind = .read, .name = name, .operands = operands, .flags = flags };
}

fn write(name: []const u8, operands: Operands, flags: []const Flag) Command {
    return .{ .kind = .write, .name = name, .operands = operands, .flags = flags };
}

/// Everything a component may run. The flags and their letters are those of gh 2.108 (cli/cli, pkg/cmd): a letter may
/// mean another flag in another subcommand (`-w` is `--web` in `pr list`, `--workflow` in `run list`).
const commands = [_]Command{
    read("issue list", .none, &.{
        repo_flag,
        json_flag,
        jq_flag,
        limit_flag,
        short("state", 's', .text),
        short("label", 'l', .text),
        short("author", 'A', .text),
        flag("app", .text),
        short("assignee", 'a', .text),
        flag("mention", .text),
        short("milestone", 'm', .text),
        short("search", 'S', .text),
    }),
    read("pr list", .none, &.{
        repo_flag,
        json_flag,
        jq_flag,
        limit_flag,
        short("state", 's', .text),
        short("base", 'B', .text),
        short("head", 'H', .text),
        short("label", 'l', .text),
        short("author", 'A', .text),
        flag("app", .text),
        short("assignee", 'a', .text),
        short("search", 'S', .text),
        short("draft", 'd', .nothing),
    }),
    read("issue view", .number, &.{ repo_flag, json_flag, jq_flag, short("comments", 'c', .nothing) }),
    read("pr view", .number, &.{ repo_flag, json_flag, jq_flag, short("comments", 'c', .nothing) }),
    read("pr checks", .number, &.{ repo_flag, json_flag, jq_flag, flag("required", .nothing) }),
    read("run list", .none, &.{
        repo_flag,
        json_flag,
        jq_flag,
        limit_flag,
        short("workflow", 'w', .text),
        short("branch", 'b', .text),
        short("user", 'u', .text),
        short("event", 'e', .text),
        flag("created", .text),
        short("commit", 'c', .text),
        short("status", 's', .text),
        short("all", 'a', .nothing),
    }),
    read("run view", .number, &.{
        repo_flag,
        json_flag,
        jq_flag,
        short("attempt", 'a', .number),
        short("job", 'j', .number),
        flag("log", .nothing),
        flag("log-failed", .nothing),
        short("verbose", 'v', .nothing),
        flag("exit-status", .nothing),
    }),
    read("workflow list", .none, &.{ repo_flag, json_flag, jq_flag, limit_flag, short("all", 'a', .nothing) }),
    read("label list", .none, &.{
        repo_flag,
        json_flag,
        jq_flag,
        limit_flag,
        short("search", 'S', .text),
        flag("order", .text),
        flag("sort", .text),
    }),
    .{ .kind = .read, .name = "repo list", .operands = .owner, .repo = false, .flags = &.{
        json_flag,
        jq_flag,
        limit_flag,
        flag("visibility", .text),
        flag("source", .nothing),
        flag("fork", .nothing),
        flag("archived", .nothing),
        flag("no-archived", .nothing),
        short("language", 'l', .text),
        flag("topic", .text),
    } },
    .{ .kind = .read, .name = "api", .operands = .endpoint, .repo = false, .flags = &.{
        short("raw-field", 'f', .raw_field),
        short("field", 'F', .field),
        jq_flag,
        flag("allow-escape-sequences", .nothing),
    } },
    .{ .kind = .write, .name = "api", .operands = .endpoint, .repo = false, .flags = &.{
        short("method", 'X', .method),
        short("raw-field", 'f', .raw_field),
        short("field", 'F', .field),
        jq_flag,
        flag("silent", .nothing),
        flag("allow-escape-sequences", .nothing),
    } },
    write("issue close", .number, &.{ repo_flag, comment_flag, short("reason", 'r', .text) }),
    write("pr close", .number, &.{ repo_flag, comment_flag }),
    write("issue reopen", .number, &.{ repo_flag, comment_flag }),
    write("pr reopen", .number, &.{ repo_flag, comment_flag }),
    write("issue edit", .number, &.{
        repo_flag,
        short("title", 't', .text),
        body_flag,
        body_file_flag,
        flag("add-assignee", .text),
        flag("remove-assignee", .text),
        flag("add-label", .text),
        flag("remove-label", .text),
        flag("add-project", .text),
        flag("remove-project", .text),
        short("milestone", 'm', .text),
        flag("remove-milestone", .nothing),
    }),
    write("pr edit", .number, &.{
        repo_flag,
        short("title", 't', .text),
        body_flag,
        body_file_flag,
        short("base", 'B', .text),
        flag("add-reviewer", .text),
        flag("remove-reviewer", .text),
        flag("add-assignee", .text),
        flag("remove-assignee", .text),
        flag("add-label", .text),
        flag("remove-label", .text),
        flag("add-project", .text),
        flag("remove-project", .text),
        short("milestone", 'm', .text),
        flag("remove-milestone", .nothing),
    }),
    write("issue lock", .number, &.{ repo_flag, short("reason", 'r', .text) }),
    write("pr lock", .number, &.{ repo_flag, short("reason", 'r', .text) }),
    write("issue unlock", .number, &.{repo_flag}),
    write("pr unlock", .number, &.{repo_flag}),
    write("issue pin", .number, &.{repo_flag}),
    write("issue unpin", .number, &.{repo_flag}),
    write("issue transfer", .number_and_repo, &.{repo_flag}),
    write("issue comment", .number, &.{ repo_flag, body_flag, body_file_flag }),
    write("pr comment", .number, &.{ repo_flag, body_flag, body_file_flag }),
    // Without --admin, which merges past what the repository asks for.
    write("pr merge", .number, &.{
        repo_flag,
        short("merge", 'm', .nothing),
        short("squash", 's', .nothing),
        short("rebase", 'r', .nothing),
        flag("auto", .nothing),
        flag("disable-auto", .nothing),
        short("delete-branch", 'd', .nothing),
        flag("match-head-commit", .text),
        short("subject", 't', .text),
        body_flag,
        body_file_flag,
    }),
    write("pr ready", .number, &.{ repo_flag, flag("undo", .nothing) }),
    write("pr update-branch", .number, &.{ repo_flag, flag("rebase", .nothing) }),
    write("run rerun", .number, &.{ repo_flag, flag("failed", .nothing), short("job", 'j', .number) }),
};

/// Whether gh may be run with `args`: the files it would read (github.write alone), or a sentence for the person that
/// says which argument is refused and why (`why`). Both are in `arena`.
pub fn check(arena: Allocator, kind: Kind, args: []const []const u8, why: *[]const u8) Error![]const File {
    const command, const rest = try commandOf(arena, kind, args, why);
    var said: []const u8 = "";
    const given = parse(arena, command, args, rest, &said) catch |e| return refusedBy(arena, e, command.name, said, why);
    return allowed(arena, command, given, &said) catch |e| return refusedBy(arena, e, command.name, said, why);
}

/// Whether the repository `args` change (`--repo`, or the path of the REST API) is `repo`, the one github.write is told:
/// the operations log says that one, and what gasho-daemon kept of it is dropped. `args` are those check allowed. A
/// GraphQL document names what it changes by an ID: nothing to compare.
pub fn sameRepository(arena: Allocator, args: []const []const u8, repo: []const u8, why: *[]const u8) Error!void {
    const command, const rest = try commandOf(arena, .write, args, why);
    const given = try parse(arena, command, args, rest, why);
    var named: std.ArrayList([]const u8) = .empty;
    for (given.flags) |g| if (g.flag.takes == .repo) try named.append(arena, g.value);
    if (command.operands == .endpoint and given.operands.len == 1) {
        if (try parts(arena, given.operands[0])) |p| if (p.len >= 3) {
            try named.append(arena, try std.fmt.allocPrint(arena, "{s}/{s}", .{ p[1], p[2] }));
        };
    }
    const wanted = try github.repoKey(arena, repo);
    for (named.items) |n| {
        const key = try github.repoKey(arena, n);
        const same = if (key) |k| wanted != null and std.mem.eql(u8, k, wanted.?) else wanted == null;
        if (same) continue;
        const text = try std.fmt.allocPrint(
            arena,
            "options.repo（「{s}」）と、引数のリポジトリ（「{s}」）が違います。同じにしてください。",
            .{ try shown(arena, repo), try shown(arena, n) },
        );
        return refusedBy(arena, error.Refused, command.name, text, why);
    }
}

fn refusedBy(arena: Allocator, e: Error, command: []const u8, said: []const u8, why: *[]const u8) Error {
    if (e == error.OutOfMemory) return error.OutOfMemory;
    why.* = try std.fmt.allocPrint(arena, "このプラグインは、gh の「{s}」をこの引数では使えません。{s}", .{ command, said });
    return error.Refused;
}

fn refuse(why: *[]const u8, text: []const u8) error{Refused} {
    why.* = text;
    return error.Refused;
}

fn refuseWith(arena: Allocator, why: *[]const u8, comptime fmt: []const u8, values: anytype) Error {
    why.* = try std.fmt.allocPrint(arena, fmt, values);
    return error.Refused;
}

/// An argument as the person is shown it: 40 characters, without control characters.
fn shown(arena: Allocator, arg: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    var count: usize = 0;
    while (i < arg.len) {
        const len = @min(std.unicode.utf8ByteSequenceLength(arg[i]) catch 1, arg.len - i);
        if (count == 40) {
            try out.appendSlice(arena, "…");
            break;
        }
        const c = arg[i..][0..len];
        try out.appendSlice(arena, if (isControl(c)) " " else c);
        i += len;
        count += 1;
    }
    return out.items;
}

/// Whether the UTF-8 character `c` is of Unicode's category Cc.
fn isControl(c: []const u8) bool {
    return (c.len == 1 and (c[0] < 0x20 or c[0] == 0x7f)) or (c.len == 2 and c[0] == 0xc2 and c[1] >= 0x80 and c[1] <= 0x9f);
}

/// The subcommand `args` starts with, and how many of them name it. Written out, before any flag: cobra also finds it
/// after flags, and by its aliases.
fn commandOf(arena: Allocator, kind: Kind, args: []const []const u8, why: *[]const u8) Error!struct { *const Command, usize } {
    const first = if (args.len > 0) args[0] else "";
    const two = args.len > 1 and !std.mem.eql(u8, first, "api");
    const name = if (two) try std.fmt.allocPrint(arena, "{s} {s}", .{ first, args[1] }) else first;
    const count: usize = if (two) 2 else 1;
    var other = false;
    for (&commands) |*c| {
        if (!std.mem.eql(u8, c.name, name) or std.mem.count(u8, c.name, " ") + 1 != count) continue;
        if (c.kind == kind) return .{ c, count };
        other = true;
    }
    const because: []const u8 = if (!other)
        "使えるのは、Gasho.Daemon の docs/wasm-plugins.md にある副コマンドだけです。"
    else switch (kind) {
        .read => "GitHub を変えるので、github.write で使います。",
        .write => "GitHub を変えないので、github.read で使います。",
    };
    return refuseWith(arena, why, "このプラグインは、gh の「{s}」を使えません。{s}", .{ try shown(arena, name), because });
}

/// A flag given, with its value: `args[index][start..]`, or nothing for one that takes none.
const Given = struct {
    flag: *const Flag,
    value: []const u8,
    index: usize,
    start: usize,
};

const Parsed = struct {
    flags: []const Given,
    operands: []const []const u8,
};

fn findLong(command: *const Command, name: []const u8) ?*const Flag {
    for (command.flags) |*f| if (std.mem.eql(u8, f.long, name)) return f;
    return null;
}

fn findShort(command: *const Command, letter: u8) ?*const Flag {
    for (command.flags) |*f| if (f.short == letter) return f;
    return null;
}

/// The next argument, whatever it looks like, is the value of a flag that takes one and was given none.
fn nextValue(arena: Allocator, args: []const []const u8, i: *usize, f: *const Flag, why: *[]const u8) Error!Given {
    if (i.* >= args.len) return refuseWith(arena, why, "「--{s}」の値がありません。", .{f.long});
    i.* += 1;
    return .{ .flag = f, .value = args[i.* - 1], .index = i.* - 1, .start = 0 };
}

/// Reads the flags and the operands as pflag does (FlagSet.parseArgs), of the flags `command` lists.
fn parse(arena: Allocator, command: *const Command, args: []const []const u8, from: usize, why: *[]const u8) Error!Parsed {
    var flags: std.ArrayList(Given) = .empty;
    var operands: std.ArrayList([]const u8) = .empty;
    var i = from;
    while (i < args.len) {
        const arg = args[i];
        const index = i;
        i += 1;
        if (std.mem.indexOfScalar(u8, arg, 0) != null) return refuse(why, "引数に、使えない文字（NUL）があります。");
        if (std.mem.eql(u8, arg, "--")) return refuse(why, "「--」は使えません。オプションと値だけを渡してください。");
        if (std.mem.cutPrefix(u8, arg, "--")) |body| {
            const eq = std.mem.indexOfScalar(u8, body, '=');
            const name = if (eq) |at| body[0..at] else body;
            const value: ?[]const u8 = if (eq) |at| body[at + 1 ..] else null;
            const f = findLong(command, name) orelse return notAFlag(arena, try std.fmt.allocPrint(arena, "--{s}", .{name}), why);
            try flags.append(arena, if (value) |v|
                .{ .flag = f, .value = v, .index = index, .start = arg.len - v.len }
            else if (f.takes == .nothing)
                .{ .flag = f, .value = "true", .index = index, .start = 0 }
            else
                try nextValue(arena, args, &i, f, why));
        } else if (arg.len > 1 and arg[0] == '-') {
            // -Rvalue, -R=value, -R value, and flags that take nothing put together (-dR value).
            var at: usize = 1;
            while (at < arg.len) {
                const f = findShort(command, arg[at]) orelse return notAFlag(arena, arg, why);
                const rest = arg[at + 1 ..];
                if (rest.len > 1 and rest[0] == '=') {
                    try flags.append(arena, .{ .flag = f, .value = rest[1..], .index = index, .start = at + 2 });
                    break;
                }
                if (f.takes == .nothing) {
                    try flags.append(arena, .{ .flag = f, .value = "true", .index = index, .start = 0 });
                    at += 1;
                    continue;
                }
                try flags.append(arena, if (rest.len == 0)
                    try nextValue(arena, args, &i, f, why)
                else
                    .{ .flag = f, .value = rest, .index = index, .start = at + 1 });
                break;
            }
        } else {
            try operands.append(arena, arg);
        }
    }
    return .{ .flags = flags.items, .operands = operands.items };
}

fn notAFlag(arena: Allocator, arg: []const u8, why: *[]const u8) Error {
    return refuseWith(
        arena,
        why,
        "オプション「{s}」は使えません（使えるのは、Gasho.Daemon の docs/wasm-plugins.md にあるものだけです）。",
        .{try shown(arena, arg)},
    );
}

fn isOneOf(value: []const u8, list: []const []const u8) bool {
    for (list) |x| if (std.mem.eql(u8, value, x)) return true;
    return false;
}

fn allowed(arena: Allocator, command: *const Command, given: Parsed, why: *[]const u8) Error![]const File {
    var files: std.ArrayList(File) = .empty;
    var has_repo = false;
    for (given.flags) |g| {
        const value = g.value;
        const must: ?[]const u8 = switch (g.flag.takes) {
            .nothing => if (isOneOf(value, &.{ "true", "false" })) null else "true か false にしてください。",
            .number => if (number(value)) null else "数字だけにしてください。",
            .fields => fields: {
                for (value) |b| if (!std.ascii.isAlphanumeric(b) and b != ',') break :fields "項目の名前を「,」でつないでください。";
                break :fields if (value.len == 0) "項目の名前を「,」でつないでください。" else null;
            },
            .repo => if (repository(value)) null else only_github,
            .method => if (isOneOf(value, &.{ "POST", "PATCH", "PUT", "DELETE" })) null else "POST・PATCH・PUT・DELETE のどれかにしてください。",
            .jq => jq: {
                try jqProgram(arena, value, why);
                break :jq null;
            },
            .file => file: {
                try files.append(arena, .{ .index = g.index, .start = g.start });
                break :file null;
            },
            else => null,
        };
        if (must) |m| return refuseWith(arena, why, "「--{s}」の値「{s}」は使えません。{s}", .{ g.flag.long, try shown(arena, value), m });
        if (std.mem.eql(u8, g.flag.long, "repo")) has_repo = true;
    }
    if (command.repo and !has_repo) return refuse(why, "「--repo OWNER/REPO」が要ります。");
    const o = given.operands;
    switch (command.operands) {
        .none => if (o.len != 0) return refuseWith(arena, why, "「{s}」は使えません。オプションだけを渡してください。", .{try shown(arena, o[0])}),
        .number => if (o.len != 1 or !number(o[0])) {
            return refuse(why, "番号を、数字で 1 つだけ渡してください（URL とブランチの名前は使えません）。");
        },
        .number_and_repo => if (o.len != 2 or !number(o[0]) or !repository(o[1])) {
            return refuse(why, "番号（数字だけ）と、移す先の github.com の OWNER/REPO を渡してください。");
        },
        .owner => {
            const good = o.len == 1 and o[0].len != 0 and for (o[0]) |b| {
                if (!std.ascii.isAlphanumeric(b) and b != '-' and b != '_') break false;
            } else true;
            if (!good) return refuse(why, "持ち主の名前（OWNER）を 1 つだけ渡してください。");
        },
        .endpoint => {
            if (o.len != 1) return refuse(why, "API の path を 1 つだけ渡してください。");
            try files.appendSlice(arena, try api(arena, command.kind, o[0], given.flags, why));
        },
    }
    return files.items;
}

const only_github = "github.com の OWNER/REPO だけを使えます。";

/// The number of an issue or a pull request, a run's ID, a limit.
fn number(s: []const u8) bool {
    if (s.len == 0 or s.len > 20) return false;
    for (s) |b| if (!std.ascii.isDigit(b)) return false;
    return true;
}

/// OWNER/REPO, or github.com/OWNER/REPO: gh also takes another host before them, and URLs.
fn repository(given: []const u8) bool {
    const s = std.mem.cutPrefix(u8, given, "github.com/") orelse given;
    const slash = std.mem.indexOfScalar(u8, s, '/') orelse return false;
    return plainName(s[0..slash]) and plainName(s[slash + 1 ..]);
}

/// The name of an owner or of a repository.
fn plainName(s: []const u8) bool {
    if (isOneOf(s, &.{ "", ".", ".." })) return false;
    for (s) |b| if (!std.ascii.isAlphanumeric(b) and b != '-' and b != '_' and b != '.') return false;
    return true;
}

/// Whether the character is a letter or a digit. Beyond ASCII, of the letters of the common scripts only (jq's names are
/// ASCII: another character splits, so that more is refused, never less).
fn alphanumeric(c: u21) bool {
    return switch (c) {
        '0'...'9', 'a'...'z', 'A'...'Z', 0xc0...0xd6, 0xd8...0xf6, 0xf8...0x2c1, 0x386, 0x388...0x3ff, 0x400...0x481 => true,
        0x48a...0x52f, 0x3041...0x3096, 0x30a1...0x30fa, 0x30fc...0x30ff, 0x3400...0x4dbf, 0x4e00...0x9fff => true,
        0xac00...0xd7a3, 0xff10...0xff19, 0xff21...0xff3a, 0xff41...0xff5a, 0xff66...0xff9f => true,
        else => false,
    };
}

/// gh runs a jq program with its own environment (`env`, `$ENV`), and it is refused wherever a program names it, in a
/// string too (a string may hold a program: "\(env)"). So are the modules, which are files.
fn jqProgram(arena: Allocator, program: []const u8, why: *[]const u8) Error!void {
    var start: usize = 0;
    var i: usize = 0;
    while (true) {
        var len: usize = 1;
        var inside = false;
        if (i < program.len) {
            len = @min(std.unicode.utf8ByteSequenceLength(program[i]) catch 1, program.len - i);
            const c: u21 = std.unicode.utf8Decode(program[i..][0..len]) catch 0;
            inside = c == '_' or alphanumeric(c);
        }
        if (!inside) {
            const word = program[start..i];
            if (isOneOf(word, &.{ "env", "ENV", "import", "include" })) {
                return refuseWith(arena, why, "「--jq」の中で「{s}」は使えません。", .{word});
            }
            if (i >= program.len) return;
            start = i + len;
        }
        i += len;
    }
}

/// gh fills these in from git, in the folder gasho-daemon runs in: `{owner}`, `{repo}`, `{branch}`, `:owner`, ….
fn placeholder(s: []const u8) bool {
    var braces = std.mem.splitScalar(u8, s, '{');
    _ = braces.next();
    while (braces.next()) |rest| {
        const end = std.mem.indexOfScalar(u8, rest, '}') orelse continue;
        const name = rest[0..end];
        if (name.len != 0 and for (name) |b| {
            if (!std.ascii.isLower(b)) break false;
        } else true) return true;
    }
    var colons = std.mem.splitScalar(u8, s, ':');
    _ = colons.next();
    while (colons.next()) |rest| {
        for ([_][]const u8{ "owner", "repo", "branch" }) |name| {
            const after = std.mem.cutPrefix(u8, rest, name) orelse continue;
            if (after.len == 0 or (!std.ascii.isAlphanumeric(after[0]) and after[0] != '_')) return true;
        }
    }
    return false;
}

/// `gh api`: a path of github.com's REST API (GET in github.read, `--method` in github.write), or "graphql".
fn api(arena: Allocator, kind: Kind, endpoint: []const u8, flags: []const Given, why: *[]const u8) Error![]const File {
    var method = false;
    var fields: std.ArrayList(Given) = .empty;
    for (flags) |g| {
        if (g.flag.takes == .method) method = true;
        if (g.flag.takes == .raw_field or g.flag.takes == .field) try fields.append(arena, g);
    }
    const is_graphql = std.mem.eql(u8, endpoint, "graphql");
    if (!is_graphql) {
        try restPath(arena, kind, endpoint, why);
        if (kind == .read and fields.items.len != 0) {
            return refuse(why, "「-f」「-F」を付けると、GitHub を変える要求（POST）になります。検索の条件は、path の「?」のあとに書いてください。");
        }
        if (kind == .write and !method) return refuse(why, "「--method」（POST・PATCH・PUT・DELETE）が要ります。");
    } else if (method) {
        return refuse(why, "graphql に「--method」は使えません。");
    }
    var files: std.ArrayList(File) = .empty;
    var names: std.ArrayList([]const u8) = .empty;
    var query: ?[]const u8 = null;
    for (fields.items) |g| {
        const eq = std.mem.indexOfScalar(u8, g.value, '=') orelse
            return refuseWith(arena, why, "「{s}」は、「名前=値」の形にしてください。", .{try shown(arena, g.value)});
        const key = g.value[0..eq];
        const value = g.value[eq + 1 ..];
        if (!(isName(key) or (!is_graphql and nested(key)))) {
            return refuseWith(arena, why, "「{s}」は、値の名前に使えません。", .{try shown(arena, key)});
        }
        if (is_graphql and isOneOf(key, names.items)) return refuseWith(arena, why, "「{s}」が 2 回あります。", .{try shown(arena, key)});
        try names.append(arena, key);
        if (g.flag.takes == .field) {
            if (value.len > 0 and value[0] == '@') {
                if (kind == .read) return refuseWith(arena, why, "「{s}」の値を、ファイルや標準入力から読むことはできません。", .{key});
                try files.append(arena, .{ .index = g.index, .start = g.start + key.len + "=@".len });
            } else if (placeholder(value)) {
                return refuseWith(
                    arena,
                    why,
                    "「{s}」の値の「{s}」は、gh が置き換えます。文字のまま渡すときは「-f」を使ってください。",
                    .{ key, try shown(arena, value) },
                );
            }
        }
        if (is_graphql and std.mem.eql(u8, key, "query")) {
            if (g.flag.takes != .raw_field) return refuse(why, "graphql の query は、「-f query=…」で渡してください。");
            query = value;
        }
    }
    if (is_graphql) {
        const q = query orelse return refuse(why, "graphql には、「-f query=…」が要ります。");
        for (credentials) |field| {
            if (std.mem.indexOf(u8, q, field) != null) {
                return refuseWith(arena, why, "GraphQL の「{s}」は、認証情報なので使えません。", .{field});
            }
        }
        // By the word, before the document is read: GitHub may read it otherwise than graphql.zig, and its keywords have
        // no other spelling.
        if (kind == .read and (std.mem.indexOf(u8, q, "mutation") != null or std.mem.indexOf(u8, q, "subscription") != null)) {
            return refuse(why, "GraphQL の mutation は GitHub を変えるので、github.write で使います（github.read の query には、" ++
                "コメントや文字列の中にも「mutation」「subscription」と書けません）。");
        }
        var said: []const u8 = "";
        const operations = graphql.operations(arena, q, &said) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Refused => return refuseWith(arena, why, "GraphQL の文書を読めません（{s}）。", .{said}),
        };
        for (operations) |op| switch (op) {
            .query => {},
            .mutation => if (kind == .read) return refuse(why, "GraphQL の mutation は GitHub を変えるので、github.write で使います。"),
            .subscription => return refuse(why, "GraphQL の subscription は使えません。"),
        };
    }
    return files.items;
}

/// A name of GraphQL: neither gh's nested keys (`a[b]`) nor another way to write "query".
fn isName(s: []const u8) bool {
    if (s.len == 0 or (!std.ascii.isAlphabetic(s[0]) and s[0] != '_')) return false;
    for (s) |b| if (!std.ascii.isAlphanumeric(b) and b != '_') return false;
    return true;
}

/// A key of the body of a REST request: `labels[]`, `config[url]`.
fn nested(key: []const u8) bool {
    const open = std.mem.indexOfScalar(u8, key, '[') orelse return false;
    const rest = std.mem.cutSuffix(u8, key[open + 1 ..], "]") orelse return false;
    if (!isName(key[0..open])) return false;
    var it = std.mem.splitSequence(u8, rest, "][");
    while (it.next()) |k| if (k.len != 0 and !isName(k)) return false;
    return true;
}

/// Fields of GraphQL that hold a login: one that clones a repository, and the codes that recover an account. By their
/// names, wherever a document has them.
const credentials = [_][]const u8{ "tempCloneToken", "recoveryCodes" };

/// A path of the REST API, with its query, of those a component may use (listed). gh sends a URL ("://") wherever it
/// says, fills in placeholders, and takes one "/" at the start away; anything but plain characters is refused, and so
/// are the parts that would make the path another one ("..", "//"), encoded too.
fn restPath(arena: Allocator, kind: Kind, endpoint: []const u8, why: *[]const u8) Error!void {
    const because: []const u8 = because: {
        if (std.mem.indexOf(u8, endpoint, "://") != null) break :because "github.com の API の path だけを、「repos/OWNER/REPO/…」の形で渡してください。";
        if (placeholder(endpoint)) break :because "「{owner}」「:repo」などの置き換えは使えません。";
        for (endpoint) |b| {
            if (!std.ascii.isAlphanumeric(b) and std.mem.indexOfScalar(u8, "-._~%/?&=,+@:", b) == null) {
                break :because "ほかの文字は、「%」の形（URL エンコード）で書いてください。";
            }
        }
        const p = try parts(arena, endpoint) orelse break :because "「%」の形が正しくないか、使えない文字があります。";
        for (p) |part| {
            var it = std.mem.splitScalar(u8, part, '/');
            while (it.next()) |x| if (isOneOf(x, &.{ "", ".", ".." })) break :because "「//」「.」「..」のある path は使えません。";
        }
        if (std.ascii.eqlIgnoreCase(p[0], "graphql")) break :because "GraphQL は、「graphql」と書いてください。";
        if (!listed(kind, p)) break :because "使えるのは、Gasho.Daemon の docs/wasm-plugins.md にある path だけです。";
        return;
    };
    return refuseWith(arena, why, "API の path「{s}」は使えません。{s}", .{ try shown(arena, endpoint), because });
}

/// The paths a component may read or change, with all that is under them. The rest of the API also has what a login can
/// be made of: `repos/O/R` has a token to clone a private repository, others have webhooks, keys, runners' tokens.
fn listed(kind: Kind, p: []const []const u8) bool {
    const first = p[0];
    if (kind == .read) {
        if (p.len == 1 and isOneOf(first, &.{ "user", "rate_limit" })) return true;
        if (p.len >= 2 and std.mem.eql(u8, first, "user") and std.mem.eql(u8, p[1], "packages")) return true;
        if (p.len >= 3 and isOneOf(first, &.{ "orgs", "users" }) and std.mem.eql(u8, p[2], "packages")) return plainName(p[1]);
    }
    if (p.len < 4 or !std.mem.eql(u8, first, "repos")) return false;
    const under = p[3];
    const good = switch (kind) {
        .read => isOneOf(under, &.{ "assignees", "branches", "commits", "compare", "issues", "labels", "milestones", "pulls" }) or
            (p.len >= 5 and std.mem.eql(u8, under, "actions") and isOneOf(p[4], &.{ "runs", "jobs", "workflows" })),
        .write => isOneOf(under, &.{ "issues", "labels", "milestones", "pulls" }),
    };
    return good and plainName(p[1]) and plainName(p[2]);
}

/// The parts of a path between its "/", each decoded once (`%40o%2Fpkg` is one part: "@o/pkg"), without its query. Null
/// when one is not a text, or would still be another one when decoded again, or read by what takes "\\" for "/".
fn parts(arena: Allocator, endpoint: []const u8) Allocator.Error!?[]const []const u8 {
    const path = endpoint[0 .. std.mem.indexOfScalar(u8, endpoint, '?') orelse endpoint.len];
    var out: std.ArrayList([]const u8) = .empty;
    var it = std.mem.splitScalar(u8, std.mem.cutPrefix(u8, path, "/") orelse path, '/');
    while (it.next()) |p| {
        const d = try decoded(arena, p);
        if (!std.unicode.utf8ValidateSlice(d)) return null;
        for (d, 0..) |b, i| {
            if (b == '%' or b == '\\' or b < 0x20 or b == 0x7f) return null;
            if (b == 0xc2 and i + 1 < d.len and d[i + 1] <= 0x9f) return null;
        }
        try out.append(arena, d);
    }
    return out.items;
}

/// `%41` as "A".
fn decoded(arena: Allocator, part: []const u8) Allocator.Error![]const u8 {
    var out: std.ArrayList(u8) = .empty;
    var i: usize = 0;
    while (i < part.len) {
        if (part[i] == '%' and i + 2 < part.len) {
            const high: ?u8 = std.fmt.charToDigit(part[i + 1], 16) catch null;
            const low: ?u8 = std.fmt.charToDigit(part[i + 2], 16) catch null;
            if (high != null and low != null) {
                try out.append(arena, high.? * 16 + low.?);
                i += 3;
                continue;
            }
        }
        try out.append(arena, part[i]);
        i += 1;
    }
    return out.items;
}

test {
    _ = @import("gh_args/tests.zig");
}
