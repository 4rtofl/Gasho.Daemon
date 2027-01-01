// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! Antigravity's copy (daemon/ask_copy/agy.rs): an `agy acp` of its own, spoken to over its stdin and stdout (ACP:
//! JSON-RPC, a message a line), forks the session's saved conversation with session/fork and asks once with
//! session/prompt. agy asks before every command (session/request_permission): every request is refused, which fails
//! the tool. The fork is a saved conversation from session/fork on, also when it is stopped, so its conversation and
//! its brain/<id>/ are removed afterwards (`clean`).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const js = @import("../base/js.zig");
const util = @import("../base/util.zig");
const plugin_runs = @import("../plugins/plugin_runs.zig");
const ask_copy = @import("ask_copy.zig");
const Job = ask_copy.Job;
const Error = ask_copy.Error;
const Halt = ask_copy.Halt;
const procs = @import("ask_copy_proc.zig");

const MISSING = "Antigravity (agy) が見つかりません（gasho-daemon の GASHO_AGY_BIN）。";
const NO_LOGIN = "このマシンの Antigravity にログインしてから、もう一度覗いてください（agy login）。";
const NO_FORK = "Antigravity がフォークの ID を返しませんでした。";
const CANCELLED = "Antigravity が答えるのを止めました。";
const NOTHING = "Antigravity が何も答えませんでした。";

/// ACP's code of an agent that is not logged in.
const AUTH_REQUIRED: i64 = -32000;
/// How long `agy conversations clean` may take.
const CLEAN: Io.Duration = .fromSeconds(30);

/// The client side of ACP with one `agy acp`: one request at a time.
const Acp = struct {
    job: *Job,
    proc: procs.Proc = undefined,
    next_id: i64 = 1,
    /// What came after the last whole line.
    buffer: std.ArrayList(u8) = .empty,
    /// The results and errors not taken yet, by the ids of their requests.
    answers: std.array_hash_map.Auto(i64, Answer) = .empty,
    /// How the process ended.
    ended: ?procs.End = null,
    /// The session whose answer is kept, once it is asked.
    answering: ?[]const u8 = null,
    said: std.ArrayList(u8) = .empty,
    stderr: std.ArrayList(u8) = .empty,

    const Answer = union(enum) {
        ok: json.Value,
        /// What the person is told.
        say: []const u8,
    };

    fn write(acp: *Acp, m: json.Value) Error!void {
        const a = acp.job.arena;
        try acp.proc.write(try std.fmt.allocPrint(a, "{s}\n", .{try json.stringifyAlloc(a, m)}));
    }

    /// Sends a request: its id, for `answer`.
    fn send(acp: *Acp, method: []const u8, params: anytype) Error!i64 {
        const a = acp.job.arena;
        const id = acp.next_id;
        acp.next_id += 1;
        try acp.write(try json.from(a, .{ .jsonrpc = @as([]const u8, "2.0"), .id = id, .method = method, .params = params }));
        return id;
    }

    /// Takes what comes until the answer of the request `id` is there; null when `halt` says to stop first. With
    /// `until`, `halt` is not looked at, and it is null past that time.
    fn answer(acp: *Acp, id: i64, halt: ?*const Halt, until: ?Io.Timestamp, stopped: *ask_copy.Halted) Error!?json.Value {
        const job = acp.job;
        while (true) {
            if (halt) |h| if (h.check()) |why| {
                stopped.* = why;
                return null;
            };
            if (acp.answers.fetchSwapRemove(id)) |got| switch (got.value) {
                .ok => |v| return v,
                .say => |t| return job.say(t),
            };
            if (acp.ended) |end| switch (end) {
                .not_found => return job.say(MISSING),
                .not_started => |e| {
                    job.failed = .{ .log = try job.arena.dupe(u8, e) };
                    return error.Copy;
                },
                .code => |code| {
                    const said = try util.utf8Lossy(job.arena, acp.stderr.items);
                    const why = ask_copy.firstLine(said) orelse
                        if (code) |c| try std.fmt.allocPrint(job.arena, "終了コード {d}", .{c}) else "終了コード null";
                    return job.say(try std.fmt.allocPrint(job.arena, "Antigravity が答える前に終わりました（{s}）。", .{why}));
                },
            };
            if (until) |t| if (t.untilNow(job.io, .awake).nanoseconds >= 0) return null;
            const heard = try acp.proc.next() orelse continue;
            switch (heard) {
                .stdout => |text| {
                    try acp.buffer.appendSlice(job.arena, text);
                    var from: usize = 0;
                    while (std.mem.findScalarPos(u8, acp.buffer.items, from, '\n')) |nl| {
                        try acp.receive(try job.arena.dupe(u8, acp.buffer.items[from..nl]));
                        from = nl + 1;
                    }
                    acp.buffer.replaceRangeAssumeCapacity(0, from, &.{});
                },
                .stderr => |text| if (acp.stderr.items.len < 16 * 1024) try acp.stderr.appendSlice(job.arena, text),
                .end => |end| acp.ended = end,
            }
        }
    }

    /// Sends a request and waits for its answer, until the job's halt says to stop.
    fn request(acp: *Acp, method: []const u8, params: anytype) Error!json.Value {
        const id = try acp.send(method, params);
        var why: ask_copy.Halted = .asked;
        return try acp.answer(id, &acp.job.halt, null, &why) orelse acp.job.halted(why);
    }

    fn receive(acp: *Acp, line: []const u8) Error!void {
        const a = acp.job.arena;
        const m = json.parse(a, try util.utf8Lossy(a, line)) catch |e| switch (e) {
            error.OutOfMemory => return error.OutOfMemory,
            error.Syntax => return,
        };
        const id = m.get("id");
        const method = util.strOf(m.get("method"));
        const params: json.Value = m.get("params") orelse .null;
        if (id != null and method == null) {
            const n = switch (id.?) {
                .int => |n| if (n >= 0) n else return,
                else => return,
            };
            var got: Answer = .{ .ok = m.get("result") orelse .null };
            if (m.get("error")) |e| if (e == .object) {
                const code: ?i64 = if (e.get("code")) |c| switch (c) {
                    .int => |x| x,
                    else => null,
                } else null;
                if (code == AUTH_REQUIRED) {
                    got = .{ .say = NO_LOGIN };
                } else {
                    const why = ask_copy.firstLine(util.strOf(e.get("message")) orelse "");
                    got = .{ .say = if (why) |w| try std.fmt.allocPrint(a, "覗けませんでした（{s}）。", .{w}) else "覗けませんでした。" };
                }
            };
            try acp.answers.put(a, n, got);
        } else if (id != null) {
            var reply: json.Value = try json.from(a, .{ .jsonrpc = @as([]const u8, "2.0"), .id = id.? });
            if (std.mem.eql(u8, method.?, "session/request_permission")) {
                var reject: ?[]const u8 = null;
                if (params.get("options")) |options| if (options == .array) {
                    for (options.array.items) |o| {
                        const kind = util.strOf(o.get("kind")) orelse continue;
                        if (!std.mem.eql(u8, kind, "reject_once")) continue;
                        reject = util.strOf(o.get("optionId"));
                        break;
                    }
                };
                const outcome = if (reject) |r|
                    try json.from(a, .{ .outcome = .{ .outcome = @as([]const u8, "selected"), .optionId = r } })
                else
                    try json.from(a, .{ .outcome = .{ .outcome = @as([]const u8, "cancelled") } });
                try json.put(a, &reply, "result", outcome);
            } else if (std.mem.eql(u8, method.?, "elicitation/create")) {
                try json.put(a, &reply, "result", try json.from(a, .{ .action = @as([]const u8, "decline") }));
            } else {
                try json.put(a, &reply, "error", try json.from(a, .{ .code = -32601, .message = @as([]const u8, "Method not found") }));
            }
            try acp.write(reply);
        } else if (method != null and std.mem.eql(u8, method.?, "session/update")) {
            const answering = acp.answering orelse return;
            const of = util.strOf(params.get("sessionId")) orelse return;
            if (!std.mem.eql(u8, of, answering)) return;
            const update = params.get("update") orelse return;
            const kind = util.strOf(update.get("sessionUpdate")) orelse return;
            if (!std.mem.eql(u8, kind, "agent_message_chunk")) return;
            const content = update.get("content") orelse return;
            const text = util.strOf(content.get("text")) orelse return;
            try procs.keep(a, &acp.said, text);
        }
    }

    /// Forks the session and asks the fork.
    fn talk(acp: *Acp) Error![]const u8 {
        const job = acp.job;
        const a = job.arena;
        const Capabilities = struct { readTextFile: bool = false, writeTextFile: bool = false };
        _ = try acp.request("initialize", .{
            .protocolVersion = 1,
            .clientInfo = .{ .name = @as([]const u8, "gasho-kaimami"), .title = @as([]const u8, "KAIMAMI"), .version = @as([]const u8, "1.0.0") },
            .clientCapabilities = .{ .fs = Capabilities{}, .terminal = false },
        });

        const asked = try acp.send("session/fork", .{ .sessionId = job.session_id, .cwd = job.dir, .mcpServers = json.Value{ .array = .empty } });
        var why: ask_copy.Halted = .asked;
        var halted: ?ask_copy.Halted = null;
        const forked = try acp.answer(asked, &job.halt, null, &why) orelse forked: {
            // agy may have saved the fork already: its id is waited for a little longer, to remove it.
            halted = why;
            const until = Io.Clock.awake.now(job.io).addDuration(plugin_runs.STOP);
            break :forked (acp.answer(asked, null, until, &why) catch |e| switch (e) {
                error.OutOfMemory => return e,
                error.Copy => return job.halted(halted.?),
            }) orelse return job.halted(halted.?);
        };
        // Never the session itself: what is marked is removed.
        const fork = fork: {
            if (util.strOf(forked.get("sessionId"))) |f| {
                if (ask_copy.isId(f) and !std.mem.eql(u8, f, job.session_id)) break :fork f;
            }
            if (halted) |h| return job.halted(h);
            return job.say(NO_FORK);
        };
        job.left.agy_conversation = fork;
        job.left.agy_account = job.account;
        try job.mark();
        if (halted) |h| return job.halted(h);

        if (job.model) |model| if (modelToSet(forked.get("configOptions") orelse .null, model)) |config_id| {
            _ = try acp.request("session/set_config_option", .{ .sessionId = fork, .configId = config_id, .value = model });
        };
        acp.answering = fork;
        const Text = struct { type: []const u8 = "text", text: []const u8 };
        const answered = try acp.request("session/prompt", .{ .sessionId = fork, .prompt = @as([]const Text, &.{.{ .text = job.prompt }}) });
        if (util.strOf(answered.get("stopReason"))) |r| if (std.mem.eql(u8, r, "cancelled")) return job.say(CANCELLED);
        const text = js.trim(try util.utf8Lossy(a, acp.said.items));
        if (text.len == 0) return job.say(NOTHING);
        return text;
    }
};

/// The id of the config option that sets the fork's model, when agy offers `model` and the fork is on another.
fn modelToSet(config_options: json.Value, model: []const u8) ?[]const u8 {
    const isValue = struct {
        fn of(v: ?json.Value, m: []const u8) bool {
            return if (util.strOf(v)) |s| std.mem.eql(u8, s, m) else false;
        }
    }.of;
    if (config_options != .array) return null;
    const option = for (config_options.array.items) |o| {
        if (isValue(o.get("category"), "model")) break o;
    } else return null;
    const options = option.get("options") orelse return null;
    if (options != .array) return null;
    // A list of choices, or of groups of them.
    const offered = for (options.array.items) |item| {
        if (item.get("options")) |group| if (group == .array) {
            const in_group = for (group.array.items) |o| {
                if (isValue(o.get("value"), model)) break true;
            } else false;
            if (in_group) break true;
            continue;
        };
        if (isValue(item.get("value"), model)) break true;
    } else false;
    if (!offered or isValue(option.get("currentValue"), model)) return null;
    return util.strOf(option.get("id")) orelse "model";
}

/// Asks a copy of the session with an `agy acp` in the copy's folder, and gives its answer.
pub fn ask(job: *Job) Error![]const u8 {
    var acp: Acp = .{ .job = job };
    try acp.proc.start(job.gpa, job.io, job.spec, job.session_id, &.{"acp"}, job.dir, true);
    defer acp.proc.deinit();
    // The conversation is removed after the process ends, so that it does not write it again.
    defer acp.proc.end();
    return acp.talk();
}

/// Removes the conversation of a fork, and its brain/<id>/ in each of `homes`, which `agy conversations clean` leaves.
/// Null, or why it could not.
pub fn clean(
    arena: Allocator,
    gpa: Allocator,
    io: Io,
    conversation: []const u8,
    spec: plugin_runs.RunSpec,
    homes: []const []const u8,
    dir: []const u8,
) Allocator.Error!?[]const u8 {
    if (!ask_copy.isId(conversation)) return "not an id";
    const halt: Halt = .{ .io = io, .until = Io.Clock.awake.now(io).addDuration(CLEAN) };
    switch (try procs.collect(arena, gpa, io, spec, conversation, &.{ "conversations", "clean", "--yes", conversation }, dir, &halt)) {
        .ended => |e| if (e.code != 0) {
            if (ask_copy.firstLine(e.stderr)) |line| return line;
            return if (e.code) |c| try std.fmt.allocPrint(arena, "exit Some({d})", .{c}) else "exit None";
        },
        .halted => return "Halted(TimeIsUp)",
        .not_found => return "Say(\"" ++ MISSING ++ "\")",
        .not_started => |e| return try std.fmt.allocPrint(arena, "Log(\"{s}\")", .{e}),
    }
    for (homes) |home| {
        const brain = try std.fs.path.join(arena, &.{ home, ".gemini/antigravity-cli/brain", conversation });
        Io.Dir.cwd().deleteTree(io, brain) catch |e| return try @import("../base/why.zig").osError(arena, e);
    }
    return null;
}
