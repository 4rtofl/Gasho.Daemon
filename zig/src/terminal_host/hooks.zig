// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! The hooks of the sessions gasho-daemon starts that run in the host's program: the PreToolUse hook of worktrees
//! (worktree_guard.rs), the PermissionRequest hook of Claude's questions (question_hook.rs), the UserPromptSubmit hook
//! (prompt_hook.rs) and the Read hook of chats (chat_read.rs).

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const util = @import("../base/util.zig");
const Value = json.Value;
const sync = @import("sync.zig");
const unix = @import("unix.zig");
const relay = @import("relay.zig");

fn say(arena: Allocator, value: Value, newline: bool) void {
    const text = json.stringifyAlloc(arena, value) catch return;
    if (!unix.writeAll(1, text)) return;
    if (newline) _ = unix.writeAll(1, "\n");
}

// ---- worktree-guard-hook ----------------------------------------------------------------------------------------

// The words are those of guardReply in agent-worktrees.ts: the tests compare the two.
const instead = "worktree を作り、その中に Gasho のセッションを `gasho-daemon session launch` で起動して、そのセッションに指示する。" ++
    "手順はスキル gasho:launch-gasho-session にある（git worktree add で worktree を作り、" ++
    "`gasho-daemon session launch --cwd <worktree> --name <名前> --trust --prompt-file <指示文>` で起動して指示文を送る）。";

pub fn worktreeGuard(arena: Allocator) void {
    const input = relay.readStdin(arena);
    const reply = worktreeReply(arena, input) catch return;
    if (reply) |r| say(arena, r, true);
}

fn worktreeReply(arena: Allocator, input: []const u8) Allocator.Error!?Value {
    const p = json.parse(arena, input) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    const tool = Value.asString(p.get("tool_name")) orelse return null;
    const what = if (std.mem.eql(u8, tool, "EnterWorktree"))
        tool
    else if ((std.mem.eql(u8, tool, "Agent") or std.mem.eql(u8, tool, "Task")) and isolated(p))
        try std.fmt.allocPrint(arena, "{s} の isolation: \"worktree\"", .{tool})
    else
        return null;
    const reason = try std.fmt.allocPrint(
        arena,
        "Gasho のセッションでは {s} を使わない（worktree の中にセッションができず、Gasho の画面から作業を見守れないため）。代わりに、{s}worktree を使わない Subagent はそのまま使ってよい。",
        .{ what, instead },
    );
    return try json.from(arena, .{ .hookSpecificOutput = .{
        .hookEventName = @as([]const u8, "PreToolUse"),
        .permissionDecision = @as([]const u8, "deny"),
        .permissionDecisionReason = reason,
    } });
}

fn isolated(p: Value) bool {
    const input = p.get("tool_input") orelse return false;
    return std.mem.eql(u8, Value.asString(input.get("isolation")) orelse "", "worktree");
}

// ---- question-hook and prompt-hook ------------------------------------------------------------------------------

/// The body of the hook server's answer to `body` at `path` when it is a 200, else null. With no `deadline`, it waits
/// until Claude Code ends the hook at its timeout.
fn ask(arena: Allocator, socket: []const u8, path: []const u8, body: []const u8, secret: ?[]const u8, deadline: ?i64) ?[]const u8 {
    const stream = relay.sendRequest(arena, socket, path, body, secret, deadline) orelse return null;
    defer unix.close(stream);
    const answer = unix.readToEnd(arena, stream) orelse return null;
    const end = std.mem.find(u8, answer, "\r\n\r\n") orelse return null;
    var lines = std.mem.splitSequence(u8, answer[0..end], "\r\n");
    var first = std.mem.splitScalar(u8, lines.next() orelse return null, ' ');
    _ = first.next();
    if (!std.mem.eql(u8, first.next() orelse return null, "200")) return null;
    const rest = answer[end + 4 ..];
    while (lines.next()) |line| {
        const colon = std.mem.findScalar(u8, line, ':') orelse continue;
        if (!std.ascii.eqlIgnoreCase(std.mem.trim(u8, line[0..colon], " \t"), "content-length")) continue;
        const n = std.fmt.parseInt(usize, std.mem.trim(u8, line[colon + 1 ..], " \t"), 10) catch continue;
        return rest[0..@min(n, rest.len)];
    }
    return rest;
}

pub fn questionHook(arena: Allocator, socket: []const u8) void {
    const input = relay.readStdin(arena);
    const question = json.parse(arena, input) catch return;
    const body = util.utf8Lossy(arena, input) catch return;
    const reply = ask(arena, socket, "/hooks", body, relay.secretEnv(), null) orelse return;
    const answer = (answerTo(arena, question, reply) catch return) orelse return;
    say(arena, answer, false);
}

/// What Claude Code is given of `reply` to `question` (the hook's payload): the answers to its questions with the input
/// it was sent with, or the refusal with its message (PermissionRequests::answer in daemon/src/permissions.rs). Null
/// when the reply is neither.
fn answerTo(arena: Allocator, question: Value, reply: []const u8) Allocator.Error!?Value {
    const parsed = json.parse(arena, reply) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    const output = parsed.get("hookSpecificOutput") orelse return null;
    if (!std.mem.eql(u8, Value.asString(output.get("hookEventName")) orelse return null, "PermissionRequest")) return null;
    const decision = output.get("decision") orelse return null;
    const behavior = Value.asString(decision.get("behavior")) orelse return null;
    var out: Value = json.empty_object;
    if (std.mem.eql(u8, behavior, "allow")) {
        const tool_input = question.get("tool_input") orelse return null;
        if (tool_input != .object) return null;
        var sent: Value = .{ .object = try tool_input.object.clone(arena) };
        _ = sent.object.swapRemove("answers");
        const updated = decision.get("updatedInput") orelse return null;
        if (updated != .object) return null;
        var input: Value = .{ .object = try updated.object.clone(arena) };
        const answers = (input.object.fetchSwapRemove("answers") orelse return null).value;
        if (!input.eql(sent) or !answersFit(sent, answers)) return null;
        try json.put(arena, &sent, "answers", answers);
        try json.put(arena, &out, "behavior", .{ .string = "allow" });
        try json.put(arena, &out, "updatedInput", sent);
    } else if (std.mem.eql(u8, behavior, "deny")) {
        try json.put(arena, &out, "behavior", .{ .string = "deny" });
        if (decision.get("message")) |m| if (m == .string) try json.put(arena, &out, "message", m);
        if (decision.get("interrupt")) |i| if (i == .bool) try json.put(arena, &out, "interrupt", i);
    } else return null;
    return try json.from(arena, .{ .hookSpecificOutput = .{
        .hookEventName = @as([]const u8, "PermissionRequest"),
        .decision = out,
    } });
}

/// Whether `answers` are a text for some of the questions of `input`, each by its question.
fn answersFit(input: Value, answers: Value) bool {
    const questions = Value.asArray(input.get("questions")) orelse return false;
    if (answers != .object or answers.object.count() == 0) return false;
    for (answers.object.keys(), answers.object.values()) |q, v| {
        if (v != .string) return false;
        const asked = for (questions) |x| {
            if (std.mem.eql(u8, Value.asString(x.get("question")) orelse continue, q)) break true;
        } else false;
        if (!asked) return false;
    }
    return true;
}

/// How long the message waits for the answer, which gasho-daemon gives at once. Shorter than the hook's own timeout
/// (prompt_hooks in daemon/src/session_args.rs).
const prompt_wait_ns = 5 * std.time.ns_per_s;

pub fn promptHook(arena: Allocator, socket: []const u8) void {
    const input = relay.readStdin(arena);
    const body = util.utf8Lossy(arena, input) catch return;
    const reply = ask(arena, socket, "/prompt", body, relay.secretEnv(), sync.nowNs() + prompt_wait_ns) orelse return;
    const told = (toldIn(arena, reply) catch return) orelse return;
    say(arena, told, false);
}

/// What Claude Code is given of `reply`: the text to tell Claude with the message (Daemon::told_with_prompt in
/// daemon/src/launch.rs). Null when the reply has none.
fn toldIn(arena: Allocator, reply: []const u8) Allocator.Error!?Value {
    const parsed = json.parse(arena, reply) catch |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => return null,
    };
    const output = parsed.get("hookSpecificOutput") orelse return null;
    if (!std.mem.eql(u8, Value.asString(output.get("hookEventName")) orelse return null, "UserPromptSubmit")) return null;
    const text = Value.asString(output.get("additionalContext")) orelse return null;
    return try json.from(arena, .{ .hookSpecificOutput = .{
        .hookEventName = @as([]const u8, "UserPromptSubmit"),
        .additionalContext = text,
    } });
}

// ---- chat-read-hook ---------------------------------------------------------------------------------------------

const only_attached = "Gasho: このチャットで読めるのは、このチャットに添付されたファイルだけです。";

pub fn chatRead(arena: Allocator, io: Io, attachments: []const u8) void {
    const input = relay.readStdin(arena);
    const reply = chatReply(arena, io, input, attachments) catch return;
    say(arena, reply, true);
}

fn chatReply(arena: Allocator, io: Io, input: []const u8, attachments: []const u8) Allocator.Error!Value {
    const allowed = if (json.parse(arena, input)) |call|
        try attached(arena, io, call, attachments)
    else |e| switch (e) {
        error.OutOfMemory => return error.OutOfMemory,
        error.Syntax => false,
    };
    var out = try json.from(arena, .{
        .hookEventName = @as([]const u8, "PreToolUse"),
        .permissionDecision = @as([]const u8, if (allowed) "allow" else "deny"),
    });
    if (!allowed) try json.put(arena, &out, "permissionDecisionReason", .{ .string = only_attached });
    return json.from(arena, .{ .hookSpecificOutput = out });
}

extern "c" fn realpath(path: [*:0]const u8, resolved: ?[*]u8) ?[*:0]u8;

fn real(arena: Allocator, path: []const u8) Allocator.Error!?[]const u8 {
    if (std.mem.findScalar(u8, path, 0) != null) return null;
    var buf: [std.c.PATH_MAX]u8 = undefined;
    const r = realpath((try arena.dupeSentinel(u8, path, 0)).ptr, &buf) orelse return null;
    return try arena.dupe(u8, std.mem.span(r));
}

/// Whether the call reads a file attached to its own chat: a plain file right in the chat's folder once the symbolic
/// links are followed. A path with ".." is never one: gasho-daemon writes none, and Claude Code could take it for
/// another file than the one found here.
fn attached(arena: Allocator, io: Io, call: Value, attachments: []const u8) Allocator.Error!bool {
    if (!std.mem.eql(u8, Value.asString(call.get("tool_name")) orelse return false, "Read")) return false;
    const session = Value.asString(call.get("session_id")) orelse return false;
    const tool_input = call.get("tool_input") orelse return false;
    const file = Value.asString(tool_input.get("file_path")) orelse return false;
    if (session.len == 0) return false;
    for (session) |b| if (!std.ascii.isAlphanumeric(b) and b != '-') return false;
    if (file.len == 0 or file[0] != '/') return false;
    var parts = std.mem.splitScalar(u8, file, '/');
    while (parts.next()) |p| if (std.mem.eql(u8, p, "..")) return false;
    // `attachments.join(session)`: none at all is the folder the hook runs in.
    const folder = if (attachments.len == 0) session else try std.fmt.allocPrint(arena, "{s}/{s}", .{ std.mem.trimEnd(u8, attachments, "/"), session });
    const dir = try real(arena, folder) orelse return false;
    const found = try real(arena, file) orelse return false;
    if (!std.mem.eql(u8, std.fs.path.dirname(found) orelse return false, dir)) return false;
    const stat = std.Io.Dir.cwd().statFile(io, found, .{}) catch return false;
    return stat.kind == .file;
}

// agent-worktrees.test.ts:16
test "a subagent in a worktree and EnterWorktree are stopped with the way to do it instead" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{
        "{\"tool_name\":\"Agent\",\"tool_input\":{\"prompt\":\"do it\",\"isolation\":\"worktree\"}}",
        "{\"tool_name\":\"Task\",\"tool_input\":{\"isolation\":\"worktree\"}}",
        "{\"tool_name\":\"EnterWorktree\",\"tool_input\":{}}",
    }) |payload| {
        const r = (try worktreeReply(a, payload)).?;
        const out = r.get("hookSpecificOutput").?;
        try std.testing.expectEqualStrings("PreToolUse", Value.asString(out.get("hookEventName")).?);
        try std.testing.expectEqualStrings("deny", Value.asString(out.get("permissionDecision")).?);
        const reason = Value.asString(out.get("permissionDecisionReason")).?;
        try std.testing.expect(std.mem.find(u8, reason, "gasho-daemon session launch") != null);
        try std.testing.expect(std.mem.find(u8, reason, "gasho:launch-gasho-session") != null);
    }
}

// agent-worktrees.test.ts:27
test "subagents without a worktree, other tools and what cannot be read are let through" {
    var arena: std.heap.ArenaAllocator = .init(std.testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{
        "{\"tool_name\":\"Agent\",\"tool_input\":{\"prompt\":\"look\",\"subagent_type\":\"Explore\"}}",
        "{\"tool_name\":\"Agent\",\"tool_input\":{\"isolation\":\"remote\"}}",
        "{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"git worktree add ../x\"}}",
        "{\"tool_name\":\"ExitWorktree\",\"tool_input\":{}}",
        "{}",
        "null",
        "\"text\"",
        "text",
    }) |payload| try std.testing.expect(try worktreeReply(a, payload) == null);
}

// ---- chat_read.rs's tests ---------------------------------------------------------------------------------------

const fs = @import("../base/fs.zig");

const chat_id = "11111111-1111-4111-8111-111111111111";
const other_id = "22222222-2222-4222-8222-222222222222";

extern "c" fn symlink(target: [*:0]const u8, path: [*:0]const u8) c_int;

/// A folder of the test's own with `attachments` (a file in the folders of the chat and of another) and `secret.txt`
/// beside.
const Files = struct {
    tmp: fs.TempDir,
    arena: std.heap.ArenaAllocator,

    fn init() !Files {
        const io = std.testing.io;
        var f: Files = .{ .tmp = try .init(io, std.testing.allocator, "gasho-chat-read-"), .arena = .init(std.testing.allocator) };
        for ([_][]const u8{ chat_id, other_id }) |id| {
            const dir = try f.path("attachments/{s}", .{id});
            try fs.makeDirs(io, dir, 0o700);
            try fs.writePrivate(io, try f.path("attachments/{s}/1-a.pdf", .{id}), "a");
        }
        try fs.writePrivate(io, try f.path("secret.txt", .{}), "s");
        return f;
    }

    fn deinit(f: *Files) void {
        f.tmp.deinit();
        f.arena.deinit();
    }

    fn path(f: *Files, comptime format: []const u8, args: anytype) ![]const u8 {
        const a = f.arena.allocator();
        return std.fmt.allocPrint(a, "{s}/" ++ format, .{f.tmp.path} ++ args);
    }

    fn link(f: *Files, target: []const u8, at: []const u8) !void {
        const a = f.arena.allocator();
        try std.testing.expectEqual(@as(c_int, 0), symlink((try a.dupeSentinel(u8, target, 0)).ptr, (try a.dupeSentinel(u8, at, 0)).ptr));
    }

    fn call(f: *Files, session: []const u8, file: []const u8) ![]const u8 {
        const a = f.arena.allocator();
        const v = try json.from(a, .{
            .hook_event_name = @as([]const u8, "PreToolUse"),
            .session_id = session,
            .cwd = @as([]const u8, "/"),
            .tool_name = @as([]const u8, "Read"),
            .tool_input = .{ .file_path = file },
        });
        return json.stringifyAlloc(a, v);
    }

    fn decision(f: *Files, input: []const u8, attachments: []const u8) ![]const u8 {
        const r = try chatReply(f.arena.allocator(), std.testing.io, input, attachments);
        const out = r.get("hookSpecificOutput").?;
        try std.testing.expectEqualStrings("PreToolUse", Value.asString(out.get("hookEventName")).?);
        return Value.asString(out.get("permissionDecision")).?;
    }

    fn allowsIn(f: *Files, session: []const u8, file: []const u8) !bool {
        return std.mem.eql(u8, "allow", try f.decision(try f.call(session, file), try f.path("attachments", .{})));
    }

    fn allows(f: *Files, file: []const u8) !bool {
        return f.allowsIn(chat_id, file);
    }
};

test "a chat reads the files attached to it and no other" {
    var f = try Files.init();
    defer f.deinit();
    try std.testing.expect(try f.allows(try f.path("attachments/{s}/1-a.pdf", .{chat_id})));
    try std.testing.expect(!try f.allows(try f.path("attachments/{s}/1-a.pdf", .{other_id})));
    try std.testing.expect(!try f.allows(try f.path("secret.txt", .{})));
    try std.testing.expect(!try f.allows("/etc/hostname"));
    try std.testing.expect(!try f.allows(try f.path("attachments/{s}", .{chat_id})));
    try std.testing.expect(!try f.allows(try f.path("attachments/{s}/gone.pdf", .{chat_id})));
    try std.testing.expect(try f.allowsIn(other_id, try f.path("attachments/{s}/1-a.pdf", .{other_id})));
}

test "no path leads out of the chat's folder" {
    var f = try Files.init();
    defer f.deinit();
    const io = std.testing.io;
    const chat = try f.path("attachments/{s}", .{chat_id});
    for ([_][]const u8{ "../../secret.txt", "../" ++ other_id ++ "/1-a.pdf", "../" ++ chat_id ++ "/1-a.pdf" }) |rest| {
        const p = try f.path("attachments/{s}/{s}", .{ chat_id, rest });
        try std.testing.expect(fs.exists(io, p));
        try std.testing.expect(!try f.allows(p));
    }
    try f.link(try f.path("secret.txt", .{}), try f.path("attachments/{s}/link.txt", .{chat_id}));
    try std.testing.expect(!try f.allows(try std.fmt.allocPrint(f.arena.allocator(), "{s}/link.txt", .{chat})));
    try f.link(f.tmp.path, try f.path("attachments/{s}/folder", .{chat_id}));
    try std.testing.expect(!try f.allows(try f.path("attachments/{s}/folder/secret.txt", .{chat_id})));
    // A name that starts as the chat's folder does.
    try fs.makeDirs(io, try f.path("attachments/{s}-2", .{chat_id}), 0o700);
    const beside = try f.path("attachments/{s}-2/b.txt", .{chat_id});
    try fs.writePrivate(io, beside, "b");
    try std.testing.expect(!try f.allows(beside));
}

test "the attachments may be reached through a symbolic link" {
    var f = try Files.init();
    defer f.deinit();
    const linked = try f.path("linked", .{});
    try f.link(try f.path("attachments", .{}), linked);
    const file = try f.path("linked/{s}/1-a.pdf", .{chat_id});
    try std.testing.expectEqualStrings("allow", try f.decision(try f.call(chat_id, file), linked));
}

test "a session id that names another folder allows nothing" {
    var f = try Files.init();
    defer f.deinit();
    for ([_][]const u8{ "", ".", "..", "/", chat_id ++ "/.." }) |session| {
        try std.testing.expect(!try f.allowsIn(session, try f.path("secret.txt", .{})));
        try std.testing.expect(!try f.allowsIn(session, try f.path("attachments/{s}/1-a.pdf", .{chat_id})));
    }
}

test "what it cannot read and other tools are denied with the reason" {
    var f = try Files.init();
    defer f.deinit();
    const a = f.arena.allocator();
    const file = try f.path("attachments/{s}/1-a.pdf", .{chat_id});
    const write = try json.stringifyAlloc(a, try json.from(a, .{
        .session_id = @as([]const u8, chat_id),
        .tool_name = @as([]const u8, "Write"),
        .tool_input = .{ .file_path = file },
    }));
    for ([_][]const u8{
        "",
        "null",
        "{}",
        try f.call(chat_id, "1-a.pdf"),
        try f.call(chat_id, "~/1-a.pdf"),
        "{\"session_id\":\"" ++ chat_id ++ "\",\"tool_name\":\"Read\",\"tool_input\":{}}",
        write,
    }) |payload| {
        const r = try chatReply(a, std.testing.io, payload, try f.path("attachments", .{}));
        const out = r.get("hookSpecificOutput").?;
        try std.testing.expectEqualStrings("deny", Value.asString(out.get("permissionDecision")).?);
        try std.testing.expectEqualStrings(only_attached, Value.asString(out.get("permissionDecisionReason")).?);
    }
}
