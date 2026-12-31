// SPDX-FileCopyrightText: 2026 4rtofl
//
// SPDX-License-Identifier: MPL-2.0

//! A question put to a copy of a session (sessions.ask-copy, with the permission "session.ask"; wasm_plugins/ask.rs).
//! The copy is gasho-daemon's (session/ask_copy.zig); here is the handle on it (sessions.asked): dropped, by the part
//! or with it, the copy is stopped.

const std = @import("std");
const Io = std.Io;
const Allocator = std.mem.Allocator;
const ask_copy = @import("../../session/ask_copy.zig");

pub const SESSION_ASK = "session.ask";
pub const NO_ANSWER = "the copy of the session ended without an answer";

pub const Options = ask_copy.Options;
pub const Stop = ask_copy.Stop;

/// What asking gave: the answer, or a plugin-error.
pub const Result = union(enum) {
    ok: []const u8,
    user: []const u8,
    internal: []const u8,
};

/// What asks a copy. `run` returns once what the copy made is removed, also after `stop` is set; its text is in `arena`.
pub const Asker = struct {
    ctx: *anyopaque,
    run: *const fn (ctx: *anyopaque, arena: Allocator, io: Io, id: []const u8, prompt: []const u8, options: Options, stop: *const Stop) Result,
};

/// Why a copy of the session cannot be asked, for the person; null when it can. `ctx.permitted(permission)` and
/// `ctx.canAskCopy(id)` give why not, or null.
pub fn canAsk(ctx: anytype, id: []const u8) ?[]const u8 {
    if (ctx.permitted(SESSION_ASK)) |why| return why;
    return ctx.canAskCopy(id);
}

/// Held by the part's handle and by the task that asks.
pub const Asked = struct {
    arena: std.heap.ArenaAllocator,
    refs: std.atomic.Value(u32) = .init(2),
    stop: Stop = .{},
    done: Io.Event = .unset,
    result: Result = .{ .internal = NO_ANSWER },
    asker: Asker,
    id: []const u8 = "",
    prompt: []const u8 = "",
    options: Options = .{},

    /// For one that waits for the answer while the handle may go.
    pub fn retain(a: *Asked) void {
        _ = a.refs.fetchAdd(1, .monotonic);
    }

    pub fn release(a: *Asked) void {
        if (a.refs.fetchSub(1, .acq_rel) != 1) return;
        const gpa = a.arena.child_allocator;
        a.arena.deinit();
        gpa.destroy(a);
    }

    /// The handle goes: the copy is stopped.
    pub fn drop(a: *Asked) void {
        a.stop.set();
        a.release();
    }

    /// Waits for the answer. The text lives as long as the handle.
    pub fn answer(a: *Asked, io: Io) Io.Cancelable!Result {
        try a.done.wait(io);
        return a.result;
    }

    fn run(a: *Asked, io: Io) void {
        defer a.release();
        a.result = a.asker.run(a.asker.ctx, a.arena.allocator(), io, a.id, a.prompt, a.options, &a.stop);
        a.done.set(io);
    }
};

/// Starts asking; what it answers comes to the handle. Ask `canAsk` first. The task runs to its end in `group` also
/// when the handle is gone: the copy is stopped, and what it left removed. What `asker` points to must outlive it.
pub fn ask(
    gpa: Allocator,
    io: Io,
    group: *Io.Group,
    asker: Asker,
    id: []const u8,
    prompt: []const u8,
    options: Options,
) (Allocator.Error || Io.ConcurrentError)!*Asked {
    const a = try gpa.create(Asked);
    a.* = .{ .arena = .init(gpa), .asker = asker };
    errdefer {
        a.arena.deinit();
        gpa.destroy(a);
    }
    const arena = a.arena.allocator();
    a.id = try arena.dupe(u8, id);
    a.prompt = try arena.dupe(u8, prompt);
    a.options = options;
    if (options.model) |m| a.options.model = try arena.dupe(u8, m);
    if (options.effort) |e| a.options.effort = try arena.dupe(u8, e);
    try group.concurrent(io, Asked.run, .{ a, io });
    return a;
}

const testing = std.testing;

test "a handle that is dropped stops the copy" {
    const Fake = struct {
        stopped: std.atomic.Value(bool) = .init(false),

        fn run(ctx: *anyopaque, arena: Allocator, io: Io, id: []const u8, prompt: []const u8, _: Options, stop: *const Stop) Result {
            const f: *@This() = @ptrCast(@alignCast(ctx));
            if (std.mem.eql(u8, id, "now")) return .{ .ok = arena.dupe(u8, prompt) catch "" };
            while (!stop.isSet()) io.sleep(.fromMilliseconds(5), .awake) catch break;
            f.stopped.store(true, .seq_cst);
            return .{ .internal = NO_ANSWER };
        }
    };
    const io = testing.io;
    var fake: Fake = .{};
    var group: Io.Group = .init;
    const asker: Asker = .{ .ctx = &fake, .run = Fake.run };
    const one = try ask(testing.allocator, io, &group, asker, "now", "hi", .{});
    try testing.expectEqualStrings("hi", (try one.answer(io)).ok);
    one.drop();
    const two = try ask(testing.allocator, io, &group, asker, "wait", "hi", .{});
    two.drop();
    try group.await(io);
    try testing.expect(fake.stopped.load(.seq_cst));
}
