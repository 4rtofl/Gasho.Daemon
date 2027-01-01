// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! `gasho-daemon automation` (automation_cli.rs; 4rtofl/Gasho.Epic#251): adds, changes, lists, pauses and removes the
//! automations through the control socket (automation.*), so that the daemon that runs them takes the change at once.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const control = @import("../core/control.zig");
const git = @import("../repo/git.zig");

pub const AUTOMATION_USAGE =
    \\  automation list                                  list the automations as JSON (a draft has "draft": true
    \\                                                   and no trigger, folder nor prompt; "emoji" is its emoji)
    \\  automation add --name NAME [--emoji EMOJI] --on EVENT [CONDITIONS] (--worktree | --cwd DIR) [--chrome] (--prompt TEXT | --prompt-file FILE | --prompt -)
    \\                                                   add an automation: on EVENT, start a session in the worktree that has
    \\                                                   the pull request's branch, or in the folder of the session that
    \\                                                   stopped (--worktree), or in DIR, and send it the prompt with {number},
    \\                                                   {repo}, {branch}, {url}, {author} and {title} filled in; on session,
    \\                                                   {session} (the id), {cwd} and {title}. EVENT and its CONDITIONS:
    \\                                                     review    [--author LOGIN] [--state approved|changes_requested|commented] [--body TEXT]
    \\                                                     checks    [--conclusion success|failure]
    \\                                                     comment   [--comment-on issue|pr] [--author LOGIN] [--body TEXT]
    \\                                                     schedule  --at HH:MM [--days sun,mon,tue,wed,thu,fri,sat]
    \\                                                     review-request [--reviewer LOGIN|@me] [--author LOGIN]
    \\                                                     session   --in DIR [--state question|ended] [--body TEXT]
    \\                                                   --repo OWNER/NAME: the repository on GitHub (default: the current
    \\                                                   folder's). --body: the text has it in it. review-request: a review
    \\                                                   requested of a person on a pull request, each time it is requested
    \\                                                   (not of a team); --reviewer: of whom (@me: the one gh is logged in
    \\                                                   as), --author: who opened the pull request. session: a session of
    \\                                                   Claude Code that Gasho started in DIR, or below it, stopped, once for
    \\                                                   each question or turn; question: it asks one (session answer answers
    \\                                                   it), ended: its turn ended (not with session wait); --body: in the
    \\                                                   question or the last reply. Not a permission it waits for, nor the
    \\                                                   sessions automations start. --chrome starts the
    \\                                                   session with Claude in Chrome (as session launch --chrome).
    \\                                                   --emoji: one emoji, shown in place of the name. Prints it as JSON
    \\  automation edit <ID|NAME> [OPTIONS]              change what the options of add say (an empty value takes a condition
    \\                                                   or the emoji away, --chrome=false takes Claude in Chrome away); it
    \\                                                   starts on the events from then on. A draft (made from Gasho's
    \\                                                   Reactions) is given --on, --worktree or --cwd, and the prompt at
    \\                                                   once: it is a draft no more, and enabled
    \\  automation pause <ID|NAME>                       pause it: it starts nothing until resumed
    \\  automation resume <ID|NAME>                      resume it: it starts on the events from then on
    \\  automation remove <ID|NAME>                      remove it (its runs stay)
    \\  automation runs [<ID|NAME>] [--limit N]          what they started or let pass, the latest first, as JSON
;

pub const Error = control.Error;

/// What `gasho-daemon automation` needs: the control socket, the texts, where to print, and the folders.
pub const Cli = struct {
    context: *anyopaque,
    request: *const fn (context: *anyopaque, arena: Allocator, req: json.Value, why: *Why) Error!json.Value,
    read_file: *const fn (context: *anyopaque, arena: Allocator, path: []const u8, why: *Why) Error![]const u8,
    read_stdin: *const fn (context: *anyopaque, arena: Allocator, why: *Why) Error![]const u8,
    out: *const fn (context: *anyopaque, text: []const u8) void,
    /// A folder given as an absolute path (`path.resolve`).
    resolve: *const fn (context: *anyopaque, arena: Allocator, path: []const u8) Allocator.Error![]const u8,
    /// The GitHub repository ("owner/name") of the current folder, if it is in one.
    here_repo: *const fn (context: *anyopaque, arena: Allocator) Error!?[]const u8,
};

const VALUED = [_][]const u8{
    "--name",  "--emoji", "--on",         "--repo",        "--reviewer", "--author",
    "--state", "--body",  "--conclusion", "--comment-on",  "--at",       "--days",
    "--in",    "--cwd",   "--prompt",     "--prompt-file", "--limit",
};

const Opts = struct {
    /// Keys are the options without their "--".
    values: std.array_hash_map.String([]const u8) = .empty,
    worktree: bool = false,
    /// --chrome (true), --chrome=true or --chrome=false; null when not given.
    chrome: ?bool = null,
    words: std.ArrayList([]const u8) = .empty,

    fn get(o: *const Opts, k: []const u8) ?[]const u8 {
        return o.values.get(k);
    }
};

fn usage(a: Allocator, why: *Why) Error {
    return why.fail(a, "usage: gasho-daemon\n{s}", .{AUTOMATION_USAGE});
}

fn parseOpts(a: Allocator, args: []const []const u8, why: *Why) Error!Opts {
    var o: Opts = .{};
    var i: usize = 0;
    while (i < args.len) : (i += 1) {
        const arg = args[i];
        if (std.mem.eql(u8, arg, "--worktree")) {
            o.worktree = true;
        } else if (std.mem.startsWith(u8, arg, "--chrome")) {
            const v = arg["--chrome".len..];
            const on = if (v.len == 0 or std.mem.eql(u8, v, "=true")) true else if (std.mem.eql(u8, v, "=false")) false else return why.fail(a, "--chrome takes no value but =true or =false, not {s}", .{arg});
            if (o.chrome != null) return why.fail(a, "--chrome is given twice", .{});
            o.chrome = on;
        } else if (isValued(arg)) {
            if (i + 1 >= args.len) return why.fail(a, "{s} needs a value", .{arg});
            const g = try o.values.getOrPut(a, arg[2..]);
            if (g.found_existing) return why.fail(a, "{s} is given twice", .{arg});
            g.value_ptr.* = args[i + 1];
            i += 1;
        } else if (std.mem.startsWith(u8, arg, "--")) {
            return why.fail(a, "unknown option: {s}\nusage: gasho-daemon\n{s}", .{ arg, AUTOMATION_USAGE });
        } else {
            try o.words.append(a, arg);
        }
    }
    return o;
}

fn isValued(arg: []const u8) bool {
    for (VALUED) |v| if (std.mem.eql(u8, v, arg)) return true;
    return false;
}

const Field = struct { []const u8, []const u8 };

/// The options each event takes, besides --repo (the field each sets in the trigger).
fn conditions(on: []const u8) ?[]const Field {
    const eq = std.mem.eql;
    if (eq(u8, on, "review")) return &.{ .{ "author", "author" }, .{ "state", "state" }, .{ "body", "body" } };
    if (eq(u8, on, "checks")) return &.{.{ "conclusion", "conclusion" }};
    if (eq(u8, on, "comment")) return &.{ .{ "comment-on", "on" }, .{ "author", "author" }, .{ "body", "body" } };
    if (eq(u8, on, "schedule")) return &.{ .{ "at", "at" }, .{ "days", "days" } };
    if (eq(u8, on, "review-request")) return &.{ .{ "reviewer", "reviewer" }, .{ "author", "author" } };
    if (eq(u8, on, "session")) return &.{ .{ "in", "in" }, .{ "state", "state" }, .{ "body", "body" } };
    return null;
}

const CONDITIONS = [_][]const u8{ "author", "reviewer", "state", "body", "conclusion", "comment-on", "at", "days", "in" };

const EVENTS = "review, checks, comment, schedule, review-request or session";

/// The trigger's type in the protocol for the word of --on, and back.
fn typeOf(on: []const u8) []const u8 {
    return if (std.mem.eql(u8, on, "review-request")) "reviewRequest" else on;
}

fn onOf(t: []const u8) []const u8 {
    return if (std.mem.eql(u8, t, "reviewRequest")) "review-request" else t;
}

fn strOf(v: ?json.Value, k: []const u8) ?[]const u8 {
    const x = v orelse return null;
    return util.strOf(x.get(k));
}

fn str(s: []const u8) json.Value {
    return .{ .string = s };
}

/// The trigger the options make: from `old` (an automation's, when it is changed) with what they say over it.
fn triggerOf(a: Allocator, o: *const Opts, old: ?json.Value, cli: *const Cli, why: *Why) Error!json.Value {
    const old_type = strOf(old, "type");
    const on = o.get("on") orelse (if (old_type) |t| onOf(t) else return why.fail(a, "--on is needed ({s})", .{EVENTS}));
    const fields = conditions(on) orelse return why.fail(a, "--on must be {s}, not {s}", .{ EVENTS, on });
    for (CONDITIONS) |c| {
        if (o.values.get(c) == null) continue;
        var known = false;
        for (fields) |f| {
            if (std.mem.eql(u8, f[0], c)) known = true;
        }
        if (!known) return why.fail(a, "--{s} is not a condition of {s}", .{ c, on });
    }
    // The same event keeps its conditions; another starts without them.
    var t = json.empty_object;
    if (old) |v| if (v == .object and old_type != null and std.mem.eql(u8, old_type.?, typeOf(on))) {
        for (v.object.keys(), v.object.values()) |k, x| try json.put(a, &t, k, x);
    };
    try json.put(a, &t, "type", str(typeOf(on)));
    for (fields) |f| {
        const v = o.get(f[0]) orelse continue;
        if (v.len == 0) {
            _ = t.object.orderedRemove(f[1]);
        } else if (std.mem.eql(u8, f[1], "days")) {
            var list: json.Array = .empty;
            var parts = std.mem.splitScalar(u8, v, ',');
            while (parts.next()) |p| try list.append(a, str(js.trim(p)));
            try json.put(a, &t, f[1], .{ .array = list });
        } else {
            try json.put(a, &t, f[1], str(v));
        }
    }
    if (std.mem.eql(u8, on, "schedule")) {
        _ = t.object.orderedRemove("repo");
        if (t.get("at") == null) return why.fail(a, "schedule needs --at HH:MM", .{});
    } else if (std.mem.eql(u8, on, "session")) {
        if (o.values.get("repo") != null) return why.fail(a, "--repo is not a condition of session", .{});
        if (o.get("in")) |dir| if (dir.len > 0) {
            try json.put(a, &t, "in", str(try cli.resolve(cli.context, a, dir)));
        };
        if (t.get("in") == null) return why.fail(a, "session needs --in DIR: it starts on the sessions in that folder, or below it", .{});
    } else if (o.get("repo")) |repo| {
        try json.put(a, &t, "repo", str(repo));
    } else if (t.get("repo") == null) {
        const old_repo: ?json.Value = if (old) |v| v.get("repo") else null;
        const repo = old_repo orelse str(try cli.here_repo(cli.context, a) orelse
            return why.fail(a, "--repo OWNER/NAME is needed: the current folder is not in a repository of GitHub", .{}));
        try json.put(a, &t, "repo", repo);
    }
    return t;
}

/// The prompt given (--prompt TEXT, --prompt -, --prompt-file FILE), if any.
fn promptOf(a: Allocator, o: *const Opts, cli: *const Cli, why: *Why) Error!?[]const u8 {
    const p = o.get("prompt");
    const f = o.get("prompt-file");
    if (p != null and f != null) return why.fail(a, "give the prompt once (--prompt or --prompt-file)", .{});
    if (p) |x| return if (std.mem.eql(u8, x, "-")) try cli.read_stdin(cli.context, a, why) else x;
    if (f) |x| return try cli.read_file(cli.context, a, x, why);
    return null;
}

/// The folder given (--worktree, --cwd DIR), if any.
fn folderOf(a: Allocator, o: *const Opts, cli: *const Cli, why: *Why) Error!?json.Value {
    if (o.worktree and o.get("cwd") != null) return why.fail(a, "give --worktree or --cwd, not both", .{});
    var v = json.empty_object;
    if (o.worktree) {
        try json.put(a, &v, "type", str("worktree"));
        return v;
    }
    if (o.get("cwd")) |dir| {
        try json.put(a, &v, "type", str("path"));
        try json.put(a, &v, "path", str(try cli.resolve(cli.context, a, dir)));
        return v;
    }
    return null;
}

const Command = struct {
    a: Allocator,
    cli: *const Cli,
    why: *Why,

    fn call(c: Command, req: json.Value) Error!json.Value {
        const r = try c.cli.request(c.cli.context, c.a, req, c.why);
        const ok = r.get("ok") orelse json.Value.null;
        if (!(ok == .bool and ok.bool)) return c.why.fail(c.a, "{s}", .{strOf(r, "error") orelse "no answer"});
        return r;
    }

    fn list(c: Command) Error!json.Value {
        var req = json.empty_object;
        try json.put(c.a, &req, "op", str("automation.list"));
        var r = try c.call(req);
        if (r == .object) _ = r.object.orderedRemove("ok");
        return r;
    }

    fn request(c: Command, op: []const u8, fields: []const struct { []const u8, json.Value }) Error!json.Value {
        var req = json.empty_object;
        try json.put(c.a, &req, "op", str(op));
        for (fields) |f| try json.put(c.a, &req, f[0], f[1]);
        return c.call(req);
    }
};

fn isTrueAt(v: json.Value, k: []const u8) bool {
    const x = v.get(k) orelse return false;
    return x == .bool and x.bool;
}

pub fn automationCommand(arena: Allocator, args: []const []const u8, cli: *const Cli, why: *Why) Error!void {
    const a = arena;
    if (args.len == 0) return usage(a, why);
    const sub = args[0];
    const o = try parseOpts(a, args[1..], why);
    const c: Command = .{ .a = a, .cli = cli, .why = why };
    const eq = std.mem.eql;
    const null_value: json.Value = .null;
    var shown: json.Value = undefined;
    if (eq(u8, sub, "list")) {
        if (o.words.items.len > 0 or o.values.count() > 0 or o.worktree or o.chrome != null) return usage(a, why);
        shown = try c.list();
    } else if (eq(u8, sub, "add")) {
        if (o.words.items.len > 0 or o.values.get("limit") != null) return usage(a, why);
        const name = o.get("name") orelse return why.fail(a, "--name is needed", .{});
        const folder = try folderOf(a, &o, cli, why) orelse return why.fail(a, "give --worktree or --cwd DIR", .{});
        const prompt = try promptOf(a, &o, cli, why) orelse return why.fail(a, "give the prompt (--prompt TEXT, --prompt-file FILE or --prompt -)", .{});
        const trigger = try triggerOf(a, &o, null, cli, why);
        var x = json.empty_object;
        try json.put(a, &x, "name", str(name));
        try json.put(a, &x, "trigger", trigger);
        try json.put(a, &x, "folder", folder);
        try json.put(a, &x, "prompt", str(prompt));
        if (o.chrome == true) try json.put(a, &x, "chrome", .{ .bool = true });
        if (o.get("emoji")) |e| if (e.len > 0) try json.put(a, &x, "emoji", str(e));
        const r = try c.request("automation.add", &.{.{ "automation", x }});
        // Says (on stderr) when the automations do not run yet.
        _ = try c.list();
        shown = r.get("automation") orelse null_value;
    } else if (eq(u8, sub, "edit")) {
        const id = try target(a, &o, sub, why);
        if (o.values.get("limit") != null) return usage(a, why);
        const all = try c.list();
        const listed = json.Value.asArray(all.get("automations")) orelse &.{};
        var old: ?json.Value = null;
        for (listed) |x| if (strOf(x, "id")) |i| if (eq(u8, i, id)) {
            old = x;
            break;
        };
        if (old == null) for (listed) |x| if (strOf(x, "name")) |n| if (eq(u8, n, id)) {
            old = x;
            break;
        };
        const prev = old orelse return why.fail(a, "no automation is {s}", .{id});
        var touches_trigger = o.values.get("on") != null or o.values.get("repo") != null;
        for (CONDITIONS) |k| {
            if (o.values.get(k) != null) touches_trigger = true;
        }
        const folder = try folderOf(a, &o, cli, why);
        const prompt = try promptOf(a, &o, cli, why);
        const draft = isTrueAt(prev, "draft");
        var x = json.empty_object;
        try json.put(a, &x, "name", if (o.get("name")) |n| str(n) else prev.get("name") orelse null_value);
        // Absent: the emoji stays; empty: it is taken away.
        if (o.get("emoji")) |e| try json.put(a, &x, "emoji", str(e));
        const defines = touches_trigger or folder != null or prompt != null or o.chrome != null;
        // A draft only renamed (or given an emoji) stays a draft; one given a definition is given all of it.
        if (!draft or defines) {
            if (draft and (o.values.get("on") == null or folder == null or prompt == null)) {
                return why.fail(a, "{s} is a draft: give it --on EVENT, --worktree or --cwd DIR, and the prompt (--prompt TEXT, --prompt-file FILE or --prompt -) at once", .{id});
            }
            const trigger = if (touches_trigger) try triggerOf(a, &o, prev.get("trigger"), cli, why) else prev.get("trigger") orelse null_value;
            const chrome = o.chrome orelse isTrueAt(prev, "chrome");
            try json.put(a, &x, "trigger", trigger);
            try json.put(a, &x, "folder", folder orelse prev.get("folder") orelse null_value);
            try json.put(a, &x, "prompt", if (prompt) |p| str(p) else prev.get("prompt") orelse null_value);
            if (chrome) try json.put(a, &x, "chrome", .{ .bool = true });
        }
        const r = try c.request("automation.update", &.{ .{ "id", prev.get("id") orelse null_value }, .{ "automation", x } });
        shown = r.get("automation") orelse null_value;
    } else if (eq(u8, sub, "pause") or eq(u8, sub, "resume")) {
        try onlyTarget(a, &o, why);
        const r = try c.request("automation.set", &.{ .{ "id", str(try target(a, &o, sub, why)) }, .{ "enabled", .{ .bool = eq(u8, sub, "resume") } } });
        shown = r.get("automation") orelse null_value;
    } else if (eq(u8, sub, "remove")) {
        try onlyTarget(a, &o, why);
        const r = try c.request("automation.remove", &.{.{ "id", str(try target(a, &o, sub, why)) }});
        shown = r.get("removed") orelse null_value;
    } else if (eq(u8, sub, "runs")) {
        var other = false;
        for (o.values.keys()) |k| {
            if (!eq(u8, k, "limit")) other = true;
        }
        if (o.words.items.len > 1 or o.worktree or o.chrome != null or other) return usage(a, why);
        var fields: std.ArrayList(struct { []const u8, json.Value }) = .empty;
        if (o.words.items.len > 0) try fields.append(a, .{ "id", str(o.words.items[0]) });
        if (o.get("limit")) |l| {
            // str::parse::<u64> takes no "_" between the digits, which parseInt does.
            const n = (if (std.mem.findScalar(u8, l, '_') == null) std.fmt.parseInt(u64, l, 10) else error.InvalidCharacter) catch return why.fail(a, "--limit must be a whole number, not {s}", .{l});
            try fields.append(a, .{ "limit", if (n <= std.math.maxInt(i64)) .{ .int = @intCast(n) } else .{ .uint = n } });
        }
        const r = try c.request("automation.runs", fields.items);
        shown = r.get("runs") orelse null_value;
    } else return usage(a, why);
    cli.out(cli.context, try json.prettyAlloc(a, shown));
}

fn target(a: Allocator, o: *const Opts, sub: []const u8, why: *Why) Error![]const u8 {
    if (o.words.items.len == 1) return o.words.items[0];
    return why.fail(a, "automation {s} needs the automation's id or name\nusage: gasho-daemon\n{s}", .{ sub, AUTOMATION_USAGE });
}

fn onlyTarget(a: Allocator, o: *const Opts, why: *Why) Error!void {
    if (!(o.values.count() == 0 and !o.worktree and o.chrome == null)) return usage(a, why);
}

/// The GitHub repository ("owner/name") of the folder `dir`'s origin.
pub fn repoHere(a: Allocator, io: Io, dir: []const u8) Io.Cancelable!?[]const u8 {
    const g = try git.githubRepoOf(a, io, dir, &.{}) orelse return null;
    return std.fmt.allocPrint(a, "{s}/{s}", .{ g.owner, g.name }) catch null;
}
