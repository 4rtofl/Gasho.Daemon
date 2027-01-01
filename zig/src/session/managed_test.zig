// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! managed/tests.rs.

const std = @import("std");
const testing = std.testing;
const Allocator = std.mem.Allocator;
const json = @import("../base/json.zig");
const fs = @import("../base/fs.zig");
const util = @import("../base/util.zig");
const Why = @import("../base/why.zig").Why;
const chat = @import("chat.zig");
const terminal_env = @import("terminal_env.zig");
const m = @import("managed.zig");

const io = testing.io;

/// launch.rs's TOO_LONG.
const too_long = "入力が長すぎます。20,000 文字までにしてください。";

fn session(id: []const u8, terminal: []const u8, pid: i64, cwd: []const u8, name: []const u8, launched_at: i64) m.ManagedSession {
    var s = m.ManagedSession.init(id, terminal, pid, cwd, name);
    s.launched_at = launched_at;
    return s;
}

fn input(text: []const u8) m.QueuedInput {
    return .{ .text = text };
}

const Fx = struct {
    arena: std.heap.ArenaAllocator,
    dir: fs.TempDir,
    file: []const u8,

    fn init() !*Fx {
        const f = try testing.allocator.create(Fx);
        f.arena = .init(testing.allocator);
        f.dir = try fs.TempDir.init(io, testing.allocator, "managed-");
        f.file = try std.fs.path.join(f.arena.allocator(), &.{ f.dir.path, "managed.json" });
        return f;
    }

    fn deinit(f: *Fx) void {
        f.dir.deinit();
        f.arena.deinit();
        testing.allocator.destroy(f);
    }

    fn a(f: *Fx) Allocator {
        return f.arena.allocator();
    }

    fn store(f: *Fx) !m.ManagedSessions {
        return m.ManagedSessions.init(testing.allocator, f.file);
    }

    fn save(f: *Fx, s: *const m.ManagedSessions) !void {
        try fs.write(io, f.file, try s.savedText(f.a()), .{});
    }

    fn write(f: *Fx, text: []const u8) !void {
        try fs.write(io, f.file, text, .{});
    }

    fn saved(f: *Fx) !json.Value {
        return json.parse(f.a(), try fs.readFile(f.a(), io, f.file));
    }

    /// Loads the file, keeping those `keep` allows.
    fn load(f: *Fx, keep: ?[]const u8) !m.ManagedSessions {
        var s = try f.store();
        errdefer s.deinit();
        const records = (try m.readSaved(f.a(), io, f.file)) orelse return s;
        for (records) |r| {
            if (keep) |id| if (!std.mem.eql(u8, id, r.session_id)) continue;
            try s.addLoaded(r);
        }
        return s;
    }
};

fn expectStrings(expected: []const []const u8, got: []const []const u8) !void {
    try testing.expectEqual(expected.len, got.len);
    for (expected, got) |x, y| try testing.expectEqualStrings(x, y);
}

fn texts(a: Allocator, s: *const m.ManagedSessions, id: []const u8) ![]const []const u8 {
    const w = try s.waiting(a, id);
    const out = try a.alloc([]const u8, w.len);
    for (w, out) |i, *o| o.* = i.text;
    return out;
}

/// A saved record without the times its inputs were saved (`savedAt`), which the clock gives.
fn unstamped(v: *json.Value) void {
    switch (v.*) {
        .object => |*o| {
            _ = o.orderedRemove("savedAt");
            for (o.values()) |*x| unstamped(x);
        },
        .array => |*arr| for (arr.items) |*x| unstamped(x),
        else => {},
    }
}

fn expectJson(a: Allocator, expected: []const u8, got: json.Value) !void {
    const want = try json.parse(a, expected);
    if (!want.eql(got)) {
        std.debug.print("expected {f}\n     got {f}\n", .{ want, got });
        return error.TestExpectedEqual;
    }
}

test "clean env keeps only what claude code and zellij need" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const Env = struct {
        fn get(_: void, name: [:0]const u8) ?[]const u8 {
            const list = [_][2][]const u8{
                .{ "HOME", "/home/rg" }, .{ "PATH", "/usr/bin" },            .{ "USER", "rg" },
                .{ "CLAUDECODE", "1" },  .{ "CLAUDE_CODE_SESSION_ID", "x" }, .{ "ZELLIJ_SESSION_NAME", "main" },
                .{ "ZELLIJ", "0" },      .{ "GASHO_HOOK_SECRET", "secret" },
            };
            for (list) |e| if (std.mem.eql(u8, e[0], name)) return e[1];
            return null;
        }
    };
    const env = try terminal_env.cleanEnv(arena.allocator(), {}, Env.get);
    try testing.expectEqualStrings("/home/rg", terminal_env.lookup(env, "HOME").?);
    try testing.expectEqualStrings("xterm-256color", terminal_env.lookup(env, "TERM").?);
    for ([_][]const u8{ "CLAUDECODE", "CLAUDE_CODE_SESSION_ID", "ZELLIJ_SESSION_NAME", "ZELLIJ", "GASHO_HOOK_SECRET" }) |k| {
        try testing.expectEqual(null, terminal_env.lookup(env, k));
    }
}

test "terminal names are safe and unique per launch" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    try testing.expectEqualStrings("gasho-bobert-ab12", try m.terminalName(a, io, "Bobert の作業", "ab12"));
    try testing.expectEqualStrings("gasho-session-ab12", try m.terminalName(a, io, "!!!", "ab12"));
    try testing.expect(!std.mem.eql(u8, try m.terminalName(a, io, "x", null), try m.terminalName(a, io, "x", null)));
    try testing.expectEqual("gasho-x-".len + 4, (try m.terminalName(a, io, "x", null)).len);
}

test "sessions in zellij are read and saved the way those daemons save them" {
    const f = try Fx.init();
    defer f.deinit();
    const old = "{\"sessionId\":\"s1\",\"zellijSession\":\"gasho-old-ab12\",\"pid\":1,\"cwd\":\"/x\",\"name\":\"x\",\"launchedAt\":1}";
    const now = "{\"sessionId\":\"s2\",\"terminal\":\"gasho-new-cd34\",\"pid\":2,\"cwd\":\"/y\",\"name\":\"y\",\"launchedAt\":2}";
    try f.write("[" ++ old ++ "," ++ now ++ "]");
    var s = try f.load(null);
    defer s.deinit();
    try testing.expectEqual(2, s.count());
    try testing.expectEqualStrings("gasho-old-ab12", s.at(0).terminal);
    try testing.expect(s.at(0).zellij);
    try testing.expectEqualStrings("gasho-new-cd34", s.at(1).terminal);
    try testing.expect(!s.at(1).zellij);
    // Saved again, each in its own form: an older daemon still finds the session in zellij.
    try f.save(&s);
    try expectJson(f.a(), "[" ++ old ++ "," ++ now ++ "]", try f.saved());
}

test "managed sessions keep their input queue in order and survive a reload" {
    const f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    var s = try f.store();
    defer s.deinit();
    try s.add(session("s1", "z1", 1, "/x", "x", 1));
    try s.add(session("s2", "z2", 2, "/y", "y", 2));
    try f.save(&s);
    const one: m.QueuedInput = .{ .model = "sonnet", .text = "one" };
    try testing.expectEqual(1, try s.enqueue("s1", one));
    try testing.expectEqual(2, try s.enqueue("s1", input("two")));
    const first = (try s.next(a, "s1", false)).?;
    // Stamped with when it was put on the queue.
    try testing.expect(first.saved_at != null);
    try testing.expectEqualStrings("one", first.text);
    try testing.expectEqualStrings("sonnet", first.model.?);
    try s.unshift("s1", first);
    const x = try s.next(a, "s1", false);
    const y = try s.next(a, "s1", false);
    const z = try s.next(a, "s1", false);
    try testing.expectEqualStrings("one", x.?.text);
    try testing.expectEqual(first.saved_at, x.?.saved_at);
    try testing.expectEqualStrings("two", y.?.text);
    try testing.expectEqual(null, z);
    // s1's process is gone.
    var b = try f.load("s2");
    defer b.deinit();
    try testing.expectEqual(1, b.count());
    try testing.expectEqualStrings("s2", b.at(0).session_id);
}

fn expectIds(s: *const m.ManagedSessions, expected: []const struct { []const u8, ?[]const []const u8 }) !void {
    try testing.expectEqual(expected.len, s.count());
    for (expected, 0..) |e, i| {
        const x = s.at(i);
        try testing.expectEqualStrings(e[0], x.session_id);
        if (e[1]) |prev| {
            try expectStrings(prev, x.previous_ids.?);
        } else try testing.expectEqual(null, x.previous_ids);
    }
}

test "a session goes on under its new id an id it had is let go once a session runs under it again" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var s = try m.ManagedSessions.init(testing.allocator, "/nonexistent/managed.json");
    defer s.deinit();
    const add = struct {
        fn f(store: *m.ManagedSessions, id: []const u8, pid: i64) !void {
            try store.add(session(id, id, pid, "/x", id, 1));
        }
    }.f;
    try add(&s, "A", 1);
    _ = try s.rekey("A", "B");
    _ = try s.rekey("B", "C");
    try expectIds(&s, &.{.{ "C", &.{ "A", "B" } }});
    // /resume back to an earlier conversation: that id is the session's own again.
    _ = try s.rekey("C", "A");
    try expectIds(&s, &.{.{ "A", &.{ "B", "C" } }});
    // Another session that opens a conversation from before /clear runs under its id.
    try add(&s, "B", 2);
    try expectIds(&s, &.{ .{ "A", &.{"C"} }, .{ "B", null } });
    try add(&s, "D", 3);
    _ = try s.rekey("D", "C");
    try expectIds(&s, &.{ .{ "A", null }, .{ "B", null }, .{ "C", &.{"D"} } });
    try testing.expect(s.needsTmpOf("B") and s.needsTmpOf("D"));
    // An id let go stays among the released ones: work started under it may still write to its folder.
    try expectStrings(&.{ "B", "C" }, s.get("A").?.released_ids.?);
    try testing.expect(s.needsTmpOf("C"));
    // The latest MAX_PREVIOUS_IDS ids are kept.
    var had: std.ArrayList([]const u8) = .empty;
    var id: []const u8 = "B";
    for (0..m.MAX_PREVIOUS_IDS + 5) |i| {
        try had.append(a, id);
        const to = try std.fmt.allocPrint(a, "b{d}", .{i});
        _ = try s.rekey(id, to);
        id = to;
    }
    try expectStrings(had.items[had.items.len - m.MAX_PREVIOUS_IDS ..], s.get(id).?.previous_ids.?);
    try testing.expectEqualStrings(id, s.find("b10").?.session_id);
}

test "the saved file keeps the last state and an unreadable one is none" {
    const f = try Fx.init();
    defer f.deinit();
    var s = try f.store();
    defer s.deinit();
    try s.add(session("s1", "z1", 1, "/x", "x", 1));
    _ = try s.setName("s1", "renamed");
    try s.add(session("s2", "z2", 2, "/y", "y", 2));
    try f.save(&s);
    const saved = try f.saved();
    try testing.expectEqualStrings("renamed", saved.array.items[0].get("name").?.string);
    try testing.expectEqualStrings("y", saved.array.items[1].get("name").?.string);
    // A file that cannot be read is logged; none yet is the first start, and nothing is logged.
    for ([_][]const u8{ "[{\"sessionId\": \"s1\", \"termi", "{}" }) |broken| {
        try f.write(broken);
        try testing.expectEqual(null, try m.readSaved(f.a(), io, f.file));
    }
    fs.removeQuietly(io, f.file);
    try testing.expectEqual(null, try m.readSaved(f.a(), io, f.file));
}

test "commands that would change the defaults of every new session are refused" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for ([_][]const u8{ "/model", "/model sonnet", "  /model\nopus", "/MODEL haiku", "/effort", "/effort high", "/effort ultracode", "/effort ultracode on please" }) |t| {
        try testing.expect(try m.refusedCommand(a, t) != null);
    }
    for ([_][]const u8{ "/effort ultracode on", "/effort ultracode off", " /effort ultracode on ", "/exit", "/models の説明をして", "model を変えて", "please /model", "/model-review を実行して", "/effort-estimate この課題", "/model:fast", "/faster", "fast にして" }) |t| {
        try testing.expectEqual(null, try m.refusedCommand(a, t));
    }
}

test "fast is refused with or without on and off and pointed to the tools button" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    for ([_][]const u8{ "/fast", "/fast on", "/fast off", " /FAST On ", "/fast\non" }) |t| {
        try testing.expectEqualStrings("/fast は Gasho から送れません。入力欄のツールのボタンで切り替えてください。", (try m.refusedCommand(arena.allocator(), t)).?);
    }
}

test "commands that open a panel and do nothing until it is answered are refused with what to do instead" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    for (m.PANEL_COMMANDS) |name| {
        const want = try std.fmt.allocPrint(a, "/{s} は Gasho から送れません。ターミナルで送ってください。", .{name});
        for ([_][]const u8{
            try std.fmt.allocPrint(a, "/{s}", .{name}),
            try std.fmt.allocPrint(a, "  /{s} foo", .{try std.ascii.allocUpperString(a, name)}),
        }) |t| try testing.expectEqualStrings(want, (try m.refusedCommand(a, t)).?);
    }
    for (m.BARE_PANEL_COMMANDS) |name| {
        const want = try std.fmt.allocPrint(a, "引数の無い /{s} は Gasho から送れません。引数を付けるか、ターミナルで送ってください。", .{name});
        try testing.expectEqualStrings(want, (try m.refusedCommand(a, try std.fmt.allocPrint(a, "/{s}", .{name}))).?);
        // With arguments, they act without a panel.
        try testing.expectEqual(null, try m.refusedCommand(a, try std.fmt.allocPrint(a, "/{s} x", .{name})));
    }
    for ([_][]const u8{ "/resume", "/resume 1f2e3d4c", "/continue" }) |t| {
        try testing.expect(std.mem.find(u8, (try m.refusedCommand(a, t)).?, "過去の会話") != null);
    }
    for ([_][]const u8{ "/usage", "/cost", "/stats" }) |t| {
        try testing.expect(std.mem.find(u8, (try m.refusedCommand(a, t)).?, "いちばん下の行") != null);
    }
    // These open no panel, or one that is closed once typed.
    for ([_][]const u8{ "/context", "/clear", "/tasks", "/bashes", "/diff", "/copy", "/export out.md", "/add-dir ../other", "/mcp disable github", "/plugin install x@y", "/my-plugin:help", "/helpful-skill", "/resumes", "/status-report を書いて" }) |t| {
        try testing.expectEqual(null, try m.refusedCommand(a, t));
    }
}

test "every reason an input is refused for is two sentences at most and does not call the terminal a device" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var reasons: std.ArrayList([]const u8) = .empty;
    for (m.PANEL_COMMANDS ++ m.BARE_PANEL_COMMANDS ++ [_][]const u8{ "model", "effort", "fast", "resume", "continue", "usage", "cost", "stats" }) |name| {
        try reasons.append(a, (try m.refusedCommand(a, try std.fmt.allocPrint(a, "/{s}", .{name}))).?);
    }
    try reasons.append(a, m.shellInputProblem("!", 0).?);
    try reasons.append(a, m.shellInputProblem("!ls", 1).?);
    try reasons.append(a, too_long);
    try reasons.append(a, chat.CANNOT_READ_FILES);
    for (reasons.items) |r| {
        try testing.expect(std.mem.endsWith(u8, r, "。"));
        try testing.expect(std.mem.count(u8, r, "。") <= 2);
        try testing.expect(std.mem.find(u8, r, "端末") == null);
        // How Claude Code works is not said.
        try testing.expect(std.mem.find(u8, r, "操作を待つ") == null and std.mem.find(u8, r, "既定") == null);
    }
}

test "safe file name keeps letters of any script and the extension and nothing that could leave the folder" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const cases = [_][2][]const u8{
        .{ "画面 1.png", "画面_1.png" },
        .{ "../../etc/passwd", "passwd" },
        .{ "..\\secret.txt", "secret.txt" },
        .{ ".env", "env" },
        .{ "a;b|c$(d).sh", "a_b_c_d_.sh" },
        .{ "", "file" },
        // Written in decomposed form (as macOS names files), it is saved composed.
        .{ "か\u{3099}.txt", "が.txt" },
    };
    for (cases) |c| try testing.expectEqualStrings(c[1], try m.safeFileName(a, c[0]));
    const long = try m.safeFileName(a, &@as([150]u8, @splat('x')) ++ ".pdf");
    try testing.expectEqual(100, long.len);
    try testing.expect(std.mem.endsWith(u8, long, ".pdf"));
}

test "session names are one line of at most 60 characters" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    try testing.expectEqualStrings("Bobert の調査", try m.sessionName(a, "  Bobert の調査  ", &why));
    try testing.expectError(error.Failed, m.sessionName(a, "   ", &why));
    try testing.expectError(error.Failed, m.sessionName(a, &@as([m.MAX_SESSION_NAME + 1]u8, @splat('x')), &why));
    try testing.expectEqualStrings(&@as([m.MAX_SESSION_NAME]u8, @splat('x')), try m.sessionName(a, &@as([m.MAX_SESSION_NAME]u8, @splat('x')), &why));
    // /rename takes the rest of its line.
    try testing.expectError(error.Failed, m.sessionName(a, "一行目\n/model opus", &why));
    try testing.expectError(error.Failed, m.sessionName(a, "tab\there", &why));
    try testing.expectEqualStrings("/rename 調査 その2", try m.renameCommand(a, "調査 その2"));
    try testing.expect(m.isRename("/rename 調査") and m.isRename("/name x") and m.isRename("/rename"));
    try testing.expect(!m.isRename("/renamed") and !m.isRename("rename this") and !m.isRename("/model"));
}

test "the session that goes on with a work is named after it once" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    var why: Why = .{};
    try testing.expectEqualStrings("調査 の引き継ぎ", try m.handoffName(a, "調査"));
    try testing.expectEqualStrings("調査 の引き継ぎ", try m.handoffName(a, try m.handoffName(a, "調査")));
    const long = try m.handoffName(a, @as([]const u8, @ptrCast(&@as([m.MAX_SESSION_NAME][3]u8, @splat("長".*)))));
    try testing.expect(std.mem.endsWith(u8, long, " の引き継ぎ"));
    try testing.expectEqualStrings(long, try m.sessionName(a, long, &why));
}

fn renames(_: void, i: m.QueuedInput) bool {
    return m.isRename(i.text);
}
fn all(_: void, _: m.QueuedInput) bool {
    return true;
}
fn compact(_: void, i: m.QueuedInput) bool {
    return std.mem.eql(u8, i.text, "/compact");
}

test "a rename still waiting is replaced but not one whose enter was pressed names are kept on save" {
    const f = try Fx.init();
    defer f.deinit();
    var s = try f.store();
    defer s.deinit();
    var one = session("s1", "z1", 1, "/x", "x", 1);
    one.fork_of = "s0";
    try one.rest.put(f.a(), "forkedAt", .{ .int = 1 });
    try s.add(one);
    _ = try s.enqueue("s1", input("最初の指示"));
    _ = try s.enqueue("s1", input("/rename a"));
    _ = try s.enqueue("s1", .{ .entered = true, .entered_at = 5, .text = "/rename b" });
    try testing.expectEqual(1, s.dropWhere("s1", {}, renames));
    try expectStrings(&.{ "最初の指示", "/rename b" }, try texts(f.a(), &s, "s1"));
    try testing.expectEqual(0, s.dropWhere("nobody", {}, all));
    try testing.expect(try s.setName("s1", "新しい名前"));
    try testing.expect(!try s.setName("s1", "新しい名前"));
    try testing.expect(!try s.setName("nobody", "x"));
    try f.save(&s);
    var saved = try f.saved();
    unstamped(&saved);
    try expectJson(f.a(),
        \\[{"sessionId":"s1","terminal":"z1","pid":1,"cwd":"/x","name":"新しい名前","launchedAt":1,"forkOf":"s0","promptHook":true,"forkedAt":1,
        \\"inputs":[{"text":"最初の指示"},{"text":"/rename b","entered":true,"enteredAt":5}]}]
    , saved);
}

test "what waits for a session is saved with it but not what gasho daemon sends on its own" {
    const f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    var s = try f.store();
    defer s.deinit();
    var asleep = session("asleep", "t1", 1, "/a", "a", 1);
    asleep.hibernated = .{ .at = 2, .effort = "low" };
    try s.add(asleep);
    try s.add(session("awake", "t2", 2, "/b", "b", 1));
    _ = try s.enqueue("asleep", .{ .id = "r1", .text = "続きを" });
    _ = try s.enqueue("asleep", .{ .auto = true, .text = "/rename a" });
    _ = try s.enqueue("awake", input("残る"));
    _ = try s.enqueue("awake", .{ .auto = true, .text = "/rename b" });
    try f.save(&s);
    const saved = try f.saved();
    var second = saved.array.items[1].get("inputs").?;
    unstamped(&second);
    try expectJson(a, "[{\"text\":\"残る\"}]", second);
    try testing.expectEqual(null, saved.array.items[0].get("inputs"));

    var b = try f.load(null);
    defer b.deinit();
    const h = b.get("asleep").?.hibernated.?;
    try testing.expectEqual(2, h.at);
    try testing.expectEqualStrings("low", h.effort.?);
    try testing.expectEqual(0, h.rest.count());
    const waiting = try b.waiting(a, "asleep");
    try testing.expectEqual(1, waiting.len);
    try testing.expectEqualStrings("r1", waiting[0].id.?);
    try testing.expectEqualStrings("続きを", waiting[0].text);
    try expectStrings(&.{"残る"}, try texts(a, &b, "awake"));
    try testing.expectEqual(null, b.get("awake").?.rest.get("inputs"));
}

test "a hibernated sessions inputs are kept with it and what this version does not read stays" {
    const f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    const saved =
        \\[{"sessionId":"s1","pid":1,"cwd":"/x","name":"x","launchedAt":1,"effort":"high","scheduledAt":7,
        \\"hibernated":{"at":5,"model":"Opus 5.5","inputs":[{"id":"r1","text":"続けて","keptAt":9,"typingAt":10}]},
        \\"terminal":"z1"}]
    ;
    try f.write(saved);
    var s = try f.load(null);
    defer s.deinit();
    // Begun to be typed before the restart: the transcript tells whether it was.
    try testing.expect((try s.waiting(a, "s1"))[0].recheck);
    try testing.expectEqual(null, s.get("s1").?.hibernated.?.rest.get("inputs"));
    // gasho-daemon's own inputs are not saved.
    _ = try s.enqueue("s1", .{ .auto = true, .text = "/rename x" });
    try f.save(&s);
    var expected = try json.parse(a, saved);
    var item = expected.array.items[0].object.getPtr("hibernated").?.object.getPtr("inputs").?.array.items[0];
    try item.object.put(a, "recheck", .{ .bool = true });
    expected.array.items[0].object.getPtr("hibernated").?.object.getPtr("inputs").?.array.items[0] = item;
    const again = try f.saved();
    try testing.expect(expected.eql(again));
}

test "an input kept for a session stays saved while it is typed and no longer" {
    const f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    var s = try f.store();
    defer s.deinit();
    var one = session("s", "t", 1, "/a", "a", 1);
    one.woken_from = .{ .at = 2, .effort = "low" };
    try s.add(one);
    _ = try s.enqueue("s", .{ .id = "r1", .text = "預けた発言" });
    _ = try s.enqueue("s", .{ .id = "r2", .text = "次の発言" });
    try testing.expect(s.keepWaiting("s"));
    var first = (try s.next(a, "s", false)).?;
    first.typing_at = util.nowMs();
    try s.typingAs("s", first);
    try f.save(&s);

    var b = try f.load(null);
    defer b.deinit();
    const w = try b.waiting(a, "s");
    try testing.expectEqualStrings("預けた発言", w[0].text);
    try testing.expect(w[0].recheck);
    try testing.expectEqualStrings("次の発言", w[1].text);
    try testing.expect(!w[1].recheck);

    try testing.expect(s.typed("s"));
    try testing.expectEqualStrings("次の発言", (try s.next(a, "s", false)).?.text);
    try testing.expect(s.typed("s"));
    try f.save(&s);
    var c = try f.load(null);
    defer c.deinit();
    try testing.expectEqual(0, c.pending("s"));
    try testing.expectEqual(null, c.get("s").?.woken_from);
}

test "an input stays saved while it is typed and one begun is looked for after a restart" {
    const f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    var s = try f.store();
    defer s.deinit();
    try s.add(session("s", "t", 1, "/a", "a", 1));
    _ = try s.enqueue("s", .{ .id = "r1", .text = "/compact" });
    _ = try s.enqueue("s", input("次の発言"));
    var first = (try s.next(a, "s", false)).?;
    first.typing_at = util.nowMs();
    try s.typingAs("s", first);
    try f.save(&s);

    try testing.expectEqual(2, (try m.readSaved(a, io, f.file)).?[0].inputsRead());
    var b = try f.load(null);
    defer b.deinit();
    const w = try b.waiting(a, "s");
    try testing.expectEqualStrings("/compact", w[0].text);
    try testing.expect(w[0].recheck);
    try testing.expectEqualStrings("次の発言", w[1].text);
    try testing.expect(!w[1].recheck);

    try testing.expect(s.typed("s"));
    try f.save(&s);
    {
        var c = try f.load(null);
        defer c.deinit();
        try expectStrings(&.{"次の発言"}, try texts(a, &c, "s"));
    }
    // gasho-daemon's own input is not saved while it is typed either.
    try s.unshift("s", .{ .auto = true, .text = "/rename a" });
    try testing.expect((try s.next(a, "s", false)).?.auto);
    try f.save(&s);
    var d = try f.load(null);
    defer d.deinit();
    try expectStrings(&.{"次の発言"}, try texts(a, &d, "s"));
    try testing.expect(!s.typed("s"));
}

test "inputs sent after a session came back are saved with the one kept for it and alone once that is typed" {
    const f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    var s = try f.store();
    defer s.deinit();
    var one = session("s", "t", 1, "/a", "a", 1);
    one.woken_from = .{ .at = 2 };
    try s.add(one);
    _ = try s.enqueue("s", input("預けた発言"));
    try testing.expect(s.keepWaiting("s"));
    _ = try s.enqueue("s", input("戻ってからの発言"));
    try f.save(&s);
    var saved = try f.saved();
    try testing.expectEqual(2, saved.array.items[0].get("wokenFrom").?.get("inputs").?.array.items.len);
    try testing.expectEqual(null, saved.array.items[0].get("inputs"));
    {
        var b = try f.load(null);
        defer b.deinit();
        try testing.expectEqual(2, b.pending("s"));
    }
    try testing.expectEqualStrings("預けた発言", (try s.next(a, "s", false)).?.text);
    try testing.expect(s.typed("s"));
    try testing.expect(!s.hasKept("s"));
    try f.save(&s);
    saved = try f.saved();
    try testing.expectEqual(null, saved.array.items[0].get("wokenFrom"));
    var list = saved.array.items[0].get("inputs").?;
    unstamped(&list);
    try expectJson(a, "[{\"text\":\"戻ってからの発言\"}]", list);
}

test "the next input while claude works is only one that may be typed then" {
    var s = try m.ManagedSessions.init(testing.allocator, "/nonexistent/managed.json");
    defer s.deinit();
    try s.add(session("s1", "z1", 1, "/x", "x", 1));
    _ = try s.enqueue("s1", .{ .auto = true, .text = "/rename x" });
    _ = try s.enqueue("s1", input("/compact"));
    try testing.expectEqual(0, s.nextAt("s1", false).?);
    try testing.expectEqual(null, s.nextAt("s1", true));
    try testing.expectEqual(1, s.pendingInputs("s1"));
    _ = s.dropWhere("s1", {}, compact);
    _ = try s.enqueue("s1", .{ .while_busy = true, .text = "続けて" });
    try testing.expectEqual(1, s.nextAt("s1", true).?);
    // Begun before a restart, it may sit in Claude Code's own queue: it is looked for once Claude has ended its work.
    for ([_]bool{ false, true }) |entered| {
        const w = &s.queues.getPtr("s1").?.items[1].input;
        w.recheck = true;
        w.entered = entered;
        try testing.expectEqual(null, s.nextAt("s1", true));
        try testing.expectEqual(0, s.nextAt("s1", false).?);
    }
}

test "an input a running session had waiting is dropped a day after it was saved but not one for a hibernated session" {
    const f = try Fx.init();
    defer f.deinit();
    const a = f.a();
    var s = try f.store();
    defer s.deinit();
    try s.add(session("s", "t", 1, "/a", "a", 1));
    _ = try s.enqueue("s", input("新しい指示"));
    try testing.expect((try s.waiting(a, "s"))[0].saved_at != null);
    // gasho-daemon's own are not saved, and need no time.
    _ = try s.enqueue("s", .{ .auto = true, .text = "/rename a" });
    try testing.expectEqual(null, (try s.waiting(a, "s"))[1].saved_at);
    try f.save(&s);
    var saved = try f.saved();
    try testing.expect(saved.array.items[0].get("inputs").?.array.items[0].get("savedAt").? == .int);

    // A version that does not read `inputs` kept them for a day and more.
    const day = m.INPUT_EXPIRY_MS;
    const now = util.nowMs();
    try f.write(try std.fmt.allocPrint(a,
        \\[{{"sessionId":"s","pid":1,"cwd":"/a","name":"a","launchedAt":1,"inputs":[
        \\{{"id":"r1","text":"!git push","savedAt":{d},"typingAt":{d}}},
        \\{{"id":"r2","text":"まだ間に合う指示","savedAt":{d}}},
        \\{{"id":"r3","text":"時刻の無い指示"}}],"terminal":"t"}},
        \\{{"sessionId":"h","pid":2,"cwd":"/b","name":"b","launchedAt":1,
        \\"hibernated":{{"at":5,"inputs":[{{"id":"r4","text":"戻ったら続けて","savedAt":{d}}}]}},"terminal":"u"}}]
    , .{ now - day - 60_000, now - day, now - day + 60_000, now - 7 * day }));
    var b = try f.load(null);
    defer b.deinit();
    try expectStrings(&.{ "まだ間に合う指示", "時刻の無い指示" }, try texts(a, &b, "s"));
    // Told once.
    const expired = try b.takeExpired(a, "s");
    try testing.expectEqual(1, expired.len);
    try testing.expectEqualStrings("!git push", expired[0].text);
    try testing.expectEqual(0, (try b.takeExpired(a, "s")).len);
    // A hibernated session's inputs wait for it however long.
    try testing.expectEqualStrings("戻ったら続けて", (try b.waiting(a, "h"))[0].text);
    try testing.expectEqual(0, (try b.takeExpired(a, "h")).len);
    // Gone from the file once it is saved again.
    try f.save(&b);
    saved = try f.saved();
    try testing.expectEqual(2, saved.array.items[0].get("inputs").?.array.items.len);
}

test "shell inputs need a command and take no files" {
    try testing.expect(m.shellInputProblem("!", 0) != null);
    try testing.expect(m.shellInputProblem("!  ", 0) != null);
    try testing.expect(m.shellInputProblem("!ls", 1) != null);
    try testing.expectEqual(null, m.shellInputProblem("!ls", 0));
    try testing.expectEqual(null, m.shellInputProblem("ls", 3));
}

test "uuids are version 4" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const re = @import("../visual/regex.zig").of("^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$");
    const id = try m.randomUuid(a, io);
    try testing.expect(re.match(id) != null);
    try testing.expect(!std.mem.eql(u8, id, try m.randomUuid(a, io)));
}

test "a saved record is written byte for byte as the rust one" {
    const f = try Fx.init();
    defer f.deinit();
    // zellijSession and wokenFrom are removed with swap_remove: the last key takes their place.
    var s = try f.store();
    defer s.deinit();
    var one = session("s", "t", 1, "/a", "a", 2);
    one.woken_from = .{ .at = 3 };
    one.launched_by = .{ .cwd = "/p", .session_id = "q" };
    one.switched = .{ .off = true };
    one.subtask = .{ .access = .edit, .isolation = .worktree, .foreign = true };
    try s.add(one);
    try testing.expectEqualStrings(
        \\[
        \\  {
        \\    "sessionId": "s",
        \\    "pid": 1,
        \\    "cwd": "/a",
        \\    "name": "a",
        \\    "launchedAt": 2,
        \\    "launchedBy": {
        \\      "cwd": "/p",
        \\      "sessionId": "q"
        \\    },
        \\    "promptHook": true,
        \\    "subtask": {
        \\      "access": "edit",
        \\      "isolation": "worktree",
        \\      "foreign": true
        \\    },
        \\    "switched": {
        \\      "off": true
        \\    },
        \\    "terminal": "t"
        \\  }
        \\]
        \\
    , try s.savedText(f.a()));
}

test "a hibernation is the one that was saved only while nothing of it has changed" {
    var arena: std.heap.ArenaAllocator = .init(testing.allocator);
    defer arena.deinit();
    const a = arena.allocator();
    const saved: m.Hibernated = .{ .at = 7, .model = "Haiku 5.5", .permission_mode = "auto" };
    var now = saved;
    try testing.expect(try m.sameHibernated(a, now, saved));
    // Renamed meanwhile: the same time, and yet not the same.
    now.renamed = true;
    try testing.expect(!try m.sameHibernated(a, now, saved));
}

// The Rust takes the age with wrapping arithmetic; the daemon does not end for a time no clock has given.
test "a saved input with a time far out of range is loaded" {
    const f = try Fx.init();
    defer f.deinit();
    try f.write(
        \\[{"sessionId":"s","pid":1,"cwd":"/a","name":"a","launchedAt":1,"inputs":[{"text":"x","savedAt":-9223372036854775808}],"terminal":"t"}]
    );
    var s = try f.load(null);
    defer s.deinit();
}
